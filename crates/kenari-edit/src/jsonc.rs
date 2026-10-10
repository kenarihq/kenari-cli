//! JSON and JSONC editing by splicing text at the spans `syntax` recorded.
//!
//! Every primitive (insert a member, replace a value, remove a member) has an exact
//! inverse: removal deletes precisely what insertion adds, including the separating
//! comma and line break. That is what makes `revert` byte-identical when nothing else
//! changed in between. What the edits mean (`Set`, `Merge`, ...) lives in `engine`.

use serde_json::Value;

use crate::engine::{self, Backend};
use crate::syntax::{self, Kind, Node};
use crate::{pointer, Applied, Drift, EditError};
use kenari_plan::{Edit, Format};

pub(crate) fn parse_value(format: Format, text: &str) -> Result<Value, EditError> {
    let root = parse_syntax(format, text)?;
    // An empty config file means "no settings", the same as `{}`.
    Ok(root.map_or_else(|| Value::Object(Default::default()), |n| n.to_value()))
}

fn parse_syntax(format: Format, text: &str) -> Result<Option<Node>, EditError> {
    syntax::parse(text, format == Format::Json)
        .map_err(|message| EditError::Parse { format, message })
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
    let applied = engine::apply(&mut ed, edits)?;
    Ok((ed.text, applied))
}

pub(crate) fn revert(format: Format, text: &str, applied: &Applied) -> Result<String, EditError> {
    let mut ed = Ed::new(format, text)?;
    engine::revert(&mut ed, applied)?;
    Ok(ed.text)
}

pub(crate) fn drifted(
    format: Format,
    text: &str,
    applied: &Applied,
    volatile: &[String],
) -> Result<Vec<Drift>, EditError> {
    engine::drifted(&parse_value(format, text)?, applied, volatile)
}

// ---- the backend --------------------------------------------------------------------

struct Ed {
    format: Format,
    text: String,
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
}

fn missing(segs: &[String]) -> EditError {
    pointer::bad(
        &pointer::from_segments(segs),
        "internal error: the node to edit is not in the document",
    )
}

impl Backend for Ed {
    fn snapshot(&self) -> Result<Option<Value>, EditError> {
        Ok(parse_syntax(self.format, &self.text)?.map(|n| n.to_value()))
    }

    fn raw(&self, segs: &[String]) -> Result<Option<String>, EditError> {
        let view = self.view()?;
        let Some(root) = &view.root else {
            return Ok(None);
        };
        Ok(find_path(root, segs).map(|p| {
            let n = node_at(root, &p);
            view.text[n.start..n.end].to_string()
        }))
    }

    /// Create the root value in a document that has none.
    fn insert_root(&mut self, value: &Value) -> Result<(), EditError> {
        let eol = syntax::eol_of(&self.text);
        let body = render_value(value, "", &Style::default_for(eol), false);
        let bom = if self.text.starts_with('\u{feff}') {
            "\u{feff}"
        } else {
            ""
        };
        if self.text.trim_start_matches('\u{feff}').trim().is_empty() {
            self.text = format!("{bom}{body}{eol}");
        } else {
            if !self.text.ends_with('\n') {
                self.text.push_str(eol);
            }
            self.text.push_str(&body);
            self.text.push_str(eol);
        }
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

    fn insert_child(
        &mut self,
        parent: &[String],
        key: &str,
        value: &Value,
        raw: Option<&str>,
    ) -> Result<(), EditError> {
        let view = self.view()?;
        let root = view.root.as_ref().ok_or_else(|| missing(parent))?;
        let path = find_path(root, parent).ok_or_else(|| missing(parent))?;
        let container = node_at(root, &path);
        let is_object = matches!(container.kind, Kind::Object(_));
        // In an array the element is appended and `key` is not used.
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
        Ok(())
    }

    fn replace(
        &mut self,
        segs: &[String],
        value: &Value,
        raw: Option<&str>,
    ) -> Result<(), EditError> {
        let view = self.view()?;
        let root = view.root.as_ref().ok_or_else(|| missing(segs))?;
        let path = find_path(root, segs).ok_or_else(|| missing(segs))?;
        let node = node_at(root, &path);
        let text = raw.map_or_else(|| view.render_at(segs, value), str::to_string);
        let splice = Splice {
            start: node.start,
            end: node.end,
            text,
        };
        self.splice(vec![splice]);
        Ok(())
    }

    fn remove(&mut self, segs: &[String]) -> Result<(), EditError> {
        let view = self.view()?;
        let root = view.root.as_ref().ok_or_else(|| missing(segs))?;
        let path = find_path(root, segs).ok_or_else(|| missing(segs))?;
        let Some((&idx, parent_path)) = path.split_last() else {
            return Err(missing(segs));
        };
        let parent = node_at(root, parent_path);
        let splices = remove_splices(view.text, parent, idx);
        self.splice(splices);
        Ok(())
    }

    fn empty_container_raw(&self, segs: &[String]) -> Result<Option<String>, EditError> {
        let view = self.view()?;
        Ok(view
            .root
            .as_ref()
            .and_then(|root| whitespace_container(root, segs, view.text))
            .map(|n| view.text[n.start..n.end].to_string()))
    }

    fn restore_empty_container(&mut self, segs: &[String], raw: &str) -> Result<(), EditError> {
        let view = self.view()?;
        let Some(node) = view
            .root
            .as_ref()
            .and_then(|root| whitespace_container(root, segs, view.text))
        else {
            // Something is in it now (or it is gone): the user's text is not ours to replace.
            return Ok(());
        };
        let same_kind = raw.as_bytes().first() == view.text.as_bytes().get(node.start);
        if same_kind {
            let splice = Splice {
                start: node.start,
                end: node.end,
                text: raw.to_string(),
            };
            self.splice(vec![splice]);
        }
        Ok(())
    }
}

/// The container at `segs` when it holds nothing but whitespace.
fn whitespace_container<'a>(root: &'a Node, segs: &[String], text: &str) -> Option<&'a Node> {
    let node = node_at(root, &find_path(root, segs)?);
    let empty = node.items().is_some_and(|items| items.is_empty())
        && text[node.start + 1..node.end - 1].trim().is_empty();
    empty.then_some(node)
}

/// The item indexes leading from the root to the node at `segs`, if it exists.
fn find_path(root: &Node, segs: &[String]) -> Option<Vec<usize>> {
    let mut node = root;
    let mut path = Vec::new();
    for seg in segs {
        let i = match &node.kind {
            Kind::Scalar(_) => return None,
            // The last of repeated keys wins, as in serde_json.
            Kind::Object(items) => items
                .iter()
                .rposition(|it| it.key.as_deref() == Some(seg.as_str()))?,
            Kind::Array(items) => pointer::index(seg).filter(|i| *i < items.len())?,
        };
        path.push(i);
        node = &node.items()?[i].node;
    }
    Some(path)
}

// ---- style, rendering and splice planning --------------------------------------------

fn node_at<'a>(root: &'a Node, path: &[usize]) -> &'a Node {
    let mut node = root;
    for &i in path {
        node = &node.items().expect("a path walks containers")[i].node;
    }
    node
}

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
    walk(root, 0, &mut |node, depth| {
        let Some(items) = node.items() else { return };
        for it in items {
            if unit.is_none() && syntax::leads_line(text, it.start) {
                let indent = syntax::line_indent(text, it.start);
                // A container at `depth` holds items nested `depth + 1` levels deep.
                let levels = depth + 1;
                let n = indent.len() / levels;
                if n >= 1 && n * levels == indent.len() {
                    unit = Some(indent[..n].to_string());
                }
            }
        }
        if tc.is_none() {
            if let Some(last) = items.last() {
                if text[node.start..last.start].contains('\n') {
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

fn walk(node: &Node, depth: usize, f: &mut impl FnMut(&Node, usize)) {
    f(node, depth);
    if let Some(items) = node.items() {
        for it in items {
            walk(&it.node, depth + 1, f);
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
        let Some(path) = find_path(root, segs) else {
            return render_value(value, "", &self.style, self.style.tc);
        };
        match path.split_last() {
            None => render_value(value, "", &self.style, self.style.tc),
            Some((&idx, parent_path)) => {
                let parent = node_at(root, parent_path);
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
                    items
                        .iter()
                        .map(Value::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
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
        if text[open..last.start].contains('\n') {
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
            Some(c) if has_next => {
                splices.push(del(it.start, syntax::skip_blanks_fwd(text, c + 1)))
            }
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
            .filter(|(i, _)| {
                !splices
                    .iter()
                    .any(|s| (s.start..s.end).contains(&(open + i)))
            })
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
