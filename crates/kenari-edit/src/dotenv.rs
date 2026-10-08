//! dotenv files, read the way python-dotenv reads them and edited line by line (R78).
//!
//! Two of the harnesses kenari launches (Vibe and Hermes) load a `.env` with
//! python-dotenv. A file kenari copies, edits and may write back must therefore mean
//! the same thing to kenari as to python-dotenv, and a line kenari does not edit must come
//! back byte for byte. This module is a port of python-dotenv 1.2 `parser.py` (the
//! statement grammar, quoting and escapes) and `variables.py` (`${NAME}` references).
//! `tests` carries a table recorded from the real library.
//!
//! What python-dotenv does that a shell does not, and that callers rely on:
//!
//! - A double-quoted value decodes only `\\ \' \" \a \b \f \n \r \t \v`. Any other
//!   backslash sequence (`\q`, `\$`, `\x41`) keeps its backslash. A single-quoted value
//!   decodes only `\\` and `\'`. An unquoted value is taken as is, up to a `#` that
//!   follows whitespace.
//! - The closing quote is found by a regex with backtracking, not by escape pairing:
//!   `\"` is taken as an escaped quote while a later quote can still close the value,
//!   so `A="x\\"` followed by another quoted value on a later line reads as one
//!   statement that runs on. [`closing_quote`] reproduces that.
//! - `${NAME}` and `${NAME:-default}` are expanded after decoding, in every value
//!   whatever its quoting, single quotes included. A bare `$NAME` is not expanded.
//!   See [`references`] and [`expands`].
//! - A statement it cannot read is skipped, with a warning. A line with a key and no
//!   `=` has no value (`None`).

use std::ops::Range;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use kenari_plan::{Edit, Format};

use crate::EditError;

/// How a value was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Quote {
    /// Not quoted. Ends at the end of the line or at ` #`.
    Bare,
    /// `'...'`
    Single,
    /// `"..."`
    Double,
}

/// Whether python-dotenv expands `${NAME}` references in a value written with `quote`.
/// It does for all three: the expansion runs over the decoded text and never sees the
/// quotes (`variables.py`, `main.py: resolve_variables`). A caller that wants to know
/// whether an assignment can pick up another variable must not treat `'...'` as literal.
pub const fn expands(quote: Quote) -> bool {
    match quote {
        Quote::Bare | Quote::Single | Quote::Double => true,
    }
}

/// One statement of a dotenv file, as python-dotenv's `parse_stream` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// `None` for a comment, a blank run, or a statement that did not parse.
    pub key: Option<String>,
    /// The decoded value, not expanded. `None` when the key has no `=`.
    pub value: Option<String>,
    pub quote: Quote,
    /// The statement did not parse. python-dotenv skips it.
    pub error: bool,
    /// 1-based line of the key.
    pub line: usize,
    /// The statement's own text: from the start of the line that holds the key to the
    /// end of its line break (several lines for a quoted value that runs on). Blank
    /// lines before it are not part of it.
    pub span: Range<usize>,
    /// Where the key (after any `export `) starts.
    key_start: usize,
}

fn is_space(c: char) -> bool {
    // Python's `\s` on a str: Unicode whitespace plus the four information separators.
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn is_hspace(c: char) -> bool {
    is_space(c) && c != '\r' && c != '\n'
}

fn skip(text: &str, mut p: usize, pred: impl Fn(char) -> bool) -> usize {
    while let Some(c) = text[p..].chars().next() {
        if !pred(c) {
            break;
        }
        p += c.len_utf8();
    }
    p
}

/// The byte index of the closing quote of a value whose opening quote is at `open`,
/// following the regex `q((?:\\q|[^q])*)q` and its backtracking: the body takes `\q` as a
/// pair while it can; when the text ends before a bare quote closes it, the last pair
/// gives its backslash up to the body and its quote closes.
fn closing_quote(text: &str, open: usize, q: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = open + 1;
    let mut last_pair = None;
    while i < bytes.len() {
        if bytes[i] == q {
            return Some(i);
        }
        if bytes[i] == b'\\' && bytes.get(i + 1) == Some(&q) {
            last_pair = Some(i + 1);
            i += 2;
            continue;
        }
        i += 1;
    }
    last_pair
}

fn decode(body: &str, double: bool) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let mapped = chars.peek().and_then(|n| match n {
                '\\' => Some('\\'),
                '\'' => Some('\''),
                '"' if double => Some('"'),
                'a' if double => Some('\u{07}'),
                'b' if double => Some('\u{08}'),
                'f' if double => Some('\u{0c}'),
                'n' if double => Some('\n'),
                'r' if double => Some('\r'),
                't' if double => Some('\t'),
                'v' if double => Some('\u{0b}'),
                _ => None,
            });
            if let Some(m) = mapped {
                chars.next();
                out.push(m);
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// python-dotenv's `re.sub(r"\s+#.*", "", part).rstrip()` over one line.
fn unquoted(part: &str) -> String {
    let mut cut = part.len();
    let mut prev_space = false;
    for (i, c) in part.char_indices() {
        if c == '#' && prev_space {
            // The whitespace run that ends here starts the match.
            let mut start = i;
            for (j, w) in part[..i].char_indices().rev() {
                if is_space(w) {
                    start = j;
                } else {
                    break;
                }
            }
            cut = start;
            break;
        }
        prev_space = is_space(c);
    }
    part[..cut].trim_end_matches(is_space).to_string()
}

struct Parsed {
    key: Option<String>,
    value: Option<String>,
    quote: Quote,
    key_start: usize,
    end: usize,
    error: bool,
}

/// One binding from `pos`, as `parse_binding`. The statement ends at `end`.
fn binding(text: &str, pos: usize) -> Parsed {
    let fail = |at: usize, key_start: usize| -> Parsed {
        // `_rest_of_line` from where the reader stopped: up to and including the first
        // `\r` or `\n` (a `\r\n` leaves its `\n` for the next binding).
        let rest = text[at..]
            .find(['\r', '\n'])
            .map_or(text.len(), |i| at + i + 1);
        Parsed {
            key: None,
            value: None,
            quote: Quote::Bare,
            key_start,
            end: rest,
            error: true,
        }
    };
    let mut p = skip(text, pos, is_space);
    if p >= text.len() {
        return Parsed {
            key: None,
            value: None,
            quote: Quote::Bare,
            key_start: p,
            end: text.len(),
            error: false,
        };
    }
    if let Some(rest) = text[p..].strip_prefix("export") {
        let after = skip(rest, 0, is_hspace);
        if after > 0 {
            p += "export".len() + after;
        }
    }
    let key_start = p;
    let key = match text[p..].chars().next() {
        Some('#') => None,
        Some('\'') => {
            let Some(close) = text[p + 1..].find('\'').filter(|n| *n > 0) else {
                return fail(p, key_start);
            };
            let key = text[p + 1..p + 1 + close].to_string();
            p += close + 2;
            Some(key)
        }
        _ => {
            let end = skip(text, p, |c| !(c == '=' || c == '#' || is_space(c)));
            if end == p {
                return fail(p, key_start);
            }
            let key = text[p..end].to_string();
            p = end;
            Some(key)
        }
    };
    p = skip(text, p, is_hspace);
    let mut quote = Quote::Bare;
    let mut value = None;
    if text[p..].starts_with('=') {
        p = skip(text, p + 1, is_hspace);
        match text[p..].chars().next() {
            Some(q @ ('\'' | '"')) => {
                let Some(close) = closing_quote(text, p, q as u8) else {
                    return fail(p, key_start);
                };
                quote = if q == '"' {
                    Quote::Double
                } else {
                    Quote::Single
                };
                value = Some(decode(&text[p + 1..close], q == '"'));
                p = close + 1;
            }
            None | Some('\n' | '\r') => value = Some(String::new()),
            Some(_) => {
                let line_end = text[p..].find(['\r', '\n']).map_or(text.len(), |i| p + i);
                value = Some(unquoted(&text[p..line_end]));
                p = line_end;
            }
        }
    }
    // An optional `# comment`, then the end of the line.
    let after_ws = skip(text, p, is_hspace);
    if text[after_ws..].starts_with('#') {
        p = text[after_ws..]
            .find(['\r', '\n'])
            .map_or(text.len(), |i| after_ws + i);
    }
    let after_ws = skip(text, p, is_hspace);
    let end = if after_ws >= text.len() {
        text.len()
    } else if text[after_ws..].starts_with("\r\n") {
        after_ws + 2
    } else if text[after_ws..].starts_with(['\n', '\r']) {
        after_ws + 1
    } else {
        return fail(p, key_start);
    };
    Parsed {
        key,
        value,
        quote,
        key_start,
        end,
        error: false,
    }
}

fn line_of(text: &str, at: usize) -> usize {
    let head = &text[..at];
    let mut line = 1;
    let mut chars = head.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => line += 1,
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                line += 1;
            }
            _ => {}
        }
    }
    line
}

/// A leading byte order mark is not part of the first key (Hermes reads the file as
/// `utf-8-sig`); it is kept in the text and skipped when scanning.
const BOM: char = '\u{feff}';

/// Every statement of `text`, python-dotenv's `parse_stream`. Comments, blank runs and
/// statements that did not parse are in the list with no key.
pub fn statements(text: &str) -> Vec<Statement> {
    let skip_bom = if text.starts_with(BOM) {
        BOM.len_utf8()
    } else {
        0
    };
    let mut out = Vec::new();
    let mut pos = skip_bom;
    while pos < text.len() {
        let b = binding(text, pos);
        // The line that holds the key; blank lines before it stay out of the span.
        let line_start = text[..b.key_start]
            .rfind(['\r', '\n'])
            .map_or(0, |i| i + 1)
            .max(pos)
            .max(skip_bom);
        out.push(Statement {
            line: line_of(text, b.key_start),
            key: b.key,
            value: b.value,
            quote: b.quote,
            error: b.error,
            span: line_start..b.end.max(line_start),
            key_start: b.key_start,
        });
        if b.end <= pos {
            break;
        }
        pos = b.end;
    }
    out
}

/// The assignments python-dotenv would load, in file order: statements that parsed and
/// have both a key and an `=`.
pub fn assignments(text: &str) -> Vec<Statement> {
    statements(text)
        .into_iter()
        .filter(|s| !s.error && s.key.is_some() && s.value.is_some())
        .collect()
}

/// Every variable name the file defines, in file order, including a key with no `=`.
/// For a caller that must remove every spelling of a name (a loader that ignores case
/// reads `vibe_active_model` as `VIBE_ACTIVE_MODEL`).
pub fn keys(text: &str) -> Vec<String> {
    statements(text)
        .into_iter()
        .filter(|s| !s.error)
        .filter_map(|s| s.key)
        .collect()
}

/// What the file holds as a JSON object: the last assignment of each name wins, a key
/// with no `=` is `null`, statements that did not parse are left out as python-dotenv
/// leaves them out.
pub fn values(text: &str) -> Value {
    let mut map = Map::new();
    for s in statements(text) {
        if s.error {
            continue;
        }
        if let Some(key) = s.key {
            map.insert(key, s.value.map_or(Value::Null, Value::String));
        }
    }
    Value::Object(map)
}

/// The statements python-dotenv cannot parse, each as the bytes it spans in `text` (R83).
/// A caller compares two documents by these: a statement that is in one and not, byte for
/// byte, in the other is a statement somebody wrote.
pub fn unparsed(text: &str) -> Vec<String> {
    statements(text)
        .into_iter()
        .filter(|s| s.error)
        .map(|s| text[s.span].to_string())
        .collect()
}

/// A `${NAME}` or `${NAME:-default}` in a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub default: Option<String>,
}

/// The references python-dotenv expands in a decoded value (`variables.py`): `${` then a
/// name up to `}` or `:`, then optionally `:-` and a default up to the first `}`, then
/// `}`. A bare `$NAME`, `${NAME:+x}` and anything inside a default (`${A:-${B}}` is the
/// reference `A` with the default `${B`) are not references.
pub fn references(value: &str) -> Vec<Reference> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = value[at..].find("${") {
        let name_start = at + i + 2;
        let rest = &value[name_start..];
        let name_len = rest.find(['}', ':']).unwrap_or(rest.len());
        let after_name = name_start + name_len;
        let tail = &value[after_name..];
        let parsed = if tail.starts_with('}') {
            Some((None, after_name + 1))
        } else if let Some(def) = tail.strip_prefix(":-") {
            def.find('}')
                .map(|n| (Some(def[..n].to_string()), after_name + 2 + n + 1))
        } else {
            None
        };
        match parsed {
            Some((default, end)) => {
                out.push(Reference {
                    name: value[name_start..after_name].to_string(),
                    default,
                });
                at = end;
            }
            // Not a reference: look again from just after this `${`.
            None => at = at + i + 2,
        }
    }
    out
}

/// An assignment and the references its value would expand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferencingAssignment {
    pub key: String,
    pub line: usize,
    pub quote: Quote,
    pub references: Vec<Reference>,
}

/// Every assignment in `text` whose value contains at least one reference, with the
/// references. Each is expanded by python-dotenv whatever its quoting ([`expands`]).
pub fn referencing_assignments(text: &str) -> Vec<ReferencingAssignment> {
    assignments(text)
        .into_iter()
        .filter(|s| expands(s.quote))
        .filter_map(|s| {
            let references = references(s.value.as_deref().unwrap_or_default());
            (!references.is_empty()).then(|| ReferencingAssignment {
                key: s.key.unwrap_or_default(),
                line: s.line,
                quote: s.quote,
                references,
            })
        })
        .collect()
}

/// One `${NAME}` reference of one assignment: where it is and what it names, never what
/// the assignment holds. This is what detection can keep of a `.env` without keeping its
/// secrets, and what [`hits_among`] filters once the plan knows which names it touches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    /// The assignment that carries the reference.
    pub key: String,
    pub line: usize,
    pub quote: Quote,
    /// The variable it refers to, as written in the file.
    pub name: String,
}

/// Whether two variable names are the same to a loader that ignores case. Unicode
/// lowercasing, as pydantic-settings applies to the environment (the Kelvin sign is a `k`).
pub fn fold_eq(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// Every reference of every assignment of `text` (R74), in file order, with no value.
pub fn all_references(text: &str) -> Vec<Hit> {
    let mut out = Vec::new();
    for found in referencing_assignments(text) {
        for reference in &found.references {
            out.push(Hit {
                key: found.key.clone(),
                line: found.line,
                quote: found.quote,
                name: reference.name.clone(),
            });
        }
    }
    out
}

/// R74: of `references` (from [`all_references`]), those that survive the removal of
/// `removed` and refer to one of `watched` (the names kenari removes or sets for the
/// session). An assignment whose own name is in `removed` is gone and is not a hit. With
/// `fold_case` names are compared without regard to case ([`fold_eq`]), for a loader that
/// reads `vibe_active_model` as `VIBE_ACTIVE_MODEL`.
pub fn hits_among(
    references: &[Hit],
    removed: &[&str],
    watched: &[&str],
    fold_case: bool,
) -> Vec<Hit> {
    let same = |a: &str, b: &str| if fold_case { fold_eq(a, b) } else { a == b };
    references
        .iter()
        .filter(|r| !removed.iter().any(|name| same(name, &r.key)))
        .filter(|r| watched.iter().any(|name| same(name, &r.name)))
        .cloned()
        .collect()
}

/// R74: the assignments of `text` that survive the removal of `removed` and whose value
/// refers to one of `watched`. Quoting does not matter ([`expands`]); only `${NAME}` and
/// `${NAME:-default}` are references, so a `$NAME` is not one.
///
/// The result names the file's variables and the line numbers, never a value.
pub fn hits(text: &str, removed: &[&str], watched: &[&str], fold_case: bool) -> Vec<Hit> {
    hits_among(&all_references(text), removed, watched, fold_case)
}

pub(crate) fn valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `value` as the right-hand side of an assignment python-dotenv reads back unchanged.
/// A value with nothing special is written bare; anything else in double quotes with the
/// escapes python-dotenv decodes.
pub(crate) fn quote_value(s: &str) -> String {
    let plain = !s.is_empty()
        && !s.starts_with(char::is_whitespace)
        && !s.ends_with(char::is_whitespace)
        && !s
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '$' | '`'));
    if plain || s.is_empty() {
        return s.to_string();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One change to a dotenv file, by variable name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Every assignment of `key` becomes `KEY=value` (kenari quotes it), or the line is
    /// added at the end when there is none.
    Set { key: String, value: String },
    /// As [`Change::Set`], with the statement written exactly as `raw` (a line the
    /// harness itself wrote), which must end in a line break.
    SetRaw { key: String, raw: String },
    /// Every assignment of `key` is removed, with its line.
    Remove { key: String },
}

impl Change {
    fn key(&self) -> &str {
        match self {
            Change::Set { key, .. } | Change::SetRaw { key, .. } | Change::Remove { key } => key,
        }
    }
}

fn newline_of(text: &str, span: &Range<usize>) -> &'static str {
    let own = &text[span.clone()];
    let found = if own.ends_with("\r\n") {
        Some("\r\n")
    } else if own.ends_with('\n') {
        Some("\n")
    } else if own.ends_with('\r') {
        Some("\r")
    } else {
        None
    };
    if let Some(n) = found {
        return n;
    }
    match text.find(['\r', '\n']) {
        Some(i) if text[i..].starts_with("\r\n") => "\r\n",
        Some(i) if text[i..].starts_with('\r') => "\r",
        _ => "\n",
    }
}

/// Apply `changes` to `text` line by line. Every byte outside the statements a change
/// names is returned as it was: comments, blank lines, `export`, odd spacing, lines that
/// python-dotenv cannot read, the byte order mark and the line endings.
///
/// A key is matched exactly (case included). A replaced statement keeps its indentation
/// and any `export `, and is written with the line ending it had.
pub fn edit(text: &str, changes: &[Change]) -> Result<String, EditError> {
    let stmts = statements(text);
    let mut out = String::with_capacity(text.len() + 32);
    let mut cursor = 0;
    let mut seen = vec![false; changes.len()];
    for s in &stmts {
        let (Some(key), false) = (&s.key, s.error) else {
            continue;
        };
        let Some(ix) = changes.iter().rposition(|c| c.key() == key) else {
            continue;
        };
        seen[ix] = true;
        out.push_str(&text[cursor..s.span.start]);
        match &changes[ix] {
            Change::Remove { .. } => {}
            Change::Set { value, .. } => {
                out.push_str(&text[s.span.start..s.key_start]);
                out.push_str(&assignment(key, value)?);
                out.push_str(newline_of(text, &s.span));
            }
            Change::SetRaw { raw, .. } => out.push_str(raw),
        }
        cursor = s.span.end;
    }
    out.push_str(&text[cursor..]);
    for (ix, change) in changes.iter().enumerate() {
        // The last change of a key decides; an earlier one for the same key is moot.
        let later = changes[ix + 1..].iter().any(|c| c.key() == change.key());
        if seen[ix] || later {
            continue;
        }
        let line = match change {
            Change::Remove { .. } => continue,
            Change::Set { key, value } => {
                let nl = newline_of(text, &(0..0));
                format!("{}{nl}", assignment(key, value)?)
            }
            Change::SetRaw { raw, .. } => raw.clone(),
        };
        if !out.is_empty() && !out.ends_with(['\n', '\r']) {
            out.push_str(newline_of(text, &(0..0)));
        }
        out.push_str(&line);
    }
    Ok(out)
}

fn assignment(key: &str, value: &str) -> Result<String, EditError> {
    if !valid_key(key) {
        return Err(EditError::Parse {
            format: Format::DotEnv,
            message: format!("'{key}' is not a valid variable name"),
        });
    }
    Ok(format!("{key}={}", quote_value(value)))
}

fn scalar(key: &str, v: &Value) -> Result<String, EditError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Ok(String::new()),
        Value::Bool(_) | Value::Number(_) => Ok(v.to_string()),
        _ => Err(EditError::Parse {
            format: Format::DotEnv,
            message: format!("{key}: a dotenv value must be a string, number or boolean"),
        }),
    }
}

/// The plan's `edits` on a dotenv file, as line changes. The edits run on the file's
/// values (`/NAME` pointers, as for the other formats) and what they changed is written
/// back into the text; everything they did not touch stays.
/// A removal of `/NAME` also removes the assignments whose name is `NAME` once NUL bytes
/// are taken out (R89).
pub fn apply_edits(text: &str, edits: &[Edit]) -> Result<String, EditError> {
    let before = values(text);
    let mut after = before.clone();
    crate::apply_value(&mut after, edits)?;
    let (Value::Object(b), Value::Object(a)) = (&before, &after) else {
        return Err(EditError::Parse {
            format: Format::DotEnv,
            message: "a dotenv file is a flat set of KEY=value pairs, not a list or a bare value"
                .to_string(),
        });
    };
    // R89: a loader that removes the NUL bytes of the file before it parses it (Hermes)
    // reads `HERMES_\0MODEL=x` as `HERMES_MODEL=x`. A removal of a name therefore also
    // removes the spellings of it that only differ by NUL bytes, which are different keys
    // here, as long as the edits leave the plain name unset.
    let removed: Vec<&str> = edits
        .iter()
        .filter_map(|e| match e {
            Edit::Remove { pointer } => pointer.strip_prefix('/'),
            _ => None,
        })
        .collect();
    let mut changes = Vec::new();
    for key in b.keys() {
        let plain = key.replace('\0', "");
        let spelled_by_nul = plain != *key && removed.contains(&plain.as_str());
        if !a.contains_key(key) || (spelled_by_nul && !a.contains_key(&plain)) {
            changes.push(Change::Remove { key: key.clone() });
        }
    }
    for (key, v) in a {
        if b.get(key) != Some(v) {
            changes.push(Change::Set {
                key: key.clone(),
                value: scalar(key, v)?,
            });
        }
    }
    edit(text, &changes)
}

/// Write onto `real` what the session changed between `base` (the values kenari wrote
/// into the copy) and `session` (the copy afterwards): a name the session added or
/// changed is set with the statement exactly as the session wrote it, a name it removed
/// is removed, every other line of `real` stays. This is the write-back of a
/// `MergeBack` dotenv file.
pub fn merge_session(real: &str, base: &Value, session: &str) -> Result<String, EditError> {
    let (Value::Object(base), Value::Object(now)) = (base, values(session)) else {
        return Err(EditError::Parse {
            format: Format::DotEnv,
            message: "a dotenv file is a flat set of KEY=value pairs".to_string(),
        });
    };
    let stmts = statements(session);
    let mut changes = Vec::new();
    for key in base.keys() {
        if !now.contains_key(key) {
            changes.push(Change::Remove { key: key.clone() });
        }
    }
    for (key, v) in &now {
        if base.get(key) == Some(v) {
            continue;
        }
        // The session's last statement for the name, as it wrote it.
        let raw = stmts
            .iter()
            .rev()
            .find(|s| !s.error && s.key.as_deref() == Some(key))
            .map(|s| {
                let mut raw = session[s.span.clone()].to_string();
                if !raw.ends_with(['\n', '\r']) {
                    raw.push_str(newline_of(session, &s.span));
                }
                raw
            });
        changes.push(match raw {
            Some(raw) => Change::SetRaw {
                key: key.clone(),
                raw,
            },
            None => Change::Set {
                key: key.clone(),
                value: scalar(key, v)?,
            },
        });
    }
    edit(real, &changes)
}

/// Strict reading for callers that want an error for a file python-dotenv would only
/// warn about: a statement that does not parse is an error with its line.
pub(crate) fn parse_strict(text: &str) -> Result<Value, EditError> {
    let mut map = Map::new();
    for s in statements(text) {
        if s.error {
            return Err(EditError::Parse {
                format: Format::DotEnv,
                message: format!(
                    "line {}: expected KEY=value; this line cannot be read",
                    line_of(
                        text,
                        s.span
                            .start
                            .max(text.find(|c: char| !is_space(c)).unwrap_or(0))
                    )
                    .max(s.line)
                ),
            });
        }
        if let Some(key) = s.key {
            map.insert(key, s.value.map_or(Value::Null, Value::String));
        }
    }
    Ok(Value::Object(map))
}

pub(crate) fn render(value: &Value) -> Result<String, EditError> {
    let Value::Object(map) = value else {
        return Err(EditError::Parse {
            format: Format::DotEnv,
            message: "a dotenv file is a flat set of KEY=value pairs, not a list or a bare value"
                .to_string(),
        });
    };
    let mut out = String::new();
    for (k, v) in map {
        out.push_str(&assignment(k, &scalar(k, v)?)?);
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
