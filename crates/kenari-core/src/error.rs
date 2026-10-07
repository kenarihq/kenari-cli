use std::path::PathBuf;

use crate::redact::redact;

/// One error type for the client. Messages are shown to users as `error: <message>`,
/// so they say what happened and, where there is one, the command that fixes it.
///
/// Key-shaped text (`kn-` plus 8 or more characters) never appears in a message: it is
/// redacted when an error is built with [`Error::msg`] and again when any error is
/// displayed, so a gateway or parser diagnostic that echoes a key cannot reach a
/// terminal or a log through this type.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    Message(String),
    LoginRequired,
    Unauthorized { status: u16 },
    File { path: PathBuf, message: String },
    Config(String),
    Io(#[from] std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Error::Message(message) => message.clone(),
            Error::LoginRequired => "Kenari login required. Run: kenari login".to_owned(),
            Error::Unauthorized { status } => {
                format!("Kenari rejected the credential (HTTP {status}). Run: kenari login")
            }
            Error::File { path, message } => format!("{}: {message}", path.display()),
            Error::Config(message) => format!("invalid config: {message}"),
            Error::Io(e) => e.to_string(),
        };
        f.write_str(&redact(&text))
    }
}

impl Error {
    pub fn msg(message: impl Into<String>) -> Self {
        Error::Message(redact(&message.into()))
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    #[test]
    fn msg_redacts_a_key_at_construction() {
        let error = Error::msg(format!("upstream said {KEY}"));
        assert!(!format!("{error:?}").contains("f4ke"), "{error:?}");
        assert_eq!(error.to_string(), "upstream said kn-****");
    }

    #[test]
    fn every_variant_redacts_when_displayed() {
        let errors = [
            Error::Message(format!("m {KEY}")),
            Error::File {
                path: PathBuf::from(format!("/x/{KEY}")),
                message: format!("bad {KEY}"),
            },
            Error::Config(format!("key {KEY}")),
            Error::Io(std::io::Error::other(format!("io {KEY}"))),
        ];
        for error in errors {
            let shown = error.to_string();
            assert!(
                shown.contains("kn-****") && !shown.contains("f4ke"),
                "{shown}"
            );
        }
    }

    #[test]
    fn fixed_messages_are_unchanged() {
        assert_eq!(
            Error::LoginRequired.to_string(),
            "Kenari login required. Run: kenari login"
        );
        assert_eq!(
            Error::Unauthorized { status: 401 }.to_string(),
            "Kenari rejected the credential (HTTP 401). Run: kenari login"
        );
        assert_eq!(Error::Config("x".into()).to_string(), "invalid config: x");
        assert_eq!(
            Error::File {
                path: "/a".into(),
                message: "b".into()
            }
            .to_string(),
            "/a: b"
        );
    }
}
