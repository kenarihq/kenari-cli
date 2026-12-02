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
//! `<name>.kenari-conflict-<utc time>` (a number is added when that name is taken, so a
//! second conflict never replaces the first; the name is reserved by an exclusive
//! create, so two sessions ending together cannot pick the same one, R25). Files the
//! harness created fresh (a first login, a new session log) follow the same rule against
//! a missing real file. Owned
//! files are never written back as they are: they hold the Kenari block, which must not
//! leak into the user's own config. The exception is a file whose session changes are kept
//! ([`ShadowContent::MergeBack`], and a non-YAML `Merge` whose edits only remove values,
//! which is the same thing): the harness's own state with something hidden for the session
//! (Crush's data file, Pi's `auth.json`, the `.env` of Vibe, Hermes and oh-my-pi). YAML has
//! no format-preserving writer, so a plain `Merge` on YAML never writes back. What the
//! session changed in it,
//! relative to the text kenari wrote, is applied to the real file under the same rules (unchanged
//! since launch, else a conflict copy, never a loss, R10), and what kenari removed and the
//! session left alone stays in the real file.
//!
//! Write-back follows a destination symlink, deliberately (R19, DESIGN.md §5.4). A real
//! file that is a symlink (dotfile managers keep `auth.json` that way) is written through,
//! to what it points at, and stays a symlink: that is what the harness would have done
//! saving natively. Conflict copies are different: they are new files kenari makes, and
//! are never written through a link.
//!
//! Write-back never costs the user data (R10). A file that could not be written back is
//! copied to a private recovery directory under kenari's state, and the warning says
//! where; only when even that fails does the launch keep the temporary home itself.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use kenari_core::credentials::ApiKey;
use kenari_core::fsx::{self, Mode};
use kenari_core::{Error, Result};
use kenari_plan::{Edit, Format, ShadowContent, ShadowSpec};
use serde_json::{Map, Value};

use crate::launch::{check_slots, substitute_key};
use crate::lock::{Held, Locks};
use crate::protect::{Protected, Reach};
use crate::store::{file_err, io_err};

/// Files up to this size are compared by content as well as size and mtime, so an
/// edit that keeps the length inside one clock tick is still seen. Larger files (a
/// session database) are not worth reading at every launch.
const HASH_LIMIT: u64 = 1024 * 1024;

pub(crate) const CONFLICT_SUFFIX: &str = ".kenari-conflict";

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
    /// The session's version could not be put in the real home.
    Failed {
        rel: PathBuf,
        real: PathBuf,
        /// Where the session's version still is: in the shadow home.
        shadow: PathBuf,
        message: String,
        recovery: Recovery,
    },
}

/// What became of the session's version of a file that could not be written back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// A copy is at this path, in kenari's private recovery directory.
    Copied(PathBuf),
    /// Not even that worked. The temporary home must be kept, or the session's version
    /// is lost.
    NotCopied { why: String },
}

impl Writeback {
    /// Whether the temporary home has to outlive the launch.
    pub fn needs_the_home_kept(&self) -> bool {
        matches!(
            self,
            Writeback::Failed {
                recovery: Recovery::NotCopied { .. },
                ..
            }
        )
    }

    /// The line to show the user, for outcomes that need attention.
    pub fn warning(&self) -> Option<String> {
        match self {
            Writeback::Restored { .. } | Writeback::Created { .. } => None,
            Writeback::Conflict { real, saved, .. } => Some(format!(
                "{} changed while the session was running, so it was left as it is. The session's version is saved as {}. Compare the two and keep the one you want.",
                real.display(),
                saved.display()
            )),
            Writeback::Failed {
                real,
                shadow,
                message,
                recovery: Recovery::Copied(copy),
                ..
            } => Some(format!(
                "could not save the session's changes to {} back ({message}). The session's version is kept at {}. Fix the problem, then copy it over {} (shadow home: {}).",
                real.display(),
                copy.display(),
                real.display(),
                shadow.display()
            )),
            Writeback::Failed {
                real,
                shadow,
                message,
                recovery: Recovery::NotCopied { why },
                ..
            } => Some(format!(
                "could not save the session's changes to {} back ({message}), and could not copy them elsewhere either ({why}). The session's temporary home is kept, and the version is {}. Copy it over {} yourself.",
                real.display(),
                shadow.display(),
                real.display()
            )),
        }
    }
}

/// An owned file whose session changes are kept ([`ShadowContent::MergeBack`]).
#[derive(Debug)]
struct MergeBack {
    format: Format,
    /// The document kenari wrote: what the session's version is compared with.
    base: Value,
    /// The statements of the document kenari wrote that its format's reader cannot read
    /// (a dotenv file only), as the bytes they span: a malformed statement the session
    /// leaves exactly as it was is not the session's doing (R83).
    base_unparsed: Vec<String>,
    /// The file in the shadow as kenari wrote it, to tell "not touched" without parsing.
    built: Stamp,
    /// The user's real file at launch.
    launch: Stamp,
}

#[derive(Debug)]
pub struct Shadow {
    root: PathBuf,
    real: PathBuf,
    owned: BTreeSet<PathBuf>,
    /// The owned files the session may change for good, by path in the home.
    merged: BTreeMap<PathBuf, MergeBack>,
    /// Directories that are real directories in the shadow (relative to it, the root
    /// excluded), because an owned file lives below them.
    real_dirs: BTreeSet<PathBuf>,
    links: BTreeMap<PathBuf, LinkRecord>,
    /// Entries of the home that are kenari's own directories (R91): left out of the mirror
    /// and never written back, whatever the session puts there.
    excluded: BTreeSet<PathBuf>,
}

impl Shadow {
    /// Build the shadow at `root` (which must not exist yet). `key` fills
    /// [`kenari_plan::KEY_PLACEHOLDER`] in files the plan owns whole
    /// ([`ShadowContent::Replace`]) and nowhere else (R72).
    pub fn build(spec: &ShadowSpec, root: &Path, key: Option<&ApiKey>) -> Result<Shadow> {
        Shadow::build_with_key(spec, root, key.map(ApiKey::expose), &Protected::none())
    }

    /// [`Shadow::build`] that never links, owns or mirrors a path of `protected` (R91):
    /// kenari's own config, state, cache and credential directories. A mirror of a
    /// directory that holds one leaves it out, and the harness's session never writes into
    /// it either.
    pub fn build_protected(
        spec: &ShadowSpec,
        root: &Path,
        key: Option<&ApiKey>,
        protected: &Protected,
    ) -> Result<Shadow> {
        Shadow::build_with_key(spec, root, key.map(ApiKey::expose), protected)
    }

    pub(crate) fn build_with_key(
        spec: &ShadowSpec,
        root: &Path,
        key: Option<&str>,
        protected: &Protected,
    ) -> Result<Shadow> {
        build_protected(spec, root, key, LinkMode::Auto, protected)
    }

    /// The directory to hand to the harness (`EnvValue::ShadowPath`).
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Apply the write-back rule. Never fails as a whole: each outcome says what
    /// happened to one entry. Call it after the harness has exited. What cannot be
    /// written back is copied under `recovery` (created when needed, private).
    ///
    /// A file the session's changes are merged into is written under `locks` (R75): the
    /// check that the real file is as it was at launch, the read, the merge and the
    /// rename are one transaction, so another kenari's write-back, or the harness's own
    /// writer where the plan declares its lock, cannot slip in between.
    pub fn write_back(&self, recovery: &Path, locks: &Locks) -> Vec<Writeback> {
        let mut out = Vec::new();
        self.write_back_dir(&self.root, Path::new(""), recovery, locks, &mut out);
        out
    }

    fn write_back_dir(
        &self,
        shadow_dir: &Path,
        rel_dir: &Path,
        recovery: &Path,
        locks: &Locks,
        out: &mut Vec<Writeback>,
    ) {
        // Anything but "the directory is gone" may hide the session's only copy of
        // something, so a listing that fails, in part or whole, is a failure the launch
        // must keep the home for (R24), not "nothing to do".
        let fail = |e: io::Error, out: &mut Vec<Writeback>| {
            out.push(Writeback::Failed {
                recovery: recover(shadow_dir, rel_dir, recovery),
                rel: rel_dir.to_path_buf(),
                real: self.real.join(rel_dir),
                shadow: shadow_dir.to_path_buf(),
                message: io_err(shadow_dir, "list it", &e).to_string(),
            });
        };
        let read = match fs::read_dir(shadow_dir) {
            Ok(read) => read,
            // The session removed the whole directory: nothing is left to save.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => return fail(e, out),
        };
        let mut names: Vec<OsString> = Vec::new();
        for entry in read {
            match entry {
                Ok(entry) => names.push(entry.file_name()),
                Err(e) => return fail(e, out),
            }
        }
        names.sort();
        for name in names {
            let rel = rel_dir.join(&name);
            // R91: nothing the session makes where kenari's own directory is goes there.
            if self.excluded.contains(&rel) {
                continue;
            }
            if self.owned.contains(&rel) {
                // An owned file holds kenari's edits, so it is never copied back as it
                // is. Only a `MergeBack` file has what the session changed applied.
                if let Some(merge) = self.merged.get(&rel) {
                    let path = shadow_dir.join(&name);
                    let real = self.real.join(&rel);
                    match self.merge_back(merge, &path, &real, &rel, locks) {
                        None => {}
                        Some(Outcome::Done(done)) => out.push(done),
                        Some(Outcome::Failed(message)) => out.push(Writeback::Failed {
                            recovery: recover(&path, &rel, recovery),
                            rel,
                            real,
                            shadow: path,
                            message,
                        }),
                    }
                }
                continue;
            }
            let path = shadow_dir.join(&name);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    out.push(Writeback::Failed {
                        recovery: recover(&path, &rel, recovery),
                        real: self.real.join(&rel),
                        message: io_err(&path, "inspect it", &e).to_string(),
                        shadow: path,
                        rel,
                    });
                    continue;
                }
            };
            if is_link(&path, &meta) {
                continue;
            }
            if meta.is_dir() && self.real_dirs.contains(&rel) {
                self.write_back_dir(&path, &rel, recovery, locks, out);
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
                    // The check and the write are one transaction (R75).
                    match locks.hold(&real, &rel) {
                        Ok(held) if stamp(&real) == rec.stamp => restore(&path, &real, &rel, &held),
                        Ok(_held) => conflict(&path, &real, &rel),
                        Err(message) => Outcome::Failed(message),
                    }
                }
                // A linked directory replaced by a real one cannot be compared
                // cheaply, and merging two trees silently is worse than keeping both.
                Some(_) => conflict(&path, &real, &rel),
                None => match locks.hold(&real, &rel) {
                    Ok(held) if fs::symlink_metadata(&real).is_err() => {
                        create(&path, &real, &rel, &held)
                    }
                    Ok(_held) => conflict(&path, &real, &rel),
                    Err(message) => Outcome::Failed(message),
                },
            };
            out.push(match outcome {
                Outcome::Done(done) => done,
                Outcome::Failed(message) => Writeback::Failed {
                    recovery: recover(&path, &rel, recovery),
                    rel,
                    real,
                    shadow: path,
                    message,
                },
            });
        }
    }
}

impl Shadow {
    /// Apply what the session changed in a [`ShadowContent::MergeBack`] file to the real
    /// one: every key the session added, changed or removed, relative to the document
    /// kenari wrote. What kenari removed from the copy and the session left alone stays in
    /// the real file. `None` when there is nothing to save.
    fn merge_back(
        &self,
        merge: &MergeBack,
        path: &Path,
        real: &Path,
        rel: &Path,
        locks: &Locks,
    ) -> Option<Outcome> {
        // Removed, or replaced by something that is not a file: nothing to save.
        if !fs::symlink_metadata(path).ok()?.is_file() || stamp(path) == merge.built {
            return None;
        }
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => return Some(Outcome::Failed(io_err(path, "read it", &e).to_string())),
        };
        let session = match read_doc(merge.format, &text) {
            Ok(value) => value,
            Err(e) => {
                return Some(Outcome::Failed(format!(
                    "the session's version no longer parses as {:?} ({})",
                    merge.format,
                    kenari_core::redact::redact(&e.to_string())
                )))
            }
        };
        if session == merge.base {
            return None;
        }
        if let Some(message) = broken_by_the_session(merge, &text) {
            return Some(Outcome::Failed(message));
        }
        // From here to the rename nobody else may change the file (R75). The stamp is
        // looked at again under the lock: it can have changed while this waited.
        let held = match locks.hold(real, rel) {
            Ok(held) => held,
            Err(message) => return Some(Outcome::Failed(message)),
        };
        if stamp(real) != merge.launch {
            return Some(conflict(path, real, rel));
        }
        #[cfg(test)]
        hooks::reached(hooks::Point::AfterStampCheck, real);
        // A file the harness made where there was none is its own, as it wrote it.
        if merge.launch == Stamp::Missing {
            return Some(create(path, real, rel, &held));
        }
        // Through a link, as a native save would (R19).
        let dest = dunce::canonicalize(real).unwrap_or_else(|_| real.to_path_buf());
        let result = (|| -> Result<bool> {
            let current_text = match fs::read_to_string(&dest) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(io_err(&dest, "read it", &e)),
            };
            let current = read_doc(merge.format, &current_text)
                .map_err(|e| file_err(&dest, e.to_string()))?;
            let mut merged = current.clone();
            apply_changes(&merge.base, &session, &mut merged);
            if merged == current {
                return Ok(false);
            }
            #[cfg(test)]
            hooks::reached(hooks::Point::BeforeCommit, real);
            let text = if merge.format == Format::DotEnv {
                // Line by line (R78): the real file's other lines stay as they are, and a
                // name the session changed is written as the session wrote it.
                kenari_edit::dotenv::merge_session(&current_text, &merge.base, &text)
                    .map_err(|e| file_err(&dest, e.to_string()))?
            } else {
                kenari_edit::render(merge.format, &merged)
                    .map_err(|e| file_err(&dest, e.to_string()))?
            };
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| io_err(parent, "create the directory", &e))?;
            }
            // The lock is looked at once more as the rename is about to happen (R84).
            fsx::write_atomic_checked(
                &dest,
                text.as_bytes(),
                Mode::Keep { new: 0o600 },
                &lock_guard(&held, real),
            )?;
            Ok(true)
        })();
        match result {
            Ok(false) => None,
            Ok(true) => Some(Outcome::Done(Writeback::Restored {
                rel: rel.to_path_buf(),
            })),
            Err(e) => Some(Outcome::Failed(e.to_string())),
        }
    }
}

/// The statements of `text` the format's reader skips, as bytes. Only a dotenv file has
/// such statements; every other format fails to parse as a whole instead.
fn unparsed_statements(format: Format, text: &str) -> Vec<String> {
    if format == Format::DotEnv {
        kenari_edit::dotenv::unparsed(text)
    } else {
        Vec::new()
    }
}

/// R83 and R87: the session's dotenv version has a statement python-dotenv cannot read that
/// the document kenari wrote did not have byte for byte. Which variables still parse does
/// not matter: a statement that stopped parsing (`WORK_KEY="open`) can make its variable
/// look deleted, or expose an older binding of a duplicate (`WORK_KEY=older` then
/// `WORK_KEY="open` reads as `older`), and a write-back that took either for the session's
/// intent would damage a saved credential in the real file because of a typo. Nothing is
/// written; the message counts statements, never names a value, and the caller keeps the
/// session's file.
fn broken_by_the_session(merge: &MergeBack, session_text: &str) -> Option<String> {
    if merge.format != Format::DotEnv {
        return None;
    }
    let mut known = merge.base_unparsed.clone();
    let new_unreadable = kenari_edit::dotenv::unparsed(session_text)
        .into_iter()
        .filter(
            |statement| match known.iter().position(|k| k == statement) {
                Some(at) => {
                    known.swap_remove(at);
                    false
                }
                None => true,
            },
        )
        .count();
    if new_unreadable == 0 {
        return None;
    }
    Some(format!(
        "the session's version has {new_unreadable} statement(s) that cannot be read as KEY=value that the file did not have before. kenari does not save a file it cannot read whole, so the real file is untouched; the session's version is kept, fix it there"
    ))
}

/// The document a shadow file is compared as: an empty file is an empty object, and a
/// dotenv file is read the way python-dotenv reads it, skipping what it cannot read (R78).
fn read_doc(format: Format, text: &str) -> std::result::Result<Value, kenari_edit::EditError> {
    if format == Format::DotEnv {
        return Ok(kenari_edit::dotenv::values(text));
    }
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    kenari_edit::parse(format, text)
}

/// Apply to `real` what separates `session` from `base`: keys the session added or changed
/// are set, keys it removed are removed, objects are followed key by key, and anything
/// else (a list, a value) is taken whole. Keys the session did not change are not touched,
/// which is how what kenari removed from the copy survives in the real file.
fn apply_changes(base: &Value, session: &Value, real: &mut Value) {
    if base == session {
        return;
    }
    let (Value::Object(base), Value::Object(session), Value::Object(real_map)) =
        (base, session, &mut *real)
    else {
        *real = session.clone();
        return;
    };
    let keys: BTreeSet<&String> = base.keys().chain(session.keys()).collect();
    for key in keys {
        match (base.get(key), session.get(key)) {
            (before, after) if before == after => {}
            (_, None) => {
                real_map.remove(key);
            }
            (Some(before), Some(after)) => match real_map.get_mut(key) {
                Some(slot) if before.is_object() && after.is_object() && slot.is_object() => {
                    apply_changes(before, after, slot)
                }
                _ => {
                    real_map.insert(key.clone(), after.clone());
                }
            },
            (None, Some(after)) => {
                real_map.insert(key.clone(), after.clone());
            }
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

/// How one entry's write-back went, before a failure is given its recovery copy.
enum Outcome {
    Done(Writeback),
    Failed(String),
}

/// Asked just before a file of the real home is replaced: still true when the locks the
/// transaction took are still its own (R84). In tests it first reaches the
/// [`hooks::Point::BeforeRename`] hook, so a takeover can be staged at that very moment.
type Guard<'a> = &'a dyn Fn() -> Result<()>;

/// For a copy that holds no lock of anyone's: kenari's own files and the recovery directory.
fn unguarded() -> Result<()> {
    Ok(())
}

fn lock_guard<'a>(held: &'a Held, real: &'a Path) -> impl Fn() -> Result<()> + 'a {
    move || {
        #[cfg(test)]
        hooks::reached(hooks::Point::BeforeRename, real);
        let _ = real;
        held.check_owned().map_err(Error::msg)
    }
}

fn restore(shadow: &Path, real: &Path, rel: &Path, held: &Held) -> Outcome {
    // Intended (R19, DESIGN.md §5.4): the user may keep their config as a symlink into a
    // dotfiles repo, and a native save by the harness would go through it. Replacing the
    // link would sever it, so the write goes to what it points at. This is not an
    // oversight of the symlink refusal that `fsx::write_atomic` makes: the destination is
    // resolved here on purpose, and only here.
    let dest = dunce::canonicalize(real).unwrap_or_else(|_| real.to_path_buf());
    match put_file(shadow, &dest, CopyAs::Keep, &lock_guard(held, real)) {
        Ok(()) => Outcome::Done(Writeback::Restored {
            rel: rel.to_path_buf(),
        }),
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

fn create(shadow: &Path, real: &Path, rel: &Path, held: &Held) -> Outcome {
    let guard = lock_guard(held, real);
    let result = (|| {
        if let Some(parent) = real.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err(parent, "create the directory", &e))?;
        }
        let is_dir = fs::symlink_metadata(shadow)
            .map_err(|e| io_err(shadow, "inspect it", &e))?
            .is_dir();
        if is_dir {
            copy_tree(shadow, real, CopyAs::Keep, &guard)
        } else {
            put_file(shadow, real, CopyAs::Keep, &guard)
        }
    })();
    match result {
        Ok(()) => Outcome::Done(Writeback::Created {
            rel: rel.to_path_buf(),
        }),
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

fn conflict(shadow: &Path, real: &Path, rel: &Path) -> Outcome {
    let result = (|| {
        if let Some(parent) = real.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err(parent, "create the directory", &e))?;
        }
        let is_dir = fs::symlink_metadata(shadow)
            .map_err(|e| io_err(shadow, "inspect it", &e))?
            .is_dir();
        if is_dir {
            let saved = reserve_conflict_dir(real)?;
            copy_tree(shadow, &saved, CopyAs::Keep, &unguarded)?;
            Ok::<PathBuf, Error>(saved)
        } else {
            save_conflict_file(shadow, real)
        }
    })();
    match result {
        Ok(saved) => Outcome::Done(Writeback::Conflict {
            rel: rel.to_path_buf(),
            real: real.to_path_buf(),
            saved,
        }),
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// The names `<name>.kenari-conflict-<utc time>`, then the same with `-1`, `-2` and so
/// on. Only candidates: whether one is free is decided by creating it (R25), never by
/// looking first.
fn conflict_candidates(real: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let stamp = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year][month][day]T[hour][minute][second]Z"
        ))
        .unwrap_or_else(|_| "unknown-time".to_string());
    let name = real.file_name().map(OsString::from).unwrap_or_default();
    (0u32..).map(move |n| {
        let mut name = name.clone();
        name.push(format!("{CONFLICT_SUFFIX}-{stamp}"));
        if n > 0 {
            name.push(format!("-{n}"));
        }
        real.with_file_name(name)
    })
}

/// Reserve a directory for a conflict copy of a directory. `create_dir` is exclusive: a
/// name that is already there (somebody's unresolved work, an earlier session, or another
/// session that chose it a moment ago) answers `AlreadyExists` and the next suffix is
/// tried, so two writers can never merge into one directory (R10, R25).
fn reserve_conflict_dir(real: &Path) -> Result<PathBuf> {
    for candidate in conflict_candidates(real) {
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(&candidate, "create the directory", &e)),
        }
    }
    unreachable!("an unbounded range has an unused name")
}

/// Save the session's file as a conflict copy of `real`. The name is reserved with
/// `create_new` (an exclusive create, which also refuses a link left at the name) and the
/// content is written into the file that was reserved, never renamed over a path that
/// might have been taken since (R25).
fn save_conflict_file(shadow: &Path, real: &Path) -> Result<PathBuf> {
    use std::io::Write as _;
    let bytes = fs::read(shadow).map_err(|e| io_err(shadow, "read it", &e))?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    // The mode of the session's version, whatever the umask says.
    #[cfg(unix)]
    let mode = crate::store::existing_mode(shadow).map_or(0o644, |m| m & 0o777);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    for candidate in conflict_candidates(real) {
        let mut file = match options.open(&candidate) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(&candidate, "create it", &e)),
        };
        // It is ours alone: a failed write must not leave a truncated copy that looks
        // like the session's version.
        #[cfg(unix)]
        let exact = {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))
        };
        #[cfg(not(unix))]
        let exact = Ok(());
        if let Err(e) = exact
            .and_then(|()| file.write_all(&bytes))
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&candidate);
            return Err(io_err(&candidate, "write it", &e));
        }
        return Ok(candidate);
    }
    unreachable!("an unbounded range has an unused name")
}

/// Who may read what [`copy_tree`] and [`put_file`] write.
#[derive(Clone, Copy)]
enum CopyAs {
    /// A copy of the user's file: an existing file keeps its mode, a new one gets the
    /// mode the session's version has.
    Keep,
    /// Recovered data: only the owner (it may hold a login).
    Private,
}

/// Put `from`'s bytes at `to` atomically, through `fsx`.
fn put_file(from: &Path, to: &Path, how: CopyAs, guard: Guard<'_>) -> Result<()> {
    let bytes = fs::read(from).map_err(|e| io_err(from, "read it", &e))?;
    let mode = match how {
        CopyAs::Private => Mode::Private,
        CopyAs::Keep => Mode::Keep {
            new: crate::store::existing_mode(from).map_or(0o644, |m| m & 0o777),
        },
    };
    fsx::write_atomic_checked(to, &bytes, mode, guard)
}

fn copy_tree(from: &Path, to: &Path, how: CopyAs, guard: Guard<'_>) -> Result<()> {
    fs::create_dir_all(to).map_err(|e| io_err(to, "create the directory", &e))?;
    for entry in fs::read_dir(from).map_err(|e| io_err(from, "list it", &e))? {
        let entry = entry.map_err(|e| io_err(from, "list it", &e))?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|e| io_err(&src, "inspect it", &e))?;
        if kind.is_dir() {
            copy_tree(&src, &dst, how, guard)?;
        } else if kind.is_file() {
            put_file(&src, &dst, how, guard)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            {
                let target = fs::read_link(&src).map_err(|e| io_err(&src, "read the link", &e))?;
                std::os::unix::fs::symlink(target, &dst)
                    .map_err(|e| io_err(&dst, "create the link", &e))?;
            }
        }
    }
    Ok(())
}

/// Copy the session's version of `rel` to the recovery directory, so it outlives the
/// temporary home.
fn recover(shadow: &Path, rel: &Path, recovery: &Path) -> Recovery {
    let result = (|| {
        fsx::ensure_private_dir(recovery)?;
        let dest = recovery.join(rel);
        let is_dir = fs::symlink_metadata(shadow)
            .map_err(|e| io_err(shadow, "inspect it", &e))?
            .is_dir();
        if is_dir {
            copy_tree(shadow, &dest, CopyAs::Private, &unguarded)?;
        } else {
            put_file(shadow, &dest, CopyAs::Private, &unguarded)?;
        }
        Ok::<PathBuf, Error>(dest)
    })();
    match result {
        Ok(dest) => Recovery::Copied(dest),
        Err(e) => Recovery::NotCopied { why: e.to_string() },
    }
}

#[cfg(test)]
pub(crate) fn build_with(
    spec: &ShadowSpec,
    root: &Path,
    key: Option<&str>,
    mode: LinkMode,
) -> Result<Shadow> {
    build_protected(spec, root, key, mode, &Protected::none())
}

pub(crate) fn build_protected(
    spec: &ShadowSpec,
    root: &Path,
    key: Option<&str>,
    mode: LinkMode,
    protected: &Protected,
) -> Result<Shadow> {
    let real = std::path::absolute(&spec.real)
        .map_err(|e| io_err(&spec.real, "resolve the harness's home", &e))?;
    // R91. The home is a mirror of `real`, so it is refused when `real` is kenari's own
    // directory or inside it, and the entries of `real` that are (or lead to) one are left
    // out. Before anything is created.
    let bug = |what: String| {
        Error::msg(format!(
            "kenari will not build the session's home: {what}. This is a bug in kenari, not in your setup: a tool's session never gets kenari's own configuration, state, cache or credentials (R91). Nothing was written or started. Please report it"
        ))
    };
    if protected.is_or_inside(&real) {
        return Err(bug(format!(
            "the plan mirrors {}, which is kenari's own directory",
            real.display()
        )));
    }
    let holes = protected.below(&real);
    let mut owned: BTreeSet<PathBuf> = BTreeSet::new();
    for file in &spec.files {
        let rel = validate_rel(&file.rel)?;
        if holes.iter().any(|hole| rel.starts_with(hole)) {
            return Err(bug(format!(
                "the plan owns {}, inside kenari's own directory",
                real.join(&rel).display()
            )));
        }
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

    fsx::ensure_private_dir(root)?;
    let mut shadow = Shadow {
        root: root.to_path_buf(),
        real: real.clone(),
        owned,
        merged: BTreeMap::new(),
        real_dirs: BTreeSet::new(),
        links: BTreeMap::new(),
        excluded: holes.iter().cloned().collect(),
    };
    let mut expanding = vec![fs::canonicalize(&real).unwrap_or_else(|_| real.clone())];
    mirror(
        &mut shadow,
        &real,
        root,
        Path::new(""),
        &owned_list,
        &holes,
        mode,
        protected,
        &mut expanding,
    )?;

    for file in &spec.files {
        let rel = validate_rel(&file.rel)?;
        let dest = root.join(&rel);
        let mut ancestor = rel.parent();
        while let Some(dir) = ancestor.filter(|d| !d.as_os_str().is_empty()) {
            shadow.real_dirs.insert(dir.to_path_buf());
            ancestor = dir.parent();
        }
        let user_file = real.join(&rel);
        // R72: the key placeholder is filled in only in a file kenari owns whole. The
        // text of a merge or an append contains the user's own file (or the path of
        // it), and a `{{kenari:api-key}}` that is already there is theirs to keep
        // literal, not something to turn into their key.
        let text = match &file.content {
            ShadowContent::Replace {
                contents,
                key_slots,
            } => {
                check_slots(&rel.display().to_string(), contents, *key_slots)?;
                substitute_key(contents, key)?
            }
            ShadowContent::Merge { format, edits } | ShadowContent::MergeBack { format, edits } => {
                merged_text(*format, &user_file, edits)?
            }
            ShadowContent::ShellAppend { append } => shell_append(&user_file, append),
        };
        // Private, and the directories on the way too: they are kenari's, inside the
        // private run directory.
        let launch = stamp(&user_file);
        fsx::write_atomic(&dest, text.as_bytes(), Mode::Private)?;
        // A `MergeBack`, or a non-YAML merge that only removes values, is the harness's own state
        // with something hidden: what the session saves in it is kept. YAML has no
        // format-preserving writer, so a plain `Merge` on YAML never triggers lossy whole-file
        // write-back.
        let keeps = match &file.content {
            ShadowContent::MergeBack { .. } => true,
            ShadowContent::Merge { format, edits } => {
                *format != Format::Yaml && removes_only(edits)
            }
            _ => false,
        };
        if let (
            true,
            ShadowContent::Merge { format, .. } | ShadowContent::MergeBack { format, .. },
        ) = (keeps, &file.content)
        {
            let base = read_doc(*format, &text)
                .map_err(|e| file_err(&dest, format!("cannot read what was just written ({e})")))?;
            shadow.merged.insert(
                rel,
                MergeBack {
                    format: *format,
                    base,
                    base_unparsed: unparsed_statements(*format, &text),
                    built: stamp(&dest),
                    launch,
                },
            );
        }
    }
    Ok(shadow)
}

/// How deep a mirror follows links to directories that hold one of kenari's own (R101).
const MAX_ALIAS_DEPTH: usize = 16;

#[allow(clippy::too_many_arguments)]
fn mirror(
    shadow: &mut Shadow,
    real_dir: &Path,
    shadow_dir: &Path,
    rel_dir: &Path,
    owned: &[PathBuf],
    holes: &[PathBuf],
    mode: LinkMode,
    protected: &Protected,
    expanding: &mut Vec<PathBuf>,
) -> Result<()> {
    let Ok(read) = fs::read_dir(real_dir) else {
        return Ok(());
    };
    let mut names: Vec<OsString> = read.filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    names.sort();
    let under = |paths: &[PathBuf], name: &OsString| -> Vec<PathBuf> {
        paths
            .iter()
            .filter(|p| p.components().next().is_some_and(|c| c.as_os_str() == name))
            .map(|p| p.components().skip(1).collect::<PathBuf>())
            .collect()
    };
    for name in names {
        let below = under(owned, &name);
        let mut below_holes = under(holes, &name);
        let real_entry = real_dir.join(&name);
        let shadow_entry = shadow_dir.join(&name);
        let rel = rel_dir.join(&name);
        if below.iter().any(|p| p.as_os_str().is_empty()) {
            continue; // owned itself
        }
        if below_holes.iter().any(|p| p.as_os_str().is_empty()) {
            continue; // one of kenari's own directories (R91): not in the mirror
        }
        // R101. An entry is linked only for what it leads to. A link (or a chain of them,
        // relative or not) into a protected directory is left out like the directory is; one
        // to a directory that holds a protected one becomes a real directory down to the
        // hole, as a named parent does. A link back into a directory being mirrored right
        // now, or one nested too deep, is left out: following it would never end.
        let mut through_alias = false;
        if below_holes.is_empty() && !protected.is_empty() {
            match protected.reach(&real_entry) {
                Reach::Clear => {}
                Reach::Inside => {
                    shadow.excluded.insert(rel);
                    continue;
                }
                Reach::Contains => {
                    let resolved = fs::canonicalize(&real_entry).ok().filter(|r| r.is_dir());
                    let usable = resolved.as_ref().is_some_and(|r| !expanding.contains(r))
                        && expanding.len() < MAX_ALIAS_DEPTH;
                    if !usable {
                        shadow.excluded.insert(rel);
                        continue;
                    }
                    below_holes = protected.below(&real_entry);
                    for hole in &below_holes {
                        shadow.excluded.insert(rel.join(hole));
                    }
                    through_alias = true;
                }
            }
        }
        if !below.is_empty() || !below_holes.is_empty() || through_alias {
            if real_entry.is_dir() {
                fsx::ensure_private_dir(&shadow_entry)?;
                shadow.real_dirs.insert(rel.clone());
                let resolved = fs::canonicalize(&real_entry).unwrap_or_else(|_| real_entry.clone());
                expanding.push(resolved);
                let done = mirror(
                    shadow,
                    &real_entry,
                    &shadow_entry,
                    &rel,
                    &below,
                    &below_holes,
                    mode,
                    protected,
                    expanding,
                );
                expanding.pop();
                done?;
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
        // Into the private session home, so only the owner can read the copy.
        put_file(real, shadow, CopyAs::Private, &unguarded)?;
        Ok(Some(stamp(shadow)))
    };
    if !is_dir && matches!(real_stamp, Stamp::File { .. }) && mode == LinkMode::CopyFiles {
        return copy_file();
    }
    match make_link(real, shadow, is_dir) {
        Ok(()) => Ok(None),
        Err(_) if cfg!(windows) && matches!(real_stamp, Stamp::File { .. }) => copy_file(),
        Err(e) => Err(io_err(
            shadow,
            "link the harness's file into the session",
            &e,
        )),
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

/// Whether a merge only removes values: it holds no Kenari block, it is the harness's own state
/// with something hidden, so what the session saves in it is kept.
fn removes_only(edits: &[Edit]) -> bool {
    !edits.is_empty() && edits.iter().all(|e| matches!(e, Edit::Remove { .. }))
}

/// The user's file with `edits` applied.
fn merged_text(format: Format, user_file: &Path, edits: &[Edit]) -> Result<String> {
    let from_edit = |what: &str, e: kenari_edit::EditError| {
        file_err(
            user_file,
            format!(
                "cannot {what} ({}). Fix or move that file, then run the command again. kenari does not modify it",
                kenari_core::redact::redact(&e.to_string())
            ),
        )
    };
    let current = match fs::read_to_string(user_file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(io_err(user_file, "read it", &e)),
    };
    if format == Format::DotEnv {
        // Line by line (R78): every line the edits do not name is kept byte for byte,
        // whatever the parser makes of it.
        return kenari_edit::dotenv::apply_edits(&current, edits)
            .map_err(|e| from_edit("apply the Kenari settings to it", e));
    }
    let mut doc = if current.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        kenari_edit::parse(format, &current).map_err(|e| from_edit("read it", e))?
    };
    kenari_edit::apply_value(&mut doc, edits)
        .map_err(|e| from_edit("apply the Kenari settings to it", e))?;
    let text = kenari_edit::render(format, &doc).map_err(|e| from_edit("write it", e))?;
    Ok(text)
}

/// Test seams: callbacks that run inside a write-back transaction for the real file they
/// are registered for, at a point where an unlocked transaction can be overtaken.
#[cfg(test)]
pub(crate) mod hooks {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    type Hook = Arc<dyn Fn() + Send + Sync>;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Point {
        /// The stamp has been checked and nothing has been read yet.
        AfterStampCheck,
        /// The real file has been read and the merge is ready to be written.
        BeforeCommit,
        /// The new bytes are on disk beside the real file and the rename is next: the last
        /// moment anything can happen before the real file changes.
        BeforeRename,
    }

    static HOOKS: Mutex<Vec<(Point, PathBuf, Hook)>> = Mutex::new(Vec::new());

    pub(crate) fn on(point: Point, real: &Path, hook: impl Fn() + Send + Sync + 'static) {
        HOOKS.lock().unwrap_or_else(|e| e.into_inner()).push((
            point,
            real.to_path_buf(),
            Arc::new(hook),
        ));
    }

    pub(super) fn reached(point: Point, real: &Path) {
        let hooks: Vec<Hook> = HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(pt, p, _)| *pt == point && p == real)
            .map(|(_, _, h)| h.clone())
            .collect();
        for hook in hooks {
            hook();
        }
    }
}

#[cfg(test)]
mod tests;
