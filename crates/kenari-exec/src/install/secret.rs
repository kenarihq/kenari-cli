//! Everything about the key inside plans, records and printed text. Review decisions R1,
//! R2 and R5.
//!
//! - The key reaches only the files a plan declares ([`substitute_edit`], `substitute`).
//! - What is recorded and printed never has it: [`placeholderize`] turns the key back
//!   into [`KEY_PLACEHOLDER`] everywhere in an [`Applied`] before it goes into the
//!   manifest (what kenari wrote, what the user had before, and element ids, R20), and
//!   [`redact`] hides key-shaped text in anything shown. [`restorable`] puts a key back
//!   in the user's own values when a revert needs them.
//! - A drift that differs from the record only where the record has [`KEY_PLACEHOLDER`]
//!   is a rotated key, not an edit by the user ([`rotation`], R21). A
//!   key-shaped value anywhere else is ordinary data and is compared as such.

use kenari_core::redact::{self, REDACTED};
use kenari_edit::{Applied, Change, Drift, Element};
use kenari_plan::{Arg, Edit, Op, KEY_PLACEHOLDER};
use serde_json::Value;

/// What shows in place of the key in every diff, command line and log.
pub const KEY_MASK: &str = REDACTED;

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

/// Whether a string, or an object's member name, in `value` holds the placeholder.
pub(crate) fn value_has_placeholder(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains(KEY_PLACEHOLDER),
        Value::Array(items) => items.iter().any(value_has_placeholder),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains(KEY_PLACEHOLDER) || value_has_placeholder(v)),
        _ => false,
    }
}

/// `value` with every string, and every object's member name, passed through `f`: a
/// key can be spelled as either (A12).
pub(super) fn map_strings(value: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(s) => Value::String(f(s)),
        Value::Array(items) => Value::Array(items.iter().map(|v| map_strings(v, f)).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (f(k), map_strings(v, f))).collect())
        }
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

/// `applied` as it goes into the manifest (R2, R20): the current key is replaced by
/// [`KEY_PLACEHOLDER`] everywhere, in what kenari wrote, in the user's own previous
/// values (`previous`, `previous_raw`) and in element identities. Any other text of the
/// user's stays as it was: that is what makes a revert exact, and the manifest is a
/// private file. [`restorable`] is the way back.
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
                // R48: a key that is a member name is part of the pointer of what the
                // editor changed, and the pointer is recorded like the names in `written`.
                pointer: hide(&c.pointer),
                previous: c.previous.as_ref().map(|v| map_strings(v, &hide)),
                previous_raw: c.previous_raw.as_deref().map(hide),
                written: map_strings(&c.written, &hide),
                element: c.element.as_ref().map(|e| Element {
                    key: e.key.clone(),
                    id: map_strings(&e.id, &hide),
                }),
                ..c.clone()
            })
            .collect(),
    }
}

/// Whether what a revert writes back, or finds an element by, holds the placeholder.
fn restore_data_has_placeholder(applied: &Applied) -> bool {
    applied.changes.iter().any(|c| {
        c.pointer.contains(KEY_PLACEHOLDER)
            || c.previous.as_ref().is_some_and(value_has_placeholder)
            || c.previous_raw
                .as_deref()
                .is_some_and(|r| r.contains(KEY_PLACEHOLDER))
            || c.element
                .as_ref()
                .is_some_and(|e| value_has_placeholder(&e.id))
    })
}

/// `applied` as a revert needs it: the placeholder in the user's own values (what comes
/// back, and the identity of an element) is the key again. `None` when there is such a
/// placeholder and no key to put back: kenari must not write the placeholder into the
/// user's file.
pub(crate) fn restorable(applied: &Applied, key: Option<&str>) -> Option<Applied> {
    if !restore_data_has_placeholder(applied) {
        return Some(applied.clone());
    }
    let key = key.filter(|k| !k.is_empty())?;
    let put = |s: &str| s.replace(KEY_PLACEHOLDER, key);
    Some(Applied {
        changes: applied
            .changes
            .iter()
            .map(|c| Change {
                pointer: put(&c.pointer),
                previous: c.previous.as_ref().map(|v| map_strings(v, &put)),
                previous_raw: c.previous_raw.as_deref().map(put),
                element: c.element.as_ref().map(|e| Element {
                    key: e.key.clone(),
                    id: map_strings(&e.id, &put),
                }),
                ..c.clone()
            })
            .collect(),
    })
}

/// A Kenari key starts like this, and has at least [`MIN_KEY_BODY`] more characters of
/// [`is_key_byte`] (the shape `kenari_core::redact` hides).
const KEY_PREFIX: &str = "kn-";
const MIN_KEY_BODY: usize = 8;

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Whether `current` is `written` with a key-shaped string wherever `written` has
/// [`KEY_PLACEHOLDER`], and equal everywhere else. The keys found are pushed to
/// `captured`.
fn matches_rotated(written: &Value, current: &Value, captured: &mut Vec<String>) -> bool {
    match (written, current) {
        (Value::String(w), Value::String(c)) => text_matches_rotated(w, c, captured),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| matches_rotated(x, y, captured))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && members_match_rotated(a, b, captured)
        }
        (w, c) => w == c,
    }
}

/// The members of `written` against those of `current`: a name without the placeholder
/// must be there as it is, one with it (the key as a member name) is matched against the
/// names left over.
fn members_match_rotated(
    written: &serde_json::Map<String, Value>,
    current: &serde_json::Map<String, Value>,
    captured: &mut Vec<String>,
) -> bool {
    let plain = |k: &String| !k.contains(KEY_PLACEHOLDER);
    let mut claimed: Vec<&String> = Vec::new();
    for (name, value) in written.iter().filter(|(k, _)| plain(k)) {
        let Some((found, theirs)) = current.get_key_value(name) else {
            return false;
        };
        if !matches_rotated(value, theirs, captured) {
            return false;
        }
        claimed.push(found);
    }
    for (name, value) in written.iter().filter(|(k, _)| !plain(k)) {
        let hit = current.iter().find_map(|(candidate, theirs)| {
            if claimed.contains(&candidate) {
                return None;
            }
            let mut found = Vec::new();
            (text_matches_rotated(name, candidate, &mut found)
                && matches_rotated(value, theirs, &mut found))
            .then_some((candidate, found))
        });
        let Some((candidate, found)) = hit else {
            return false;
        };
        claimed.push(candidate);
        captured.extend(found);
    }
    true
}

fn text_matches_rotated(written: &str, current: &str, captured: &mut Vec<String>) -> bool {
    if !written.contains(KEY_PLACEHOLDER) {
        return written == current;
    }
    let segments: Vec<&str> = written.split(KEY_PLACEHOLDER).collect();
    segments_match(&segments, current, captured)
}

/// `segments` are the literal pieces of the written text around each placeholder. A key
/// can run into the literal text after it, so every length is tried.
fn segments_match(segments: &[&str], text: &str, captured: &mut Vec<String>) -> bool {
    let Some(rest) = text.strip_prefix(segments[0]) else {
        return false;
    };
    if segments.len() == 1 {
        return rest.is_empty();
    }
    let Some(body) = rest.strip_prefix(KEY_PREFIX) else {
        return false;
    };
    let run = body.bytes().take_while(|b| is_key_byte(*b)).count();
    for len in (MIN_KEY_BODY..=run).rev() {
        if segments_match(&segments[1..], &body[len..], captured) {
            captured.push(format!("{KEY_PREFIX}{}", &body[..len]));
            return true;
        }
    }
    false
}

/// `Some(key found)` when the current value differs from what kenari recorded only
/// where the record has [`KEY_PLACEHOLDER`]: the key was rotated (or logged out and in
/// again) since. That is not the user's edit and must not block a sync or a remove.
/// `None` when it is a real difference, a deleted value included.
pub(crate) fn rotation(drift: &Drift) -> Option<Option<String>> {
    let current = drift.current.as_ref()?;
    let mut captured = Vec::new();
    matches_rotated(&drift.written, current, &mut captured).then(|| captured.into_iter().next())
}

/// Whether `recorded` (a value from the manifest, which may hold the placeholder) is what
/// `current` holds, a rotated key in the placeholder's place included.
pub(crate) fn same_up_to_key(recorded: &Value, current: &Value) -> bool {
    matches_rotated(recorded, current, &mut Vec::new())
}

/// The key a file holds where an upserted element's identity is the placeholder (G3).
/// Such an element cannot be looked up by the record's identity, and there may be no
/// other place that shows the key. The element is the one whose identity looks like the
/// recorded one, and among several, the one that also looks like what kenari wrote.
pub(crate) fn key_from_identity(applied: &Applied, doc: &Value) -> Option<String> {
    for change in &applied.changes {
        let Some(element) = change
            .element
            .as_ref()
            .filter(|e| value_has_placeholder(&e.id))
        else {
            continue;
        };
        let Some(Value::Array(items)) = doc.pointer(&change.pointer) else {
            continue;
        };
        let by_identity: Vec<(bool, Vec<String>)> = items
            .iter()
            .filter_map(|item| {
                let mut found = Vec::new();
                matches_rotated(&element.id, item.get(&element.key)?, &mut found).then(|| {
                    let whole = matches_rotated(&change.written, item, &mut Vec::new());
                    (whole, found)
                })
            })
            .collect();
        let pick = by_identity
            .iter()
            .find(|(whole, _)| *whole)
            .or_else(|| (by_identity.len() == 1).then(|| &by_identity[0]));
        if let Some(key) = pick.and_then(|(_, found)| found.first()) {
            return Some(key.clone());
        }
    }
    None
}

/// The key a file holds where a recorded pointer has the placeholder (R48): a member
/// named by the key is looked up by the names the container has now, so a pointer
/// recorded under one key still finds its member under the next.
///
/// R51: the member must prove it is kenari's. Its name has to fit the recorded one and
/// the value at the end of the pointer has to be what kenari wrote there (the key
/// itself aside). A key-shaped member of the user's that merely sits in the same place is
/// not taken, and when more than one member proves it, nothing is picked.
pub(crate) fn key_from_pointers(applied: &Applied, doc: &Value) -> Option<String> {
    for change in applied
        .changes
        .iter()
        .filter(|c| c.pointer.contains(KEY_PLACEHOLDER))
    {
        let segments: Vec<String> = change
            .pointer
            .split('/')
            .skip(1)
            .map(|raw| raw.replace("~1", "/").replace("~0", "~"))
            .collect();
        let mut proven: Vec<Vec<String>> = Vec::new();
        walk_pointer(
            doc,
            &segments,
            &change.written,
            &mut Vec::new(),
            &mut proven,
        );
        let mut keys: Vec<String> = proven
            .into_iter()
            .filter_map(|k| k.into_iter().next())
            .collect();
        keys.sort();
        keys.dedup();
        if let [key] = keys.as_slice() {
            return Some(key.clone());
        }
    }
    None
}

/// Every way `segments` leads from `at` to a value that is what kenari `written`; the
/// keys each way found are pushed to `proven`.
fn walk_pointer(
    at: &Value,
    segments: &[String],
    written: &Value,
    found: &mut Vec<String>,
    proven: &mut Vec<Vec<String>>,
) {
    let Some((segment, rest)) = segments.split_first() else {
        let mut captured = found.clone();
        if matches_rotated(written, at, &mut captured) {
            proven.push(captured);
        }
        return;
    };
    match at {
        Value::Object(map) if segment.contains(KEY_PLACEHOLDER) => {
            for (name, value) in map {
                let mut captured = Vec::new();
                if text_matches_rotated(segment, name, &mut captured) {
                    let mark = found.len();
                    found.extend(captured);
                    walk_pointer(value, rest, written, found, proven);
                    found.truncate(mark);
                }
            }
        }
        Value::Object(map) => {
            if let Some(value) = map.get(segment) {
                walk_pointer(value, rest, written, found, proven);
            }
        }
        Value::Array(items) => {
            if let Some(value) = segment.parse::<usize>().ok().and_then(|i| items.get(i)) {
                walk_pointer(value, rest, written, found, proven);
            }
        }
        _ => {}
    }
}

/// The fingerprint a record keeps of the key it wrote: the first 12 hex characters of its
/// SHA-256, the same as `kenari_core::childkeys::fingerprint`.
pub(crate) fn key_fingerprint(key: &str) -> String {
    crate::store::hash_bytes(key.as_bytes())[..12].to_string()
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

    fn only_the_key_differs(drift: &Drift) -> bool {
        rotation(drift).is_some()
    }

    // R48: the pointer of a change made inside a member named by the key.
    #[test]
    fn a_pointer_through_a_member_named_by_the_key_is_recorded_and_restored_as_a_placeholder() {
        let applied = Applied {
            changes: vec![Change {
                pointer: format!("/providers/{KEY}/enabled"),
                previous: None,
                previous_raw: None,
                written: json!(true),
                created_parent: false,
                element: None,
                parent_raw: None,
            }],
        };
        let recorded = placeholderize(&applied, KEY);
        assert_eq!(
            recorded.changes[0].pointer,
            format!("/providers/{KEY_PLACEHOLDER}/enabled")
        );
        assert!(!format!("{recorded:?}").contains(KEY));
        assert_eq!(restorable(&recorded, Some(KEY)), Some(applied.clone()));
        assert_eq!(restorable(&recorded, None), None, "no key, no real pointer");
        let doc = json!({"providers": {KEY: {"enabled": true}}});
        assert_eq!(key_from_pointers(&recorded, &doc).as_deref(), Some(KEY));
        assert_eq!(
            key_from_pointers(&recorded, &json!({"providers": {}})),
            None
        );
    }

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
    fn placeholderize_hides_the_key_everywhere_in_the_record_and_restorable_puts_it_back() {
        let applied = Applied {
            changes: vec![
                Change {
                    pointer: "/p".into(),
                    previous: Some(json!({"theirs": KEY, "other": "kn-ffffffffffffffff"})),
                    previous_raw: Some(format!("{{\"theirs\": \"{KEY}\"}}")),
                    written: json!({"apiKey": KEY, "n": [KEY, 1], "url": "x"}),
                    created_parent: false,
                    element: None,
                    parent_raw: None,
                },
                Change {
                    pointer: "/keys".into(),
                    previous: Some(json!({"id": KEY})),
                    previous_raw: None,
                    written: json!({"id": KEY, "note": "kenari"}),
                    created_parent: false,
                    element: Some(Element {
                        key: "id".into(),
                        id: json!(KEY),
                    }),
                    parent_raw: None,
                },
            ],
        };
        let hidden = placeholderize(&applied, KEY);
        let text = serde_json::to_string(&hidden).unwrap();
        assert!(!text.contains(KEY), "{text}");
        assert!(text.contains(KEY_PLACEHOLDER), "{text}");
        assert_eq!(
            hidden.changes[0].previous.as_ref().unwrap()["other"],
            "kn-ffffffffffffffff",
            "the user's other text is theirs and stays as it was"
        );
        assert_eq!(
            hidden.changes[1].element.as_ref().unwrap().id,
            json!(KEY_PLACEHOLDER)
        );
        assert_eq!(placeholderize(&applied, ""), applied, "no key, no change");

        // The way back: the user's own values, byte for byte, once there is a key.
        let back = restorable(&hidden, Some(KEY)).unwrap();
        assert_eq!(back.changes[0].previous, applied.changes[0].previous);
        assert_eq!(
            back.changes[0].previous_raw,
            applied.changes[0].previous_raw
        );
        assert_eq!(back.changes[1].element, applied.changes[1].element);
        assert_eq!(
            back.changes[0].written, hidden.changes[0].written,
            "what kenari wrote is not needed by a revert and stays a record"
        );
        assert!(restorable(&hidden, None).is_none(), "no key, no guess");
        assert!(restorable(&hidden, Some("")).is_none());
        let plain = Applied {
            changes: vec![hidden.changes[0].clone()],
        };
        let mut no_placeholder = plain.clone();
        no_placeholder.changes[0].previous = Some(json!("x"));
        no_placeholder.changes[0].previous_raw = None;
        assert_eq!(restorable(&no_placeholder, None), Some(no_placeholder));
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
        assert_eq!(
            rotation(&drift(Some(rotated))),
            Some(Some("kn-ffffffffffffffffffff".to_string())),
            "and the key that is there is found"
        );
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

    // R21 (N3): tolerance is for the placeholder's own positions.
    #[test]
    fn key_shaped_text_elsewhere_in_a_value_is_compared_as_it_is() {
        let drift = |written: Value, current: Value| Drift {
            pointer: "/p".into(),
            written,
            current: Some(current),
        };
        // A model id that happens to look like a key.
        assert!(!only_the_key_differs(&drift(
            json!("kn-original123"),
            json!("kn-modified456")
        )));
        assert!(only_the_key_differs(&drift(
            json!("kn-original123"),
            json!("kn-original123")
        )));
        // The placeholder's place is rotated; the neighbour is edited.
        assert!(!only_the_key_differs(&drift(
            json!({"apiKey": KEY_PLACEHOLDER, "model": "kn-original123"}),
            json!({"apiKey": "kn-ffffffffffffffff", "model": "kn-modified456"}),
        )));
        assert!(only_the_key_differs(&drift(
            json!({"apiKey": KEY_PLACEHOLDER, "model": "kn-original123"}),
            json!({"apiKey": "kn-ffffffffffffffff", "model": "kn-original123"}),
        )));
        // Text around the placeholder must match too, and a key runs into what follows.
        let written = json!(format!("Bearer {KEY_PLACEHOLDER}-v2"));
        assert!(only_the_key_differs(&drift(
            written.clone(),
            json!("Bearer kn-ffffffffffffffff-v2")
        )));
        assert!(!only_the_key_differs(&drift(
            written.clone(),
            json!("Token kn-ffffffffffffffff-v2")
        )));
        assert!(!only_the_key_differs(&drift(
            written,
            json!("Bearer kn-ffffffffffffffff-v3")
        )));
        // Short or missing: not a key.
        assert!(!only_the_key_differs(&drift(
            json!(KEY_PLACEHOLDER),
            json!("kn-short")
        )));
        assert!(!only_the_key_differs(&drift(
            json!({"a": KEY_PLACEHOLDER}),
            json!({"a": "kn-ffffffffffffffff", "b": 1})
        )));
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

    // A12: the key as an object's member name is hidden and comes back like a value.
    #[test]
    fn the_key_as_a_member_name_is_hidden_restored_and_matched_when_rotated() {
        let applied = Applied {
            changes: vec![Change {
                pointer: "/providers".into(),
                previous: Some(json!({ KEY: {"url": "old"}, "other": 1 })),
                previous_raw: None,
                written: json!({ KEY: {"apiKey": KEY}, "n": 1 }),
                created_parent: false,
                element: None,
                parent_raw: None,
            }],
        };
        let hidden = placeholderize(&applied, KEY);
        let text = serde_json::to_string(&hidden).unwrap();
        assert!(!text.contains(KEY), "{text}");
        assert!(hidden.changes[0].written.get(KEY_PLACEHOLDER).is_some());
        assert!(value_has_placeholder(&hidden.changes[0].written));
        let back = restorable(&hidden, Some(KEY)).unwrap();
        assert_eq!(back.changes[0].previous, applied.changes[0].previous);

        // The file holds a rotated key in the same places: not drift, and the key is found.
        let rotated = "kn-ffffffffffffffff";
        let drift = |current: Value| Drift {
            pointer: "/providers".into(),
            written: hidden.changes[0].written.clone(),
            current: Some(current),
        };
        assert_eq!(
            rotation(&drift(json!({ rotated: {"apiKey": rotated}, "n": 1 }))),
            Some(Some(rotated.to_string()))
        );
        assert!(rotation(&drift(json!({ "somebody": {"apiKey": rotated}, "n": 1 }))).is_none());
        assert!(rotation(&drift(json!({ rotated: {"apiKey": rotated}, "n": 2 }))).is_none());
    }

    // G3: the key is found from the element it identifies.
    #[test]
    fn the_key_is_found_from_the_element_it_identifies() {
        let applied = Applied {
            changes: vec![Change {
                pointer: "/keys".into(),
                previous: None,
                previous_raw: None,
                written: json!({"id": KEY_PLACEHOLDER, "note": "kenari"}),
                created_parent: false,
                element: Some(Element {
                    key: "id".into(),
                    id: json!(KEY_PLACEHOLDER),
                }),
                parent_raw: None,
            }],
        };
        let other = "kn-eeeeeeeeeeeeeeee";
        // Two key-shaped identities: the one that also looks like kenari's element wins.
        let doc = json!({"keys": [
            {"id": other, "note": "theirs"},
            {"id": KEY, "note": "kenari"},
        ]});
        assert_eq!(key_from_identity(&applied, &doc), Some(KEY.to_string()));
        // Only one candidate: it is taken even if its other fields were edited.
        let edited = json!({"keys": [{"id": "mine"}, {"id": KEY, "note": "edited"}]});
        assert_eq!(key_from_identity(&applied, &edited), Some(KEY.to_string()));
        // Two candidates, neither like kenari's element: no guess.
        let unclear = json!({"keys": [{"id": other, "note": "a"}, {"id": KEY, "note": "b"}]});
        assert_eq!(key_from_identity(&applied, &unclear), None);
        assert_eq!(key_from_identity(&applied, &json!({"keys": []})), None);
        assert_eq!(key_from_identity(&applied, &json!({})), None);
    }
}
