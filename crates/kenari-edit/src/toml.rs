//! TOML editing on top of `toml_edit`, which keeps comments, key order, spacing and
//! line endings of everything it does not touch. Pointer segments are table keys and
//! inline-table keys; the engine reaches arrays (arrays of tables included) only for an
//! upsert, by the index it has just looked the element up at.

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
        .map_err(|e| parse_err(describe(text, &e)))
}

/// `line L column C: message`, built from the error's span and message only.
/// `TomlError`'s own `Display` quotes the offending source line, and a config file can
/// hold a key on that line.
fn describe(text: &str, e: &toml_edit::TomlError) -> String {
    let Some(span) = e.span() else {
        return e.message().to_string();
    };
    let before = text.get(..span.start).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("line {line} column {col}: {}", e.message())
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

pub(crate) fn drifted(
    text: &str,
    applied: &Applied,
    volatile: &[String],
) -> Result<Vec<Drift>, EditError> {
    engine::drifted(&parse(text)?, applied, volatile)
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
    match v {
        Value::Object(map) => Ok(Item::Table(to_table(map)?)),
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_object) => {
            let mut aot = ArrayOfTables::new();
            for i in items {
                if let Value::Object(m) = i {
                    aot.push(to_table(m)?);
                }
            }
            Ok(Item::ArrayOfTables(aot))
        }
        other => Ok(Item::Value(to_tv(other)?)),
    }
}

fn to_table(map: &Map<String, Value>) -> Result<Table, EditError> {
    let mut t = Table::new();
    for (k, v) in map {
        t.insert(k, to_item(v)?);
    }
    // A table that only holds sub-tables needs no header of its own: `[a.b]` says it all.
    t.set_implicit(!map.is_empty() && t.iter().all(|(_, i)| !i.is_value()));
    Ok(t)
}

// ---- the backend --------------------------------------------------------------------

struct Ed {
    doc: DocumentMut,
    /// Set while reverting: values come back from their JSON form, where an array of
    /// objects may have been an inline array in the file, so they are always written as
    /// inline values, never as `[table]` or `[[x]]` sections.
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

/// A read-only view of a node, to ask questions without cloning the document.
#[derive(Clone, Copy)]
enum Node<'a> {
    /// The root, or one entry of an array of tables.
    Table(&'a Table),
    Item(&'a Item),
    Value(&'a Tv),
}

fn step<'a>(n: Node<'a>, seg: &str) -> Option<Node<'a>> {
    match n {
        Node::Table(t) | Node::Item(Item::Table(t)) => t.get(seg).map(Node::Item),
        Node::Item(Item::Value(v)) | Node::Value(v) => match v {
            Tv::InlineTable(t) => t.get(seg).map(Node::Value),
            Tv::Array(a) => a.get(pointer::index(seg)?).map(Node::Value),
            _ => None,
        },
        Node::Item(Item::ArrayOfTables(a)) => a.get(pointer::index(seg)?).map(Node::Table),
        Node::Item(Item::None) => None,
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

    fn node(&self, segs: &[String]) -> Option<Node<'_>> {
        let mut cur = Node::Table(self.doc.as_table());
        for seg in segs {
            cur = step(cur, seg)?;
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

/// The value to write: the user's own text when revert has it, else rendered.
fn inline_value(raw: Option<&str>, value: &Value) -> Result<Tv, EditError> {
    match raw_value(raw) {
        Some(v) => Ok(v),
        None => to_tv(value),
    }
}

/// A value with its surrounding whitespace and comments removed, as the file spells it.
fn bare(v: &Tv) -> String {
    let mut v = v.clone();
    *v.decor_mut() = Decor::default();
    v.to_string()
}

fn dotted(n: Node<'_>) -> bool {
    match n {
        Node::Table(t) | Node::Item(Item::Table(t)) => t.is_dotted(),
        Node::Item(Item::Value(Tv::InlineTable(t))) | Node::Value(Tv::InlineTable(t)) => {
            t.is_dotted()
        }
        _ => false,
    }
}

impl Backend for Ed {
    fn snapshot(&self) -> Result<Option<Value>, EditError> {
        Ok(Some(table_value(self.doc.as_table())))
    }

    fn raw(&self, segs: &[String]) -> Result<Option<String>, EditError> {
        Ok(match self.node(segs) {
            Some(Node::Item(Item::Value(v)) | Node::Value(v)) => Some(bare(v)),
            _ => None,
        })
    }

    fn restoring(&mut self, on: bool) {
        self.restoring = on;
    }

    fn check_inside(&self, container: &[String]) -> Result<(), EditError> {
        let mut cur = Node::Table(self.doc.as_table());
        for (i, seg) in container.iter().enumerate() {
            let Some(next) = step(cur, seg) else {
                return Ok(());
            };
            if dotted(next) {
                return Err(pointer::bad(
                    &pointer::from_segments(&container[..=i]),
                    "is a dotted-key table (written like `a.b = 1`), which kenari does not \
                     edit because its parent cannot be restored. Rewrite it as a [table] or \
                     an inline table first",
                ));
            }
            cur = next;
        }
        Ok(())
    }

    fn is_table(&self, segs: &[String]) -> bool {
        !segs.is_empty()
            && matches!(
                self.node(segs),
                Some(Node::Table(_) | Node::Item(Item::Table(_) | Item::ArrayOfTables(_)))
            )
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
                    None if restoring => Item::Value(to_tv(value)?),
                    None => to_item(value)?,
                };
                // A table kenari made for a child to live in needs no header of its
                // own once the child is a table with a header.
                if t.is_empty() && t.position().is_none() && !t.is_implicit() && !item.is_value() {
                    t.set_implicit(true);
                }
                t.insert(key, item);
            }
            Cont::Inline(t) => {
                let mut v = inline_value(raw, value)?;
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
            Cont::Array(a) => a.push(inline_value(raw, value)?),
            Cont::Aot(a) => match to_item(value)? {
                Item::Table(t) => a.push(t),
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
        let c = self.container(parent).ok_or_else(|| Self::missing(segs))?;
        match c {
            Cont::Table(t) => {
                let new = inline_value(raw, value)?;
                match t.get_mut(last).ok_or_else(|| Self::missing(segs))? {
                    Item::Value(slot) => replace_value(slot, new),
                    // Only revert gets here, when the user has since turned the value
                    // into a table: the old value goes back in its place.
                    other => *other = Item::Value(new),
                }
            }
            Cont::Inline(t) => {
                let new = inline_value(raw, value)?;
                let slot = t.get_mut(last).ok_or_else(|| Self::missing(segs))?;
                replace_value(slot, new);
            }
            Cont::Array(a) => {
                let new = inline_value(raw, value)?;
                let slot = pointer::index(last)
                    .and_then(|i| a.get_mut(i))
                    .ok_or_else(|| Self::missing(segs))?;
                replace_value(slot, new);
            }
            Cont::Aot(_) => {
                return Err(pointer::bad(
                    &pointer::from_segments(segs),
                    "an entry of an array of tables cannot be replaced exactly",
                ))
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
            Cont::Table(t) => t.remove(last).is_some(),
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

/// Swap in a new value but keep what surrounds the old one: indentation and the
/// trailing `# comment`.
fn replace_value(slot: &mut Tv, mut new: Tv) {
    *new.decor_mut() = slot.decor().clone();
    *slot = new;
}
