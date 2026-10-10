//! The catalog file format, shared by the CLI (which loads it) and `cargo xtask i18n-review`
//! (which prints it). Nothing here depends on the rest of the crate: xtask includes this file
//! by path.
//!
//! One entry per line, `key = text`. Blank lines and lines starting with `#` are skipped. In
//! the text, `\n` is a newline and `\\` a backslash; `{name}` is a named placeholder and `{{`
//! and `}}` are literal braces. A key is lowercase words and digits joined by `.` and `_`.

use std::collections::BTreeSet;

fn key_is_valid(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with(['.', '_'])
        && !key.ends_with(['.', '_'])
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_')
}

fn unescape(raw: &str, line: usize) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            other => {
                return Err(format!(
                    "line {line}: `\\{}` is not an escape (use \\n or \\\\)",
                    other.map(String::from).unwrap_or_default()
                ))
            }
        }
    }
    Ok(out)
}

/// Entries in file order.
pub fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut entries: Vec<(String, String)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            return Err(format!("line {number}: expected `key = text`"));
        };
        if !key_is_valid(key) {
            return Err(format!("line {number}: `{key}` is not a valid key"));
        }
        if entries.iter().any(|(k, _)| k == key) {
            return Err(format!("line {number}: `{key}` is defined twice"));
        }
        entries.push((key.to_string(), unescape(value, number)?));
    }
    Ok(entries)
}

fn name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Walks `value`, calling `on_name` for each `{name}` and `on_text` for the text between.
fn walk(
    value: &str,
    on_text: &mut dyn FnMut(&str),
    on_name: &mut dyn FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut rest = value;
    while let Some(at) = rest.find(['{', '}']) {
        on_text(&rest[..at]);
        let after = &rest[at..];
        if let Some(tail) = after.strip_prefix("{{") {
            on_text("{");
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("}}") {
            on_text("}");
            rest = tail;
        } else if after.starts_with('}') {
            return Err(format!("a lone `}}` in `{value}`"));
        } else {
            let Some(end) = after.find('}') else {
                return Err(format!("an unclosed `{{` in `{value}`"));
            };
            let name = &after[1..end];
            if !name_is_valid(name) {
                return Err(format!(
                    "`{{{name}}}` is not a placeholder name in `{value}`"
                ));
            }
            on_name(name)?;
            rest = &after[end + 1..];
        }
    }
    on_text(rest);
    Ok(())
}

/// The names of the placeholders of `value`. The binary has no use for it (it fills placeholders,
/// it does not list them); the tests and `cargo xtask i18n-review` do.
#[allow(dead_code)]
pub fn placeholders(value: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    walk(value, &mut |_| {}, &mut |name| {
        names.insert(name.to_string());
        Ok(())
    })?;
    Ok(names)
}

/// `value` with each `{name}` replaced by `lookup(name)`. A name `lookup` does not know is an
/// error.
pub fn render(value: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    // The two callbacks both append, so they share the buffer through a cell.
    let out = std::cell::RefCell::new(String::with_capacity(value.len() + 16));
    walk(
        value,
        &mut |text| out.borrow_mut().push_str(text),
        &mut |name| match lookup(name) {
            Some(text) => {
                out.borrow_mut().push_str(&text);
                Ok(())
            }
            None => Err(format!("no value for `{{{name}}}` in `{value}`")),
        },
    )?;
    Ok(out.into_inner())
}

/// The entries under one `# heading` comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    pub entries: Vec<(String, String)>,
}

/// Entries grouped by the `# ` comment line above them, for the review document. A comment
/// before any entry (the file's own header) heads a section that has none, which is left out.
#[allow(dead_code)]
pub fn sections(text: &str) -> Result<Vec<Section>, String> {
    // Parsing first reports a bad line with its number, as everything else does.
    let entries = parse(text)?;
    let mut sections: Vec<Section> = Vec::new();
    let mut at = 0;
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("# ") {
            sections.push(Section {
                heading: heading.trim().to_string(),
                entries: Vec::new(),
            });
        } else if !line.trim().is_empty() && !line.starts_with('#') {
            if let Some(section) = sections.last_mut() {
                section.entries.push(entries[at].clone());
            } else {
                sections.push(Section {
                    heading: String::new(),
                    entries: vec![entries[at].clone()],
                });
            }
            at += 1;
        }
    }
    sections.retain(|section| !section.entries.is_empty());
    Ok(sections)
}
