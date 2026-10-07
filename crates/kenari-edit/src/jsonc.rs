//! JSON and JSONC editing by splicing text at the spans `syntax` recorded.
//!
//! Every primitive (insert a member, replace a value, remove a member) has an exact
//! inverse: removal deletes precisely what insertion adds, including the separating
//! comma and line break. That is what makes `revert` byte-identical when nothing else
//! changed in between.

use serde_json::Value;

use crate::syntax::{self, Item, Kind, Node};
use crate::{pointer, Applied, Change, Drift, EditError};
use kenari_plan::{Edit, Format};

pub(crate) fn parse_value(format: Format, text: &str) -> Result<Value, EditError> {
    let root = parse_syntax(format, text)?;
    // An empty config file means "no settings", the same as `{}`.
    Ok(root.map_or_else(|| Value::Object(Default::default()), |n| n.to_value()))
}

fn parse_syntax(format: Format, text: &str) -> Result<Option<Node>, EditError> {
    syntax::parse(text, format == Format::Json).map_err(|message| EditError::Parse { format, message })
}

pub(crate) fn render(value: &Value) -> String {
    // Pretty JSON is valid JSONC. `serde_json::to_string_pretty` cannot fail on a Value.
    let mut s = serde_json::to_string_pretty(value).unwrap_or_default();
    s.push('\n');
    s
}

pub(crate) fn apply(
    format: Format,
    text: &str,
    edits: &[Edit],
) -> Result<(String, Applied), EditError> {
    let mut ed = Ed::new(format, text)?;
    let mut changes = Vec::new();
    for edit in edits {
        match edit {
            Edit::Set { pointer, value } => {
                let segs = pointer::parse(pointer)?;
                ed.set(&segs, value, &mut changes)?;
            }
            Edit::Merge { pointer, value } => ed.merge(pointer, value, &mut changes)?,
            Edit::Remove { pointer } => ed.remove(pointer, &mut changes)?,
            Edit::Upsert {
                pointer,
                key,
                value,
            } => ed.upsert(pointer, key, value, &mut changes)?,
        }
    }
    Ok((ed.text, Applied { changes }))
}

pub(crate) fn revert(format: Format, text: &str, applied: &Applied) -> Result<String, EditError> {
    let mut ed = Ed::new(format, text)?;
    for ch in applied.changes.iter().rev() {
        let segs = pointer::parse(&ch.pointer)?;
        let removal = is_removal(ch);
        let marker = is_marker(ch);
        let Some(segs) = ed.locate(&segs, &ch.written, removal)? else {
            continue;
        };
        let found = ed.find(&segs)?;
        match (&ch.previous, found) {
            (None, Some(node)) => {
                if !marker || node.is_empty_container {
                    ed.remove_at(&segs)?;
                }
            }
            (None, None) => {}
            (Some(prev), Some(_)) => {
                let text = restored_text(&ed, ch, prev, &segs)?;
                ed.replace_at(&segs, text)?;
            }
            (Some(prev), None) => {
                // The user deleted what we replaced; put the old value back where it
                // belongs if its parent is still there.
                if segs.is_empty() {
                    ed.insert_root(prev);
                } else {
                    let (parent, last) = segs.split_at(segs.len() - 1);
                    if ed.find(parent)?.is_some_and(|n| n.container) {
                        ed.insert_child(parent, &last[0], prev, ch.previous_raw.as_deref())?;
                    }
                }
            }
        }
    }
    Ok(ed.text)
}

pub(crate) fn drifted(
    format: Format,
    text: &str,
    applied: &Applied,
) -> Result<Vec<Drift>, EditError> {
    let doc = parse_value(format, text)?;
    let mut out = Vec::new();
    for ch in &applied.changes {
        if is_marker(ch) {
            continue;
        }
        let segs = pointer::parse(&ch.pointer)?;
        let current = doc.pointer(&ch.pointer).cloned();
        let removal = is_removal(ch);
        let drift = if removal {
            current.as_ref().is_some_and(|c| *c != Value::Null)
        } else if let Some(items) = array_parent(&doc, &segs) {
            // Array indexes shift when the user adds or removes elements, so look for
            // our element by content before calling it drifted.
            !items.iter().any(|e| *e == ch.written)
        } else {
            current.as_ref() != Some(&ch.written)
        };
        if drift {
            out.push(Drift {
                pointer: ch.pointer.clone(),
                written: ch.written.clone(),
                current,
            });
        }
    }
    Ok(out)
}

fn array_parent<'a>(doc: &'a Value, segs: &[String]) -> Option<&'a Vec<Value>> {
    let (last, parent) = segs.split_last()?;
    pointer::index(last)?;
    doc.pointer(&pointer::from_segments(parent))?.as_array()
}

/// A change that only records "kenari created this container as a parent". Revert
/// removes it again once it is empty.
pub(crate) fn is_marker(ch: &Change) -> bool {
    ch.previous.is_none()
        && match &ch.written {
            Value::Object(m) => m.is_empty(),
            Value::Array(a) => a.is_empty(),
            _ => false,
        }
}

/// A change made by `Edit::Remove`: it replaced something with nothing.
pub(crate) fn is_removal(ch: &Change) -> bool {
    ch.previous.is_some() && ch.written == Value::Null
}

fn restored_text(ed: &Ed, ch: &Change, prev: &Value, segs: &[String]) -> Result<String, EditError> {
    if let Some(raw) = &ch.previous_raw {
        return Ok(raw.clone());
    }
    let view = ed.view()?;
    Ok(view.render_at(segs, prev))
}

// ---- the editor ---------------------------------------------------------------------

struct Ed {
    format: Format,
    text: String,
}

/// What the editor needs to know about a node it located.
struct Found {
    container: bool,
    is_empty_container: bool,
}

struct Style {
    eol: &'static str,
    unit: String,
    /// Whether the document uses trailing commas where it spreads over several lines.
    tc: bool,
}

struct View<'a> {
    text: &'a str,
    root: Option<Node>,
    style: Style,
}

enum Res {
    Found(Vec<usize>),
    Missing,
    NoRoot,
    /// A scalar sits in the way at this depth.
    Blocked { depth: usize },
}

struct Splice {
    start: usize,
    end: usize,
    text: String,
}

impl Ed {
    fn new(format: Format, text: &str) -> Result<Self, EditError> {
        parse_syntax(format, text)?;
        Ok(Self {
            format,
            text: text.to_string(),
        })
    }

    fn view(&self) -> Result<View<'_>, EditError> {
        let root = parse_syntax(self.format, &self.text)?;
        let style = detect_style(&self.text, root.as_ref(), self.format == Format::Json);
        Ok(View {
            text: &self.text,
            root,
            style,
        })
    }

    fn splice(&mut self, mut splices: Vec<Splice>) {
        splices.sort_by_key(|s| std::cmp::Reverse(s.start));
        for s in splices {
            self.text.replace_range(s.start..s.end, &s.text);
        }
    }

    fn find(&self, segs: &[String]) -> Result<Option<Found>, EditError> {
        let view = self.view()?;
        Ok(match resolve(&view.root, segs, true)? {
            Res::Found(path) => {
                let node = node_at(view.root.as_ref(), &path);
                Some(Found {
                    container: node.is_container(),
                    is_empty_container: node.is_empty_container(),
                })
            }
            _ => None,
        })
    }

    /// For a pointer that ends in an array index, the element's index may have moved
    /// since kenari wrote it. Find it by content. `None` means it is gone.
    fn locate(
        &self,
        segs: &[String],
        written: &Value,
        removal: bool,
    ) -> Result<Option<Vec<String>>, EditError> {
        let Some((last, parent)) = segs.split_last() else {
            return Ok(Some(segs.to_vec()));
        };
        if pointer::index(last).is_none() {
            return Ok(Some(segs.to_vec()));
        }
        let view = self.view()?;
        let Res::Found(path) = resolve(&view.root, parent, true)? else {
            return Ok(Some(segs.to_vec()));
        };
        let Some(items) = node_at(view.root.as_ref(), &path).items() else {
            return Ok(Some(segs.to_vec()));
        };
        if !matches!(node_at(view.root.as_ref(), &path).kind, Kind::Array(_)) || removal {
            return Ok(Some(segs.to_vec()));
        }
        let at = pointer::index(last).unwrap_or(usize::MAX);
        let hit = if items.get(at).is_some_and(|i| i.node.to_value() == *written) {
            Some(at)
        } else {
            items.iter().position(|i| i.node.to_value() == *written)
        };
        Ok(hit.map(|i| {
            let mut s = parent.to_vec();
            s.push(i.to_string());
            s
        }))
    }

    // -- primitives ------------------------------------------------------------------

    /// Create the root value in a document that has none.
    fn insert_root(&mut self, value: &Value) {
        let eol = syntax::eol_of(&self.text);
        let body = render_value(value, "", &Style::default_for(eol), false);
        if self.text.trim().is_empty() {
            let bom = if self.text.starts_with('\u{feff}') {
                "\u{feff}"
            } else {
                ""
            };
            self.text = format!("{bom}{body}{eol}");
        } else {
            if !self.text.ends_with('\n') {
                self.text.push_str(eol);
            }
            self.text.push_str(&body);
            self.text.push_str(eol);
        }
    }

    /// Append `value` to the container at `parent` (`key` is the member name, or for
    /// an array an index equal to its length / `-`). `raw` is already-formatted
    /// text for the value, used when restoring what a user had.
    fn insert_child(
        &mut self,
        parent: &[String],
        key: &str,
        value: &Value,
        raw: Option<&str>,
    ) -> Result<String, EditError> {
        let view = self.view()?;
        let Res::Found(path) = resolve(&view.root, parent, false)? else {
            return Err(pointer::bad(
                &pointer::from_segments(parent),
                "cannot add a child here, the parent does not exist",
            ));
        };
        let container = node_at(view.root.as_ref(), &path);
        let is_object = matches!(container.kind, Kind::Object(_));
        let actual = if is_object {
            key.to_string()
        } else {
            container.items().map_or(0, <[Item]>::len).to_string()
        };
        let splices = insert_splices(
            view.text,
            container,
            is_object.then_some(key),
            value,
            raw,
            &view.style,
            self.format == Format::Json,
        );
        self.splice(splices);
        Ok(actual)
    }

    fn replace_at(&mut self, segs: &[String], new_text: String) -> Result<(), EditError> {
        let view = self.view()?;
        let Res::Found(path) = resolve(&view.root, segs, true)? else {
            return Ok(());
        };
        let node = node_at(view.root.as_ref(), &path);
        let (start, end) = (node.start, node.end);
        self.splice(vec![Splice {
            start,
            end,
            text: new_text,
        }]);
        Ok(())
    }

    fn remove_at(&mut self, segs: &[String]) -> Result<(), EditError> {
        let view = self.view()?;
        let Res::Found(path) = resolve(&view.root, segs, true)? else {
            return Ok(());
        };
        let Some((&idx, parent_path)) = path.split_last() else {
            return self.remove_root();
        };
        let parent = node_at(view.root.as_ref(), parent_path);
        let splices = remove_splices(view.text, parent, idx);
        self.splice(splices);
        Ok(())
    }

    fn remove_root(&mut self) -> Result<(), EditError> {
        let view = self.view()?;
        let Some(root) = &view.root else {
            return Ok(());
        };
        let (start, mut end) = (root.start, root.end);
        // Take back the line break `insert_root` added after the value.
        let rest = &self.text[end..];
        if rest == "\n" || rest == "\r\n" {
            end = self.text.len();
        }
        self.text.replace_range(start..end, "");
        Ok(())
    }

    // -- edits -----------------------------------------------------------------------

    /// Make sure every strict prefix of `segs` exists as a container, creating missing
    /// ones as empty objects.
    fn ensure_parents(
        &mut self,
        segs: &[String],
        changes: &mut Vec<Change>,
    ) -> Result<(), EditError> {
        for n in 0..segs.len() {
            self.ensure_container(&segs[..n], changes)?;
        }
        Ok(())
    }

    fn ensure_container(
        &mut self,
        segs: &[String],
        changes: &mut Vec<Change>,
    ) -> Result<(), EditError> {
        let view = self.view()?;
        match resolve(&view.root, segs, false)? {
            Res::Found(path) => {
                let node = node_at(view.root.as_ref(), &path);
                if !node.is_container() {
                    return Err(pointer::bad(
                        &pointer::from_segments(segs),
                        &format!(
                            "holds {}, not an object, so nothing can be added inside it; \
                             remove it or fix the file by hand",
                            node.kind_name()
                        ),
                    ));
                }
                Ok(())
            }
            Res::NoRoot => {
                self.insert_root(&empty_object());
                changes.push(marker_change(String::new()));
                Ok(())
            }
            Res::Missing => {
                let (last, parent) = segs.split_last().ok_or_else(|| {
                    pointer::bad("", "internal error: missing root with a path")
                })?;
                let actual = self.insert_child(parent, last, &empty_object(), None)?;
                let mut at = parent.to_vec();
                at.push(actual);
                changes.push(marker_change(pointer::from_segments(&at)));
                Ok(())
            }
            Res::Blocked { depth } => Err(blocked(segs, depth)),
        }
    }

    fn set(
        &mut self,
        segs: &[String],
        value: &Value,
        changes: &mut Vec<Change>,
    ) -> Result<(), EditError> {
        self.ensure_parents(segs, changes)?;
        let view = self.view()?;
        match resolve(&view.root, segs, false)? {
            Res::Found(path) => {
                let node = node_at(view.root.as_ref(), &path);
                let current = node.to_value();
                let raw = view.text[node.start..node.end].to_string();
                let new_text = (current != *value).then(|| view.render_at(segs, value));
                changes.push(Change {
                    pointer: pointer::from_segments(segs),
                    previous: Some(current),
                    previous_raw: Some(raw),
                    written: value.clone(),
                });
                if let Some(t) = new_text {
                    self.replace_at(segs, t)?;
                }
                Ok(())
            }
            Res::NoRoot => {
                self.insert_root(value);
                changes.push(Change {
                    pointer: String::new(),
                    previous: None,
                    previous_raw: None,
                    written: value.clone(),
                });
                Ok(())
            }
            Res::Missing => {
                let (last, parent) = segs.split_last().ok_or_else(|| {
                    pointer::bad("", "internal error: missing root with a path")
                })?;
                let actual = self.insert_child(parent, last, value, None)?;
                let mut at = parent.to_vec();
                at.push(actual);
                changes.push(Change {
                    pointer: pointer::from_segments(&at),
                    previous: None,
                    previous_raw: None,
                    written: value.clone(),
                });
                Ok(())
            }
            Res::Blocked { depth } => Err(blocked(segs, depth)),
        }
    }

    fn merge(
        &mut self,
        pointer_str: &str,
        value: &Value,
        changes: &mut Vec<Change>,
    ) -> Result<(), EditError> {
        let Value::Object(obj) = value else {
            return Err(pointer::bad(
                pointer_str,
                &format!(
                    "merge needs an object, got {}; use set for other values",
                    syntax::value_kind(value)
                ),
            ));
        };
        let segs = pointer::parse(pointer_str)?;
        self.ensure_parents(&segs, changes)?;
        let view = self.view()?;
        match resolve(&view.root, &segs, false)? {
            Res::Found(path) => {
                let node = node_at(view.root.as_ref(), &path);
                if !matches!(node.kind, Kind::Object(_)) {
                    return Err(pointer::bad(
                        pointer_str,
                        &format!(
                            "holds {}, not an object, so it cannot be merged into; use set to replace it",
                            node.kind_name()
                        ),
                    ));
                }
            }
            _ => self.ensure_container(&segs, changes)?,
        }
        self.merge_object(&segs, obj, changes)
    }

    fn merge_object(
        &mut self,
        segs: &[String],
        obj: &serde_json::Map<String, Value>,
        changes: &mut Vec<Change>,
    ) -> Result<(), EditError> {
        for (k, v) in obj {
            let mut child = segs.to_vec();
            child.push(k.clone());
            let Value::Object(sub) = v else {
                self.set(&child, v, changes)?;
                continue;
            };
            let view = self.view()?;
            let existing_is_object = match resolve(&view.root, &child, false)? {
                Res::Found(path) => Some(matches!(
                    node_at(view.root.as_ref(), &path).kind,
                    Kind::Object(_)
                )),
                _ => None,
            };
            drop(view);
            match existing_is_object {
                Some(true) => {}
                // Something that is not an object is in the way: replace it.
                Some(false) => {
                    self.set(&child, v, changes)?;
                    continue;
                }
                None => self.ensure_container(&child, changes)?,
            }
            self.merge_object(&child, sub, changes)?;
        }
        Ok(())
    }

    fn remove(&mut self, pointer_str: &str, changes: &mut Vec<Change>) -> Result<(), EditError> {
        let segs = pointer::parse(pointer_str)?;
        if segs.is_empty() {
            return Err(pointer::bad(
                pointer_str,
                "cannot remove the whole document; delete the file instead",
            ));
        }
        let view = self.view()?;
        let Res::Found(path) = resolve(&view.root, &segs, true)? else {
            return Ok(());
        };
        let node = node_at(view.root.as_ref(), &path);
        changes.push(Change {
            pointer: pointer::from_segments(&segs),
            previous: Some(node.to_value()),
            previous_raw: Some(view.text[node.start..node.end].to_string()),
            written: Value::Null,
        });
        drop(view);
        self.remove_at(&segs)
    }

    fn upsert(
        &mut self,
        pointer_str: &str,
        key: &str,
        value: &Value,
        changes: &mut Vec<Change>,
    ) -> Result<(), EditError> {
        let id = value.get(key).filter(|_| value.is_object()).cloned();
        let Some(id) = id else {
            return Err(pointer::bad(
                pointer_str,
                &format!("upsert needs an object with a \"{key}\" field to match on"),
            ));
        };
        let segs = pointer::parse(pointer_str)?;
        self.ensure_parents(&segs, changes)?;
        let view = self.view()?;
        let array_path = match resolve(&view.root, &segs, false)? {
            Res::Found(path) => {
                let node = node_at(view.root.as_ref(), &path);
                if !matches!(node.kind, Kind::Array(_)) {
                    return Err(pointer::bad(
                        pointer_str,
                        &format!(
                            "holds {}, not an array, so elements cannot be upserted into it",
                            node.kind_name()
                        ),
                    ));
                }
                true
            }
            _ => false,
        };
        drop(view);
        if !array_path {
            if segs.is_empty() {
                self.insert_root(&Value::Array(Vec::new()));
                changes.push(marker_change(String::new()));
            } else {
                let (last, parent) = segs.split_at(segs.len() - 1);
                let actual = self.insert_child(parent, &last[0], &Value::Array(Vec::new()), None)?;
                let mut at = parent.to_vec();
                at.push(actual);
                changes.push(marker_change(pointer::from_segments(&at)));
            }
        }
        let view = self.view()?;
        let Res::Found(path) = resolve(&view.root, &segs, false)? else {
            return Err(pointer::bad(pointer_str, "internal error: array vanished"));
        };
        let array = node_at(view.root.as_ref(), &path);
        let items = array.items().unwrap_or_default();
        let hit = items.iter().position(|it| {
            it.node.to_value().get(key).is_some_and(|v| *v == id)
        });
        match hit {
            Some(i) => {
                let mut elem = segs.clone();
                elem.push(i.to_string());
                let node = &items[i].node;
                let current = node.to_value();
                let raw = view.text[node.start..node.end].to_string();
                let new_text = (current != *value).then(|| view.render_at(&elem, value));
                changes.push(Change {
                    pointer: pointer::from_segments(&elem),
                    previous: Some(current),
                    previous_raw: Some(raw),
                    written: value.clone(),
                });
                drop(view);
                if let Some(t) = new_text {
                    self.replace_at(&elem, t)?;
                }
            }
            None => {
                let len = items.len();
                drop(view);
                self.insert_child(&segs, "-", value, None)?;
                let mut elem = segs.clone();
                elem.push(len.to_string());
                changes.push(Change {
                    pointer: pointer::from_segments(&elem),
                    previous: None,
                    previous_raw: None,
                    written: value.clone(),
                });
            }
        }
        Ok(())
    }
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

fn marker_change(pointer: String) -> Change {
    Change {
        pointer,
        previous: None,
        previous_raw: None,
        written: empty_object(),
    }
}

fn blocked(segs: &[String], depth: usize) -> EditError {
    pointer::bad(
        &pointer::from_segments(&segs[..depth]),
        "holds a value that is not an object or array, so nothing can be added inside it",
    )
}

// ---- resolving pointers ---------------------------------------------------------------

/// Walk `segs` from the root. `lenient` turns an out-of-range array index into
/// `Missing` instead of an error (removal and revert treat "not there" as done).
fn resolve(root: &Option<Node>, segs: &[String], lenient: bool) -> Result<Res, EditError> {
    let Some(root) = root else {
        return Ok(Res::NoRoot);
    };
    let mut node = root;
    let mut path = Vec::new();
    for (depth, seg) in segs.iter().enumerate() {
        match &node.kind {
            Kind::Scalar(_) => return Ok(Res::Blocked { depth }),
            Kind::Object(items) => {
                // The last of repeated keys wins, as in serde_json.
                match items
                    .iter()
                    .rposition(|it| it.key.as_deref() == Some(seg.as_str()))
                {
                    Some(i) => {
                        path.push(i);
                        node = &items[i].node;
                    }
                    None => return Ok(Res::Missing),
                }
            }
            Kind::Array(items) => {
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
                    std::cmp::Ordering::Less => {
                        path.push(i);
                        node = &items[i].node;
                    }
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
        }
    }
    Ok(Res::Found(path))
}

fn node_at<'a>(root: Option<&'a Node>, path: &[usize]) -> &'a Node {
    let mut node = root.expect("a path implies a root");
    for &i in path {
        node = &node.items().expect("a path walks containers")[i].node;
    }
    node
}

// ---- style, rendering and splice planning --------------------------------------------

impl Style {
    fn default_for(eol: &'static str) -> Self {
        Self {
            eol,
            unit: "  ".to_string(),
            tc: false,
        }
    }
}

fn detect_style(text: &str, root: Option<&Node>, strict: bool) -> Style {
    let mut style = Style::default_for(syntax::eol_of(text));
    let Some(root) = root else { return style };
    let mut unit = None;
    let mut tc = None;
    walk(text, root, 0, &mut |node, depth| {
        let Some(items) = node.items() else { return };
        for it in items {
            if unit.is_none() && syntax::eol_before(text, it.start).is_some() {
                let indent = syntax::line_indent(text, it.start);
                // A container at `depth` holds items nested `depth + 1` levels deep.
                let levels = depth + 1;
                let n = indent.len() / levels;
                if n >= 1 && indent.len() % levels == 0 {
                    unit = Some(indent[..n].to_string());
                }
            }
        }
        if tc.is_none() {
            if let Some(last) = items.last() {
                if syntax::eol_before(text, last.start).is_some() {
                    tc = Some(last.comma.is_some());
                }
            }
        }
    });
    if let Some(u) = unit {
        style.unit = u;
    }
    style.tc = !strict && tc.unwrap_or(false);
    style
}

fn walk(text: &str, node: &Node, depth: usize, f: &mut impl FnMut(&Node, usize)) {
    f(node, depth);
    if let Some(items) = node.items() {
        for it in items {
            walk(text, &it.node, depth + 1, f);
        }
    }
}

impl View<'_> {
    /// Render `value` for the slot at `segs`: indented to that slot's line, with
    /// trailing commas matching its container.
    fn render_at(&self, segs: &[String], value: &Value) -> String {
        let Some(root) = &self.root else {
            return render_value(value, "", &self.style, false);
        };
        let Ok(Res::Found(path)) = resolve(&self.root, segs, true) else {
            return render_value(value, "", &self.style, self.style.tc);
        };
        match path.split_last() {
            None => render_value(value, "", &self.style, self.style.tc),
            Some((&idx, parent_path)) => {
                let parent = node_at(Some(root), parent_path);
                let items = parent.items().unwrap_or_default();
                let base = syntax::line_indent(self.text, items[idx].start);
                let tc = items.last().is_some_and(|l| l.comma.is_some());
                render_value(value, base, &self.style, tc)
            }
        }
    }
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn render_value(value: &Value, base: &str, style: &Style, tc: bool) -> String {
    match value {
        Value::Object(map) if !map.is_empty() => {
            let inner = format!("{base}{}", style.unit);
            let n = map.len();
            let mut out = String::from("{");
            for (i, (k, v)) in map.iter().enumerate() {
                out.push_str(style.eol);
                out.push_str(&inner);
                out.push_str(&json_str(k));
                out.push_str(": ");
                out.push_str(&render_value(v, &inner, style, tc));
                if i + 1 < n || tc {
                    out.push(',');
                }
            }
            out.push_str(style.eol);
            out.push_str(base);
            out.push('}');
            out
        }
        Value::Array(items) if !items.is_empty() => {
            let scalars = items.iter().all(|v| !v.is_object() && !v.is_array());
            if scalars {
                let line = format!(
                    "[{}]",
                    items.iter().map(Value::to_string).collect::<Vec<_>>().join(", ")
                );
                if base.len() + line.chars().count() <= 80 {
                    return line;
                }
            }
            let inner = format!("{base}{}", style.unit);
            let n = items.len();
            let mut out = String::from("[");
            for (i, v) in items.iter().enumerate() {
                out.push_str(style.eol);
                out.push_str(&inner);
                out.push_str(&render_value(v, &inner, style, tc));
                if i + 1 < n || tc {
                    out.push(',');
                }
            }
            out.push_str(style.eol);
            out.push_str(base);
            out.push(']');
            out
        }
        other => other.to_string(),
    }
}

/// Plan the text to add one item at the end of `container`.
fn insert_splices(
    text: &str,
    container: &Node,
    key: Option<&str>,
    value: &Value,
    raw: Option<&str>,
    style: &Style,
    strict: bool,
) -> Vec<Splice> {
    let items = container.items().unwrap_or_default();
    let open = container.start;
    let close = container.end - 1;
    let eol = style.eol;
    let body = |base: &str, tc: bool| -> String {
        let v = raw.map_or_else(|| render_value(value, base, style, tc), str::to_string);
        match key {
            Some(k) => format!("{}: {v}", json_str(k)),
            None => v,
        }
    };

    if let Some(last) = items.last() {
        let end = last.node.end;
        if syntax::eol_before(text, last.start).is_some() {
            let indent = syntax::line_indent(text, last.start);
            let tc = last.comma.is_some();
            let line = format!("{eol}{indent}{}", body(indent, tc));
            return match last.comma {
                Some(c) => {
                    let at = syntax::line_end_after(text, c + 1);
                    vec![Splice {
                        start: at,
                        end: at,
                        text: format!("{line},"),
                    }]
                }
                None => {
                    let at = syntax::line_end_after(text, end);
                    if at == end {
                        vec![Splice {
                            start: end,
                            end,
                            text: format!(",{line}"),
                        }]
                    } else {
                        vec![
                            Splice {
                                start: end,
                                end,
                                text: ",".to_string(),
                            },
                            Splice {
                                start: at,
                                end: at,
                                text: line,
                            },
                        ]
                    }
                }
            };
        }
        // The container is written on one line: stay on it.
        let base = syntax::line_indent(text, open);
        return match last.comma {
            Some(c) => vec![Splice {
                start: c + 1,
                end: c + 1,
                text: format!(" {},", body(base, false)),
            }],
            None => vec![Splice {
                start: end,
                end,
                text: format!(", {}", body(base, false)),
            }],
        };
    }

    let outer = syntax::line_indent(text, open);
    let indent = format!("{outer}{}", style.unit);
    let tc = style.tc && !strict;
    let comma = if tc { "," } else { "" };
    let interior = &text[open + 1..close];
    if interior.trim().is_empty() {
        vec![Splice {
            start: open + 1,
            end: close,
            text: format!("{eol}{indent}{}{comma}{eol}{outer}", body(&indent, tc)),
        }]
    } else {
        // Only comments inside: keep them where they are, add ours before them.
        let at = syntax::line_end_after(text, open + 1);
        vec![Splice {
            start: at,
            end: at,
            text: format!("{eol}{indent}{}{comma}", body(&indent, tc)),
        }]
    }
}

/// Plan the deletion of item `idx` of `container`, the exact inverse of
/// `insert_splices` for the item it appended.
fn remove_splices(text: &str, container: &Node, idx: usize) -> Vec<Splice> {
    let items = container.items().unwrap_or_default();
    let it = &items[idx];
    let has_prev = idx > 0;
    let has_next = idx + 1 < items.len();
    let end = it.node.end;
    let mut splices = Vec::new();

    if let Some(lead) = syntax::eol_before(text, it.start) {
        // The item has its own line: take the line break before it and any
        // comment trailing it on that line.
        match it.comma {
            Some(c) => splices.push(del(lead, syntax::line_end_after(text, c + 1))),
            None => {
                if has_prev {
                    if let Some(pc) = items[idx - 1].comma {
                        splices.push(del(pc, pc + 1));
                    }
                }
                splices.push(del(lead, syntax::line_end_after(text, end)));
            }
        }
    } else {
        match it.comma {
            Some(c) if has_next => splices.push(del(it.start, syntax::skip_blanks_fwd(text, c + 1))),
            Some(c) => splices.push(del(syntax::skip_blanks_back(text, it.start), c + 1)),
            None => {
                if has_prev {
                    if let Some(pc) = items[idx - 1].comma {
                        splices.push(del(pc, pc + 1));
                    }
                    splices.push(del(syntax::skip_blanks_back(text, it.start), end));
                } else {
                    splices.push(del(it.start, end));
                }
            }
        }
    }

    if !has_prev && !has_next {
        // The container is left holding only whitespace: close it up again, which
        // is how an empty `{}` that we filled comes back.
        let (open, close) = (container.start + 1, container.end - 1);
        let kept: String = text[open..close]
            .char_indices()
            .filter(|(i, _)| !splices.iter().any(|s| (s.start..s.end).contains(&(open + i))))
            .map(|(_, c)| c)
            .collect();
        if kept.trim().is_empty() {
            return vec![del(open, close)];
        }
    }
    splices
}

fn del(start: usize, end: usize) -> Splice {
    Splice {
        start,
        end,
        text: String::new(),
    }
}
