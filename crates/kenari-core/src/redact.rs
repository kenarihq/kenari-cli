//! Key-shaped text never reaches a terminal, a log or a `--json` document. Review
//! decision R5.
//!
//! Anything that looks like a Kenari key (`kn-` followed by 8 or more of
//! `[A-Za-z0-9_-]`, the same shape [`crate::credentials::ApiKey::parse`] accepts)
//! becomes `kn-****`. The masked form `kn-abcd…wxyz` has too few characters in a row to
//! match, so it passes through unchanged.
//!
//! Applied to every error that can carry text we did not write: gateway bodies, parser
//! diagnostics, editor messages. [`crate::Error`] applies it on construction and again
//! when displayed, and the CLI applies it to what it prints.

const PREFIX: &str = "kn-";
/// Fewer characters than this after the prefix is not a key.
const MIN_BODY: usize = 8;
/// What a redacted key becomes.
pub const REDACTED: &str = "kn-****";

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// `text` with every key-shaped run replaced by `kn-****`.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(PREFIX) {
        let (head, tail) = rest.split_at(at);
        out.push_str(head);
        let body = &tail[PREFIX.len()..];
        let run = body.bytes().take_while(|b| is_key_byte(*b)).count();
        if run >= MIN_BODY {
            out.push_str(REDACTED);
            rest = &body[run..];
        } else {
            out.push_str(PREFIX);
            rest = body;
        }
    }
    out.push_str(rest);
    out
}

/// [`redact`], then at most `max_chars` characters, with `…` when something was cut.
/// Redacting first matters: cutting first could leave a key's first characters at the
/// end, too short to recognise and still part of the secret.
pub fn redact_capped(text: &str, max_chars: usize) -> String {
    let redacted = redact(text);
    match redacted.char_indices().nth(max_chars) {
        None => redacted,
        Some((cut, _)) => format!("{}…", &redacted[..cut]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    #[test]
    fn a_key_anywhere_in_text_is_replaced() {
        assert_eq!(redact(KEY), "kn-****");
        assert_eq!(
            redact(&format!("failed for Bearer {KEY}, retry")),
            "failed for Bearer kn-****, retry"
        );
        assert_eq!(redact(&format!("\"{KEY}\"")), "\"kn-****\"");
        assert_eq!(redact(&format!("{KEY} and {KEY}")), "kn-**** and kn-****");
    }

    #[test]
    fn the_whole_key_alphabet_is_covered() {
        assert_eq!(redact("kn-abc_DEF-12345"), "kn-****");
        assert_eq!(redact("kn-12345678"), "kn-****");
        assert_eq!(
            redact("kn-1234567"),
            "kn-1234567",
            "seven is too short to be a key"
        );
        assert_eq!(redact("kn-kn-12345678"), "kn-****");
    }

    #[test]
    fn a_run_ends_at_the_first_character_outside_the_alphabet() {
        assert_eq!(redact("kn-12345678.next"), "kn-****.next");
        assert_eq!(redact("kn-12345678é"), "kn-****é");
        assert_eq!(redact("kn-1234567é89012345"), "kn-1234567é89012345");
    }

    #[test]
    fn masked_keys_prose_and_empty_text_pass_through() {
        for text in [
            "",
            "kn-abcd…wxyz",
            "kn-…",
            "a key like kn-... is made at https://kenari.id/keys",
            "unknown-model",
            "no secrets here",
            "kn-",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn redaction_is_idempotent() {
        let once = redact(&format!("x {KEY} y"));
        assert_eq!(redact(&once), once);
    }

    #[test]
    fn capping_redacts_before_it_cuts() {
        // A key straddling the cut would otherwise leave `kn-f4kef4kef` behind.
        let text = format!("{}{KEY}{}", "a".repeat(195), "b".repeat(50));
        let capped = redact_capped(&text, 200);
        assert!(!capped.contains("kn-f4ke"), "{capped}");
        assert_eq!(
            capped.chars().count(),
            201,
            "200 characters and the ellipsis"
        );
        assert!(capped.ends_with('…'));
    }

    #[test]
    fn capping_counts_characters_not_bytes_and_leaves_short_text_alone() {
        assert_eq!(redact_capped("short", 200), "short");
        assert_eq!(redact_capped(&"é".repeat(200), 200), "é".repeat(200));
        assert_eq!(
            redact_capped(&"é".repeat(201), 200),
            format!("{}…", "é".repeat(200))
        );
        assert_eq!(redact_capped("abc", 0), "…");
    }
}
