//! JSON pointer (RFC 6901) parsing and escaping, shared with `kenari-exec`.

use crate::EditError;

/// Split a pointer into unescaped reference tokens. `""` is the whole document. Strict:
/// a pointer that is not empty must start with `/`, and `~` must be followed by `0` or `1`.
pub fn parse(pointer: &str) -> Result<Vec<String>, EditError> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    let Some(rest) = pointer.strip_prefix('/') else {
        return Err(bad(
            pointer,
            "a JSON pointer is empty or starts with '/' (for example /language_models/kenari)",
        ));
    };
    rest.split('/').map(|seg| unescape(pointer, seg)).collect()
}

fn unescape(pointer: &str, seg: &str) -> Result<String, EditError> {
    if !seg.contains('~') {
        return Ok(seg.to_string());
    }
    let mut out = String::with_capacity(seg.len());
    let mut chars = seg.chars();
    while let Some(c) = chars.next() {
        if c != '~' {
            out.push(c);
            continue;
        }
        // A char-wise walk decodes "~01" as the literal "~1", never "/", which is
        // what RFC 6901 §4 requires.
        match chars.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            _ => {
                return Err(bad(
                    pointer,
                    "'~' must be written ~0 and '/' inside a key ~1",
                ))
            }
        }
    }
    Ok(out)
}

/// Escape one key for use inside a pointer (`~` becomes `~0`, `/` becomes `~1`).
pub fn escape(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

/// Append one key to a pointer.
pub fn join(parent: &str, seg: &str) -> String {
    format!("{parent}/{}", escape(seg))
}

/// Build a pointer from unescaped segments.
pub fn from_segments(segs: &[String]) -> String {
    segs.iter().fold(String::new(), |acc, s| join(&acc, s))
}

/// An array index token: `0` or a number without leading zeros (`01` and `+1` are not
/// indexes). `-` (one past the end) is handled by callers.
pub fn index(seg: &str) -> Option<usize> {
    if seg.is_empty() || (seg.len() > 1 && seg.starts_with('0')) {
        return None;
    }
    if !seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    seg.parse().ok()
}

pub(crate) fn bad(pointer: &str, message: &str) -> EditError {
    EditError::Pointer {
        pointer: pointer.to_string(),
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pointer_is_the_root() {
        assert_eq!(parse("").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn tilde_escapes_follow_rfc_6901() {
        assert_eq!(parse("/a~1b/c~0d").unwrap(), vec!["a/b", "c~d"]);
        // "~01" is the literal "~1", not "/".
        assert_eq!(parse("/~01").unwrap(), vec!["~1"]);
        assert_eq!(escape("a/b~c"), "a~1b~0c");
        assert_eq!(from_segments(&["a/b".into(), "~".into()]), "/a~1b/~0");
    }

    #[test]
    fn empty_segment_is_a_key() {
        assert_eq!(parse("/").unwrap(), vec![""]);
        assert_eq!(parse("//a").unwrap(), vec!["", "a"]);
    }

    #[test]
    fn malformed_pointers_are_rejected() {
        assert!(parse("a/b").is_err());
        assert!(parse("/a~").is_err());
        assert!(parse("/a~2").is_err());
    }

    #[test]
    fn index_tokens() {
        assert_eq!(index("0"), Some(0));
        assert_eq!(index("12"), Some(12));
        assert_eq!(index("01"), None);
        assert_eq!(index("-"), None);
        assert_eq!(index("+1"), None);
        assert_eq!(index(""), None);
    }
}
