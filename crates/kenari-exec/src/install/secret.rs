//! Everything about the key inside plans, records and printed text. Review decisions R1,
//! R2 and R5.
//!
//! - The key reaches only the files a plan declares ([`substitute_edit`], `substitute`).
//! - What is recorded and printed never has it: [`placeholderize`] turns the key back
//!   into [`KEY_PLACEHOLDER`] before an [`Applied`] goes into the manifest, and
//!   [`redact`] hides key-shaped text in anything shown.
//! - A drift that differs from the record only in key-shaped text is a rotated key, not
//!   an edit by the user ([`only_the_key_differs`]).

use kenari_core::redact::{self, REDACTED};
use kenari_edit::{Applied, Change, Drift};
use kenari_plan::{Arg, Edit, Op, KEY_PLACEHOLDER};
use serde_json::Value;

/// What shows in place of the key in every diff, command line and log.
pub const KEY_MASK: &str = REDACTED;

/// A key-shaped string that stands in for [`KEY_PLACEHOLDER`] when two values are
/// compared by shape.
const SHAPE_OF_A_KEY: &str = "kn-00000000";

/// Hide the key, whether or not the caller knows which one it is: the exact `key` first
/// (a test key may not look like a real one), then anything shaped like a Kenari key.
/// Values read back from the manifest or from user files can hold a key from an earlier
/// login.
pub(crate) fn redact(text: &str, key: &str) -> String {
    let text = if key.is_empty() {
        text.to_string()
    } else {
        text.replace(key, KEY_MASK)
    };
    redact::redact(&text)
}

pub(crate) fn substitute(text: &str, key: &str) -> String {
    text.replace(KEY_PLACEHOLDER, key)
}

pub(crate) fn value_has_placeholder(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains(KEY_PLACEHOLDER),
        Value::Array(items) => items.iter().any(value_has_placeholder),
        Value::Object(map) => map.values().any(value_has_placeholder),
        _ => false,
    }
}

/// `value` with every string passed through `f`.
fn map_strings(value: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(s) => Value::String(f(s)),
        Value::Array(items) => Value::Array(items.iter().map(|v| map_strings(v, f)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), map_strings(v, f)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn substitute_value(value: &Value, key: &str) -> Value {
    map_strings(value, &|s| substitute(s, key))
}

fn edit_value(edit: &Edit) -> Option<&Value> {
    match edit {
        Edit::Set { value, .. } | Edit::Merge { value, .. } | Edit::Upsert { value, .. } => {
            Some(value)
        }
        Edit::Remove { .. } => None,
    }
}

pub(crate) fn substitute_edit(edit: &Edit, key: &str) -> Edit {
    match edit {
        Edit::Set { pointer, value } => Edit::Set {
            pointer: pointer.clone(),
            value: substitute_value(value, key),
        },
        Edit::Merge { pointer, value } => Edit::Merge {
            pointer: pointer.clone(),
            value: substitute_value(value, key),
        },
        Edit::Upsert {
            pointer,
            key: field,
            value,
        } => Edit::Upsert {
            pointer: pointer.clone(),
            key: field,
            value: substitute_value(value, key),
        },
        Edit::Remove { pointer } => Edit::Remove {
            pointer: pointer.clone(),
        },
    }
}

/// Whether the key itself would be written by this op, as opposed to a command or link,
/// where it must never go (R1).
pub(crate) fn op_has_placeholder(op: &Op) -> bool {
    match op {
        Op::WriteOwnedFile { contents, .. } => contents.contains(KEY_PLACEHOLDER),
        Op::Patch { edits, .. } => edits
            .iter()
            .filter_map(edit_value)
            .any(value_has_placeholder),
        Op::Run { args, undo, .. } => {
            args.iter()
                .any(|a| matches!(a, Arg::Lit(s) if s.contains(KEY_PLACEHOLDER)))
                || undo.as_deref().is_some_and(op_has_placeholder)
        }
        Op::OpenUrl { url } => url.contains(KEY_PLACEHOLDER),
        Op::Instruct { steps } => steps.iter().any(|s| s.contains(KEY_PLACEHOLDER)),
    }
}

/// `applied` as it goes into the manifest: the values kenari wrote have the key replaced
/// by [`KEY_PLACEHOLDER`]. `previous` and `previous_raw` stay as they were. They are the
/// user's own bytes, and replacing them would make a revert give back something else.
pub(crate) fn placeholderize(applied: &Applied, key: &str) -> Applied {
    if key.is_empty() {
        return applied.clone();
    }
    let hide = |s: &str| s.replace(key, KEY_PLACEHOLDER);
    Applied {
        changes: applied
            .changes
            .iter()
            .map(|c| Change {
                written: map_strings(&c.written, &hide),
                ..c.clone()
            })
            .collect(),
    }
}

/// A value as compared by shape: the placeholder and every key-shaped run both become
/// `kn-****`.
fn shape(value: &Value) -> Value {
    map_strings(value, &|s| {
        redact::redact(&s.replace(KEY_PLACEHOLDER, SHAPE_OF_A_KEY))
    })
}

/// True when the current value differs from what kenari recorded only where a key goes:
/// the key was rotated (or logged out and in again) since. That is not the user's edit
/// and must not block a sync or a remove.
pub(crate) fn only_the_key_differs(drift: &Drift) -> bool {
    match &drift.current {
        Some(current) => shape(&drift.written) == shape(current),
        None => false,
    }
}

/// Whether `bytes` hold key-shaped text.
pub(crate) fn holds_key(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|t| redact::redact(t) != t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "kn-abcdef1234567890abcd";

    #[test]
    fn redact_hides_the_given_key_and_anything_shaped_like_one() {
        assert_eq!(
            redact(&format!("Bearer {KEY} ok"), KEY),
            "Bearer kn-**** ok"
        );
        assert_eq!(redact("kn-short and kn-", ""), "kn-short and kn-");
        assert_eq!(
            redact("{\"k\":\"kn-12345678abc\"}", ""),
            "{\"k\":\"kn-****\"}"
        );
        // A key that does not look like one is still hidden when it is the key.
        assert_eq!(redact("token=abc", "abc"), "token=kn-****");
    }

    #[test]
    fn placeholderize_hides_the_key_in_what_kenari_wrote_and_nowhere_else() {
        let applied = Applied {
            changes: vec![Change {
                pointer: "/p".into(),
                previous: Some(json!({"theirs": KEY})),
                previous_raw: Some(format!("{{\"theirs\": \"{KEY}\"}}")),
                written: json!({"apiKey": KEY, "n": [KEY, 1], "url": "x"}),
                created_parent: false,
                element: None,
                parent_raw: None,
            }],
        };
        let hidden = placeholderize(&applied, KEY);
        let text = serde_json::to_string(&hidden.changes[0].written).unwrap();
        assert!(!text.contains(KEY), "{text}");
        assert!(text.contains(KEY_PLACEHOLDER), "{text}");
        assert_eq!(hidden.changes[0].previous, applied.changes[0].previous);
        assert_eq!(
            hidden.changes[0].previous_raw, applied.changes[0].previous_raw,
            "the user's own text is kept exactly, so a revert restores it"
        );
        assert_eq!(placeholderize(&applied, ""), applied, "no key, no change");
    }

    #[test]
    fn a_rotated_key_is_not_drift_but_an_edit_is() {
        let written = json!({"apiKey": KEY_PLACEHOLDER, "model": "glm"});
        let rotated = json!({"apiKey": "kn-ffffffffffffffffffff", "model": "glm"});
        let drift = |current: Option<Value>| Drift {
            pointer: "/p".into(),
            written: written.clone(),
            current,
        };
        assert!(only_the_key_differs(&drift(Some(rotated))));
        let edited = json!({"apiKey": KEY, "model": "other"});
        assert!(!only_the_key_differs(&drift(Some(edited))));
        assert!(
            !only_the_key_differs(&drift(None)),
            "a deleted key is drift"
        );
        let swapped = json!({"apiKey": "sk-not-a-kenari-key", "model": "glm"});
        assert!(
            !only_the_key_differs(&drift(Some(swapped))),
            "something that is not a key is the user's"
        );
    }

    #[test]
    fn placeholders_are_found_in_every_op_shape() {
        use kenari_plan::Program;
        let lit = |s: &str| Arg::Lit(s.into());
        let run = |args: Vec<Arg>, undo: Option<Op>| Op::Run {
            program: Program::Name("x"),
            args,
            redact: vec![],
            undo: undo.map(Box::new),
        };
        assert!(op_has_placeholder(&run(vec![lit(KEY_PLACEHOLDER)], None)));
        assert!(op_has_placeholder(&run(
            vec![lit("a")],
            Some(run(vec![lit("--key={{kenari:api-key}}")], None))
        )));
        assert!(!op_has_placeholder(&run(vec![lit("a")], None)));
        assert!(op_has_placeholder(&Op::OpenUrl {
            url: format!("ccr://x?k={KEY_PLACEHOLDER}")
        }));
    }

    #[test]
    fn holds_key_sees_key_shaped_text_only() {
        assert!(holds_key(format!("{{\"k\":\"{KEY}\"}}").as_bytes()));
        assert!(!holds_key(b"{\"k\":\"kn-short\"}"));
        assert!(!holds_key(&[0xff, 0xfe]));
    }
}
