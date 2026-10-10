//! The files `kenari trace` writes (docs/m5-spec.md D2): `<state>/traces/<utc timestamp>-<h>.jsonl`,
//! one redacted line per request (R90: no header, no body, no key, no stand-in), mode 0600 in a
//! directory of mode 0700.
//!
//! - **Names** are `2026-10-10T18-15-30Z-claude.jsonl`: the UTC start of the session, then the
//!   harness id. They sort in time order, hold no colon (a Windows file name cannot), and say
//!   how old a trace is without trusting a modification time that a copy or a backup tool
//!   resets. Two traces of one harness in the same second get the later second, so a name is
//!   never taken twice and a file is never replaced.
//! - **Rotation** runs when a trace is created: a trace older than [`MAX_AGE_DAYS`] days goes,
//!   and so does every one beyond the [`KEEP`] newest (the new one counts). Only a regular file
//!   whose name is a trace's is ever removed: a note the person put there, a directory or a link
//!   is left alone, and a failure to remove one is not an error.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use kenari_core::{fsx, Error, Result};
use time::format_description::FormatItem;
use time::macros::format_description;
use time::{OffsetDateTime, PrimitiveDateTime};

use crate::store::io_err;

/// The directory of the traces under the state directory.
pub const DIR: &str = "traces";
/// How many traces are kept, the newest.
pub const KEEP: usize = 20;
/// How old a trace may be, in days.
pub const MAX_AGE_DAYS: i64 = 14;

const STAMP: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]-[minute]-[second]Z");
/// The length of `2026-10-10T18-15-30Z`.
const STAMP_LEN: usize = 20;
const SUFFIX: &str = ".jsonl";

/// `<state>/traces`.
pub fn dir(state: &Path) -> PathBuf {
    state.join(DIR)
}

/// The time (Unix seconds) and the harness a trace's file name stands for, or `None` for a
/// name that is not a trace's.
pub fn parse_name(name: &str) -> Option<(i64, String)> {
    let stem = name.strip_suffix(SUFFIX)?;
    let (stamp, rest) = (stem.get(..STAMP_LEN)?, stem.get(STAMP_LEN..)?);
    let harness = rest.strip_prefix('-')?;
    if harness.is_empty() || !harness.bytes().all(is_name_byte) {
        return None;
    }
    let at = PrimitiveDateTime::parse(stamp, STAMP).ok()?.assume_utc();
    Some((at.unix_timestamp(), harness.to_string()))
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
}

/// A harness id as a file-name part: lower-case letters, digits and dashes, never empty.
fn safe(harness: &str) -> String {
    let mapped: String = harness
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_matches('-');
    if trimmed.is_empty() {
        "harness".to_string()
    } else {
        trimmed.chars().take(40).collect()
    }
}

/// Create the trace file of a session that starts at `now` for `harness`, private and new, and
/// rotate the directory (see the module doc). The file is empty; the caller appends to it.
pub fn create(state: &Path, harness: &str, now: OffsetDateTime) -> Result<PathBuf> {
    let dir = dir(state);
    fsx::ensure_private_dir(&dir)?;
    let harness = safe(harness);
    let mut at = now.replace_nanosecond(0).unwrap_or(now);
    let path = loop {
        let stamp = at
            .format(STAMP)
            .map_err(|e| Error::msg(format!("cannot name the trace file: {e}")))?;
        let path = dir.join(format!("{stamp}-{harness}{SUFFIX}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&path) {
            Ok(_) => break path,
            // Taken: a session of the same harness started in the same second.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                at += time::Duration::seconds(1);
            }
            Err(e) => return Err(io_err(&path, "create the trace file", &e)),
        }
    };
    rotate(&dir, now.unix_timestamp());
    Ok(path)
}

/// The trace files of `dir`, newest first: regular files with a trace's name, as
/// `(unix seconds, path)`.
fn traces_in(dir: &Path) -> Vec<(i64, PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(i64, PathBuf)> = read
        .flatten()
        .filter_map(|entry| {
            let (at, _) = parse_name(&entry.file_name().to_string_lossy())?;
            // Not a link, not a directory: only a file kenari could have made.
            let meta = fs::symlink_metadata(entry.path()).ok()?;
            meta.is_file().then(|| (at, entry.path()))
        })
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found
}

/// Remove the traces of `dir` that are older than [`MAX_AGE_DAYS`] days at `now` (Unix
/// seconds) or beyond the [`KEEP`] newest. Returns what was removed. Best effort: a file that
/// cannot be removed stays.
pub fn rotate(dir: &Path, now: i64) -> Vec<PathBuf> {
    let oldest = now - MAX_AGE_DAYS * 24 * 60 * 60;
    let mut removed = Vec::new();
    for (n, (at, path)) in traces_in(dir).into_iter().enumerate() {
        if (n >= KEEP || at < oldest) && fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}

/// The traces under `state`, newest first.
pub fn list(state: &Path) -> Vec<PathBuf> {
    traces_in(&dir(state))
        .into_iter()
        .map(|(_, path)| path)
        .collect()
}

#[cfg(test)]
mod tests;
