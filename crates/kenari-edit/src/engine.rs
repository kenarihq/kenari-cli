//! The edit semantics shared by every surgical format: what `Set`, `Merge`, `Remove`
//! and `Upsert` mean, what gets recorded in `Applied`, and how `revert` and `drifted`
//! read it back. A format only supplies the text-level primitives in [`Backend`].
//!
//! The engine reasons about a JSON view of the document (comments and layout do not
//! exist there) and asks the backend to make the matching change in the real text.

use serde_json::{Map, Value};

use crate::{pointer, Applied, Change, Drift, EditError};
use kenari_plan::Edit;

/// Text-level primitives. Each is addressed by unescaped pointer segments, and each
/// must leave every byte outside the node it touches alone.
pub(crate) trait Backend {
    /// The document as JSON, `None` when the file holds no value yet.
    fn snapshot(&self) -> Result<Option<Value>, EditError>;
    /// The source text of the value at `segs`, when it can be quoted exactly.
    fn raw(&self, segs: &[String]) -> Result<Option<String>, EditError>;
    /// Create the root value of an empty document.
    fn insert_root(&mut self, value: &Value) -> Result<(), EditError>;
    /// Remove the root value, leaving whatever text surrounded it.
    fn remove_root(&mut self) -> Result<(), EditError>;
    /// Add `value` to the container at `parent`. In an object it goes last, under
    /// `key`. In an array `key` is `-` (append) or the index to insert before. `raw` is
    /// source text to use instead of rendering `value`.
    fn insert_child(
        &mut self,
        parent: &[String],
        key: &str,
        value: &Value,
        raw: Option<&str>,
    ) -> Result<(), EditError>;
    /// Replace the existing node at `segs`.
    fn replace(
        &mut self,
        segs: &[String],
        value: &Value,
        raw: Option<&str>,
    ) -> Result<(), EditError>;
    /// Remove the existing node at `segs`.
    fn remove(&mut self, segs: &[String]) -> Result<(), EditError>;
    /// Told when values are being put back by `revert`, not written by an edit.
    fn restoring(&mut self, _on: bool) {}
}

/// A change that only records "kenari created this container as a parent". Revert
/// removes it again once it is empty, and drift ignores it.
pub(crate) fn is_marker(ch: &Change) -> bool {
    ch.previous.is_none()
        && match &ch.written {
            Value::Object(m) => m.is_empty(),
            Value::Array(a) => a.is_empty(),
            _ => false,
        }
}

/// A change made by `Edit::Remove`: it replaced something with nothing.
fn is_removal(ch: &Change) -> bool {
    ch.removed
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

fn empty_array() -> Value {
    Value::Array(Vec::new())
}

fn created(pointer: String, written: Value) -> Change {
    Change {
        pointer,
        previous: None,
        previous_raw: None,
        removed: false,
        written,
    }
}

pub(crate) fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

enum Res {
    Found(Value),
    Missing,
    NoRoot,
    /// A scalar sits in the way at this depth.
    Blocked(usize),
}

/// Walk `segs` through the JSON view. `lenient` turns a bad array index into
/// `Missing` instead of an error (removal and revert treat "not there" as done).
fn resolve(doc: &Option<Value>, segs: &[String], lenient: bool) -> Result<Res, EditError> {
    let Some(root) = doc else {
        return Ok(Res::NoRoot);
    };
    let mut node = root;
    for (depth, seg) in segs.iter().enumerate() {
        match node {
            Value::Object(map) => match map.get(seg) {
                Some(v) => node = v,
                None => return Ok(Res::Missing),
            },
            Value::Array(items) => {
                if seg == "-" {
                    return Ok(Res::Missing);
                }
                let Some(i) = pointer::index(seg) else {
                    if lenient {
                        return Ok(Res::Missing);
                    }
                    return Err(pointer::bad(
                        &pointer::from_segments(&segs[..=depth]),
                        &format!("'{seg}' is not an array index (this is an array)"),
                    ));
                };
                match i.cmp(&items.len()) {
                    std::cmp::Ordering::Less => node = &items[i],
                    std::cmp::Ordering::Equal => return Ok(Res::Missing),
                    std::cmp::Ordering::Greater => {
                        if lenient {
                            return Ok(Res::Missing);
                        }
                        return Err(pointer::bad(
                            &pointer::from_segments(&segs[..=depth]),
                            &format!("index {i} is past the end of an array of {}", items.len()),
                        ));
                    }
                }
            }
            _ => return Ok(Res::Blocked(depth)),
        }
    }
    Ok(Res::Found(node.clone()))
}

struct Engine<'a, B: Backend> {
    b: &'a mut B,
    changes: Vec<Change>,
}

pub(crate) fn apply<B: Backend>(b: &mut B, edits: &[Edit]) -> Result<Applied, EditError> {
    let mut e = Engine {
        b,
        changes: Vec::new(),
    };
    for edit in edits {
        match edit {
            Edit::Set { pointer, value } => {
                let segs = pointer::parse(pointer)?;
                e.set(&segs, value)?;
            }
            Edit::Merge { pointer, value } => e.merge(pointer, value)?,
            Edit::Remove { pointer } => e.remove(pointer)?,
            Edit::Upsert {
                pointer,
                key,
                value,
            } => e.upsert(pointer, key, value)?,
        }
    }
    Ok(Applied { changes: e.changes })
}

impl<B: Backend> Engine<'_, B> {
    fn snap(&self) -> Result<Option<Value>, EditError> {
        self.b.snapshot()
    }

    /// Insert `value` as the child `seg` of the container at `parent`; returns the
    /// pointer segment it ended up under (an array index for arrays).
    fn insert(&mut self, parent: &[String], seg: &str, value: &Value) -> Result<String, EditError> {
        let doc = self.snap()?;
        let actual = match resolve(&doc, parent, false)? {
            Res::Found(Value::Array(items)) => items.len().to_string(),
            _ => seg.to_string(),
        };
        self.b.insert_child(parent, seg, value, None)?;
        Ok(actual)
    }

    /// Make sure every strict prefix of `segs` exists as a container, creating the
    /// missing ones as empty objects.
    fn ensure_parents(&mut self, segs: &[String]) -> Result<(), EditError> {
        for n in 0..segs.len() {
            self.ensure_container(&segs[..n])?;
        }
        Ok(())
    }

    fn ensure_container(&mut self, segs: &[String]) -> Result<(), EditError> {
        if segs.last().is_some_and(|s| s == "-") {
            return Err(pointer::bad(
                &pointer::from_segments(segs),
                "'-' (the end of an array) can only be the last segment of a pointer",
            ));
        }
        let doc = self.snap()?;
        match resolve(&doc, segs, false)? {
            Res::Found(Value::Object(_) | Value::Array(_)) => Ok(()),
            Res::Found(other) => Err(pointer::bad(
                &pointer::from_segments(segs),
                &format!(
                    "holds {}, not an object, so nothing can be added inside it; \
                     remove it or fix the file by hand",
                    kind(&other)
                ),
            )),
            Res::NoRoot => {
                self.b.insert_root(&empty_object())?;
                self.changes.push(created(String::new(), empty_object()));
                Ok(())
            }
            Res::Missing => {
                let (last, parent) = split(segs)?;
                let actual = self.insert(parent, last, &empty_object())?;
                let at = pointer::join(&pointer::from_segments(parent), &actual);
                self.changes.push(created(at, empty_object()));
                Ok(())
            }
            Res::Blocked(depth) => Err(blocked(segs, depth)),
        }
    }

    fn set(&mut self, segs: &[String], value: &Value) -> Result<(), EditError> {
        self.ensure_parents(segs)?;
        let doc = self.snap()?;
        match resolve(&doc, segs, false)? {
            Res::Found(current) => {
                let raw = self.b.raw(segs)?;
                if current != *value {
                    self.b.replace(segs, value, None)?;
                }
                self.changes.push(Change {
                    pointer: pointer::from_segments(segs),
                    previous: Some(current),
                    previous_raw: raw,
                    removed: false,
                    written: value.clone(),
                });
            }
            Res::NoRoot => {
                self.b.insert_root(value)?;
                self.changes.push(created(String::new(), value.clone()));
            }
            Res::Missing => {
                let (last, parent) = split(segs)?;
                let actual = self.insert(parent, last, value)?;
                let at = pointer::join(&pointer::from_segments(parent), &actual);
                self.changes.push(created(at, value.clone()));
            }
            Res::Blocked(depth) => return Err(blocked(segs, depth)),
        }
        Ok(())
    }

    fn merge(&mut self, pointer_str: &str, value: &Value) -> Result<(), EditError> {
        let Value::Object(obj) = value else {
            return Err(pointer::bad(
                pointer_str,
                &format!(
                    "merge needs an object, got {}; use set for other values",
                    kind(value)
                ),
            ));
        };
        let segs = pointer::parse(pointer_str)?;
        self.ensure_parents(&segs)?;
        let doc = self.snap()?;
        match resolve(&doc, &segs, false)? {
            Res::Found(Value::Object(_)) => {}
            Res::Found(other) => {
                return Err(pointer::bad(
                    pointer_str,
                    &format!(
                    "holds {}, not an object, so it cannot be merged into; use set to replace it",
                    kind(&other)
                ),
                ))
            }
            _ => self.ensure_container(&segs)?,
        }
        self.merge_object(&segs, obj)
    }

    fn merge_object(&mut self, segs: &[String], obj: &Map<String, Value>) -> Result<(), EditError> {
        for (k, v) in obj {
            let mut child = segs.to_vec();
            child.push(k.clone());
            let Value::Object(sub) = v else {
                self.set(&child, v)?;
                continue;
            };
            let doc = self.snap()?;
            match resolve(&doc, &child, false)? {
                Res::Found(Value::Object(_)) => {}
                // Something that is not an object is in the way: replace it.
                Res::Found(_) => {
                    self.set(&child, v)?;
                    continue;
                }
                _ => self.ensure_container(&child)?,
            }
            self.merge_object(&child, sub)?;
        }
        Ok(())
    }

    fn remove(&mut self, pointer_str: &str) -> Result<(), EditError> {
        let segs = pointer::parse(pointer_str)?;
        if segs.is_empty() {
            return Err(pointer::bad(
                pointer_str,
                "cannot remove the whole document; delete the file instead",
            ));
        }
        let doc = self.snap()?;
        let Res::Found(current) = resolve(&doc, &segs, true)? else {
            return Ok(());
        };
        let raw = self.b.raw(&segs)?;
        self.b.remove(&segs)?;
        self.changes.push(Change {
            pointer: pointer::from_segments(&segs),
            previous: Some(current),
            previous_raw: raw,
            removed: true,
            written: Value::Null,
        });
        Ok(())
    }

    fn upsert(&mut self, pointer_str: &str, key: &str, value: &Value) -> Result<(), EditError> {
        let Some(id) = value.get(key).cloned() else {
            return Err(pointer::bad(
                pointer_str,
                &format!("upsert needs an object with a \"{key}\" field to match on"),
            ));
        };
        let segs = pointer::parse(pointer_str)?;
        self.ensure_parents(&segs)?;
        let doc = self.snap()?;
        match resolve(&doc, &segs, false)? {
            Res::Found(Value::Array(_)) => {}
            Res::Found(other) => {
                return Err(pointer::bad(
                    pointer_str,
                    &format!(
                        "holds {}, not an array, so elements cannot be upserted into it",
                        kind(&other)
                    ),
                ))
            }
            // No array yet: create it already holding the element, which lets a format
            // pick the natural spelling (TOML writes `[[name]]` sections).
            Res::NoRoot => {
                self.b.insert_root(&Value::Array(vec![value.clone()]))?;
                self.changes.push(created(String::new(), empty_array()));
                self.changes.push(created("/0".to_string(), value.clone()));
                return Ok(());
            }
            Res::Missing => {
                let (last, parent) = split(&segs)?;
                let actual = self.insert(parent, last, &Value::Array(vec![value.clone()]))?;
                let at = pointer::join(&pointer::from_segments(parent), &actual);
                self.changes.push(created(at.clone(), empty_array()));
                self.changes
                    .push(created(pointer::join(&at, "0"), value.clone()));
                return Ok(());
            }
            Res::Blocked(depth) => return Err(blocked(&segs, depth)),
        }
        let doc = self.snap()?;
        let Res::Found(Value::Array(items)) = resolve(&doc, &segs, false)? else {
            return Err(pointer::bad(
                pointer_str,
                "the array disappeared while editing",
            ));
        };
        match items
            .iter()
            .position(|it| it.get(key).is_some_and(|v| *v == id))
        {
            Some(i) => {
                let mut elem = segs.clone();
                elem.push(i.to_string());
                let raw = self.b.raw(&elem)?;
                if items[i] != *value {
                    self.b.replace(&elem, value, None)?;
                }
                self.changes.push(Change {
                    pointer: pointer::from_segments(&elem),
                    previous: Some(items[i].clone()),
                    previous_raw: raw,
                    removed: false,
                    written: value.clone(),
                });
            }
            None => {
                self.b.insert_child(&segs, "-", value, None)?;
                let at = pointer::join(&pointer::from_segments(&segs), &items.len().to_string());
                self.changes.push(created(at, value.clone()));
            }
        }
        Ok(())
    }
}

fn split(segs: &[String]) -> Result<(&String, &[String]), EditError> {
    segs.split_last()
        .ok_or_else(|| pointer::bad("", "the document has no root to create a child in"))
}

fn blocked(segs: &[String], depth: usize) -> EditError {
    pointer::bad(
        &pointer::from_segments(&segs[..depth]),
        "holds a value that is not an object or array, so nothing can be added inside it",
    )
}

// ---- revert -------------------------------------------------------------------------

pub(crate) fn revert<B: Backend>(b: &mut B, applied: &Applied) -> Result<(), EditError> {
    b.restoring(true);
    for ch in applied.changes.iter().rev() {
        let segs = pointer::parse(&ch.pointer)?;
        let Some(segs) = locate(b, &segs, ch)? else {
            continue;
        };
        let doc = b.snapshot()?;
        let mut found = match resolve(&doc, &segs, true)? {
            Res::Found(v) => Some(v),
            _ => None,
        };
        if is_removal(ch) && doc.as_ref().and_then(|d| array_parent(d, &segs)).is_some() {
            // What sits at that index now is a different element: the removed one
            // goes back in front of it.
            found = None;
        }
        match (&ch.previous, found) {
            (None, Some(current)) => {
                let empty = match &current {
                    Value::Object(m) => m.is_empty(),
                    Value::Array(a) => a.is_empty(),
                    _ => false,
                };
                // A parent kenari created stays if the user has put things in it.
                if !is_marker(ch) || empty {
                    remove_at(b, &segs)?;
                }
            }
            (None, None) => {}
            (Some(prev), Some(_)) => b.replace(&segs, prev, ch.previous_raw.as_deref())?,
            (Some(prev), None) => {
                // The user deleted what we replaced (or we removed it): put the old
                // value back, if the place it lived in is still there.
                if segs.is_empty() {
                    b.insert_root(prev)?;
                } else {
                    let (last, parent) = split(&segs)?;
                    if matches!(
                        resolve(&doc, parent, true)?,
                        Res::Found(Value::Object(_) | Value::Array(_))
                    ) {
                        // For an array `last` is the index to insert before (or past
                        // the end, which appends).
                        b.insert_child(parent, last, prev, ch.previous_raw.as_deref())?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn remove_at<B: Backend>(b: &mut B, segs: &[String]) -> Result<(), EditError> {
    if segs.is_empty() {
        b.remove_root()
    } else {
        b.remove(segs)
    }
}

/// For a pointer that ends in an array index, the element's index may have moved
/// since kenari wrote it. Find it by content; `None` means it is gone.
fn locate<B: Backend>(
    b: &B,
    segs: &[String],
    ch: &Change,
) -> Result<Option<Vec<String>>, EditError> {
    let Some((last, parent)) = segs.split_last() else {
        return Ok(Some(segs.to_vec()));
    };
    if pointer::index(last).is_none() || is_removal(ch) {
        return Ok(Some(segs.to_vec()));
    }
    let doc = b.snapshot()?;
    let Res::Found(Value::Array(items)) = resolve(&doc, parent, true)? else {
        return Ok(Some(segs.to_vec()));
    };
    let at = pointer::index(last).unwrap_or(usize::MAX);
    let hit = if items.get(at) == Some(&ch.written) {
        Some(at)
    } else {
        items.iter().position(|v| *v == ch.written)
    };
    Ok(hit.map(|i| {
        let mut s = parent.to_vec();
        s.push(i.to_string());
        s
    }))
}

// ---- drift --------------------------------------------------------------------------

pub(crate) fn drifted(doc: &Value, applied: &Applied) -> Result<Vec<Drift>, EditError> {
    // What kenari is answerable for, after replaying the changes in order: a later
    // edit to a key replaces the earlier claim on it, and an edit inside a value kenari
    // wrote is part of that value.
    struct Owner {
        segs: Vec<String>,
        first: usize,
        expected: Value,
        removal: bool,
    }
    let mut owners: Vec<Owner> = Vec::new();
    let mut all: Vec<Vec<String>> = Vec::new();
    for (i, ch) in applied.changes.iter().enumerate() {
        let segs = pointer::parse(&ch.pointer)?;
        all.push(segs.clone());
        owners.retain(|o| !o.segs.starts_with(&segs));
        if let Some(o) = owners
            .iter_mut()
            .rev()
            .find(|o| !o.removal && o.segs.len() < segs.len() && segs.starts_with(&o.segs))
        {
            let new = (!ch.removed).then(|| ch.written.clone());
            patch(&mut o.expected, &segs[o.segs.len()..], new);
            continue;
        }
        if is_marker(ch) {
            continue;
        }
        owners.push(Owner {
            segs,
            first: i,
            expected: ch.written.clone(),
            removal: ch.removed,
        });
    }

    let mut out = Vec::new();
    for o in owners {
        // A later removal from an array we are inside of shifted the indexes: the
        // pointer no longer names the same thing, so there is nothing to compare.
        let shifted = applied.changes[o.first + 1..]
            .iter()
            .zip(&all[o.first + 1..])
            .any(|(c, s)| {
                c.removed
                    && s.split_last().is_some_and(|(last, parent)| {
                        pointer::index(last).is_some()
                            && o.segs.len() > parent.len()
                            && o.segs.starts_with(parent)
                            && doc
                                .pointer(&pointer::from_segments(parent))
                                .is_some_and(Value::is_array)
                    })
            });
        if shifted {
            continue;
        }
        let pointer = pointer::from_segments(&o.segs);
        let current = doc.pointer(&pointer).cloned();
        let drift = if o.removal {
            // Removing an array element shifts its neighbours into the index, so what
            // is there now says nothing about whether the element came back.
            array_parent(doc, &o.segs).is_none() && current.is_some()
        } else if let Some(items) = array_parent(doc, &o.segs) {
            // Array indexes shift when the user adds or removes elements, so look for
            // our element by content before calling it drifted.
            !items.contains(&o.expected)
        } else {
            current.as_ref() != Some(&o.expected)
        };
        if drift {
            out.push(Drift {
                pointer,
                written: o.expected,
                current,
            });
        }
    }
    Ok(out)
}

/// Set (or with `None` remove) the value at `rel` inside `v`, creating objects on the
/// way, the same way the edits themselves do.
fn patch(v: &mut Value, rel: &[String], new: Option<Value>) {
    let Some((first, rest)) = rel.split_first() else {
        return;
    };
    match v {
        Value::Object(map) => {
            if rest.is_empty() {
                match new {
                    Some(n) => {
                        map.insert(first.clone(), n);
                    }
                    None => {
                        map.shift_remove(first);
                    }
                }
            } else if let Some(child) = map.get_mut(first) {
                patch(child, rest, new);
            } else if new.is_some() {
                let mut child = empty_object();
                patch(&mut child, rest, new);
                map.insert(first.clone(), child);
            }
        }
        Value::Array(items) => {
            let Some(i) = pointer::index(first) else {
                return;
            };
            if rest.is_empty() {
                match new {
                    Some(n) if i < items.len() => items[i] = n,
                    Some(n) => items.push(n),
                    None if i < items.len() => {
                        items.remove(i);
                    }
                    None => {}
                }
            } else if let Some(child) = items.get_mut(i) {
                patch(child, rest, new);
            }
        }
        _ => {}
    }
}

fn array_parent<'a>(doc: &'a Value, segs: &[String]) -> Option<&'a Vec<Value>> {
    let (last, parent) = segs.split_last()?;
    pointer::index(last)?;
    doc.pointer(&pointer::from_segments(parent))?.as_array()
}
