//! The four edits on a plain `serde_json::Value`, for temporary copies (ShadowHome
//! merges). Nothing here has to be restored later, so unlike the persistent editor it
//! accepts `Remove`, steps through arrays by index, and appends with `-`.
//!
//! It shares [`crate::pointer`] with the persistent editor, so `/a/01` is a key (not
//! index 1) and `-` is an ordinary key everywhere except directly under an array.

use serde_json::{Map, Value};

use crate::pointer::{self, bad};
use crate::EditError;
use kenari_plan::Edit;

/// Apply `edits` in order to `doc`. All or nothing: on error `doc` is left as it was.
///
/// - `Set` creates missing (or `null`) parents as objects and replaces the target. At
///   the empty pointer it replaces the whole document. Below an array the token is an
///   index of an existing element, or `-` to append.
/// - `Merge` deep-merges an object into the target, creating it when missing. Arrays
///   and scalars in the patch replace what is there.
/// - `Remove` deletes an object key or array element if present; at the empty pointer it
///   resets the document to `{}`. A missing path is not an error.
/// - `Upsert` replaces the array element whose `key` field equals the value's, else
///   appends; a missing (or `null`) target becomes a new array.
///
/// Scalars on the way are never overwritten: that is an error naming the pointer.
pub fn apply_value(doc: &mut Value, edits: &[Edit]) -> Result<(), EditError> {
    let mut work = doc.clone();
    for edit in edits {
        match edit {
            Edit::Set { pointer, value } => set(&mut work, pointer, value)?,
            Edit::Merge { pointer, value } => merge(&mut work, pointer, value)?,
            Edit::Remove { pointer } => remove(&mut work, pointer)?,
            Edit::Upsert {
                pointer,
                key,
                value,
            } => upsert(&mut work, pointer, key, value)?,
        }
    }
    *doc = work;
    Ok(())
}

fn set(doc: &mut Value, pointer_str: &str, value: &Value) -> Result<(), EditError> {
    let segs = pointer::parse(pointer_str)?;
    let Some((last, parents)) = segs.split_last() else {
        *doc = value.clone();
        return Ok(());
    };
    let parent = descend(doc, parents, true, pointer_str)?.ok_or_else(|| missing(pointer_str))?;
    if parent.is_null() {
        *parent = Value::Object(Map::new());
    }
    match parent {
        Value::Object(map) => {
            map.insert(last.clone(), value.clone());
        }
        Value::Array(items) if last == "-" => items.push(value.clone()),
        Value::Array(items) => match pointer::index(last).filter(|i| *i < items.len()) {
            Some(i) => items[i] = value.clone(),
            None => return Err(not_an_index(pointer_str, last)),
        },
        _ => {
            return Err(bad(
                pointer_str,
                "the value there is not an object, so nothing can be set inside it",
            ))
        }
    }
    Ok(())
}

fn merge(doc: &mut Value, pointer_str: &str, value: &Value) -> Result<(), EditError> {
    let Value::Object(_) = value else {
        return Err(bad(
            pointer_str,
            "merge needs an object; use set for other values",
        ));
    };
    let segs = pointer::parse(pointer_str)?;
    let target = descend(doc, &segs, true, pointer_str)?.ok_or_else(|| missing(pointer_str))?;
    if target.is_null() {
        *target = Value::Object(Map::new());
    }
    deep_merge(target, value);
    Ok(())
}

fn remove(doc: &mut Value, pointer_str: &str) -> Result<(), EditError> {
    let segs = pointer::parse(pointer_str)?;
    let Some((last, parents)) = segs.split_last() else {
        *doc = Value::Object(Map::new());
        return Ok(());
    };
    match descend(doc, parents, false, pointer_str)? {
        Some(Value::Object(map)) => {
            map.shift_remove(last);
        }
        Some(Value::Array(items)) => {
            if let Some(i) = pointer::index(last).filter(|i| *i < items.len()) {
                items.remove(i);
            }
        }
        _ => {}
    }
    Ok(())
}

fn upsert(doc: &mut Value, pointer_str: &str, key: &str, value: &Value) -> Result<(), EditError> {
    let Some(id) = value.get(key) else {
        return Err(bad(
            pointer_str,
            &format!("the value to upsert has no \"{key}\" field to match on"),
        ));
    };
    let segs = pointer::parse(pointer_str)?;
    let target = descend(doc, &segs, true, pointer_str)?.ok_or_else(|| missing(pointer_str))?;
    if target.is_null() {
        *target = Value::Array(Vec::new());
    }
    let Value::Array(items) = target else {
        return Err(bad(
            pointer_str,
            "holds a value that is not a list (array), so elements cannot be upserted into it",
        ));
    };
    match items.iter_mut().find(|item| item.get(key) == Some(id)) {
        Some(slot) => *slot = value.clone(),
        None => items.push(value.clone()),
    }
    Ok(())
}

/// Walk to `segs`. With `create`, missing or `null` objects on the way are created;
/// without it, a missing step gives `None`. Existing scalars are never overwritten.
fn descend<'a>(
    doc: &'a mut Value,
    segs: &[String],
    create: bool,
    pointer_str: &str,
) -> Result<Option<&'a mut Value>, EditError> {
    let mut at = doc;
    for seg in segs {
        if create && at.is_null() {
            *at = Value::Object(Map::new());
        }
        at = match at {
            Value::Object(map) => {
                if create {
                    map.entry(seg.clone()).or_insert(Value::Null)
                } else {
                    match map.get_mut(seg) {
                        Some(next) => next,
                        None => return Ok(None),
                    }
                }
            }
            Value::Array(items) => match pointer::index(seg).and_then(|i| items.get_mut(i)) {
                Some(next) => next,
                None if create => return Err(not_an_index(pointer_str, seg)),
                None => return Ok(None),
            },
            _ if create => {
                return Err(bad(
                    pointer_str,
                    &format!("cannot step into '{seg}', the value there is not an object"),
                ))
            }
            _ => return Ok(None),
        };
    }
    Ok(Some(at))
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

fn not_an_index(pointer_str: &str, seg: &str) -> EditError {
    bad(
        pointer_str,
        &format!("'{seg}' is not an index of an existing list (array)"),
    )
}

fn missing(pointer_str: &str) -> EditError {
    bad(pointer_str, "cannot create the parents of this pointer")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edited(mut doc: Value, edits: Vec<Edit>) -> Value {
        apply_value(&mut doc, &edits).unwrap();
        doc
    }

    fn set_edit(pointer: &str, value: Value) -> Edit {
        Edit::Set {
            pointer: pointer.into(),
            value,
        }
    }

    #[test]
    fn set_creates_parents_and_replaces() {
        let out = edited(
            json!({"keep": 1, "a": {"b": "old"}}),
            vec![
                set_edit("/a/b", json!("new")),
                set_edit("/x/y/z", json!(1)),
                set_edit("/n", Value::Null),
                set_edit("/n/deep", json!(true)),
            ],
        );
        assert_eq!(
            out,
            json!({"keep": 1, "a": {"b": "new"}, "x": {"y": {"z": 1}}, "n": {"deep": true}})
        );
    }

    #[test]
    fn set_unescapes_pointer_tokens_strictly() {
        let out = edited(json!({}), vec![set_edit("/a~1b/c~0d", json!(true))]);
        assert_eq!(out, json!({"a/b": {"c~d": true}}));
        let mut doc = json!({});
        assert!(apply_value(&mut doc, &[set_edit("/a~2", json!(1))]).is_err());
        assert!(apply_value(&mut doc, &[set_edit("a", json!(1))]).is_err());
    }

    #[test]
    fn index_tokens_follow_rfc_6901_and_dash_is_a_key_under_objects() {
        // "01" is not index 1.
        let mut doc = json!({"a": [1, 2]});
        assert!(apply_value(&mut doc, &[set_edit("/a/01", json!(9))]).is_err());
        assert_eq!(doc, json!({"a": [1, 2]}));
        assert_eq!(
            edited(doc.clone(), vec![set_edit("/a/1", json!(9))]),
            json!({"a": [1, 9]})
        );
        assert_eq!(
            edited(doc, vec![set_edit("/a/-", json!(3))]),
            json!({"a": [1, 2, 3]})
        );
        // Under an object, `-` and `01` are plain keys.
        assert_eq!(
            edited(
                json!({"o": {}}),
                vec![set_edit("/o/-", json!(1)), set_edit("/o/01", json!(2))]
            ),
            json!({"o": {"-": 1, "01": 2}})
        );
    }

    #[test]
    fn set_with_the_empty_pointer_replaces_the_document() {
        assert_eq!(
            edited(json!({"a": 1}), vec![set_edit("", json!({"b": 2}))]),
            json!({"b": 2})
        );
    }

    #[test]
    fn merge_is_deep_keeps_other_keys_and_creates_the_target() {
        let out = edited(
            json!({"p": {"mine": {"url": "u"}, "kenari": {"models": ["x"], "keep": 1}}}),
            vec![
                Edit::Merge {
                    pointer: "/p".into(),
                    value: json!({"kenari": {"models": ["y"], "baseUrl": "b"}}),
                },
                Edit::Merge {
                    pointer: "/a/b".into(),
                    value: json!({"c": 1}),
                },
            ],
        );
        assert_eq!(
            out,
            json!({
                "p": {"mine": {"url": "u"}, "kenari": {"models": ["y"], "keep": 1, "baseUrl": "b"}},
                "a": {"b": {"c": 1}}
            })
        );
    }

    #[test]
    fn merge_needs_an_object() {
        let mut doc = json!({});
        let e = apply_value(
            &mut doc,
            &[Edit::Merge {
                pointer: "/a".into(),
                value: json!(1),
            }],
        )
        .unwrap_err();
        assert!(e.to_string().contains("merge needs an object"), "{e}");
    }

    #[test]
    fn remove_deletes_if_present_and_ignores_the_rest() {
        let rm = |p: &str| Edit::Remove { pointer: p.into() };
        let out = edited(
            json!({"a": {"b": 1, "c": 2}, "list": [1, 2, 3]}),
            vec![rm("/a/b"), rm("/nope/deeper"), rm("/list/1"), rm("/list/9")],
        );
        assert_eq!(out, json!({"a": {"c": 2}, "list": [1, 3]}));
        assert_eq!(edited(json!({"a": 1}), vec![rm("")]), json!({}));
    }

    #[test]
    fn upsert_replaces_by_key_or_appends_or_creates() {
        let up = |v: Value| Edit::Upsert {
            pointer: "/models".into(),
            key: "id",
            value: v,
        };
        let new = json!({"id": "k", "v": 2});
        assert_eq!(
            edited(
                json!({"models": [{"id": "a"}, {"id": "k", "v": 1}]}),
                vec![up(new.clone())]
            ),
            json!({"models": [{"id": "a"}, {"id": "k", "v": 2}]})
        );
        assert_eq!(
            edited(json!({"models": [{"id": "a"}]}), vec![up(new.clone())]),
            json!({"models": [{"id": "a"}, {"id": "k", "v": 2}]})
        );
        assert_eq!(
            edited(json!({}), vec![up(new)]),
            json!({"models": [{"id": "k", "v": 2}]})
        );
    }

    #[test]
    fn errors_name_the_pointer_and_leave_the_document_alone() {
        let mut doc = json!({"a": 5, "keep": true});
        let before = doc.clone();
        let e = apply_value(
            &mut doc,
            &[set_edit("/new", json!(1)), set_edit("/a/b", json!(1))],
        )
        .unwrap_err();
        assert!(e.to_string().contains("/a/b"), "{e}");
        assert_eq!(doc, before, "an error applies nothing");
        let e = apply_value(
            &mut doc,
            &[Edit::Upsert {
                pointer: "/a".into(),
                key: "id",
                value: json!({"id": 1}),
            }],
        )
        .unwrap_err();
        assert!(e.to_string().contains("list"), "{e}");
        let e = apply_value(
            &mut doc,
            &[Edit::Upsert {
                pointer: "/l".into(),
                key: "id",
                value: json!({}),
            }],
        )
        .unwrap_err();
        assert!(e.to_string().contains("\"id\""), "{e}");
    }
}
