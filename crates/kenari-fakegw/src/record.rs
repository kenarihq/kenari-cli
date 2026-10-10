//! The request log: in memory for `Handle::requests()`, and optionally appended to a
//! JSONL file for the canary, which reads it after the harness has exited.
//!
//! Credentials never reach either (review decision R5). A harness pointed at the fake
//! gateway may still hold a real Kenari key, and a record file ends up in CI artifacts.
//! So the value of `authorization`, `proxy-authorization`, `x-api-key`, `api-key` and any
//! header named like a credential (key, token, secret, cookie) is
//! replaced by [`MASK`] whole (R27: not even the scheme word stays, because the first
//! token can be the key), and any key-shaped text in any other header, in the path and
//! anywhere in the JSON body is hidden too. Whether a request was accepted is what the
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
    /// The id of the child key that authenticated the request, when it was one the
    /// gateway minted (`POST /v1/account/keys`). The login key and keys the gateway never
    /// saw record none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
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

/// Whether a header's whole value is a credential, judged by its name: the well-known
/// ones, and any name that says it carries a key, token, secret, credential or cookie
/// (`x-goog-api-key`, `x-auth-token`, ...).
fn is_credential_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["auth", "key", "token", "secret", "credential", "cookie"]
        .iter()
        .any(|word| name.contains(word))
}

/// A header value as it may be recorded. R27: a credential header is hidden whole, not
/// only the part after a scheme word, because the first token may itself be the key.
/// Any other header has its key-shaped text hidden.
pub(crate) fn redact_header(name: &str, value: &str) -> String {
    if is_credential_header(name) {
        return MASK.to_string();
    }
    kenari_core::redact::redact(value)
}

/// A request path as it may be recorded: key-shaped text hidden.
pub(crate) fn redact_path(path: &str) -> String {
    kenari_core::redact::redact(path)
}

/// A parsed body as it may be recorded: every string, and every object key, anywhere in
/// it has its key-shaped text hidden.
pub(crate) fn redact_json(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(kenari_core::redact::redact(s)),
        Value::Array(items) => Value::Array(items.iter().map(redact_json).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (kenari_core::redact::redact(k), redact_json(v)))
                .collect(),
        ),
        other => other.clone(),
    }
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
