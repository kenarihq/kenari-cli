//! The request log: in memory for `Handle::requests()`, and optionally appended to a
//! JSONL file for the canary, which reads it after the harness has exited.
//!
//! Credentials never reach either (review decision R5). A harness pointed at the fake
//! gateway may still hold a real Kenari key, and a record file ends up in CI artifacts.
//! So the secret in `authorization`, `proxy-authorization`, `x-api-key` and `api-key` is
//! replaced by [`MASK`] (the scheme word stays: `Bearer kn-****`), and any key-shaped
//! text in any other header is hidden too. Whether a request was accepted is what the
//! recorded `status` is for. The record file is created private (0600) and a symlink at
//! its path is refused.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recorded {
    pub method: String,
    /// Path only, without the query string.
    pub path: String,
    /// Header names lowercased, in arrival order, duplicates kept.
    pub headers: Vec<(String, String)>,
    /// The parsed JSON body, or `null` when there was none or it did not parse.
    pub body_json: Value,
    /// The status the gateway answered with, so assertions can tell a rejected
    /// request from an accepted one.
    pub status: u16,
}

impl Recorded {
    /// First value of a header, name compared case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// What a credential becomes in the log.
pub const MASK: &str = "kn-****";

/// Header names whose whole value is a credential.
const SECRET_HEADERS: [&str; 4] = [
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
];

/// A header value as it may be recorded.
pub(crate) fn redact_header(name: &str, value: &str) -> String {
    if SECRET_HEADERS.iter().any(|h| h.eq_ignore_ascii_case(name)) {
        // `Bearer <token>` keeps its scheme so a test can still tell Bearer from Basic.
        return match value.split_once(' ') {
            Some((scheme, _)) if !scheme.is_empty() => format!("{scheme} {MASK}"),
            _ => MASK.to_string(),
        };
    }
    kenari_core::redact::redact(value)
}

pub struct Sink {
    file: File,
}

impl Sink {
    pub fn create(path: &Path) -> io::Result<Self> {
        let fail = |e: io::Error| {
            io::Error::new(
                e.kind(),
                format!("cannot create record file {}: {e}", path.display()),
            )
        };
        if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(fail(io::Error::other(
                "it is a symlink, and a record file is never written through one. Point --record at a regular file",
            )));
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(path).map_err(fail)?;
        // A file that was there already keeps its old mode through the open above.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(fail)?;
        }
        Ok(Self { file })
    }

    pub fn write(&mut self, rec: &Recorded) {
        let line = serde_json::to_string(rec).expect("Recorded always serializes");
        // A full disk must not turn into a failed request: the canary would then blame
        // the harness. Say so on stderr and keep serving.
        if let Err(e) = writeln!(self.file, "{line}").and_then(|()| self.file.flush()) {
            eprintln!("kenari-fakegw: cannot write record file: {e}");
        }
    }
}
