use std::path::PathBuf;

/// One error type for the client. Messages are shown to users as `error: <message>`,
/// so they say what happened and, where there is one, the command that fixes it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Message(String),
    #[error("Kenari login required. Run: kenari login")]
    LoginRequired,
    #[error("Kenari rejected the credential (HTTP {status}). Run: kenari login")]
    Unauthorized { status: u16 },
    #[error("{path}: {message}")]
    File { path: PathBuf, message: String },
    #[error("invalid config: {0}")]
    Config(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    pub fn msg(message: impl Into<String>) -> Self {
        Error::Message(message.into())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
