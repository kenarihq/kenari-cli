//! The request log: in memory for `Handle::requests()`, and optionally appended to a
//! JSONL file for the canary, which reads it after the harness has exited.

use std::fs::File;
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

pub struct Sink {
    file: File,
}

impl Sink {
    pub fn create(path: &Path) -> io::Result<Self> {
        let file = File::create(path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("cannot create record file {}: {e}", path.display()),
            )
        })?;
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
