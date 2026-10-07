//! A span-preserving parser for JSON and JSONC (comments and trailing commas).
//!
//! Every node records the byte range it occupies in the source, and every item the
//! position of the comma that follows it. The editor in `jsonc.rs` splices text at
//! those offsets, so everything it does not touch stays byte for byte the same.
//! `jsonc-parser`'s CST editor was evaluated first: it preserves comments, commas and
//! indentation well, but it can only re-render a replaced value (so restoring the
//! user's original formatting is impossible) and it forces inline objects multi-line.

use serde_json::{Map, Value};

const MAX_DEPTH: usize = 128;

#[derive(Debug)]
pub(crate) struct Node {
    /// Byte offset of the first byte of the value.
    pub start: usize,
    /// Byte offset one past the last byte of the value.
    pub end: usize,
    pub kind: Kind,
}

#[derive(Debug)]
pub(crate) enum Kind {
    Scalar(Value),
    Object(Vec<Item>),
    Array(Vec<Item>),
}

/// An object member or an array element.
#[derive(Debug)]
pub(crate) struct Item {
    /// Where the item starts: the key's opening quote, or the element's value.
    pub start: usize,
    pub key: Option<String>,
    pub node: Node,
    /// Byte offset of the `,` right after this item, if any.
    pub comma: Option<usize>,
}

impl Node {
    pub(crate) fn items(&self) -> Option<&[Item]> {
        match &self.kind {
            Kind::Object(items) | Kind::Array(items) => Some(items),
            Kind::Scalar(_) => None,
        }
    }

    pub(crate) fn to_value(&self) -> Value {
        match &self.kind {
            Kind::Scalar(v) => v.clone(),
            Kind::Array(items) => Value::Array(items.iter().map(|i| i.node.to_value()).collect()),
            Kind::Object(items) => {
                let mut map = Map::new();
                for item in items {
                    // Like serde_json: a repeated key keeps its first position and
                    // takes the last value.
                    map.insert(item.key.clone().unwrap_or_default(), item.node.to_value());
                }
                Value::Object(map)
            }
        }
    }
}

/// Parse `text`. `strict` is plain JSON: no comments, no trailing commas. Returns
/// `None` for a document with no value (empty, or only whitespace and comments).
/// The error is `"line L column C: message"`.
pub(crate) fn parse(text: &str, strict: bool) -> Result<Option<Node>, String> {
    let mut p = Parser {
        text,
        bytes: text.as_bytes(),
        pos: if text.starts_with('\u{feff}') { 3 } else { 0 },
        strict,
    };
    p.skip_trivia()?;
    if p.pos >= p.bytes.len() {
        return Ok(None);
    }
    let node = p.value(0)?;
    p.skip_trivia()?;
    if p.pos < p.bytes.len() {
        return Err(p.err("unexpected content after the top-level value"));
    }
    Ok(Some(node))
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    strict: bool,
}

impl Parser<'_> {
    fn err(&self, message: &str) -> String {
        self.err_at(self.pos, message)
    }

    fn err_at(&self, pos: usize, message: &str) -> String {
        let before = &self.text[..pos.min(self.text.len())];
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        format!("line {line} column {col}: {message}")
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_trivia(&mut self) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => self.pos += 1,
                Some(b'/') => match self.bytes.get(self.pos + 1) {
                    Some(b'/') => {
                        if self.strict {
                            return Err(self.err("comments are not allowed in plain JSON"));
                        }
                        while !matches!(self.peek(), None | Some(b'\n' | b'\r')) {
                            self.pos += 1;
                        }
                    }
                    Some(b'*') => {
                        if self.strict {
                            return Err(self.err("comments are not allowed in plain JSON"));
                        }
                        let from = self.pos;
                        match self.text[self.pos + 2..].find("*/") {
                            Some(i) => self.pos += 2 + i + 2,
                            None => return Err(self.err_at(from, "unterminated /* comment")),
                        }
                    }
                    _ => return Err(self.err("unexpected '/'")),
                },
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, String> {
        if depth > MAX_DEPTH {
            return Err(self.err("nested too deeply"));
        }
        let start = self.pos;
        match self.peek() {
            Some(b'{') => self.container(depth, true),
            Some(b'[') => self.container(depth, false),
            Some(b'"') => {
                let s = self.string()?;
                Ok(Node {
                    start,
                    end: self.pos,
                    kind: Kind::Scalar(Value::String(s)),
                })
            }
            Some(b'-' | b'0'..=b'9') => {
                while matches!(
                    self.peek(),
                    Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                ) {
                    self.pos += 1;
                }
                match serde_json::from_str::<Value>(&self.text[start..self.pos]) {
                    Ok(v @ Value::Number(_)) => Ok(Node {
                        start,
                        end: self.pos,
                        kind: Kind::Scalar(v),
                    }),
                    _ => Err(self.err_at(start, "invalid number")),
                }
            }
            Some(b't' | b'f' | b'n') => {
                for (word, v) in [
                    ("true", Value::Bool(true)),
                    ("false", Value::Bool(false)),
                    ("null", Value::Null),
                ] {
                    if self.text[start..].starts_with(word) {
                        let after = self.bytes.get(start + word.len());
                        if after.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                            break;
                        }
                        self.pos += word.len();
                        return Ok(Node {
                            start,
                            end: self.pos,
                            kind: Kind::Scalar(v),
                        });
                    }
                }
                Err(self.err("unexpected word, expected true, false or null"))
            }
            Some(b'\'') => {
                Err(self.err("single-quoted strings are not valid JSON, use double quotes"))
            }
            Some(_) => Err(self.err("unexpected character, expected a value")),
            None => Err(self.err("unexpected end of input, expected a value")),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        let start = self.pos;
        self.pos += 1;
        loop {
            match self.peek() {
                None => return Err(self.err_at(start, "unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    break;
                }
                Some(b'\\') => self.pos += 2,
                Some(b) if b < 0x20 => {
                    return Err(self.err("control character in string, write it as an escape"))
                }
                Some(_) => self.pos += 1,
            }
        }
        serde_json::from_str::<String>(&self.text[start..self.pos])
            .map_err(|e| self.err_at(start, &format!("invalid string: {e}")))
    }

    fn container(&mut self, depth: usize, object: bool) -> Result<Node, String> {
        let start = self.pos;
        let close = if object { b'}' } else { b']' };
        self.pos += 1;
        let mut items: Vec<Item> = Vec::new();
        loop {
            self.skip_trivia()?;
            if self.peek() == Some(close) {
                self.pos += 1;
                break;
            }
            if self.peek().is_none() {
                return Err(self.err_at(start, "unterminated object or array"));
            }
            let item_start = self.pos;
            let key = if object {
                if self.peek() != Some(b'"') {
                    return Err(self.err("expected a quoted key"));
                }
                let k = self.string()?;
                self.skip_trivia()?;
                if self.peek() != Some(b':') {
                    return Err(self.err("expected ':' after the key"));
                }
                self.pos += 1;
                self.skip_trivia()?;
                Some(k)
            } else {
                None
            };
            let node = self.value(depth + 1)?;
            self.skip_trivia()?;
            let comma = if self.peek() == Some(b',') {
                let at = self.pos;
                self.pos += 1;
                Some(at)
            } else {
                None
            };
            items.push(Item {
                start: item_start,
                key,
                node,
                comma,
            });
            match comma {
                Some(at) => {
                    self.skip_trivia()?;
                    if self.strict && self.peek() == Some(close) {
                        return Err(
                            self.err_at(at, "trailing commas are not allowed in plain JSON")
                        );
                    }
                }
                None => {
                    self.skip_trivia()?;
                    if self.peek() == Some(close) {
                        self.pos += 1;
                        break;
                    }
                    return Err(self.err(if object {
                        "expected ',' or '}'"
                    } else {
                        "expected ',' or ']'"
                    }));
                }
            }
        }
        let kind = if object {
            Kind::Object(items)
        } else {
            Kind::Array(items)
        };
        Ok(Node {
            start,
            end: self.pos,
            kind,
        })
    }
}

// ---- text helpers shared by the editor -------------------------------------------

/// The document's line ending: the one most lines use (CRLF only when it is the
/// majority, so a tie or a file without line breaks gets LF).
pub(crate) fn eol_of(text: &str) -> &'static str {
    let lf = text.matches('\n').count();
    let crlf = text.matches("\r\n").count();
    if crlf * 2 > lf {
        "\r\n"
    } else {
        "\n"
    }
}

pub(crate) fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

/// The leading spaces and tabs of the line containing `pos`.
pub(crate) fn line_indent(text: &str, pos: usize) -> &str {
    let ls = line_start(text, pos);
    let rest = &text[ls..];
    let n = rest
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    &rest[..n]
}

/// If only spaces and tabs separate `pos` from the previous line break, the offset
/// where that line break starts (before a `\r` of CRLF).
pub(crate) fn eol_before(text: &str, pos: usize) -> Option<usize> {
    let b = text.as_bytes();
    let mut p = pos;
    while p > 0 && (b[p - 1] == b' ' || b[p - 1] == b'\t') {
        p -= 1;
    }
    if p > 0 && b[p - 1] == b'\n' {
        return Some(if p > 1 && b[p - 2] == b'\r' {
            p - 2
        } else {
            p - 1
        });
    }
    None
}

/// Whether the item starting at `pos` begins its line, not counting block comments
/// written in front of it on that line (`/* note */ "key": 1`).
pub(crate) fn leads_line(text: &str, pos: usize) -> bool {
    let mut seg = text[line_start(text, pos)..pos].trim_start();
    while let Some(rest) = seg.strip_prefix("/*") {
        match rest.find("*/") {
            Some(i) => seg = rest[i + 2..].trim_start(),
            None => return false,
        }
    }
    seg.is_empty()
}

/// Walk back over spaces and tabs.
pub(crate) fn skip_blanks_back(text: &str, pos: usize) -> usize {
    let b = text.as_bytes();
    let mut p = pos;
    while p > 0 && (b[p - 1] == b' ' || b[p - 1] == b'\t') {
        p -= 1;
    }
    p
}

pub(crate) fn skip_blanks_fwd(text: &str, pos: usize) -> usize {
    let b = text.as_bytes();
    let mut p = pos;
    while p < b.len() && (b[p] == b' ' || b[p] == b'\t') {
        p += 1;
    }
    p
}

/// The end of the part of the current line that belongs to whatever ends at `pos`:
/// past any `// ...` or `/* ... */` comment that sits on the same line, so new text
/// goes after a trailing comment rather than between code and its comment.
pub(crate) fn line_end_after(text: &str, pos: usize) -> usize {
    let mut p = pos;
    loop {
        let q = skip_blanks_fwd(text, p);
        let rest = &text[q..];
        if rest.starts_with("//") {
            return q + rest.find(['\n', '\r']).unwrap_or(rest.len());
        }
        if rest.starts_with("/*") {
            match rest.find("*/") {
                Some(i) if !rest[..i].contains('\n') => {
                    p = q + i + 2;
                    continue;
                }
                _ => return p,
            }
        }
        return p;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(text: &str) -> Value {
        parse(text, false).unwrap().unwrap().to_value()
    }

    #[test]
    fn parses_comments_and_trailing_commas() {
        let v = val("{\n // c\n \"a\": [1, 2,], /* x */ \"b\": {\"c\": null,},\n}");
        assert_eq!(v, serde_json::json!({"a": [1, 2], "b": {"c": null}}));
    }

    #[test]
    fn records_item_spans_and_commas() {
        let text = "{ \"a\": 1, \"b\": true }";
        let root = parse(text, false).unwrap().unwrap();
        let items = root.items().unwrap();
        assert_eq!(&text[items[0].start..items[0].node.end], "\"a\": 1");
        assert_eq!(items[0].comma, Some(8));
        assert_eq!(items[1].comma, None);
        assert_eq!(&text[items[1].node.start..items[1].node.end], "true");
    }

    #[test]
    fn strict_rejects_comments_and_trailing_commas() {
        assert!(parse("{\"a\": 1 // x\n}", true).is_err());
        assert!(parse("{\"a\": 1,}", true).is_err());
        assert!(parse("[1,]", true).is_err());
        assert!(parse("{\"a\": 1}", true).is_ok());
    }

    #[test]
    fn rejects_malformed_documents_with_a_position() {
        for bad in [
            "{",
            "{\"a\"}",
            "{\"a\": }",
            "{\"a\": 1 \"b\": 2}",
            "[1 2]",
            "{'a': 1}",
            "{\"a\": 01}",
            "{\"a\": 1} x",
            "\"abc",
            "{\"a\": tru}",
            "{a: 1}",
            "/* open",
        ] {
            let e = parse(bad, false).unwrap_err();
            assert!(e.starts_with("line "), "{bad:?} gave {e:?}");
        }
        let e = parse("{\n  \"a\": ?\n}", false).unwrap_err();
        assert!(e.starts_with("line 2 column 8"), "{e}");
    }

    #[test]
    fn empty_and_comment_only_documents_have_no_root() {
        assert!(parse("", false).unwrap().is_none());
        assert!(parse("  \n", false).unwrap().is_none());
        assert!(parse("// just a note\n", false).unwrap().is_none());
        assert!(parse("\u{feff}", false).unwrap().is_none());
    }

    #[test]
    fn bom_is_skipped_but_offsets_stay_absolute() {
        let text = "\u{feff}{\"a\": 1}";
        let root = parse(text, false).unwrap().unwrap();
        assert_eq!(root.start, 3);
        assert_eq!(&text[root.start..root.end], "{\"a\": 1}");
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_stack_overflow() {
        let text = "[".repeat(10_000);
        assert!(parse(&text, false).is_err());
    }

    #[test]
    fn duplicate_keys_follow_serde_json() {
        assert_eq!(val("{\"a\": 1, \"a\": 2}"), serde_json::json!({"a": 2}));
    }

    #[test]
    fn string_escapes_decode() {
        assert_eq!(val(r#""a\né\"""#), Value::String("a\né\"".into()));
    }

    #[test]
    fn line_helpers() {
        let t = "{\r\n  \"a\": 1, // note\r\n  \"b\": 2\r\n}";
        assert_eq!(eol_of(t), "\r\n");
        assert_eq!(eol_of("{}"), "\n");
        // The dominant ending decides, not the first one.
        assert_eq!(eol_of("a\nb\r\nc\r\nd\r\n"), "\r\n");
        assert_eq!(eol_of("a\r\nb\nc\nd\n"), "\n");
        assert_eq!(eol_of("a\r\nb\n"), "\n");
        let comma = t.find(',').unwrap();
        let end = line_end_after(t, comma + 1);
        assert_eq!(&t[comma + 1..end], " // note");
        assert_eq!(line_end_after("x /* a */ /* b */ y", 1), 17);
        assert_eq!(line_end_after("x /* a\n b */", 1), 1);
        let b = t.find("\"b\"").unwrap();
        assert_eq!(line_indent(t, b), "  ");
        assert_eq!(&t[eol_before(t, b).unwrap()..b], "\r\n  ");
        assert_eq!(
            eol_before(t, t.find("\"a\"").unwrap()).map(|p| &t[p..p + 2]),
            Some("\r\n")
        );
        assert_eq!(eol_before("{ \"a\": 1 }", 2), None);
    }
}
