//! What the persistent-only targets (M4, `docs/m4-platform.md`) share: Zed, Copilot in
//! VS Code, Junie, OpenClaw and Goose's desktop provider. Pure functions over plan data, no
//! I/O, as everywhere in this crate.

use std::path::PathBuf;

use kenari_core::paths::Os;
use kenari_plan::{
    Detection, Notice, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
};
use serde_json::{json, Value};

use crate::common::notice;

/// Whether `path` is absolute for a program running on `os`. Decided by the text and the OS the
/// plan is for, not by the host that builds it (`Path::is_absolute` follows the host): on Windows
/// a drive letter with a separator or a UNC path, elsewhere a leading slash.
pub(crate) fn is_absolute_for(os: Os, path: &str) -> bool {
    match os {
        Os::Windows => {
            let b = path.as_bytes();
            let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':';
            (drive && matches!(b[2], b'\\' | b'/'))
                || path.starts_with("\\\\")
                || path.starts_with("//")
        }
        Os::Linux | Os::MacOs => path.starts_with('/'),
    }
}

/// What a person's environment says about a directory an app may be moved to (M4-22).
pub(crate) enum DirVar {
    Unset,
    /// Set to an absolute path.
    Absolute(PathBuf),
    /// Set to a relative path: the XDG spec says to ignore it, and an app that does read it
    /// resolves it against a working directory kenari does not know (the editor's).
    Relative(String),
}

/// `name` from `get`, trimmed, as a directory variable.
pub(crate) fn dir_var(os: Os, get: &dyn Fn(&str) -> Option<String>, name: &str) -> DirVar {
    match get(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        None => DirVar::Unset,
        Some(v) if is_absolute_for(os, &v) => DirVar::Absolute(PathBuf::from(v)),
        Some(v) => DirVar::Relative(v),
    }
}

/// The warning for a relative directory variable that was left out.
pub(crate) fn relative_dir_note(name: &str, value: &str, default: &str) -> (NoticeLevel, String) {
    (
        NoticeLevel::Warning,
        format!(
            "{name} is {value:?}, a relative path, which kenari ignores: the app would resolve it against the working directory it was started from, which kenari cannot know. The default location, {default}, is used"
        ),
    )
}

/// Remember notes about where a file was found, in `Detection::extra`, for the install plan.
pub(crate) fn record_path_notes(detection: &mut Detection, notes: &[(NoticeLevel, String)]) {
    if notes.is_empty() {
        return;
    }
    if !detection.extra.is_object() {
        detection.extra = json!({});
    }
    detection.extra["path_notes"] = Value::Array(
        notes
            .iter()
            .map(|(level, text)| {
                json!({
                    "level": if *level == NoticeLevel::Warning { "warning" } else { "info" },
                    "text": text,
                })
            })
            .collect(),
    );
}

/// The notes [`record_path_notes`] left, as notices.
pub(crate) fn path_notices(detection: &Detection) -> Vec<Notice> {
    detection.extra["path_notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|note| {
            let level = if note["level"] == "warning" {
                NoticeLevel::Warning
            } else {
                NoticeLevel::Info
            };
            Some(notice(level, note["text"].as_str()?.to_string()))
        })
        .collect()
}

/// The only choice a persistent target takes from `[harness.<id>]`: which Kenari models its
/// static list holds. There is no "default model" to set (a person picks one inside the
/// app), no small model and no effort pin, so those keys are not accepted.
pub(crate) fn preset_options() -> OptionSchema {
    OptionSchema {
        specs: vec![OptionSpec {
            key: "preset",
            kind: OptionValueKind::Preset,
            help: "which Kenari models the app lists: agentic, all, free, or a list",
        }],
    }
}

/// The warning every persistent plan carries when the catalog gives the app nothing: the
/// install still happens (an empty list is a valid state, and `sync` fills it once the
/// catalog has models), and the person is told why the app shows none.
pub(crate) fn empty_list_notice(app: &str) -> Notice {
    notice(
        NoticeLevel::Warning,
        format!(
            "the Kenari catalog has no model {app} can use, so its Kenari model list is empty. Run `kenari sync` once the catalog has models"
        ),
    )
}

/// A file name for a catalog model id: the id with every character that is not
/// `[A-Za-z0-9._-]` replaced by `-` (a colon is not allowed in a Windows file name), and no
/// trailing dot or dash (Windows drops a trailing dot, which would name another file).
/// Never empty. Two ids that read the same are told apart by [`unique_slugs`].
pub(crate) fn slug(id: &str) -> String {
    let mapped: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_end_matches(['.', '-']);
    if trimmed.is_empty() {
        "model".to_string()
    } else {
        trimmed.to_string()
    }
}

/// One slug per id, in order, none repeated: a second `a-b` becomes `a-b-2`, a third
/// `a-b-3`. The first to claim a slug keeps it, so a catalog that gains a model does not
/// rename the files of the ones before it.
pub(crate) fn unique_slugs<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut taken: Vec<String> = Vec::new();
    for id in ids {
        let base = slug(id);
        let mut candidate = base.clone();
        let mut n = 2;
        while taken.iter().any(|t| t.eq_ignore_ascii_case(&candidate)) {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        taken.push(candidate);
    }
    taken
}

/// `probe.env(name)` as a trimmed non-empty string.
pub(crate) fn env(probe: &dyn Probe, name: &str) -> Option<String> {
    probe
        .env(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The error for a placement the target does not offer.
pub(crate) fn refuse_placement(app: &str) -> PlanError {
    PlanError::Invalid(format!("{app} cannot hold the key that way"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_keeps_what_every_file_system_takes_and_never_ends_in_a_dot() {
        assert_eq!(slug("glm-5-2"), "glm-5-2");
        assert_eq!(slug("agnes-2-0-flash:free"), "agnes-2-0-flash-free");
        assert_eq!(slug("a+b"), "a-b");
        assert_eq!(slug("gpt-4."), "gpt-4");
        assert_eq!(slug("..."), "model");
        assert_eq!(slug(""), "model");
    }

    #[test]
    fn colliding_slugs_are_told_apart_and_the_first_keeps_its_name() {
        assert_eq!(
            unique_slugs(["a:b", "a-b", "a+b", "A-B"]),
            vec!["a-b", "a-b-2", "a-b-3", "A-B-4"]
        );
        // The same prefix of ids gives the same names when the list grows.
        let short = unique_slugs(["x", "y"]);
        let long = unique_slugs(["x", "y", "x:"]);
        assert_eq!(short, long[..2]);
    }
}
