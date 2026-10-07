//! Formats kenari reads and writes whole but never edits in place: YAML and dotenv.

use serde_json::{Map, Value};

use crate::EditError;
use kenari_plan::Format;

pub(crate) fn parse_yaml(text: &str) -> Result<Value, EditError> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let v: Value = serde_yaml_ng::from_str(text).map_err(|e| EditError::Parse {
        format: Format::Yaml,
        message: e.to_string(),
    })?;
    // A file holding only comments parses as null: no settings.
    Ok(if v.is_null() {
        Value::Object(Map::new())
    } else {
        v
    })
}

pub(crate) fn render_yaml(value: &Value) -> Result<String, EditError> {
    serde_yaml_ng::to_string(value).map_err(|e| EditError::Parse {
        format: Format::Yaml,
        message: e.to_string(),
    })
}

fn dotenv_err(line: usize, message: &str) -> EditError {
    EditError::Parse {
        format: Format::DotEnv,
        message: format!("line {line}: {message}"),
    }
}

fn valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `KEY=value` lines. Supports `export KEY=value`, `#` comments, bare values (trailing
/// ` # comment` stripped), `'literal'` and `"escaped\n"` values (which may span lines).
/// Every value is a string.
pub(crate) fn parse_dotenv(text: &str) -> Result<Value, EditError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut map = Map::new();
    let mut lines = text.lines().enumerate().peekable();
    while let Some((no, raw)) = lines.next() {
        let n = no + 1;
        let line = raw.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export")
            .filter(|r| r.starts_with([' ', '\t']))
            .map_or(line, str::trim_start);
        let Some((key, rest)) = line.split_once('=') else {
            return Err(dotenv_err(
                n,
                "expected KEY=value; a line without '=' cannot be read",
            ));
        };
        let key = key.trim();
        if !valid_key(key) {
            return Err(dotenv_err(
                n,
                &format!("'{key}' is not a valid variable name"),
            ));
        }
        let rest = rest.trim_start();
        let value = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let mut body = rest[1..].to_string();
                // A quoted value may continue on the following lines.
                loop {
                    if let Some((value, tail)) = take_quoted(&body, q) {
                        let tail = tail.trim_start();
                        if !tail.is_empty() && !tail.starts_with('#') {
                            return Err(dotenv_err(n, "unexpected text after the closing quote"));
                        }
                        break value;
                    }
                    match lines.next() {
                        Some((_, more)) => {
                            body.push('\n');
                            body.push_str(more);
                        }
                        None => return Err(dotenv_err(n, "unterminated quoted value")),
                    }
                }
            }
            _ => strip_inline_comment(rest).trim_end().to_string(),
        };
        map.insert(key.to_string(), Value::String(value));
    }
    Ok(Value::Object(map))
}

fn strip_inline_comment(s: &str) -> &str {
    let b = s.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'#' && (i == 0 || b[i - 1] == b' ' || b[i - 1] == b'\t') {
            return &s[..i];
        }
    }
    s
}

/// Value up to the closing quote `q`, and the text after it. Double quotes honour
/// `\n \r \t \\ \" \$`; single quotes are literal.
fn take_quoted(body: &str, q: char) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == q {
            return Some((out, &body[i + 1..]));
        }
        if q == '"' && c == '\\' {
            match chars.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, 't')) => out.push('\t'),
                Some((_, other)) => out.push(other),
                None => return None,
            }
        } else {
            out.push(c);
        }
    }
    None
}

pub(crate) fn render_dotenv(value: &Value) -> Result<String, EditError> {
    let Value::Object(map) = value else {
        return Err(EditError::Parse {
            format: Format::DotEnv,
            message: "a dotenv file is a flat set of KEY=value pairs, not a list or a bare value"
                .to_string(),
        });
    };
    let mut out = String::new();
    for (k, v) in map {
        if !valid_key(k) {
            return Err(EditError::Parse {
                format: Format::DotEnv,
                message: format!("'{k}' is not a valid variable name"),
            });
        }
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            Value::Bool(_) | Value::Number(_) => v.to_string(),
            _ => {
                return Err(EditError::Parse {
                    format: Format::DotEnv,
                    message: format!("{k}: a dotenv value must be a string, number or boolean"),
                })
            }
        };
        out.push_str(k);
        out.push('=');
        out.push_str(&quote_dotenv(&s));
        out.push('\n');
    }
    Ok(out)
}

fn quote_dotenv(s: &str) -> String {
    let plain = !s.is_empty()
        && !s.starts_with(char::is_whitespace)
        && !s.ends_with(char::is_whitespace)
        && !s
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '\\' | '$' | '`'));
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dotenv_parses_the_common_shapes() {
        let v = parse_dotenv(
            "# comment\n\nA=1\nexport B = two # trailing\nC=\"x y\\n#z\"\nD='lit $x'\nE=\nF=\"multi\nline\"\n",
        )
        .unwrap();
        assert_eq!(
            v,
            json!({"A":"1","B":"two","C":"x y\n#z","D":"lit $x","E":"","F":"multi\nline"})
        );
    }

    #[test]
    fn dotenv_rejects_garbage_with_a_line_number() {
        let e = parse_dotenv("A=1\nnot a pair\n").unwrap_err().to_string();
        assert!(e.contains("line 2"), "{e}");
        assert!(parse_dotenv("1A=x").is_err());
        assert!(parse_dotenv("A=\"open").is_err());
        assert!(parse_dotenv("A=\"x\" junk").is_err());
    }

    #[test]
    fn dotenv_render_roundtrips_awkward_values() {
        let v = json!({"A":"plain","B":"has space","C":"q\"uote","D":"","E":"line\nbreak","F":"a#b","G":"back\\slash","H":"$HOME"});
        let text = render_dotenv(&v).unwrap();
        assert_eq!(parse_dotenv(&text).unwrap(), v);
        assert!(text.contains("A=plain\n"));
    }

    #[test]
    fn dotenv_render_converts_scalars_and_rejects_nesting() {
        assert_eq!(
            render_dotenv(&json!({"N":1,"B":true,"Z":null})).unwrap(),
            "N=1\nB=true\nZ=\n"
        );
        assert!(render_dotenv(&json!({"A":{"b":1}})).is_err());
        assert!(render_dotenv(&json!(["x"])).is_err());
        assert!(render_dotenv(&json!({"bad key":"x"})).is_err());
    }

    #[test]
    fn yaml_roundtrips() {
        let v = json!({"a": {"b": [1, "two", null]}, "c": true});
        let text = render_yaml(&v).unwrap();
        assert_eq!(parse_yaml(&text).unwrap(), v);
        assert_eq!(parse_yaml("# only a comment\n").unwrap(), json!({}));
        assert!(parse_yaml("a: [1,").is_err());
    }
}
