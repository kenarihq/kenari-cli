//! The edit semantics shared by every surgical format: what `Set`, `Merge` and `Upsert`
//! mean, what gets recorded in `Applied`, and how `revert` and `drifted` read it back. A
//! format only supplies the text-level primitives in [`Backend`].
//!
//! The engine reasons about a JSON view of the document (comments and layout do not
//! exist there) and asks the backend to make the matching change in the real text.
//!
//! The contract is narrow on purpose (DESIGN.md §5.6): ownership is per object key, so a
//! pointer is a chain of object keys and never steps into an array; arrays are reached
//! only by `Upsert`, whose element is found again by its identity field, never by index;
//! and nothing is removed, so every change is either a creation (undone by removing what
//! kenari made) or a replacement (undone by putting the old text back).

use serde_json::{Map, Value};

use crate::{pointer, Applied, Change, Drift, EditError, Element};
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
    /// Add `value` to the container at `parent`. In an object it goes last, under `key`.
    /// In an array it is appended and `key` is ignored. `raw` is source text to use
    /// instead of rendering `value`.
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
    /// Refuse to edit inside `container` when the format cannot do it faithfully (TOML
    /// dotted-key tables). `container` may be only partly present.
    fn check_inside(&self, _container: &[String]) -> Result<(), EditError> {
        Ok(())
    }
    /// Whether the node at `segs` is a TOML table, or an entry of an array of tables:
    /// something whose text cannot be quoted back exactly, so it is never replaced.
    fn is_table(&self, _segs: &[String]) -> bool {
        false
    }
    /// The source text of the container at `segs` when it holds nothing but whitespace
    /// (`{\r\n}`), so that the layout filling it destroys can be put back. `None` when
    /// the container holds anything, or the format has no such layout to keep.
    fn empty_container_raw(&self, _segs: &[String]) -> Result<Option<String>, EditError> {
        Ok(None)
    }
    /// Put `raw`, as recorded by `empty_container_raw`, back as the text of the container
    /// at `segs`, if it is still empty.
    fn restore_empty_container(&mut self, _segs: &[String], _raw: &str) -> Result<(), EditError> {
        Ok(())
    }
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
        written,
        created_parent: false,
        element: None,
        parent_raw: None,
    }
}

/// A container kenari made only so that something else could live in it.
fn created_parent(pointer: String, written: Value) -> Change {
    Change {
        created_parent: true,
        ..created(pointer, written)
    }
}

fn kind(v: &Value) -> &'static str {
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

/// The edit tried to step into the array at `at`.
fn array_in_the_way(at: &str) -> EditError {
    pointer::bad(
        at,
        "holds an array, and a pointer cannot step into one; arrays are only changed \
         with an upsert on the array itself, matched by an identity field",
    )
}

/// Walk `segs` through the JSON view, by object keys only.
fn resolve(doc: &Option<Value>, segs: &[String]) -> Result<Res, EditError> {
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
            Value::Array(_) => {
                return Err(array_in_the_way(&pointer::from_segments(&segs[..depth])))
            }
            _ => return Ok(Res::Blocked(depth)),
        }
    }
    Ok(Res::Found(node.clone()))
}

/// The value at `segs` by object keys only; `None` when anything on the way is absent
/// or is not an object. Used to read back recorded changes, which never cross an array.
fn lookup<'a>(doc: &'a Value, segs: &[String]) -> Option<&'a Value> {
    segs.iter().try_fold(doc, |cur, seg| match cur {
        Value::Object(map) => map.get(seg),
        _ => None,
    })
}

fn element_index(items: &[Value], el: &Element) -> Option<usize> {
    items.iter().position(|it| it.get(&el.key) == Some(&el.id))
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
                e.set(pointer, &segs, value)?;
            }
            Edit::Merge { pointer, value } => e.merge(pointer, value)?,
            Edit::Remove { pointer } => {
                return Err(pointer::bad(
                    pointer,
                    "remove is not a persistent edit: it exists only for temporary shadow \
                     copies. A persistent patch can only set, merge or upsert",
                ))
            }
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

    /// The original text of the container at `parent` when kenari is about to be the
    /// first to put something in it (see `Change::parent_raw`). A container kenari made
    /// itself in this run has no original text to keep.
    fn empty_parent_raw(&self, parent: &[String]) -> Result<Option<String>, EditError> {
        let at = pointer::from_segments(parent);
        if self
            .changes
            .iter()
            .any(|c| c.created_parent && c.pointer == at)
        {
            return Ok(None);
        }
        self.b.empty_container_raw(parent)
    }

    /// Make sure every strict prefix of `segs` exists as an object, creating the
    /// missing ones as empty objects marked as created parents.
    fn ensure_parents(&mut self, segs: &[String]) -> Result<(), EditError> {
        for n in 0..segs.len() {
            self.ensure_container(&segs[..n])?;
        }
        Ok(())
    }

    fn ensure_container(&mut self, segs: &[String]) -> Result<(), EditError> {
        let doc = self.snap()?;
        match resolve(&doc, segs)? {
            Res::Found(Value::Object(_)) => Ok(()),
            Res::Found(Value::Array(_)) => Err(array_in_the_way(&pointer::from_segments(segs))),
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
                self.changes
                    .push(created_parent(String::new(), empty_object()));
                Ok(())
            }
            Res::Missing => {
                let (last, parent) = split(segs)?;
                let parent_raw = self.empty_parent_raw(parent)?;
                self.b.insert_child(parent, last, &empty_object(), None)?;
                self.changes.push(Change {
                    parent_raw,
                    ..created_parent(pointer::from_segments(segs), empty_object())
                });
                Ok(())
            }
            Res::Blocked(depth) => Err(blocked(segs, depth)),
        }
    }

    fn set(&mut self, pointer_str: &str, segs: &[String], value: &Value) -> Result<(), EditError> {
        let Some((last, parent)) = segs.split_last() else {
            return Err(pointer::bad(
                pointer_str,
                "cannot replace the whole document, because ownership is per key; \
                 merge into it, or set a key inside it",
            ));
        };
        self.b.check_inside(parent)?;
        self.ensure_parents(segs)?;
        let doc = self.snap()?;
        match resolve(&doc, segs)? {
            Res::Found(current) => {
                if self.b.is_table(segs) {
                    return Err(pointer::bad(
                        &pointer::from_segments(segs),
                        "is a TOML table, and a replaced table cannot be restored exactly \
                         (comments, dates and layout inside it would be lost). merge into it \
                         to set the keys you need, or pick another key",
                    ));
                }
                let raw = self.b.raw(segs)?;
                if current != *value {
                    self.b.replace(segs, value, None)?;
                }
                self.changes.push(Change {
                    pointer: pointer::from_segments(segs),
                    previous: Some(current),
                    previous_raw: raw,
                    written: value.clone(),
                    created_parent: false,
                    element: None,
                    parent_raw: None,
                });
            }
            Res::Missing => {
                let parent_raw = self.empty_parent_raw(parent)?;
                self.b.insert_child(parent, last, value, None)?;
                self.changes.push(Change {
                    parent_raw,
                    ..created(pointer::from_segments(segs), value.clone())
                });
            }
            Res::NoRoot => return Err(missing_root(pointer_str)),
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
        self.b.check_inside(&segs)?;
        self.ensure_parents(&segs)?;
        let doc = self.snap()?;
        match resolve(&doc, &segs)? {
            Res::Found(Value::Object(_)) => {}
            Res::Found(other) => {
                return Err(pointer::bad(
                    pointer_str,
                    &format!(
                        "holds {}, not an object, so it cannot be merged into; \
                         use set to replace it",
                        kind(&other)
                    ),
                ))
            }
            _ => self.ensure_container(&segs)?,
        }
        self.merge_object(&segs, obj)
    }

    fn merge_object(&mut self, segs: &[String], obj: &Map<String, Value>) -> Result<(), EditError> {
        self.b.check_inside(segs)?;
        for (k, v) in obj {
            let mut child = segs.to_vec();
            child.push(k.clone());
            let Value::Object(sub) = v else {
                self.set(&pointer::from_segments(&child), &child, v)?;
                continue;
            };
            let doc = self.snap()?;
            match resolve(&doc, &child)? {
                Res::Found(Value::Object(_)) => {}
                // Something that is not an object is in the way: replace it.
                Res::Found(_) => {
                    self.set(&pointer::from_segments(&child), &child, v)?;
                    continue;
                }
                _ => self.ensure_container(&child)?,
            }
            self.merge_object(&child, sub)?;
        }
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
        if let Some((_, parent)) = segs.split_last() {
            self.b.check_inside(parent)?;
        }
        self.ensure_parents(&segs)?;
        let el = Element {
            key: key.to_string(),
            id,
        };
        let at = pointer::from_segments(&segs);
        let element_change = |previous: Option<(Value, Option<String>)>, parent_raw| {
            let (previous, previous_raw) = match previous {
                Some((v, raw)) => (Some(v), raw),
                None => (None, None),
            };
            Change {
                pointer: at.clone(),
                previous,
                previous_raw,
                written: value.clone(),
                created_parent: false,
                element: Some(el.clone()),
                parent_raw,
            }
        };
        let doc = self.snap()?;
        match resolve(&doc, &segs)? {
            Res::Found(Value::Array(items)) => match element_index(&items, &el) {
                Some(i) => {
                    let mut elem = segs.clone();
                    elem.push(i.to_string());
                    if self.b.is_table(&elem) {
                        return Err(pointer::bad(
                            pointer_str,
                            &format!(
                                "the entry with \"{key}\" equal to {} is a TOML [[table]] entry, \
                                 and a replaced one cannot be restored exactly, so kenari will \
                                 not replace it",
                                el.id
                            ),
                        ));
                    }
                    let raw = self.b.raw(&elem)?;
                    if items[i] != *value {
                        self.b.replace(&elem, value, None)?;
                    }
                    self.changes
                        .push(element_change(Some((items[i].clone(), raw)), None));
                }
                None => {
                    let parent_raw = self.empty_parent_raw(&segs)?;
                    self.b.insert_child(&segs, "-", value, None)?;
                    self.changes.push(element_change(None, parent_raw));
                }
            },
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
                self.changes.push(created_parent(at.clone(), empty_array()));
                self.changes.push(element_change(None, None));
            }
            Res::Missing => {
                let (last, parent) = split(&segs)?;
                let parent_raw = self.empty_parent_raw(parent)?;
                self.b
                    .insert_child(parent, last, &Value::Array(vec![value.clone()]), None)?;
                self.changes.push(Change {
                    parent_raw,
                    ..created_parent(at.clone(), empty_array())
                });
                self.changes.push(element_change(None, None));
            }
            Res::Blocked(depth) => return Err(blocked(&segs, depth)),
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

fn missing_root(pointer_str: &str) -> EditError {
    pointer::bad(pointer_str, "the document has no root to edit")
}

// ---- revert -------------------------------------------------------------------------

pub(crate) fn revert<B: Backend>(b: &mut B, applied: &Applied) -> Result<(), EditError> {
    b.restoring(true);
    for ch in applied.changes.iter().rev() {
        let segs = pointer::parse(&ch.pointer)?;
        match &ch.element {
            None => revert_key(b, &segs, ch, applied)?,
            Some(el) => revert_element(b, &segs, el, ch, applied)?,
        }
    }
    Ok(())
}

fn is_empty_container(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// The text the container at `parent` had before kenari first put something in it, if the
/// record says it was empty then. Looked up across the whole record, not only on the
/// change being undone, so that the container comes back the same however the
/// individual removals are ordered or repeated.
fn original_spelling<'a>(applied: &'a Applied, parent: &[String]) -> Option<&'a str> {
    let at = pointer::from_segments(parent);
    applied
        .changes
        .iter()
        .filter(|c| match &c.element {
            Some(_) => c.pointer == at,
            None => c.pointer.rsplit_once('/').is_some_and(|(p, _)| p == at),
        })
        .find_map(|c| c.parent_raw.as_deref())
}

fn revert_key<B: Backend>(
    b: &mut B,
    segs: &[String],
    ch: &Change,
    applied: &Applied,
) -> Result<(), EditError> {
    let doc = b.snapshot()?;
    let found = doc.as_ref().and_then(|d| lookup(d, segs));
    match (&ch.previous, found) {
        (None, Some(current)) => {
            // A parent kenari created stays if the user has put things in it.
            if !ch.created_parent || is_empty_container(current) {
                match segs.split_last() {
                    None => b.remove_root()?,
                    Some((_, parent)) => {
                        b.remove(segs)?;
                        if let Some(raw) = original_spelling(applied, parent) {
                            b.restore_empty_container(parent, raw)?;
                        }
                    }
                }
            }
        }
        (None, None) => {}
        (Some(prev), Some(_)) => b.replace(segs, prev, ch.previous_raw.as_deref())?,
        (Some(prev), None) => {
            // The user deleted what we replaced: put the old value back, if the place
            // it lived in is still there.
            match segs.split_last() {
                None => b.insert_root(prev)?,
                Some((last, parent)) => {
                    let parent_here = doc.as_ref().and_then(|d| lookup(d, parent));
                    if matches!(parent_here, Some(Value::Object(_))) {
                        b.insert_child(parent, last, prev, ch.previous_raw.as_deref())?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// An upserted element is found by its identity, so reordering, insertions and removals
/// of its neighbours cannot make revert touch another element.
fn revert_element<B: Backend>(
    b: &mut B,
    segs: &[String],
    el: &Element,
    ch: &Change,
    applied: &Applied,
) -> Result<(), EditError> {
    let doc = b.snapshot()?;
    let Some(Value::Array(items)) = doc.as_ref().and_then(|d| lookup(d, segs)) else {
        return Ok(());
    };
    let at = element_index(items, el);
    let mut elem = segs.to_vec();
    match (&ch.previous, at) {
        (None, Some(i)) => {
            elem.push(i.to_string());
            b.remove(&elem)?;
            if let Some(raw) = original_spelling(applied, segs) {
                b.restore_empty_container(segs, raw)?;
            }
        }
        (None, None) => {}
        (Some(prev), Some(i)) => {
            elem.push(i.to_string());
            b.replace(&elem, prev, ch.previous_raw.as_deref())?;
        }
        // The user deleted the element we replaced: give theirs back.
        (Some(prev), None) => b.insert_child(segs, "-", prev, ch.previous_raw.as_deref())?,
    }
    Ok(())
}

// ---- drift --------------------------------------------------------------------------

/// What kenari is answerable for: a key (or upserted element) and the value it wrote.
struct Owner {
    segs: Vec<String>,
    element: Option<Element>,
    expected: Value,
}

pub(crate) fn drifted(
    doc: &Value,
    applied: &Applied,
    volatile: &[String],
) -> Result<Vec<Drift>, EditError> {
    let volatile: Vec<Vec<String>> = volatile
        .iter()
        .map(|p| pointer::parse(p))
        .collect::<Result<_, _>>()?;
    // Replay the changes in order: a later edit to a key replaces the earlier claim on
    // it, and an edit inside a value kenari wrote is part of that value. Created parents
    // make no claim.
    let mut owners: Vec<Owner> = Vec::new();
    for ch in &applied.changes {
        let segs = pointer::parse(&ch.pointer)?;
        owners.retain(|o| !superseded_by(o, &segs, ch.element.as_ref()));
        let encloses = |o: &Owner| {
            let inside = o.segs.len() < segs.len() && segs.starts_with(&o.segs);
            let array_itself = ch.element.is_some() && o.segs == segs;
            o.element.is_none() && (inside || array_itself)
        };
        if let Some(o) = owners.iter_mut().rev().find(|o| encloses(o)) {
            fold(&mut o.expected, &segs[o.segs.len()..], ch);
            continue;
        }
        if ch.created_parent {
            continue;
        }
        owners.push(Owner {
            segs,
            element: ch.element.clone(),
            expected: ch.written.clone(),
        });
    }

    let mut out = Vec::new();
    for mut o in owners {
        // A volatile key (M4-1) is the app's to rewrite: an owner that is one, or lies
        // inside one, makes no claim, and one that encloses one is compared without it.
        // Pointers never step into an array, so an upserted element has none.
        let mut hidden: Vec<&[String]> = Vec::new();
        if o.element.is_none() {
            if volatile.iter().any(|v| o.segs.starts_with(v)) {
                continue;
            }
            hidden = volatile
                .iter()
                .filter(|v| v.len() > o.segs.len() && v.starts_with(&o.segs))
                .map(|v| &v[o.segs.len()..])
                .collect();
        }
        let mut current = match &o.element {
            None => lookup(doc, &o.segs).cloned(),
            Some(el) => match lookup(doc, &o.segs) {
                Some(Value::Array(items)) => element_index(items, el).map(|i| items[i].clone()),
                _ => None,
            },
        };
        for rel in hidden {
            remove_at(&mut o.expected, rel);
            if let Some(current) = current.as_mut() {
                remove_at(current, rel);
            }
        }
        if current.as_ref() != Some(&o.expected) {
            let at = pointer::from_segments(&o.segs);
            let pointer = match &o.element {
                None => at,
                Some(el) => format!("{at}[{}={}]", el.key, el.id),
            };
            out.push(Drift {
                pointer,
                written: o.expected,
                current,
            });
        }
    }
    Ok(out)
}

/// Take the key at `rel` out of `v`, when every step down to it is an object.
fn remove_at(v: &mut Value, rel: &[String]) {
    let Some((last, parent)) = rel.split_last() else {
        return;
    };
    let mut cur = v;
    for seg in parent {
        match cur {
            Value::Object(map) => match map.get_mut(seg) {
                Some(next) => cur = next,
                None => return,
            },
            _ => return,
        }
    }
    if let Value::Object(map) = cur {
        map.remove(last);
    }
}

/// A change at `segs` (an upserted element when `el` is set) replaces an earlier claim
/// on the same place or anything inside it.
fn superseded_by(o: &Owner, segs: &[String], el: Option<&Element>) -> bool {
    match el {
        None => o.segs.starts_with(segs),
        Some(el) => o.segs == segs && o.element.as_ref() == Some(el),
    }
}

/// Apply `ch` to the value an enclosing claim expects, as the edit itself would have:
/// objects are created on the way.
pub(crate) fn fold(expected: &mut Value, rel: &[String], ch: &Change) {
    match &ch.element {
        None => {
            let Some((last, parent)) = rel.split_last() else {
                return;
            };
            if let Some(Value::Object(map)) = descend_create(expected, parent) {
                map.insert(last.clone(), ch.written.clone());
            }
        }
        Some(el) => {
            let target = match rel.split_last() {
                None => Some(expected),
                Some((last, parent)) => match descend_create(expected, parent) {
                    Some(Value::Object(map)) => {
                        Some(map.entry(last.clone()).or_insert_with(empty_array))
                    }
                    _ => None,
                },
            };
            if let Some(Value::Array(items)) = target {
                match element_index(items, el) {
                    Some(i) => items[i] = ch.written.clone(),
                    None => items.push(ch.written.clone()),
                }
            }
        }
    }
}

fn descend_create<'a>(v: &'a mut Value, rel: &[String]) -> Option<&'a mut Value> {
    let mut cur = v;
    for seg in rel {
        match cur {
            Value::Object(map) => cur = map.entry(seg.clone()).or_insert_with(empty_object),
            _ => return None,
        }
    }
    Some(cur)
}
