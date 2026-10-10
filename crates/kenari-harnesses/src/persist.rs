//! What the persistent-only targets (M4, `docs/m4-platform.md`) share: Zed, Copilot in
//! VS Code, Junie, OpenClaw and Goose's desktop provider. Pure functions over plan data, no
//! I/O, as everywhere in this crate.

use kenari_plan::{
    Notice, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
};

use crate::common::notice;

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

/// Whether `text` is a document kenari's structural editor can change in place: JSON with
/// comments and trailing commas. JSON5 (unquoted keys, single-quoted strings) is not, and
/// an edit that guessed at it could not be undone byte for byte.
pub(crate) fn editable_jsonc(text: &str) -> Result<(), String> {
    kenari_edit::parse(kenari_plan::Format::Jsonc, text)
        .map(|_| ())
        .map_err(|e| e.to_string())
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

    #[test]
    fn json5_is_not_editable_and_jsonc_is() {
        assert!(editable_jsonc("{\n  // c\n  \"a\": 1,\n}\n").is_ok());
        assert!(editable_jsonc("").is_ok());
        assert!(editable_jsonc("{ a: 1 }").is_err());
        assert!(editable_jsonc("{ 'a': 'b' }").is_err());
    }
}
