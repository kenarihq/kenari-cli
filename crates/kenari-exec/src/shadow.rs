//! ShadowHome (DESIGN.md §5.4): a per-process mirror of a harness's real home made of
//! links, with only the files the plan owns replaced.
//!
//! Pointing a harness at an empty directory would hide its sessions, skills, MCP
//! config and login, so every entry of the real home is linked instead. The files the
//! plan owns are written as the user's file merged with the Kenari block, and exist
//! only in the shadow.
//!
//! Layout rules:
//! - An owned file nested in a subdirectory (`config/custom_providers/kenari.json`)
//!   makes each directory on the way a real directory in the shadow, whose own entries
//!   are linked in turn. The rest of the user's `config/` stays visible and untouched.
//! - On Unix every link is a symlink. On Windows directories are junctions (no
//!   privilege needed) and files are symlinks, or copies when symlinks are refused.
//!
//! Write-back, after the harness exits ([`Shadow::write_back`]): many programs save
//! with write-temp-then-rename, which replaces our symlink with a regular file inside
//! the shadow. That file is the user's new state, so it is copied to the real home, but
//! only if the real file is unchanged since launch. If something else touched it in
//! the meantime, nothing is overwritten and the session's version is kept beside it as
//! `<name>.kenari-conflict`. Files the harness created fresh (a first login, a new
//! session log) follow the same rule against a missing real file. Owned files are
//! never written back: they hold the Kenari block, which must not leak into the user's
//! own config.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use kenari_core::credentials::ApiKey;
use kenari_core::{Error, Result};
use kenari_plan::{Edit, Format, ShadowContent, ShadowSpec};
use serde_json::{Map, Value};

use crate::launch::{private_dir, substitute_key, write_private};

/// Files up to this size are compared by content as well as size and mtime, so an
/// edit that keeps the length inside one clock tick is still seen. Larger files (a
/// session database) are not worth reading at every launch.
const HASH_LIMIT: u64 = 1024 * 1024;

pub(crate) const CONFLICT_SUFFIX: &str = ".kenari-conflict";

/// Parse and render for [`ShadowContent::Merge`]. A seam so the merge logic is tested
/// without depending on the editors' state.
pub(crate) trait Codec {
    fn parse(&self, format: Format, text: &str) -> Result<Value>;
    fn render(&self, format: Format, value: &Value) -> Result<String>;
}

struct EditCodec;

impl Codec for EditCodec {
    fn parse(&self, format: Format, text: &str) -> Result<Value> {
        kenari_edit::parse(format, text).map_err(|e| Error::msg(e.to_string()))
    }
    fn render(&self, format: Format, value: &Value) -> Result<String> {
        kenari_edit::render(format, value).map_err(|e| Error::msg(e.to_string()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkMode {
    /// Symlinks, with copies where the OS refuses them (Windows without privilege).
    Auto,
    /// Copy files instead of linking them; directories are still linked. What Windows
    /// does when symlinks are unavailable, reachable from tests on any OS.
    CopyFiles,
}

/// What a path looked like at one moment. Equal stamps mean "unchanged".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stamp {
    Missing,
    Dir,
    Other,
    File {
        len: u64,
        modified: Option<SystemTime>,
        hash: Option<u64>,
    },
}

fn stamp(path: &Path) -> Stamp {
    let Ok(meta) = fs::metadata(path) else {
        return Stamp::Missing;
    };
    if meta.is_dir() {
        return Stamp::Dir;
    }
    if !meta.is_file() {
        return Stamp::Other;
    }
    let hash = (meta.len() <= HASH_LIMIT)
        .then(|| fs::read(path).ok())
        .flatten()
        .map(|bytes| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut h);
            h.finish()
        });
    Stamp::File {
        len: meta.len(),
        modified: meta.modified().ok(),
        hash,
    }
}

#[derive(Debug)]
struct LinkRecord {
    /// The real entry at launch.
    stamp: Stamp,
    /// Set when the shadow holds a copy instead of a link: what the copy looked like.
    copied: Option<Stamp>,
}

/// One thing the write-back did, or refused to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Writeback {
    /// The session replaced a linked file; the real file was unchanged, so it now
    /// holds the new content.
    Restored { rel: PathBuf },
    /// The session created a file or directory that the real home did not have.
    Created { rel: PathBuf },
    /// The real entry changed during the session. It was left alone and the session's
    /// version was saved as `saved`.
    Conflict {
        rel: PathBuf,
        real: PathBuf,
        saved: PathBuf,
    },
    Failed {
        rel: PathBuf,
        real: PathBuf,
        message: String,
    },
}

impl Writeback {
    /// The line to show the user, for outcomes that need attention.
    pub fn warning(&self) -> Option<String> {
        match self {
            Writeback::Restored { .. } | Writeback::Created { .. } => None,
            Writeback::Conflict { real, saved, .. } => Some(format!(
                "{} changed while the session was running, so it was left as it is. The session's version is saved as {}. Compare the two and keep the one you want.",
                real.display(),
                saved.display()
            )),
            Writeback::Failed { real, message, .. } => Some(format!(
                "could not save the session's changes to {} back ({message}). They were lost when the session's temporary home was removed.",
                real.display()
            )),
        }
    }
}

#[derive(Debug)]
pub struct Shadow {
    root: PathBuf,
    real: PathBuf,
    owned: BTreeSet<PathBuf>,
    /// Directories that are real directories in the shadow (relative to it, the root
    /// excluded), because an owned file lives below them.
    real_dirs: BTreeSet<PathBuf>,
    links: BTreeMap<PathBuf, LinkRecord>,
}

impl Shadow {
    /// Build the shadow at `root` (which must not exist yet). `key` fills
    /// [`kenari_plan::KEY_PLACEHOLDER`] in owned files.
    pub fn build(spec: &ShadowSpec, root: &Path, key: Option<&ApiKey>) -> Result<Shadow> {
        Shadow::build_with_key(spec, root, key.map(ApiKey::expose))
    }

    pub(crate) fn build_with_key(
        spec: &ShadowSpec,
        root: &Path,
        key: Option<&str>,
    ) -> Result<Shadow> {
        build_with(spec, root, key, &EditCodec, LinkMode::Auto)
    }

    /// The directory to hand to the harness (`EnvValue::ShadowHome`).
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Apply the write-back rule. Never fails as a whole: each outcome says what
    /// happened to one entry. Call it after the harness has exited.
    pub fn write_back(&self) -> Vec<Writeback> {
        let mut out = Vec::new();
        self.write_back_dir(&self.root, Path::new(""), &mut out);
        out
    }

    fn write_back_dir(&self, shadow_dir: &Path, rel_dir: &Path, out: &mut Vec<Writeback>) {
        let Ok(read) = fs::read_dir(shadow_dir) else {
            return;
        };
        let mut names: Vec<OsString> = read.filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        names.sort();
        for name in names {
            let rel = rel_dir.join(&name);
            if self.owned.contains(&rel) {
                continue;
            }
            let path = shadow_dir.join(&name);
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_link(&path, &meta) {
                continue;
            }
            if meta.is_dir() && self.real_dirs.contains(&rel) {
                self.write_back_dir(&path, &rel, out);
                continue;
            }
            let record = self.links.get(&rel);
            if let Some(copied) = record.and_then(|r| r.copied.as_ref()) {
                if stamp(&path) == *copied {
                    continue;
                }
            }
            // Sockets, fifos and the like are not state worth saving, and copying a
            // fifo would block.
            if !(meta.is_file() || meta.is_dir()) {
                continue;
            }
            let real = self.real.join(&rel);
            let outcome = match record {
                Some(rec)
                    if meta.is_file()
                        && matches!(rec.stamp, Stamp::File { .. } | Stamp::Missing) =>
                {
                    if stamp(&real) == rec.stamp {
                        restore(&path, &real, &rel)
                    } else {
                        conflict(&path, &real, &rel)
                    }
                }
                // A linked directory replaced by a real one cannot be compared
                // cheaply, and merging two trees silently is worse than keeping both.
                Some(_) => conflict(&path, &real, &rel),
                None => {
                    if fs::symlink_metadata(&real).is_err() {
                        create(&path, &real, &rel)
                    } else {
                        conflict(&path, &real, &rel)
                    }
                }
            };
            out.push(outcome);
        }
    }
}

fn is_link(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    if meta.is_dir() && junction::exists(path).unwrap_or(false) {
        return true;
    }
    let _ = path;
    false
}

fn restore(shadow: &Path, real: &Path, rel: &Path) -> Writeback {
    // The user may keep their config as a symlink into a dotfiles repo. Replacing the
    // link would sever it, so the write goes to what it points at.
    let dest = dunce::canonicalize(real).unwrap_or_else(|_| real.to_path_buf());
    match replace_file(shadow, &dest) {
        Ok(()) => Writeback::Restored {
            rel: rel.to_path_buf(),
        },
        Err(e) => Writeback::Failed {
            rel: rel.to_path_buf(),
            real: real.to_path_buf(),
            message: e.to_string(),
        },
    }
}

fn create(shadow: &Path, real: &Path, rel: &Path) -> Writeback {
    let result = (|| {
        if let Some(parent) = real.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::symlink_metadata(shadow)?.is_dir() {
            copy_tree(shadow, real)
        } else {
            replace_file(shadow, real)
        }
    })();
    match result {
        Ok(()) => Writeback::Created {
            rel: rel.to_path_buf(),
        },
        Err(e) => Writeback::Failed {
            rel: rel.to_path_buf(),
            real: real.to_path_buf(),
            message: e.to_string(),
        },
    }
}

fn conflict(shadow: &Path, real: &Path, rel: &Path) -> Writeback {
    let mut name = real.file_name().map(OsString::from).unwrap_or_default();
    name.push(CONFLICT_SUFFIX);
    let saved = real.with_file_name(name);
    let result = (|| {
        if let Some(parent) = saved.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Ok(old) = fs::symlink_metadata(&saved) {
            if old.is_dir() {
                fs::remove_dir_all(&saved)?;
            } else {
                fs::remove_file(&saved)?;
            }
        }
        if fs::symlink_metadata(shadow)?.is_dir() {
            copy_tree(shadow, &saved)
        } else {
            fs::copy(shadow, &saved).map(|_| ())
        }
    })();
    match result {
        Ok(()) => Writeback::Conflict {
            rel: rel.to_path_buf(),
            real: real.to_path_buf(),
            saved,
        },
        Err(e) => Writeback::Failed {
            rel: rel.to_path_buf(),
            real: real.to_path_buf(),
            message: e.to_string(),
        },
    }
}

/// Copy then rename, so a crash never leaves the user's file half written.
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp_name = OsString::from(".");
    tmp_name.push(to.file_name().unwrap_or_default());
    tmp_name.push(".kenari-tmp");
    let tmp = to.with_file_name(tmp_name);
    let result = fs::copy(from, &tmp).and_then(|_| fs::rename(&tmp, to));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else if kind.is_file() {
            fs::copy(&src, &dst)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&src)?, &dst)?;
        }
    }
    Ok(())
}

pub(crate) fn build_with(
    spec: &ShadowSpec,
    root: &Path,
    key: Option<&str>,
    codec: &dyn Codec,
    mode: LinkMode,
) -> Result<Shadow> {
    let real = std::path::absolute(&spec.real).map_err(|e| file_err(&spec.real, e))?;
    let mut owned: BTreeSet<PathBuf> = BTreeSet::new();
    for file in &spec.files {
        let rel = validate_rel(&file.rel)?;
        if !owned.insert(rel.clone()) {
            return Err(Error::msg(format!(
                "the plan lists {} twice",
                rel.display()
            )));
        }
    }
    // `a` and `a/b` cannot both be files.
    for a in &owned {
        if owned.iter().any(|b| b != a && b.starts_with(a)) {
            return Err(Error::msg(format!(
                "the plan owns {} both as a file and as a directory",
                a.display()
            )));
        }
    }
    let owned_list: Vec<PathBuf> = owned.iter().cloned().collect();

    private_dir(root).map_err(|e| file_err(root, e))?;
    let mut shadow = Shadow {
        root: root.to_path_buf(),
        real: real.clone(),
        owned,
        real_dirs: BTreeSet::new(),
        links: BTreeMap::new(),
    };
    mirror(&mut shadow, &real, root, Path::new(""), &owned_list, mode)?;

    for file in &spec.files {
        let rel = validate_rel(&file.rel)?;
        let dest = root.join(&rel);
        let mut ancestor = rel.parent();
        while let Some(dir) = ancestor.filter(|d| !d.as_os_str().is_empty()) {
            shadow.real_dirs.insert(dir.to_path_buf());
            ancestor = dir.parent();
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| file_err(parent, e))?;
        }
        let user_file = real.join(&rel);
        let text = match &file.content {
            ShadowContent::Replace { contents } => contents.clone(),
            ShadowContent::Merge { format, edits } => {
                merged_text(codec, *format, &user_file, edits)?
            }
            ShadowContent::ShellAppend { append } => shell_append(&user_file, append),
        };
        let text = substitute_key(&text, key)?;
        write_private(&dest, text.as_bytes()).map_err(|e| file_err(&dest, e))?;
    }
    Ok(shadow)
}

fn mirror(
    shadow: &mut Shadow,
    real_dir: &Path,
    shadow_dir: &Path,
    rel_dir: &Path,
    owned: &[PathBuf],
    mode: LinkMode,
) -> Result<()> {
    let Ok(read) = fs::read_dir(real_dir) else {
        return Ok(());
    };
    let mut names: Vec<OsString> = read.filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    names.sort();
    for name in names {
        let below: Vec<PathBuf> = owned
            .iter()
            .filter(|p| p.components().next().is_some_and(|c| c.as_os_str() == name))
            .map(|p| p.components().skip(1).collect::<PathBuf>())
            .collect();
        let real_entry = real_dir.join(&name);
        let shadow_entry = shadow_dir.join(&name);
        let rel = rel_dir.join(&name);
        if below.iter().any(|p| p.as_os_str().is_empty()) {
            continue; // owned itself
        }
        if !below.is_empty() {
            if real_entry.is_dir() {
                private_dir(&shadow_entry).map_err(|e| file_err(&shadow_entry, e))?;
                shadow.real_dirs.insert(rel.clone());
                mirror(shadow, &real_entry, &shadow_entry, &rel, &below, mode)?;
            }
            continue; // a file where a directory is needed: the owned file wins
        }
        let stamp_at_launch = stamp(&real_entry);
        let copied = link_entry(&real_entry, &shadow_entry, &stamp_at_launch, mode)?;
        shadow.links.insert(
            rel,
            LinkRecord {
                stamp: stamp_at_launch,
                copied,
            },
        );
    }
    Ok(())
}

/// Link `real` at `shadow`; returns the stamp of the copy when a copy was made.
fn link_entry(
    real: &Path,
    shadow: &Path,
    real_stamp: &Stamp,
    mode: LinkMode,
) -> Result<Option<Stamp>> {
    let is_dir = *real_stamp == Stamp::Dir;
    let copy_file = || -> Result<Option<Stamp>> {
        fs::copy(real, shadow).map_err(|e| file_err(shadow, e))?;
        Ok(Some(stamp(shadow)))
    };
    if !is_dir && matches!(real_stamp, Stamp::File { .. }) && mode == LinkMode::CopyFiles {
        return copy_file();
    }
    match make_link(real, shadow, is_dir) {
        Ok(()) => Ok(None),
        Err(_) if cfg!(windows) && matches!(real_stamp, Stamp::File { .. }) => copy_file(),
        Err(e) => Err(file_err(shadow, e)),
    }
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path, _is_dir: bool) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_link(target: &Path, link: &Path, is_dir: bool) -> io::Result<()> {
    if is_dir {
        junction::create(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

fn validate_rel(rel: &Path) -> Result<PathBuf> {
    let ok =
        !rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_)));
    if !ok {
        return Err(Error::msg(format!(
            "the plan owns {}, which is not a path inside the harness's home",
            rel.display()
        )));
    }
    Ok(rel.components().collect())
}

fn shell_append(user_file: &Path, append: &str) -> String {
    let mut text = String::new();
    if user_file.is_file() {
        let quoted = user_file.to_string_lossy().replace('\'', r"'\''");
        text.push_str(&format!("source '{quoted}'\n"));
    }
    text.push_str(append);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn merged_text(
    codec: &dyn Codec,
    format: Format,
    user_file: &Path,
    edits: &[Edit],
) -> Result<String> {
    let mut doc = match fs::read_to_string(user_file) {
        Ok(text) if text.trim().is_empty() => Value::Object(Map::new()),
        Ok(text) => codec.parse(format, &text).map_err(|e| {
            Error::msg(format!(
                "cannot read {}: {e}. Fix or move that file, then run the command again. kenari does not modify it.",
                user_file.display()
            ))
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(e) => return Err(file_err(user_file, e)),
    };
    apply_edits(&mut doc, edits)?;
    codec.render(format, &doc)
}

fn file_err(path: &Path, e: io::Error) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

// ---- JSON-value edits -------------------------------------------------------------
//
// These are the edit semantics of `kenari_plan::Edit` on a parsed value. The editors
// in `kenari-edit` do the same on text and keep formatting; a shadow file is a
// throwaway copy, so none of that is needed here.

pub(crate) fn apply_edits(doc: &mut Value, edits: &[Edit]) -> Result<()> {
    for edit in edits {
        match edit {
            Edit::Set { pointer, value } => {
                let tokens = tokens(pointer)?;
                match tokens.split_last() {
                    None => *doc = value.clone(),
                    Some((last, parents)) => {
                        let parent = descend(doc, parents, true, pointer)?.ok_or_else(|| {
                            Error::msg(format!("{pointer}: cannot create the parents"))
                        })?;
                        put(parent, last, value.clone(), pointer)?;
                    }
                }
            }
            Edit::Merge { pointer, value } => {
                let target = descend(doc, &tokens(pointer)?, true, pointer)?
                    .ok_or_else(|| Error::msg(format!("{pointer}: cannot create the parents")))?;
                if target.is_null() {
                    *target = Value::Object(Map::new());
                }
                deep_merge(target, value);
            }
            Edit::Remove { pointer } => {
                let tokens = tokens(pointer)?;
                let Some((last, parents)) = tokens.split_last() else {
                    *doc = Value::Object(Map::new());
                    continue;
                };
                match descend(doc, parents, false, pointer)? {
                    Some(Value::Object(map)) => {
                        map.shift_remove(last);
                    }
                    Some(Value::Array(items)) => {
                        if let Some(i) = last.parse::<usize>().ok().filter(|i| *i < items.len()) {
                            items.remove(i);
                        }
                    }
                    _ => {}
                }
            }
            Edit::Upsert {
                pointer,
                key,
                value,
            } => {
                let target = descend(doc, &tokens(pointer)?, true, pointer)?
                    .ok_or_else(|| Error::msg(format!("{pointer}: cannot create the parents")))?;
                if target.is_null() {
                    *target = Value::Array(Vec::new());
                }
                let Value::Array(items) = target else {
                    return Err(Error::msg(format!(
                        "{pointer}: expected a list to upsert into"
                    )));
                };
                let id = value.get(*key).ok_or_else(|| {
                    Error::msg(format!(
                        "{pointer}: the value to upsert has no `{key}` field"
                    ))
                })?;
                match items.iter_mut().find(|item| item.get(*key) == Some(id)) {
                    Some(slot) => *slot = value.clone(),
                    None => items.push(value.clone()),
                }
            }
        }
    }
    Ok(())
}

/// RFC 6901: `""` is the whole document, otherwise `/a/b` with `~1` for `/` and `~0`
/// for `~`.
fn tokens(pointer: &str) -> Result<Vec<String>> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    let Some(rest) = pointer.strip_prefix('/') else {
        return Err(Error::msg(format!(
            "{pointer}: a JSON pointer starts with /"
        )));
    };
    Ok(rest
        .split('/')
        .map(|t| t.replace("~1", "/").replace("~0", "~"))
        .collect())
}

/// Walk to `tokens`. With `create`, missing or null objects on the way are created;
/// without it, a missing step gives `None`. Existing scalars are never overwritten.
fn descend<'a>(
    doc: &'a mut Value,
    tokens: &[String],
    create: bool,
    pointer: &str,
) -> Result<Option<&'a mut Value>> {
    let mut at = doc;
    for token in tokens {
        if create && at.is_null() {
            *at = Value::Object(Map::new());
        }
        at = match at {
            Value::Object(map) => {
                if create {
                    map.entry(token.clone()).or_insert(Value::Null)
                } else {
                    match map.get_mut(token) {
                        Some(next) => next,
                        None => return Ok(None),
                    }
                }
            }
            Value::Array(items) => match token.parse::<usize>().ok().and_then(|i| items.get_mut(i))
            {
                Some(next) => next,
                None if create => {
                    return Err(Error::msg(format!(
                        "{pointer}: {token} is not an index of an existing list"
                    )))
                }
                None => return Ok(None),
            },
            _ if create => {
                return Err(Error::msg(format!(
                    "{pointer}: cannot step into {token}, the value there is not an object"
                )))
            }
            _ => return Ok(None),
        };
    }
    Ok(Some(at))
}

fn put(parent: &mut Value, token: &str, value: Value, pointer: &str) -> Result<()> {
    if parent.is_null() {
        *parent = Value::Object(Map::new());
    }
    match parent {
        Value::Object(map) => {
            map.insert(token.to_string(), value);
        }
        Value::Array(items) if token == "-" => items.push(value),
        Value::Array(items) => match token.parse::<usize>().ok().filter(|i| *i < items.len()) {
            Some(i) => items[i] = value,
            None => {
                return Err(Error::msg(format!(
                    "{pointer}: {token} is not an index of an existing list"
                )))
            }
        },
        _ => {
            return Err(Error::msg(format!(
                "{pointer}: the value there is not an object"
            )))
        }
    }
    Ok(())
}

fn deep_merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                match into.get_mut(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        into.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (slot, value) => *slot = value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kenari_plan::ShadowFile;
    use serde_json::json;

    /// JSON only: enough to exercise the merge without the real editors.
    struct JsonCodec;
    impl Codec for JsonCodec {
        fn parse(&self, format: Format, text: &str) -> Result<Value> {
            assert_eq!(format, Format::Json);
            serde_json::from_str(text).map_err(|e| Error::msg(e.to_string()))
        }
        fn render(&self, _: Format, value: &Value) -> Result<String> {
            Ok(serde_json::to_string_pretty(value).unwrap())
        }
    }

    fn owned(rel: &str, content: ShadowContent) -> ShadowFile {
        ShadowFile {
            rel: rel.into(),
            content,
        }
    }

    fn replace(rel: &str, text: &str) -> ShadowFile {
        owned(
            rel,
            ShadowContent::Replace {
                contents: text.into(),
            },
        )
    }

    fn spec(real: &Path, files: Vec<ShadowFile>) -> ShadowSpec {
        ShadowSpec {
            real: real.to_path_buf(),
            files,
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        real: PathBuf,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        let root = dir.path().join("run").join("home");
        fs::create_dir(dir.path().join("run")).unwrap();
        Fixture {
            real,
            root,
            _dir: dir,
        }
    }

    fn build(f: &Fixture, files: Vec<ShadowFile>) -> Shadow {
        build_with(
            &spec(&f.real, files),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap()
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    // ---- edits ----

    fn edited(mut doc: Value, edits: Vec<Edit>) -> Value {
        apply_edits(&mut doc, &edits).unwrap();
        doc
    }

    #[test]
    fn set_creates_parents_and_replaces_the_value() {
        let out = edited(
            json!({"keep": 1, "a": {"b": "old"}}),
            vec![
                Edit::Set {
                    pointer: "/a/b".into(),
                    value: json!("new"),
                },
                Edit::Set {
                    pointer: "/x/y/z".into(),
                    value: json!(1),
                },
            ],
        );
        assert_eq!(
            out,
            json!({"keep": 1, "a": {"b": "new"}, "x": {"y": {"z": 1}}})
        );
    }

    #[test]
    fn set_unescapes_pointer_tokens() {
        let out = edited(
            json!({}),
            vec![Edit::Set {
                pointer: "/a~1b/c~0d".into(),
                value: json!(true),
            }],
        );
        assert_eq!(out, json!({"a/b": {"c~d": true}}));
    }

    #[test]
    fn merge_is_deep_and_keeps_the_users_other_keys() {
        let out = edited(
            json!({"providers": {"mine": {"url": "u"}, "kenari": {"models": ["x"], "keep": 1}}}),
            vec![Edit::Merge {
                pointer: "/providers".into(),
                value: json!({"kenari": {"models": ["y"], "baseUrl": "b"}}),
            }],
        );
        assert_eq!(
            out,
            json!({"providers": {"mine": {"url": "u"}, "kenari": {"models": ["y"], "keep": 1, "baseUrl": "b"}}})
        );
    }

    #[test]
    fn merge_creates_a_missing_target() {
        let out = edited(
            json!({}),
            vec![Edit::Merge {
                pointer: "/a/b".into(),
                value: json!({"c": 1}),
            }],
        );
        assert_eq!(out, json!({"a": {"b": {"c": 1}}}));
    }

    #[test]
    fn remove_deletes_if_present_and_ignores_the_rest() {
        let out = edited(
            json!({"a": {"b": 1, "c": 2}, "list": [1, 2, 3]}),
            vec![
                Edit::Remove {
                    pointer: "/a/b".into(),
                },
                Edit::Remove {
                    pointer: "/nope/deeper".into(),
                },
                Edit::Remove {
                    pointer: "/list/1".into(),
                },
                Edit::Remove {
                    pointer: "/list/9".into(),
                },
            ],
        );
        assert_eq!(out, json!({"a": {"c": 2}, "list": [1, 3]}));
    }

    #[test]
    fn upsert_replaces_the_element_with_the_same_key_or_appends() {
        let first = vec![Edit::Upsert {
            pointer: "/models".into(),
            key: "id",
            value: json!({"id": "k", "v": 2}),
        }];
        let out = edited(
            json!({"models": [{"id": "a"}, {"id": "k", "v": 1}]}),
            first.clone(),
        );
        assert_eq!(out, json!({"models": [{"id": "a"}, {"id": "k", "v": 2}]}));
        let out = edited(json!({"models": [{"id": "a"}]}), first.clone());
        assert_eq!(out, json!({"models": [{"id": "a"}, {"id": "k", "v": 2}]}));
        assert_eq!(
            edited(json!({}), first),
            json!({"models": [{"id": "k", "v": 2}]})
        );
    }

    #[test]
    fn edits_refuse_to_overwrite_scalars_on_the_way_and_say_where() {
        let mut doc = json!({"a": 5});
        let err = apply_edits(
            &mut doc,
            &[Edit::Set {
                pointer: "/a/b".into(),
                value: json!(1),
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("/a/b"), "{err}");
        let err = apply_edits(
            &mut doc,
            &[Edit::Upsert {
                pointer: "/a".into(),
                key: "id",
                value: json!({"id": 1}),
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("list"), "{err}");
        let err = apply_edits(
            &mut json!({}),
            &[Edit::Upsert {
                pointer: "/l".into(),
                key: "id",
                value: json!({}),
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("`id`"), "{err}");
        let err = apply_edits(
            &mut json!({}),
            &[Edit::Set {
                pointer: "a".into(),
                value: json!(1),
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("starts with /"), "{err}");
    }

    #[test]
    fn set_with_the_empty_pointer_replaces_the_document() {
        assert_eq!(
            edited(
                json!({"a": 1}),
                vec![Edit::Set {
                    pointer: "".into(),
                    value: json!({"b": 2})
                }]
            ),
            json!({"b": 2})
        );
    }

    // ---- building ----

    #[cfg(unix)]
    #[test]
    fn every_real_entry_is_linked_except_the_owned_file() {
        let f = fixture();
        fs::write(f.real.join("auth.json"), "secret").unwrap();
        fs::write(f.real.join("models.json"), "user models").unwrap();
        fs::create_dir(f.real.join("sessions")).unwrap();
        fs::write(f.real.join("sessions/one.jsonl"), "s1").unwrap();
        let shadow = build(&f, vec![replace("models.json", "{\"kenari\":true}")]);

        let auth = f.root.join("auth.json");
        assert!(fs::symlink_metadata(&auth)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&auth).unwrap(), f.real.join("auth.json"));
        assert_eq!(read(&auth), "secret");
        let sessions = f.root.join("sessions");
        assert!(fs::symlink_metadata(&sessions)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(read(&sessions.join("one.jsonl")), "s1");
        // The owned file is a regular file with the plan's content; the user's file is
        // not touched.
        let models = f.root.join("models.json");
        assert!(fs::symlink_metadata(&models).unwrap().file_type().is_file());
        assert_eq!(read(&models), "{\"kenari\":true}");
        assert_eq!(read(&f.real.join("models.json")), "user models");
        assert_eq!(shadow.path(), f.root);
    }

    #[cfg(unix)]
    #[test]
    fn owned_files_and_the_home_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        build(
            &f,
            vec![replace("a.json", "{}"), replace("deep/er/b.json", "{}")],
        );
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&f.root), 0o700);
        assert_eq!(mode(&f.root.join("a.json")), 0o600);
        assert_eq!(mode(&f.root.join("deep/er/b.json")), 0o600);
    }

    #[test]
    fn a_missing_real_home_gives_a_shadow_with_only_the_owned_files() {
        let f = fixture();
        let real = f.real.join("not-yet");
        let shadow = build_with(
            &spec(&real, vec![replace("a/b.json", "x")]),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap();
        assert_eq!(read(&f.root.join("a/b.json")), "x");
        assert!(shadow.write_back().is_empty());
        assert!(!real.exists(), "nothing to save, so nothing is created");
    }

    #[cfg(unix)]
    #[test]
    fn a_nested_owned_file_keeps_the_rest_of_the_users_directory_visible() {
        let f = fixture();
        let providers = f.real.join("config/custom_providers");
        fs::create_dir_all(&providers).unwrap();
        fs::write(providers.join("mine.json"), "mine").unwrap();
        fs::write(providers.join("kenari.json"), "old kenari").unwrap();
        fs::write(f.real.join("config/other.yaml"), "o").unwrap();
        fs::write(f.real.join("top.txt"), "t").unwrap();
        build(
            &f,
            vec![replace("config/custom_providers/kenari.json", "new kenari")],
        );

        // `config` and `custom_providers` are real directories in the shadow ...
        for dir in ["config", "config/custom_providers"] {
            let meta = fs::symlink_metadata(f.root.join(dir)).unwrap();
            assert!(meta.is_dir() && !meta.file_type().is_symlink(), "{dir}");
        }
        // ... holding links to everything else the user has there.
        assert_eq!(read(&f.root.join("config/other.yaml")), "o");
        assert_eq!(
            read(&f.root.join("config/custom_providers/mine.json")),
            "mine"
        );
        assert!(
            fs::symlink_metadata(f.root.join("config/custom_providers/mine.json"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            read(&f.root.join("config/custom_providers/kenari.json")),
            "new kenari"
        );
        assert_eq!(read(&providers.join("kenari.json")), "old kenari");
        assert!(fs::symlink_metadata(f.root.join("top.txt"))
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn a_nested_owned_file_works_when_the_user_has_no_such_directory() {
        let f = fixture();
        fs::write(f.real.join("x"), "x").unwrap();
        build(&f, vec![replace("config/k.json", "k")]);
        assert_eq!(read(&f.root.join("config/k.json")), "k");
        assert_eq!(read(&f.root.join("x")), "x");
    }

    // A file sitting where the plan needs a directory would otherwise be linked in
    // and make the owned file's parent a symlink to a file.
    #[cfg(unix)]
    #[test]
    fn an_owned_file_wins_over_a_user_file_that_blocks_its_directory() {
        let f = fixture();
        fs::write(f.real.join("config"), "i am a file").unwrap();
        build(&f, vec![replace("config/k.json", "k")]);
        assert_eq!(read(&f.root.join("config/k.json")), "k");
        assert_eq!(read(&f.real.join("config")), "i am a file");
    }

    #[cfg(unix)]
    #[test]
    fn merge_applies_edits_to_the_users_file_and_leaves_that_file_alone() {
        let f = fixture();
        fs::write(
            f.real.join("models.json"),
            r#"{"providers":{"mine":{"u":1}},"theme":"dark"}"#,
        )
        .unwrap();
        build(
            &f,
            vec![owned(
                "models.json",
                ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Set {
                        pointer: "/providers/kenari".into(),
                        value: json!({"u": 2}),
                    }],
                },
            )],
        );
        let merged: Value = serde_json::from_str(&read(&f.root.join("models.json"))).unwrap();
        assert_eq!(
            merged,
            json!({"providers": {"mine": {"u": 1}, "kenari": {"u": 2}}, "theme": "dark"})
        );
        assert_eq!(
            read(&f.real.join("models.json")),
            r#"{"providers":{"mine":{"u":1}},"theme":"dark"}"#
        );
    }

    #[test]
    fn merge_starts_from_an_empty_document_when_the_file_is_missing_or_blank() {
        let f = fixture();
        fs::write(f.real.join("blank.json"), "  \n").unwrap();
        let edit = |p: &str| ShadowContent::Merge {
            format: Format::Json,
            edits: vec![Edit::Set {
                pointer: p.into(),
                value: json!(1),
            }],
        };
        build(
            &f,
            vec![
                owned("missing.json", edit("/a")),
                owned("blank.json", edit("/b")),
            ],
        );
        assert_eq!(
            serde_json::from_str::<Value>(&read(&f.root.join("missing.json"))).unwrap(),
            json!({"a": 1})
        );
        assert_eq!(
            serde_json::from_str::<Value>(&read(&f.root.join("blank.json"))).unwrap(),
            json!({"b": 1})
        );
    }

    #[test]
    fn merge_refuses_a_file_it_cannot_parse_and_says_what_to_do() {
        let f = fixture();
        fs::write(f.real.join("models.json"), "{ not json").unwrap();
        let content = ShadowContent::Merge {
            format: Format::Json,
            edits: vec![],
        };
        let err = build_with(
            &spec(&f.real, vec![owned("models.json", content)]),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("models.json") && err.contains("Fix or move"),
            "{err}"
        );
        assert_eq!(read(&f.real.join("models.json")), "{ not json");
    }

    #[test]
    fn shell_append_sources_the_real_file_when_it_exists() {
        let f = fixture();
        fs::write(f.real.join("crushrc"), "export A=1\n").unwrap();
        build(
            &f,
            vec![
                owned(
                    "crushrc",
                    ShadowContent::ShellAppend {
                        append: "export KENARI=1".into(),
                    },
                ),
                owned(
                    "fresh",
                    ShadowContent::ShellAppend {
                        append: "export KENARI=2\n".into(),
                    },
                ),
            ],
        );
        assert_eq!(
            read(&f.root.join("crushrc")),
            format!(
                "source '{}'\nexport KENARI=1\n",
                f.real.join("crushrc").display()
            )
        );
        assert_eq!(read(&f.root.join("fresh")), "export KENARI=2\n");
    }

    #[test]
    fn shell_append_quotes_a_path_with_a_single_quote() {
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("it's here");
        fs::create_dir(&odd).unwrap();
        fs::write(odd.join("rc"), "").unwrap();
        let text = shell_append(&odd.join("rc"), "x\n");
        assert!(
            text.starts_with(&format!(
                "source '{}/it'\\''s here/rc'\n",
                dir.path().display()
            )),
            "{text}"
        );
    }

    #[test]
    fn the_key_placeholder_is_filled_in_owned_files_and_needs_a_key() {
        let f = fixture();
        let files = || {
            vec![replace(
                "a.json",
                &format!("{{\"k\":\"{}\"}}", kenari_plan::KEY_PLACEHOLDER),
            )]
        };
        let err = build_with(
            &spec(&f.real, files()),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap_err();
        assert!(matches!(err, Error::LoginRequired), "{err}");
        fs::remove_dir_all(&f.root).ok();
        build_with(
            &spec(&f.real, files()),
            &f.root,
            Some("kn-abcdefghijklmnop"),
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap();
        assert_eq!(
            read(&f.root.join("a.json")),
            "{\"k\":\"kn-abcdefghijklmnop\"}"
        );
    }

    #[test]
    fn bad_owned_paths_are_rejected_before_anything_is_created() {
        let f = fixture();
        for rel in ["", "/etc/passwd", "../escape", "a/../../b", "./"] {
            let err = build_with(
                &spec(&f.real, vec![replace(rel, "x")]),
                &f.root,
                None,
                &JsonCodec,
                LinkMode::Auto,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("not a path inside"), "{rel:?}: {err}");
        }
        let dup = build_with(
            &spec(&f.real, vec![replace("a", "1"), replace("a", "2")]),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap_err()
        .to_string();
        assert!(dup.contains("twice"), "{dup}");
        let both = build_with(
            &spec(&f.real, vec![replace("a", "1"), replace("a/b", "2")]),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap_err()
        .to_string();
        assert!(both.contains("both as a file and as a directory"), "{both}");
        assert!(!f.root.exists());
    }

    // ---- write-back ----

    /// What an atomic save does: write a temp file, rename it over the link.
    #[cfg(unix)]
    fn atomic_save(shadow_file: &Path, content: &str) {
        let tmp = shadow_file.with_extension("tmp");
        fs::write(&tmp, content).unwrap();
        fs::rename(&tmp, shadow_file).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_replaced_by_a_file_is_copied_back_when_the_real_file_is_unchanged() {
        let f = fixture();
        fs::write(f.real.join("auth.json"), "old").unwrap();
        let shadow = build(&f, vec![]);
        atomic_save(&f.root.join("auth.json"), "refreshed token");
        let outcome = shadow.write_back();
        assert_eq!(
            outcome,
            vec![Writeback::Restored {
                rel: "auth.json".into()
            }]
        );
        assert_eq!(read(&f.real.join("auth.json")), "refreshed token");
        assert!(!f.real.join("auth.json.kenari-conflict").exists());
        // No temp file is left behind in the user's directory.
        let names: Vec<_> = fs::read_dir(&f.real)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from("auth.json")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_real_file_is_kept_and_the_session_version_saved_beside_it() {
        let f = fixture();
        fs::write(f.real.join("auth.json"), "old").unwrap();
        let shadow = build(&f, vec![]);
        atomic_save(&f.root.join("auth.json"), "session");
        fs::write(f.real.join("auth.json"), "edited meanwhile").unwrap();
        let outcome = shadow.write_back();
        assert_eq!(
            outcome,
            vec![Writeback::Conflict {
                rel: "auth.json".into(),
                real: f.real.join("auth.json"),
                saved: f.real.join("auth.json.kenari-conflict"),
            }]
        );
        assert_eq!(read(&f.real.join("auth.json")), "edited meanwhile");
        assert_eq!(read(&f.real.join("auth.json.kenari-conflict")), "session");
        let warning = outcome[0].warning().unwrap();
        assert!(warning.contains("auth.json.kenari-conflict"), "{warning}");
    }

    // The content hash is what catches an edit that keeps the length and lands inside
    // the filesystem's timestamp granularity.
    #[cfg(unix)]
    #[test]
    fn a_same_length_edit_in_the_same_tick_still_counts_as_changed() {
        let f = fixture();
        let real = f.real.join("a.json");
        fs::write(&real, "aaaa").unwrap();
        let shadow = build(&f, vec![]);
        let mtime = fs::metadata(&real).unwrap().modified().unwrap();
        atomic_save(&f.root.join("a.json"), "session");
        fs::write(&real, "bbbb").unwrap();
        fs::File::options()
            .write(true)
            .open(&real)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(matches!(shadow.write_back()[0], Writeback::Conflict { .. }));
        assert_eq!(read(&real), "bbbb");
    }

    #[cfg(unix)]
    #[test]
    fn a_real_file_deleted_during_the_session_is_not_resurrected_over_the_users_choice() {
        let f = fixture();
        fs::write(f.real.join("a.json"), "old").unwrap();
        let shadow = build(&f, vec![]);
        atomic_save(&f.root.join("a.json"), "session");
        fs::remove_file(f.real.join("a.json")).unwrap();
        assert!(matches!(shadow.write_back()[0], Writeback::Conflict { .. }));
        assert!(!f.real.join("a.json").exists());
        assert_eq!(read(&f.real.join("a.json.kenari-conflict")), "session");
    }

    #[cfg(unix)]
    #[test]
    fn writing_through_the_link_needs_no_write_back() {
        let f = fixture();
        fs::write(f.real.join("a.json"), "old").unwrap();
        let shadow = build(&f, vec![]);
        fs::write(f.root.join("a.json"), "in place").unwrap();
        assert!(shadow.write_back().is_empty());
        assert_eq!(read(&f.real.join("a.json")), "in place");
    }

    #[cfg(unix)]
    #[test]
    fn an_unchanged_session_writes_nothing_back() {
        let f = fixture();
        fs::write(f.real.join("a.json"), "old").unwrap();
        fs::create_dir(f.real.join("dir")).unwrap();
        let shadow = build(&f, vec![replace("owned.json", "x")]);
        assert!(shadow.write_back().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn owned_files_are_never_written_back_even_when_the_session_rewrites_them() {
        let f = fixture();
        fs::write(f.real.join("models.json"), "user").unwrap();
        let shadow = build(&f, vec![replace("models.json", "kenari block")]);
        fs::write(f.root.join("models.json"), "session rewrote it").unwrap();
        assert!(shadow.write_back().is_empty());
        assert_eq!(read(&f.real.join("models.json")), "user");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_the_session_creates_is_saved_to_the_real_home() {
        let f = fixture();
        fs::write(f.real.join("x"), "x").unwrap();
        let shadow = build(&f, vec![]);
        fs::write(f.root.join("auth.json"), "first login").unwrap();
        fs::create_dir(f.root.join("sessions")).unwrap();
        fs::write(f.root.join("sessions/s1.jsonl"), "line").unwrap();
        let outcome = shadow.write_back();
        assert_eq!(
            outcome,
            vec![
                Writeback::Created {
                    rel: "auth.json".into()
                },
                Writeback::Created {
                    rel: "sessions".into()
                }
            ]
        );
        assert_eq!(read(&f.real.join("auth.json")), "first login");
        assert_eq!(read(&f.real.join("sessions/s1.jsonl")), "line");
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_is_a_conflict_when_the_real_home_grew_the_same_name_meanwhile() {
        let f = fixture();
        let shadow = build(&f, vec![]);
        fs::write(f.root.join("auth.json"), "session").unwrap();
        fs::write(f.real.join("auth.json"), "other process").unwrap();
        assert!(matches!(shadow.write_back()[0], Writeback::Conflict { .. }));
        assert_eq!(read(&f.real.join("auth.json")), "other process");
        assert_eq!(read(&f.real.join("auth.json.kenari-conflict")), "session");
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_real_home_is_created_when_the_session_made_something_to_keep() {
        let f = fixture();
        let real = f.real.join("later");
        let shadow = build_with(
            &spec(&real, vec![replace("models.json", "k")]),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::Auto,
        )
        .unwrap();
        fs::write(f.root.join("auth.json"), "login").unwrap();
        assert_eq!(
            shadow.write_back(),
            vec![Writeback::Created {
                rel: "auth.json".into()
            }]
        );
        assert_eq!(read(&real.join("auth.json")), "login");
        assert!(
            !real.join("models.json").exists(),
            "owned files stay in the shadow"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_back_reaches_into_directories_made_for_nested_owned_files() {
        let f = fixture();
        fs::create_dir_all(f.real.join("config")).unwrap();
        fs::write(f.real.join("config/settings.toml"), "old").unwrap();
        let shadow = build(&f, vec![replace("config/providers/kenari.json", "k")]);
        atomic_save(&f.root.join("config/settings.toml"), "saved by harness");
        fs::write(f.root.join("config/new.txt"), "n").unwrap();
        let outcome = shadow.write_back();
        assert_eq!(
            outcome,
            vec![
                Writeback::Created {
                    rel: "config/new.txt".into()
                },
                Writeback::Restored {
                    rel: "config/settings.toml".into()
                },
            ]
        );
        assert_eq!(
            read(&f.real.join("config/settings.toml")),
            "saved by harness"
        );
        assert_eq!(read(&f.real.join("config/new.txt")), "n");
        assert!(
            !f.real.join("config/providers").exists(),
            "an empty directory made for an owned file is not saved"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_directory_replaced_by_a_real_one_is_never_merged_silently() {
        let f = fixture();
        fs::create_dir(f.real.join("sessions")).unwrap();
        fs::write(f.real.join("sessions/old"), "old").unwrap();
        let shadow = build(&f, vec![]);
        fs::remove_file(f.root.join("sessions")).unwrap();
        fs::create_dir(f.root.join("sessions")).unwrap();
        fs::write(f.root.join("sessions/new"), "new").unwrap();
        assert!(matches!(shadow.write_back()[0], Writeback::Conflict { .. }));
        assert_eq!(read(&f.real.join("sessions/old")), "old");
        assert!(!f.real.join("sessions/new").exists());
        assert_eq!(read(&f.real.join("sessions.kenari-conflict/new")), "new");
    }

    // A dotfiles setup keeps the real file as a link into a repository. Replacing the
    // link would quietly detach it.
    #[cfg(unix)]
    #[test]
    fn write_back_goes_through_a_symlink_the_user_keeps_in_their_home() {
        let f = fixture();
        let repo = f.real.parent().unwrap().join("dotfiles");
        fs::create_dir(&repo).unwrap();
        fs::write(repo.join("auth.json"), "old").unwrap();
        std::os::unix::fs::symlink(repo.join("auth.json"), f.real.join("auth.json")).unwrap();
        let shadow = build(&f, vec![]);
        atomic_save(&f.root.join("auth.json"), "new");
        assert!(matches!(shadow.write_back()[0], Writeback::Restored { .. }));
        assert!(fs::symlink_metadata(f.real.join("auth.json"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(read(&repo.join("auth.json")), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_back_is_reported_not_swallowed() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        fs::write(f.real.join("a.json"), "old").unwrap();
        let shadow = build(&f, vec![]);
        atomic_save(&f.root.join("a.json"), "session");
        fs::set_permissions(&f.real, fs::Permissions::from_mode(0o500)).unwrap();
        let outcome = shadow.write_back();
        fs::set_permissions(&f.real, fs::Permissions::from_mode(0o700)).unwrap();
        if let Writeback::Failed { .. } = &outcome[0] {
            assert!(outcome[0].warning().unwrap().contains("could not save"));
        } else {
            // Running as root ignores directory permissions.
            assert!(
                matches!(outcome[0], Writeback::Restored { .. }),
                "{outcome:?}"
            );
        }
    }

    // What Windows does when symlinks are refused: files are copies, so "replaced by
    // a file" is not the signal. A copy that differs from what was copied is.
    #[cfg(unix)]
    #[test]
    fn copied_files_are_written_back_only_when_the_session_changed_them() {
        let f = fixture();
        fs::write(f.real.join("same.json"), "same").unwrap();
        fs::write(f.real.join("edited.json"), "old").unwrap();
        fs::write(f.real.join("raced.json"), "old").unwrap();
        fs::create_dir(f.real.join("dir")).unwrap();
        let shadow = build_with(
            &spec(&f.real, vec![]),
            &f.root,
            None,
            &JsonCodec,
            LinkMode::CopyFiles,
        )
        .unwrap();
        assert!(fs::symlink_metadata(f.root.join("same.json"))
            .unwrap()
            .file_type()
            .is_file());
        assert!(
            fs::symlink_metadata(f.root.join("dir"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "directories stay links"
        );
        fs::write(f.root.join("edited.json"), "new").unwrap();
        fs::write(f.root.join("raced.json"), "session").unwrap();
        fs::write(f.real.join("raced.json"), "meanwhile").unwrap();
        let outcome = shadow.write_back();
        assert_eq!(read(&f.real.join("same.json")), "same");
        assert_eq!(read(&f.real.join("edited.json")), "new");
        assert_eq!(read(&f.real.join("raced.json")), "meanwhile");
        assert_eq!(read(&f.real.join("raced.json.kenari-conflict")), "session");
        assert_eq!(outcome.len(), 2, "{outcome:?}");
    }

    #[test]
    fn warnings_exist_only_for_outcomes_that_need_attention() {
        assert_eq!(Writeback::Restored { rel: "a".into() }.warning(), None);
        assert_eq!(Writeback::Created { rel: "a".into() }.warning(), None);
        let failed = Writeback::Failed {
            rel: "a".into(),
            real: "/r/a".into(),
            message: "disk full".into(),
        };
        let text = failed.warning().unwrap();
        assert!(
            text.contains("/r/a") && text.contains("disk full"),
            "{text}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_directory_replaced_by_a_file_is_a_conflict_not_a_failed_rename() {
        let f = fixture();
        fs::create_dir(f.real.join("sessions")).unwrap();
        let shadow = build(&f, vec![]);
        fs::remove_file(f.root.join("sessions")).unwrap();
        fs::write(f.root.join("sessions"), "now a file").unwrap();
        assert!(matches!(shadow.write_back()[0], Writeback::Conflict { .. }));
        assert!(f.real.join("sessions").is_dir());
        assert_eq!(read(&f.real.join("sessions.kenari-conflict")), "now a file");
    }

    // Copying a fifo would block forever, and a socket is not state.
    #[cfg(unix)]
    #[test]
    fn special_files_the_session_creates_are_ignored() {
        let f = fixture();
        let shadow = build(&f, vec![]);
        let made = std::process::Command::new("mkfifo")
            .arg(f.root.join("pipe"))
            .status()
            .unwrap();
        assert!(made.success());
        assert!(shadow.write_back().is_empty());
        assert!(!f.real.join("pipe").exists());
    }

    // A second conflict must replace the first rather than fail on it.
    #[cfg(unix)]
    #[test]
    fn a_stale_conflict_file_is_replaced_by_the_newer_one() {
        let f = fixture();
        fs::write(f.real.join("a"), "old").unwrap();
        fs::write(f.real.join("a.kenari-conflict"), "from an earlier session").unwrap();
        let shadow = build(&f, vec![]);
        atomic_save(&f.root.join("a"), "this session");
        fs::write(f.real.join("a"), "edited").unwrap();
        assert!(matches!(shadow.write_back()[0], Writeback::Conflict { .. }));
        assert_eq!(read(&f.real.join("a.kenari-conflict")), "this session");
    }
}
