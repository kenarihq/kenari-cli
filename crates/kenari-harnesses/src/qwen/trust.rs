//! Qwen Code's workspace trust, ported (R77). Qwen 0.25.0 leaves the project's
//! `.qwen/settings.json` out of its settings when the workspace is not trusted
//! (`readSettingsLayers` in the bundled `chunk-WIGD7KNM.js`: `isTrusted` false gives
//! `safeWorkspace = {}`), and the plan copies that file's `modelProviders` into the
//! system layer, which nothing can leave out. So the plan must ask the same question
//! Qwen asks, and copy only on a "trusted".
//!
//! The rules, from `isWorkspaceTrusted` and `trustedFolders` of the same bundle:
//!
//! 1. Folder trust is `security.folderTrust.enabled` of the merge of the system-defaults
//!    file, the user's `settings.json` and the system file (the last one wins; the
//!    workspace file is not part of it), read as a JavaScript truthiness test and
//!    `false` when absent. When it is off, every workspace is trusted.
//! 2. When it is on and an IDE is connected, the IDE decides. kenari cannot see that, so
//!    a session that may be connected to one (its `QWEN_CODE_IDE_*` variables) is
//!    undecidable.
//! 3. Otherwise `trustedFolders.json` (`QWEN_CODE_TRUSTED_FOLDERS_PATH`, else
//!    `<QWEN_HOME or ~/.qwen>/trustedFolders.json`) maps a path to `TRUST_FOLDER`,
//!    `TRUST_PARENT` (trusts the path's parent directory) or `DO_NOT_TRUST`. Each rule
//!    covers its directory and everything under it, by the path as written and by its
//!    real path. The rule whose directory is deepest wins, and at equal depth an
//!    untrusted rule beats a trusted one. No covering rule is "unknown", which Qwen
//!    treats as untrusted.
//!
//! Anything kenari cannot decide (a settings or trust file that exists and cannot be
//! read or parsed, the IDE) is untrusted.

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_plan::Probe;
use serde_json::{json, Value};

use crate::common::{strip_comments, strip_trailing_commas};

/// The variables that mean Qwen Code was started from an IDE companion, whose trust
/// answer replaces the file's (`ideContextStore`).
const IDE_VARS: [&str; 4] = [
    "QWEN_CODE_IDE_SERVER_PORT",
    "QWEN_CODE_IDE_SERVER_STDIO_COMMAND",
    "QWEN_CODE_IDE_SERVER_STDIO_ARGS",
    "QWEN_CODE_IDE_WORKSPACE_PATH",
];

/// What detection found out, as the plan reads it back from `Detection::extra`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decision {
    /// Whether the workspace's own settings apply. False when it cannot be decided.
    pub trusted: bool,
    /// Why, in words for a notice. Names files, never their contents.
    pub why: String,
    /// `security.folderTrust.enabled` as Qwen resolves it without kenari: system
    /// defaults, user, system.
    pub native_enabled: bool,
    /// The same from the user's file alone, which is all that is left of it once kenari's
    /// settings file replaces the system layer (and with it the system defaults, whose
    /// path is next to it).
    pub user_enabled: bool,
}

impl Decision {
    /// Not trusted for a reason that is not a rule, with folder trust taken as unset.
    pub(super) fn untrusted(why: &str) -> Decision {
        undecided(why.to_string(), false, false)
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "trusted": self.trusted,
            "why": self.why,
            "folder_trust": self.native_enabled,
            "user_folder_trust": self.user_enabled,
        })
    }

    /// The decision as detection left it in `extra`. Missing or malformed means nobody
    /// decided, which is untrusted.
    pub(super) fn from_json(extra: &Value) -> Decision {
        let node = extra.get("workspace_trust");
        let flag = |key: &str| {
            node.and_then(|n| n.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        Decision {
            trusted: flag("trusted"),
            why: node
                .and_then(|n| n.get("why"))
                .and_then(Value::as_str)
                .unwrap_or("kenari did not check")
                .to_string(),
            native_enabled: flag("folder_trust"),
            user_enabled: flag("user_folder_trust"),
        }
    }
}

enum Read {
    Absent,
    Unreadable,
    Ok(Value),
}

/// A file as Qwen reads it: a BOM dropped, comments allowed (and, for the trust file,
/// trailing commas), a JSON object at the root. A file that exists and is none of that
/// is unreadable; one that does not exist is absent.
fn read_object(probe: &dyn Probe, path: &Path, trailing_commas: bool) -> Read {
    let Some(text) = probe.read_to_string(path) else {
        return if probe.exists(path) {
            Read::Unreadable
        } else {
            Read::Absent
        };
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut text = strip_comments(text);
    if trailing_commas {
        text = strip_trailing_commas(&text);
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(value) if value.is_object() => Read::Ok(value),
        _ => Read::Unreadable,
    }
}

/// JavaScript truthiness, which is what Qwen's `isFolderTrustEnabled` applies.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `security.folderTrust.enabled` after Qwen's deep merge of `layers` (later wins). A
/// layer that gives `security` or `folderTrust` a value that is not an object replaces
/// what was there, and `enabled` is then unset again. `None` for "not set".
fn merged_enabled(layers: &[&Value]) -> Option<Value> {
    let mut enabled: Option<Value> = None;
    for layer in layers {
        let Some(security) = layer.get("security") else {
            continue;
        };
        let Some(security) = security.as_object() else {
            enabled = None;
            continue;
        };
        let Some(trust) = security.get("folderTrust") else {
            continue;
        };
        let Some(trust) = trust.as_object() else {
            enabled = None;
            continue;
        };
        if let Some(value) = trust.get("enabled") {
            enabled = Some(value.clone());
        }
    }
    enabled
}

/// A path as `path.resolve` leaves it, ready to compare: a root and the directories under
/// it, with `.` and `..` applied. Windows paths are compared without case.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Abs {
    root: String,
    parts: Vec<String>,
}

impl Abs {
    fn within(&self, root: &Abs) -> bool {
        self.root == root.root && self.parts.starts_with(&root.parts)
    }
}

fn is_sep(os: Os, c: char) -> bool {
    c == '/' || (os == Os::Windows && c == '\\')
}

/// The root of `path` and what follows it, `None` for a relative path.
fn split_root(os: Os, path: &str) -> Option<(String, &str)> {
    if os != Os::Windows {
        return path.strip_prefix('/').map(|rest| ("/".to_string(), rest));
    }
    let bytes = path.as_bytes();
    let sep = |i: usize| bytes.get(i).is_some_and(|b| *b == b'/' || *b == b'\\');
    if sep(0) && sep(1) {
        // \\server\share\rest
        let body = &path[2..];
        let mut it = body.splitn(3, ['/', '\\']);
        let server = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        let rest = it.next().unwrap_or("");
        return Some((
            format!("\\\\{}\\{}", server.to_lowercase(), share.to_lowercase()),
            rest,
        ));
    }
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || sep(2))
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = path.get(3..).unwrap_or("");
        return Some((format!("{drive}:\\"), rest));
    }
    if sep(0) {
        // Rooted on the current drive; the caller's cwd supplies it.
        return Some((String::new(), &path[1..]));
    }
    None
}

fn is_absolute(os: Os, path: &str) -> bool {
    matches!(split_root(os, path), Some((root, _)) if !root.is_empty())
}

/// Apply `rest` (separator-delimited, `.` and `..` allowed) to `parts`.
fn push_parts(os: Os, parts: &mut Vec<String>, rest: &str) {
    for part in rest.split(|c| is_sep(os, c)) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(if os == Os::Windows {
                other.to_lowercase()
            } else {
                other.to_string()
            }),
        }
    }
}

/// The launch directory as a base for relative paths. A launch directory that is not
/// absolute cannot happen; it is read from the filesystem root rather than looped on.
fn base(os: Os, cwd: &str) -> Abs {
    match split_root(os, cwd) {
        Some((root, rest)) if !root.is_empty() => {
            let mut parts = Vec::new();
            push_parts(os, &mut parts, rest);
            Abs { root, parts }
        }
        _ => {
            let mut parts = Vec::new();
            push_parts(os, &mut parts, cwd);
            let root = if os == Os::Windows { "c:\\" } else { "/" };
            Abs {
                root: root.to_string(),
                parts,
            }
        }
    }
}

/// `path.resolve(cwd, raw)`.
fn absolute(os: Os, raw: &str, cwd: &str) -> Abs {
    match split_root(os, raw) {
        Some((root, rest)) if !root.is_empty() => {
            let mut parts = Vec::new();
            push_parts(os, &mut parts, rest);
            Abs { root, parts }
        }
        // Rooted on the current drive.
        Some((_, rest)) => {
            let mut parts = Vec::new();
            push_parts(os, &mut parts, rest);
            Abs {
                root: base(os, cwd).root,
                parts,
            }
        }
        None => {
            let mut abs = base(os, cwd);
            push_parts(os, &mut abs.parts, raw);
            abs
        }
    }
}

/// `path.dirname(raw)` of Node, which works on the text as written.
fn dirname(os: Os, raw: &str) -> String {
    let root_len = split_root(os, raw).map_or(0, |(_, rest)| raw.len() - rest.len());
    let body = &raw[root_len..];
    let trimmed = body.trim_end_matches(|c| is_sep(os, c));
    match trimmed.rfind(|c| is_sep(os, c)) {
        Some(i) => format!("{}{}", &raw[..root_len], &trimmed[..i]),
        None if root_len > 0 => raw[..root_len].to_string(),
        None => ".".to_string(),
    }
}

/// The text of `path` a `realpath` call can be given: absolute, in the host's own spelling.
fn for_fs(os: Os, raw: &str, cwd: &str) -> PathBuf {
    if is_absolute(os, raw) {
        PathBuf::from(raw)
    } else {
        Path::new(cwd).join(raw)
    }
}

/// `getPathComparisonVariants`: the path resolved against `cwd`, and its real path.
fn variants(probe: &dyn Probe, os: Os, raw: &str, cwd: &str) -> Vec<Abs> {
    let mut out = vec![absolute(os, raw, cwd)];
    if let Some(real) = probe.canonicalize(&for_fs(os, raw, cwd)) {
        let real = absolute(os, &real.to_string_lossy(), cwd);
        if !out.contains(&real) {
            out.push(real);
        }
    }
    out
}

struct Rule {
    trusted: bool,
    variants: Vec<Abs>,
}

/// `isPathTrusted` over the rules of a trust file: `Some(true)`, `Some(false)`, or `None`
/// when no rule covers the folder.
fn evaluate(
    probe: &dyn Probe,
    os: Os,
    rules: &serde_json::Map<String, Value>,
    cwd: &str,
) -> Option<bool> {
    let location = variants(probe, os, cwd, cwd);
    let mut parsed = Vec::new();
    for (path, level) in rules {
        let (trusted, raw) = match level.as_str() {
            Some("TRUST_FOLDER") => (true, path.clone()),
            Some("TRUST_PARENT") => (true, dirname(os, path)),
            Some("DO_NOT_TRUST") => (false, path.clone()),
            // Qwen skips a level it does not know.
            _ => continue,
        };
        parsed.push(Rule {
            trusted,
            variants: variants(probe, os, &raw, cwd),
        });
    }
    let mut winner: Option<(usize, bool)> = None;
    for rule in &parsed {
        let depth = location
            .iter()
            .flat_map(|l| rule.variants.iter().filter(move |r| l.within(r)))
            .map(|r| r.parts.len())
            .max();
        let Some(depth) = depth else { continue };
        winner = match winner {
            None => Some((depth, rule.trusted)),
            Some((best, _)) if depth > best => Some((depth, rule.trusted)),
            Some((best, trusted)) if depth == best && !rule.trusted && trusted => {
                Some((depth, false))
            }
            keep => keep,
        };
    }
    winner.map(|(_, trusted)| trusted)
}

fn join_path(os: Os, dir: &str, name: &str) -> String {
    let sep = if os == Os::Windows { '\\' } else { '/' };
    format!("{}{sep}{name}", dir.trim_end_matches(|c| is_sep(os, c)))
}

/// Qwen's system settings path as the person's environment gives it (kenari replaces it
/// for the session, so this is what Qwen would have read without kenari).
fn system_settings_path(probe: &dyn Probe) -> String {
    if let Some(path) = probe.env("QWEN_CODE_SYSTEM_SETTINGS_PATH") {
        return path;
    }
    match probe.os() {
        Os::MacOs => "/Library/Application Support/QwenCode/settings.json".to_string(),
        Os::Windows => "C:\\ProgramData\\qwen-code\\settings.json".to_string(),
        Os::Linux => "/etc/qwen-code/settings.json".to_string(),
    }
}

fn system_defaults_path(probe: &dyn Probe, system: &str) -> String {
    if let Some(path) = probe.env("QWEN_CODE_SYSTEM_DEFAULTS_PATH") {
        return path;
    }
    join_path(
        probe.os(),
        &dirname(probe.os(), system),
        "system-defaults.json",
    )
}

fn undecided(why: String, native_enabled: bool, user_enabled: bool) -> Decision {
    Decision {
        trusted: false,
        why,
        native_enabled,
        user_enabled,
    }
}

/// Whether Qwen Code trusts the workspace `cwd`. `qwen_home` is the directory holding
/// the user's `settings.json` and `trustedFolders.json`.
pub(super) fn decide(probe: &dyn Probe, qwen_home: &Path, cwd: &Path) -> Decision {
    let os = probe.os();
    let cwd_text = cwd.to_string_lossy().into_owned();

    // 1. Is folder trust on?
    let system = system_settings_path(probe);
    let defaults = system_defaults_path(probe, &system);
    let user = qwen_home.join("settings.json");
    let mut layers: Vec<Value> = Vec::new();
    let mut user_layer = Value::Object(Default::default());
    for (path, is_user) in [
        (PathBuf::from(&defaults), false),
        (user.clone(), true),
        (PathBuf::from(&system), false),
    ] {
        match read_object(probe, &path, false) {
            Read::Absent => layers.push(Value::Object(Default::default())),
            Read::Unreadable => {
                return undecided(
                    format!(
                        "{} could not be read, so kenari cannot tell whether Qwen Code's folder trust is on",
                        path.display()
                    ),
                    true,
                    true,
                )
            }
            Read::Ok(value) => {
                // The old flat settings format keeps this switch under another name,
                // which Qwen migrates and kenari does not follow.
                if value.get("folderTrust").is_some() {
                    return undecided(
                        format!(
                            "{} uses the old flat settings format, whose folder trust switch kenari does not read",
                            path.display()
                        ),
                        true,
                        true,
                    );
                }
                if is_user {
                    user_layer = value.clone();
                }
                layers.push(value);
            }
        }
    }
    let on = |value: Option<Value>| value.as_ref().is_some_and(truthy);
    let refs: Vec<&Value> = layers.iter().collect();
    let native_enabled = on(merged_enabled(&refs));
    let user_enabled = on(merged_enabled(&[&user_layer]));
    if !native_enabled {
        return Decision {
            trusted: true,
            why: "Qwen Code's folder trust is off".to_string(),
            native_enabled,
            user_enabled,
        };
    }

    // 2. An IDE answers instead of the file.
    if IDE_VARS.iter().any(|name| probe.env(name).is_some()) {
        return undecided(
            "folder trust is on and this session looks connected to an IDE, whose answer replaces trustedFolders.json and which kenari cannot see".to_string(),
            native_enabled,
            user_enabled,
        );
    }

    // 3. The trust file.
    let file = probe
        .env("QWEN_CODE_TRUSTED_FOLDERS_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| qwen_home.join("trustedFolders.json"));
    let rules = match read_object(probe, &file, true) {
        Read::Absent => serde_json::Map::new(),
        Read::Unreadable => {
            return undecided(
                format!(
                    "{} could not be read, so kenari cannot tell which folders Qwen Code trusts",
                    file.display()
                ),
                native_enabled,
                user_enabled,
            )
        }
        Read::Ok(Value::Object(rules)) => rules,
        Read::Ok(_) => unreachable!("read_object only returns objects"),
    };
    let (trusted, why) = match evaluate(probe, os, &rules, &cwd_text) {
        Some(true) => (true, format!("{} trusts this folder", file.display())),
        Some(false) => (
            false,
            format!("{} marks this folder as not trusted", file.display()),
        ),
        None => (
            false,
            format!(
                "folder trust is on and {} has no rule for this folder",
                file.display()
            ),
        ),
    };
    Decision {
        trusted,
        why,
        native_enabled,
        user_enabled,
    }
}

#[cfg(test)]
mod tests;
