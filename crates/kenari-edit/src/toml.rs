//! TOML editing on top of `toml_edit`, which keeps comments, key order, spacing and
//! line endings of everything it does not touch. Pointer segments are table keys,
//! inline-table keys and array indexes (arrays of tables included).

use serde_json::{Map, Number, Value};
use toml_edit::{Array, ArrayOfTables, Decor, DocumentMut, InlineTable, Item, Table, Value as Tv};

use crate::engine::{self, Backend};
use crate::{pointer, Applied, Drift, EditError};
use kenari_plan::{Edit, Format};

fn parse_err(message: impl Into<String>) -> EditError {
    EditError::Parse {
        format: Format::Toml,
        message: message.into(),
    }
}

fn parse_doc(text: &str) -> Result<DocumentMut, EditError> {
    text.parse::<DocumentMut>()
        .map_err(|e| parse_err(e.to_string()))
}

pub(crate) fn parse(text: &str) -> Result<Value, EditError> {
    Ok(table_value(parse_doc(text)?.as_table()))
}

pub(crate) fn render(value: &Value) -> Result<String, EditError> {
    let Value::Object(map) = value else {
        return Err(parse_err(
            "a TOML file is a table of keys, not a list or a bare value",
        ));
    };
    let mut doc = DocumentMut::new();
    *doc.as_table_mut() = to_table(map)?;
    Ok(doc.to_string())
}

pub(crate) fn apply(text: &str, edits: &[Edit]) -> Result<(String, Applied), EditError> {
    let norm = normalize(text);
    let mut ed = Ed {
        doc: parse_doc(&norm)?,
        restoring: false,
    };
    let applied = engine::apply(&mut ed, edits)?;
    Ok((restore(text, &norm, ed.doc.to_string()), applied))
}

pub(crate) fn revert(text: &str, applied: &Applied) -> Result<String, EditError> {
    let norm = normalize(text);
    let mut ed = Ed {
        doc: parse_doc(&norm)?,
        restoring: false,
    };
    engine::revert(&mut ed, applied)?;
    Ok(restore(text, &norm, ed.doc.to_string()))
}

pub(crate) fn drifted(text: &str, applied: &Applied) -> Result<Vec<Drift>, EditError> {
    engine::drifted(&parse(text)?, applied)
}

// ---- line endings ---------------------------------------------------------------------
//
// `toml_edit` writes its own line ending (`\n`) after every line it prints, so CRLF
// cannot survive a round trip through it. We hand it LF-only text and put the
// original endings back afterwards.

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Turn `edited` (LF text from `toml_edit`, derived from `norm`) back into the file's
/// own conventions: its line endings, and whether it ends with a line break.
fn restore(original: &str, norm: &str, mut edited: String) -> String {
    // `toml_edit` terminates the last line; a file that did not stay that way.
    if !norm.is_empty() && !norm.ends_with('\n') && edited.ends_with('\n') {
        edited.pop();
    }
    let crlf = original.matches("\r\n").count();
    if crlf == 0 {
        return edited;
    }
    let lf = original.matches('\n').count();
    if crlf == lf {
        return edited.replace('\n', "\r\n");
    }
    // Mixed endings. Lines at the start and end that kenari did not touch keep their
    // own ending; the lines in between take the file's dominant one.
    let dominant = if crlf * 2 > lf { "\r\n" } else { "\n" };
    let orig: Vec<(&str, &str)> = original.split_inclusive('\n').map(split_eol).collect();
    let out: Vec<&str> = edited.split_inclusive('\n').collect();
    let content = |l: &str| l.strip_suffix('\n').unwrap_or(l).to_string();
    let n = orig.len();
    let m = out.len();
    let prefix = (0..n.min(m))
        .take_while(|&i| orig[i].0 == content(out[i]))
        .count();
    let suffix = (0..n.min(m) - prefix)
        .take_while(|&i| orig[n - 1 - i].0 == content(out[m - 1 - i]))
        .count();
    let mut result = String::with_capacity(edited.len() + m);
    for (i, line) in out.iter().enumerate() {
        result.push_str(&content(line));
        if i < prefix {
            result.push_str(orig[i].1);
        } else if i >= m - suffix {
            result.push_str(orig[n - (m - i)].1);
        } else if line.ends_with('\n') {
            result.push_str(dominant);
        }
    }
    result
}

fn split_eol(line: &str) -> (&str, &str) {
    if let Some(l) = line.strip_suffix("\r\n") {
        (l, "\r\n")
    } else if let Some(l) = line.strip_suffix('\n') {
        (l, "\n")
    } else {
        (line, "")
    }
}

// ---- toml_edit <-> JSON -------------------------------------------------------------

fn table_value(t: &Table) -> Value {
    Value::Object(
        t.iter()
            .map(|(k, v)| (k.to_string(), item_value(v)))
            .collect::<Map<_, _>>(),
    )
}

fn item_value(i: &Item) -> Value {
    match i {
        Item::None => Value::Null,
        Item::Value(v) => tv_value(v),
        Item::Table(t) => table_value(t),
        Item::ArrayOfTables(a) => Value::Array(a.iter().map(table_value).collect()),
    }
}

fn tv_value(v: &Tv) -> Value {
    match v {
        Tv::String(s) => Value::String(s.value().clone()),
        Tv::Integer(i) => Value::Number((*i.value()).into()),
        // NaN and infinity have no JSON form; keep them readable as text.
        Tv::Float(f) => Number::from_f64(*f.value())
            .map_or_else(|| Value::String(f.value().to_string()), Value::Number),
        Tv::Boolean(b) => Value::Bool(*b.value()),
        Tv::Datetime(d) => Value::String(d.value().to_string()),
        Tv::Array(a) => Value::Array(a.iter().map(tv_value).collect()),
        Tv::InlineTable(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_string(), tv_value(v)))
                .collect::<Map<_, _>>(),
        ),
    }
}

fn to_tv(v: &Value) -> Result<Tv, EditError> {
    Ok(match v {
        Value::Null => {
            return Err(parse_err(
                "TOML has no null; remove the key instead of setting it to null",
            ))
        }
        Value::Bool(b) => Tv::from(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Tv::from(i)
            } else if n.is_u64() {
                return Err(parse_err(format!(
                    "{n} does not fit in a TOML integer (64-bit signed)"
                )));
            } else {
                Tv::from(n.as_f64().unwrap_or_default())
            }
        }
        Value::String(s) => Tv::from(s.as_str()),
        Value::Array(items) => {
            let mut a = Array::new();
            for i in items {
                a.push(to_tv(i)?);
            }
            Tv::Array(a)
        }
        Value::Object(map) => {
            let mut t = InlineTable::new();
            for (k, v) in map {
                t.insert(k, to_tv(v)?);
            }
            Tv::InlineTable(t)
        }
    })
}

/// A value in table position: objects become `[sub.tables]`, arrays of objects become
/// `[[array.tables]]`, everything else an inline value.
fn to_item(v: &Value) -> Result<Item, EditError> {
    to_item_with(v, false)
}

/// As `to_item`; `inline_arrays` keeps arrays inline even when they hold only objects.
fn to_item_with(v: &Value, inline_arrays: bool) -> Result<Item, EditError> {
    match v {
        Value::Object(map) => Ok(Item::Table(to_table_with(map, inline_arrays)?)),
        Value::Array(items)
            if !inline_arrays && !items.is_empty() && items.iter().all(Value::is_object) =>
        {
            let mut aot = ArrayOfTables::new();
            for i in items {
                if let Value::Object(m) = i {
                    aot.push(to_table_with(m, inline_arrays)?);
                }
            }
            Ok(Item::ArrayOfTables(aot))
        }
        other => Ok(Item::Value(to_tv(other)?)),
    }
}

fn to_table(map: &Map<String, Value>) -> Result<Table, EditError> {
    to_table_with(map, false)
}

fn to_table_with(map: &Map<String, Value>, inline_arrays: bool) -> Result<Table, EditError> {
    let mut t = Table::new();
    for (k, v) in map {
        t.insert(k, to_item_with(v, inline_arrays)?);
    }
    // A table that only holds sub-tables needs no header of its own: `[a.b]` says it all.
    t.set_implicit(!map.is_empty() && t.iter().all(|(_, i)| !i.is_value()));
    Ok(t)
}

// ---- the backend --------------------------------------------------------------------

struct Ed {
    doc: DocumentMut,
    /// Set while reverting: values come back from their JSON form, where an array of
    /// objects may have been an inline array in the file, so never write `[[x]]` then.
    restoring: bool,
}

/// A mutable view of anything that can hold children.
enum Cont<'a> {
    Table(&'a mut Table),
    Inline(&'a mut InlineTable),
    Array(&'a mut Array),
    Aot(&'a mut ArrayOfTables),
}

fn item_cont(i: &mut Item) -> Option<Cont<'_>> {
    match i {
        Item::Table(t) => Some(Cont::Table(t)),
        Item::ArrayOfTables(a) => Some(Cont::Aot(a)),
        Item::Value(v) => value_cont(v),
        Item::None => None,
    }
}

fn value_cont(v: &mut Tv) -> Option<Cont<'_>> {
    match v {
        Tv::InlineTable(t) => Some(Cont::Inline(t)),
        Tv::Array(a) => Some(Cont::Array(a)),
        _ => None,
    }
}

fn child<'a>(c: Cont<'a>, seg: &str) -> Option<Cont<'a>> {
    match c {
        Cont::Table(t) => item_cont(t.get_mut(seg)?),
        Cont::Inline(t) => value_cont(t.get_mut(seg)?),
        Cont::Array(a) => value_cont(a.get_mut(pointer::index(seg)?)?),
        Cont::Aot(a) => Some(Cont::Table(a.get_mut(pointer::index(seg)?)?)),
    }
}

impl Ed {
    fn container(&mut self, segs: &[String]) -> Option<Cont<'_>> {
        let mut cur = Cont::Table(self.doc.as_table_mut());
        for seg in segs {
            cur = child(cur, seg)?;
        }
        Some(cur)
    }

    fn missing(segs: &[String]) -> EditError {
        pointer::bad(
            &pointer::from_segments(segs),
            "internal error: the node to edit is not in the document",
        )
    }
}

fn raw_value(raw: Option<&str>) -> Option<Tv> {
    raw.and_then(|r| r.parse::<Tv>().ok())
}

/// A value with its surrounding whitespace and comments removed, as the file spells it.
fn bare(v: &Tv) -> String {
    let mut v = v.clone();
    *v.decor_mut() = Decor::default();
    v.to_string()
}

impl Backend for Ed {
    fn snapshot(&self) -> Result<Option<Value>, EditError> {
        Ok(Some(table_value(self.doc.as_table())))
    }

    fn raw(&self, segs: &[String]) -> Result<Option<String>, EditError> {
        let Some((last, parent)) = segs.split_last() else {
            return Ok(None);
        };
        let mut copy = Ed {
            doc: self.doc.clone(),
            restoring: false,
        };
        let Some(c) = copy.container(parent) else {
            return Ok(None);
        };
        Ok(match c {
            Cont::Table(t) => t.get(last).and_then(Item::as_value).map(bare),
            Cont::Inline(t) => t.get(last).map(bare),
            Cont::Array(a) => pointer::index(last).and_then(|i| a.get(i)).map(bare),
            Cont::Aot(_) => None,
        })
    }

    fn restoring(&mut self, on: bool) {
        self.restoring = on;
    }

    fn insert_root(&mut self, value: &Value) -> Result<(), EditError> {
        let Value::Object(map) = value else {
            return Err(parse_err(
                "a TOML file is a table of keys, not a list or a bare value",
            ));
        };
        *self.doc.as_table_mut() = to_table(map)?;
        Ok(())
    }

    fn remove_root(&mut self) -> Result<(), EditError> {
        self.doc.as_table_mut().clear();
        Ok(())
    }

    fn insert_child(
        &mut self,
        parent: &[String],
        key: &str,
        value: &Value,
        raw: Option<&str>,
    ) -> Result<(), EditError> {
        let restoring = self.restoring;
        let c = self
            .container(parent)
            .ok_or_else(|| Self::missing(parent))?;
        match c {
            Cont::Table(t) => {
                let item = match raw_value(raw) {
                    Some(v) => Item::Value(v),
                    None => to_item_with(value, restoring)?,
                };
                // A table kenari made for a child to live in needs no header of its
                // own once the child is a table with a header.
                if t.is_empty() && t.position().is_none() && !t.is_implicit() && !item.is_value() {
                    t.set_implicit(true);
                }
                t.insert(key, item);
            }
            Cont::Inline(t) => {
                let mut v = match raw_value(raw) {
                    Some(v) => v,
                    None => to_tv(value)?,
                };
                // The space before `}` sits on the last value's decor; it moves to the
                // new last value so `{ a = 1 }` becomes `{ a = 1, b = 2 }`.
                if let Some((_, last)) = t.iter_mut().last() {
                    let closing = last.decor().suffix().cloned();
                    last.decor_mut().set_suffix("");
                    if let Some(s) = closing {
                        v.decor_mut().set_suffix(s);
                    }
                }
                t.insert(key, v);
            }
            Cont::Array(a) => {
                let v = match raw_value(raw) {
                    Some(v) => v,
                    None => to_tv(value)?,
                };
                match pointer::index(key).filter(|i| *i < a.len()) {
                    Some(i) => a.insert(i, v),
                    None => a.push(v),
                }
            }
            Cont::Aot(a) => match to_item(value)? {
                Item::Table(t) => match pointer::index(key).filter(|i| *i < a.len()) {
                    Some(i) => a.insert(i, t),
                    None => a.push(t),
                },
                _ => {
                    return Err(pointer::bad(
                        &pointer::from_segments(parent),
                        "an array of tables can only hold tables",
                    ))
                }
            },
        }
        Ok(())
    }

    fn replace(
        &mut self,
        segs: &[String],
        value: &Value,
        raw: Option<&str>,
    ) -> Result<(), EditError> {
        let Some((last, parent)) = segs.split_last() else {
            return self.insert_root(value);
        };
        let restoring = self.restoring;
        let c = self.container(parent).ok_or_else(|| Self::missing(segs))?;
        match c {
            Cont::Table(t) => {
                let new = match raw_value(raw) {
                    Some(v) => Item::Value(v),
                    None => to_item_with(value, restoring)?,
                };
                let old_is_value = t.get(last).ok_or_else(|| Self::missing(segs))?.is_value();
                let mut new = new;
                if old_is_value != new.is_value() {
                    swap_kind(t, last, &mut new);
                }
                let slot = t.get_mut(last).ok_or_else(|| Self::missing(segs))?;
                replace_item(slot, new);
            }
            Cont::Inline(t) => {
                let new = match raw_value(raw) {
                    Some(v) => v,
                    None => to_tv(value)?,
                };
                let slot = t.get_mut(last).ok_or_else(|| Self::missing(segs))?;
                replace_value(slot, new);
            }
            Cont::Array(a) => {
                let new = match raw_value(raw) {
                    Some(v) => v,
                    None => to_tv(value)?,
                };
                let slot = pointer::index(last)
                    .and_then(|i| a.get_mut(i))
                    .ok_or_else(|| Self::missing(segs))?;
                replace_value(slot, new);
            }
            Cont::Aot(a) => {
                let Item::Table(new) = to_item(value)? else {
                    return Err(pointer::bad(
                        &pointer::from_segments(segs),
                        "an array of tables can only hold tables",
                    ));
                };
                let slot = pointer::index(last)
                    .and_then(|i| a.get_mut(i))
                    .ok_or_else(|| Self::missing(segs))?;
                replace_table(slot, new);
            }
        }
        Ok(())
    }

    fn remove(&mut self, segs: &[String]) -> Result<(), EditError> {
        let Some((last, parent)) = segs.split_last() else {
            return self.remove_root();
        };
        let c = self.container(parent).ok_or_else(|| Self::missing(segs))?;
        let last_of_aot = matches!(&c, Cont::Aot(a) if a.len() == 1);
        let gone = match c {
            Cont::Table(t) => {
                let removed = t.remove(last).is_some();
                // A table kenari made only to hold this key has no header while it is
                // empty and implicit, and would vanish: keep it as the empty table it is.
                if t.is_empty() && t.is_implicit() {
                    t.set_implicit(false);
                }
                removed
            }
            Cont::Inline(t) => {
                let was_last = t.iter().last().is_some_and(|(k, _)| k == last.as_str());
                let removed = t.remove(last);
                if let (true, Some(v)) = (was_last, &removed) {
                    if let (Some(s), Some((_, new_last))) =
                        (v.decor().suffix().cloned(), t.iter_mut().last())
                    {
                        new_last.decor_mut().set_suffix(s);
                    }
                }
                removed.is_some()
            }
            Cont::Array(a) => pointer::index(last)
                .filter(|i| *i < a.len())
                .map(|i| a.remove(i))
                .is_some(),
            Cont::Aot(a) => pointer::index(last)
                .filter(|i| *i < a.len())
                .map(|i| a.remove(i))
                .is_some(),
        };
        if !gone {
            return Err(Self::missing(segs));
        }
        if last_of_aot {
            // An empty array of tables has no spelling in TOML; the key stays as `[]`.
            if let Some((name, grandparent)) = parent.split_last() {
                if let Some(Cont::Table(t)) = self.container(grandparent) {
                    if let Some(item) = t.get_mut(name) {
                        *item = Item::Value(Tv::Array(Array::new()));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Swap in a new value but keep what surrounds the old one: indentation, the
/// trailing `# comment`, or for a table its header comments and its place in the file.
fn replace_item(slot: &mut Item, mut new: Item) {
    match (&*slot, &mut new) {
        (Item::Value(old), Item::Value(n)) => *n.decor_mut() = old.decor().clone(),
        (Item::Table(old), Item::Table(n)) => {
            *n.decor_mut() = old.decor().clone();
            n.set_position(old.position());
            n.set_implicit(old.is_implicit() && n.is_implicit());
        }
        (old, n) if !old.is_value() && !n.is_value() => {
            // `[t]` <-> `[[t]]`: the header comments stay with the (first) header.
            if let (Some(d), Some(first)) = (
                first_table(old).map(|t| (t.decor().clone(), t.position())),
                first_table_mut(n),
            ) {
                *first.decor_mut() = d.0;
                first.set_position(d.1);
            }
        }
        _ => {}
    }
    *slot = new;
}

fn first_table(i: &Item) -> Option<&Table> {
    match i {
        Item::Table(t) => Some(t),
        Item::ArrayOfTables(a) => a.get(0),
        _ => None,
    }
}

fn first_table_mut(i: &mut Item) -> Option<&mut Table> {
    match i {
        Item::Table(t) => Some(t),
        Item::ArrayOfTables(a) => a.get_mut(0),
        _ => None,
    }
}

/// A `key = value` becoming a `[table]`, or the reverse: the comment lines above it
/// move between the key (where `toml_edit` keeps them for values) and the header (where
/// it keeps them for tables), and the key forgets the spacing it had around its `=`.
fn swap_kind(t: &mut Table, key: &str, new: &mut Item) {
    let old_is_value = t.get(key).is_some_and(Item::is_value);
    if old_is_value {
        let prefix = t.key(key).and_then(|k| k.leaf_decor().prefix().cloned());
        if let (Some(p), Some(first)) = (prefix, first_table_mut(new)) {
            first.decor_mut().set_prefix(p);
        }
    } else {
        let prefix = t
            .get(key)
            .and_then(first_table)
            .and_then(|f| f.decor().prefix().cloned());
        if let Some(mut k) = t.key_mut(key) {
            // Back to `key = value`: the canonical spacing around `=`.
            *k.leaf_decor_mut() = Decor::new(prefix.unwrap_or_default(), " ");
        }
        return;
    }
    if let Some(mut k) = t.key_mut(key) {
        k.leaf_decor_mut().clear();
    }
}

fn replace_value(slot: &mut Tv, mut new: Tv) {
    *new.decor_mut() = slot.decor().clone();
    *slot = new;
}

fn replace_table(slot: &mut Table, mut new: Table) {
    *new.decor_mut() = slot.decor().clone();
    new.set_position(slot.position());
    *slot = new;
}
