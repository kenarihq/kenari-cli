//! JSON and JSONC editing by splicing text at the spans `syntax` recorded.
//!
//! Every primitive (insert a member, replace a value, remove a member) has an exact
//! inverse: removal deletes precisely what insertion adds, including the separating
//! comma and line break. That is what makes `revert` byte-identical when nothing else
//! changed in between. What the edits mean (`Set`, `Merge`, ...) lives in `engine`.

use serde_json::Value;

use crate::engine::{self, Backend, Batch};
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
            &[Member {
                key: is_object.then_some(key),
                value,
                raw,
            }],
            &view.style,
            self.format == Format::Json,
        );
        self.splice(splices);
        Ok(())
    }

    fn batches_merges(&self) -> bool {
        true
    }

    fn removes_whole_subtrees(&self) -> bool {
        true
    }

    fn raws(&self, paths: &[Vec<String>]) -> Result<Vec<Option<String>>, EditError> {
        let view = self.view()?;
        let Some(root) = &view.root else {
            return Ok(vec![None; paths.len()]);
        };
        Ok(paths
            .iter()
            .map(|segs| {
                find_path(root, segs).map(|p| {
                    let n = node_at(root, &p);
                    view.text[n.start..n.end].to_string()
                })
            })
            .collect())
    }

    /// One reading of the text, every splice planned against it, one write.
    fn apply_batch(&mut self, batch: Batch) -> Result<(), EditError> {
        let view = self.view()?;
        let root = view.root.as_ref().ok_or_else(|| missing(&[]))?;
        let mut splices = Vec::new();
        for (segs, value) in &batch.replaces {
            let path = find_path(root, segs).ok_or_else(|| missing(segs))?;
            let node = node_at(root, &path);
            splices.push(Splice {
                start: node.start,
                end: node.end,
                text: view.render_at(segs, value),
            });
        }
        for (parent, members) in &batch.inserts {
            let path = find_path(root, parent).ok_or_else(|| missing(parent))?;
            let container = node_at(root, &path);
            let members: Vec<Member<'_>> = members
                .iter()
                .map(|(key, value)| Member {
                    key: Some(key.as_str()),
                    value,
                    raw: None,
                })
                .collect();
            splices.extend(insert_splices(
                view.text,
                container,
                &members,
                &view.style,
                self.format == Format::Json,
            ));
        }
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

/// One item to add to a container: an object member (`key`), or an array element (none).
struct Member<'a> {
    key: Option<&'a str>,
    value: &'a Value,
    /// Source text to use instead of rendering `value`.
    raw: Option<&'a str>,
}

/// Plan the text to add `members`, in order, at the end of `container`. Adding several is
/// exactly adding them one after another (each new last item is laid out like the one before
/// it), worked out against one reading of the text.
fn insert_splices(
    text: &str,
    container: &Node,
    members: &[Member<'_>],
    style: &Style,
    strict: bool,
) -> Vec<Splice> {
    let items = container.items().unwrap_or_default();
    let open = container.start;
    let close = container.end - 1;
    let eol = style.eol;
    let body = |m: &Member<'_>, base: &str, tc: bool| -> String {
        let v = m
            .raw
            .map_or_else(|| render_value(m.value, base, style, tc), str::to_string);
        match m.key {
            Some(k) => format!("{}: {v}", json_str(k)),
            None => v,
        }
    };

    if let Some(last) = items.last() {
        let end = last.node.end;
        if text[open..last.start].contains('\n') {
            let indent = syntax::line_indent(text, last.start);
            let tc = last.comma.is_some();
            let lines: Vec<String> = members
                .iter()
                .map(|m| format!("{eol}{indent}{}", body(m, indent, tc)))
                .collect();
            return match last.comma {
                Some(c) => {
                    let at = syntax::line_end_after(text, c + 1);
                    let text: String = lines.iter().map(|line| format!("{line},")).collect();
                    vec![Splice {
                        start: at,
                        end: at,
                        text,
                    }]
                }
                None => {
                    let at = syntax::line_end_after(text, end);
                    let lines = lines.join(",");
                    if at == end {
                        vec![Splice {
                            start: end,
                            end,
                            text: format!(",{lines}"),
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
                                text: lines,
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
                text: members
                    .iter()
                    .map(|m| format!(" {},", body(m, base, false)))
                    .collect(),
            }],
            None => vec![Splice {
                start: end,
                end,
                text: members
                    .iter()
                    .map(|m| format!(", {}", body(m, base, false)))
                    .collect(),
            }],
        };
    }

    let outer = syntax::line_indent(text, open);
    let indent = format!("{outer}{}", style.unit);
    let tc = style.tc && !strict;
    let comma = if tc { "," } else { "" };
    // Each member on its own line; without trailing commas the ones after the first are
    // joined to the one before by a comma.
    let list: String = members
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let join = if i > 0 && !tc { "," } else { "" };
            format!("{join}{eol}{indent}{}{comma}", body(m, &indent, tc))
        })
        .collect();
    let interior = &text[open + 1..close];
    if interior.trim().is_empty() {
        vec![Splice {
            start: open + 1,
            end: close,
            text: format!("{list}{eol}{outer}"),
        }]
    } else {
        // Only comments inside: keep them where they are, add ours before them.
        let at = syntax::line_end_after(text, open + 1);
        vec![Splice {
            start: at,
            end: at,
            text: list,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Adding members one at a time, each against the text the one before left.
    fn one_at_a_time(format: Format, text: &str, members: &[(&str, Value)]) -> String {
        let mut ed = Ed::new(format, text).unwrap();
        for (key, value) in members {
            ed.insert_child(&[], key, value, None).unwrap();
        }
        ed.text
    }

    /// The same members, planned against one reading of the text.
    fn in_one_pass(format: Format, text: &str, members: &[(&str, Value)]) -> String {
        let mut ed = Ed::new(format, text).unwrap();
        let batch = Batch {
            replaces: Vec::new(),
            inserts: vec![(
                Vec::new(),
                members
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            )],
        };
        ed.apply_batch(batch).unwrap();
        ed.text
    }

    // Several members added at the end of an object are exactly those members added one
    // after another (M4-6), in every layout a container has, apart from a compact object
    // that receives a multi-line value (the one pass keeps it compact).
    #[test]
    fn adding_members_in_one_pass_is_adding_them_one_at_a_time() {
        let containers = [
            "{}",
            "{\n}",
            "{\r\n}\r\n",
            "{ }",
            "{\n  // only a comment\n}",
            "{\n  \"a\": 1\n}",
            "{\n  \"a\": 1,\n}",
            "{\n  \"a\": 1, // trailing comment\n  \"b\": 2\n}",
            "{\n  \"a\": 1, // trailing comment\n}",
            "{\n    \"a\": 1,\n    \"b\": { \"c\": 2 }\n}\n",
            "{\r\n\t\"a\": 1,\r\n\t\"b\": 2\r\n}\r\n",
            "{\"a\": 1}",
            "{\"a\": 1,}",
            "{ \"a\": 1, \"b\": 2 }",
            "// head\n{\n  \"a\": 1\n}\n// tail\n",
        ];
        let sets: [Vec<(&str, Value)>; 4] = [
            vec![("n", json!(1))],
            vec![
                ("n", json!(1)),
                ("o", json!({"x": [1, 2], "y": {"z": null}})),
            ],
            vec![
                ("p", json!({"k": {"deep": 1}})),
                ("q", json!("s")),
                ("r", json!([{"a": 1}, {"b": 2}])),
                ("t", json!({})),
            ],
            vec![
                ("a2", json!(true)),
                ("b2", json!(false)),
                ("c2", json!(null)),
            ],
        ];
        let mut compared = 0;
        for format in [Format::Jsonc, Format::Json] {
            for text in containers {
                // Strict JSON has no comments and no trailing commas.
                if format == Format::Json
                    && (text.contains("//") || text.contains(",\n}") || text.contains(",}"))
                {
                    continue;
                }
                for members in &sets {
                    let compact = text.starts_with("{\"") || text.starts_with("{ \"");
                    let multi_line = members.iter().any(|(_, v)| match v {
                        Value::Object(m) => !m.is_empty(),
                        Value::Array(a) => a.iter().any(|x| x.is_object()),
                        _ => false,
                    });
                    if compact && multi_line {
                        continue;
                    }
                    assert_eq!(
                        in_one_pass(format, text, members),
                        one_at_a_time(format, text, members),
                        "{format:?} {text:?} + {members:?}"
                    );
                    compared += 1;
                }
            }
        }
        assert!(compared > 80, "{compared}");
    }

    /// An `Ed` that reverts leaf by leaf, as every revert did before M4-6.
    struct LeafByLeaf(Ed);

    impl Backend for LeafByLeaf {
        fn snapshot(&self) -> Result<Option<Value>, EditError> {
            self.0.snapshot()
        }
        fn raw(&self, segs: &[String]) -> Result<Option<String>, EditError> {
            self.0.raw(segs)
        }
        fn insert_root(&mut self, value: &Value) -> Result<(), EditError> {
            self.0.insert_root(value)
        }
        fn remove_root(&mut self) -> Result<(), EditError> {
            self.0.remove_root()
        }
        fn insert_child(
            &mut self,
            parent: &[String],
            key: &str,
            value: &Value,
            raw: Option<&str>,
        ) -> Result<(), EditError> {
            self.0.insert_child(parent, key, value, raw)
        }
        fn replace(
            &mut self,
            segs: &[String],
            value: &Value,
            raw: Option<&str>,
        ) -> Result<(), EditError> {
            self.0.replace(segs, value, raw)
        }
        fn remove(&mut self, segs: &[String]) -> Result<(), EditError> {
            self.0.remove(segs)
        }
        fn empty_container_raw(&self, segs: &[String]) -> Result<Option<String>, EditError> {
            self.0.empty_container_raw(segs)
        }
        fn restore_empty_container(&mut self, segs: &[String], raw: &str) -> Result<(), EditError> {
            self.0.restore_empty_container(segs, raw)
        }
    }

    // M4-6: taking a subtree kenari made out in one remove is the same text as taking its
    // leaves out one by one and then the empty containers, whatever the person did to it.
    #[test]
    fn reverting_a_subtree_in_one_remove_is_reverting_it_leaf_by_leaf() {
        let theirs = [
            "{}",
            "{\n}\n",
            "// c\n{\n  \"theme\": \"dark\",\n  \"provider\": {\n    \"mine\": { \"a\": 1 },\n  },\n}\n",
            "{\r\n\t\"theme\": \"dark\"\r\n}\r\n",
            "{\"theme\": \"dark\"}",
        ];
        let edits = [Edit::Merge {
            pointer: "/provider/kenari".into(),
            value: json!({
                "name": "K",
                "models": {
                    "m0": {"id": "m0", "limit": {"context": 1, "output": 2}, "tags": ["a", "b"]},
                    "m1": {"id": "m1", "limit": {"context": 3, "output": 4}},
                    "m2": {},
                },
                "options": {"baseURL": "u"},
            }),
        }];
        // What the person does to the file afterwards.
        type Change = (&'static str, fn(&str) -> String);
        let after: [Change; 8] = [
            ("nothing", |t| t.to_string()),
            ("changes a leaf", |t| t.replace("\"u\"", "\"v\"")),
            ("adds a key in a created object", |t| {
                t.replace("\"id\": \"m1\"", "\"id\": \"m1\", \"mine\": true")
            }),
            ("adds a key in a created object that holds an array", |t| {
                t.replace("\"tags\"", "\"mine\": 1, \"tags\"")
            }),
            ("adds a comment inside", |t| {
                t.replace("\"name\": \"K\"", "// mine\n\"name\": \"K\"")
            }),
            ("deletes a leaf", |t| t.replace("\"name\": \"K\",", "")),
            ("adds a sibling of the provider", |t| {
                t.replacen("\"provider\"", "\"zz\": 1, \"provider\"", 1)
            }),
            ("adds a key to the top", |t| {
                t.replacen('{', "{\"top\": 1,", 1)
            }),
        ];
        for text in theirs {
            for format in [Format::Jsonc] {
                let (out, applied) = apply(format, text, &edits).unwrap();
                for (what, change) in after {
                    let edited = change(&out);
                    if parse_syntax(format, &edited).is_err() {
                        continue;
                    }
                    let fast = revert(format, &edited, &applied);
                    let slow = {
                        let mut ed = LeafByLeaf(Ed::new(format, &edited).unwrap());
                        engine::revert(&mut ed, &applied).map(|()| ed.0.text)
                    };
                    match (fast, slow) {
                        (Ok(fast), Ok(slow)) => assert_eq!(fast, slow, "{text:?}, {what}"),
                        (Err(_), Err(_)) => {}
                        (fast, slow) => panic!("{text:?}, {what}: {fast:?} vs {slow:?}"),
                    }
                }
            }
        }
    }
}
