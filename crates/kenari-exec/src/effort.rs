//! The last effort level each Kenari model was asked for and given, for `kenari status`.
//!
//! The router observes it on every request and reports it (`RouterEvent::Effort`), only
//! when it changed for that model. A launch appends it here. It is a diagnostic, never
//! load bearing: a failed write must not disturb a session, and nothing is printed
//! because the harness owns the terminal by then. Port of `recordEffort` and
//! `validEffortMap` in the Node CLI's `src/store.js`.
//!
//! One small file, `<state>/effort.json`, private (0600), written atomically:
//!
//! ```json
//! { "version": 1,
//!   "records": { "glm-5-2": { "model": "glm-5-2", "requested": "max", "gated": "high",
//!                             "status": 200, "pinned": false, "at": 1760000000000 } } }
//! ```
//!
//! Keyed by model, because a session routes to more than one and the pre-launch banner
//! lists every fixed slot, so one global record could not answer what that banner raises.
//! Bounded to [`KEEP`] records so a long-lived install does not accumulate retired
//! models. Same model from two sessions is last write wins, which is right for a
//! diagnostic; two different models both survive because the read-modify-write is
//! locked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_core::fsx::{self, Mode};
use kenari_core::redact::redact;
use kenari_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::store::{self, file_err};

/// How many models keep a record.
pub const KEEP: usize = 8;

const VERSION: u32 = 1;
const LOCK_TIMEOUT: Duration = Duration::from_millis(500);

/// One observation. `requested` is `None` for a client that sent no level, `gated` is
/// `None` for a gateway that reported none. Neither borrows the word `none`, because
/// that is itself a level a client can ask for and a gateway can apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortRecord {
    /// The bare model id, without `kenari/`.
    pub model: String,
    pub requested: Option<String>,
    pub gated: Option<String>,
    pub status: u16,
    pub pinned: bool,
    /// Epoch milliseconds.
    pub at: i64,
}

impl EffortRecord {
    /// The record with key-shaped text removed from every string in it (R36). The
    /// request's level and the gateway's header are text this program did not write, so
    /// they are redacted both when stored and when read back.
    fn redacted(self) -> EffortRecord {
        EffortRecord {
            model: redact(&self.model),
            requested: self.requested.as_deref().map(redact),
            gated: self.gated.as_deref().map(redact),
            ..self
        }
    }
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    records: BTreeMap<String, EffortRecord>,
}

/// `<state>/effort.json`.
pub fn effort_file(state: &Path) -> PathBuf {
    state.join("effort.json")
}

/// The records, newest first. A missing, unreadable or malformed file is "no records":
/// this is a diagnostic, and a broken one must not break `kenari status`.
pub fn load(state: &Path) -> Vec<EffortRecord> {
    let mut records: Vec<EffortRecord> = read_map(&effort_file(state)).into_values().collect();
    records.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.model.cmp(&b.model)));
    records
}

fn read_map(path: &Path) -> BTreeMap<String, EffortRecord> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    // Record by record, so one bad entry does not discard the others.
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return BTreeMap::new();
    };
    let Some(map) = value.get("records").and_then(|r| r.as_object()) else {
        return BTreeMap::new();
    };
    map.values()
        .filter_map(|v| serde_json::from_value::<EffortRecord>(v.clone()).ok())
        .map(EffortRecord::redacted)
        .filter(|r| !r.model.is_empty())
        .map(|r| (r.model.clone(), r))
        .collect()
}

/// Merge `record` into the file, keeping the newest [`KEEP`]. Locked: this is a
/// read-modify-write over the whole file, and unlocked, two sessions could drop each
/// other's models.
pub fn record(state: &Path, record: EffortRecord) -> Result<()> {
    let record = record.redacted();
    let path = effort_file(state);
    let _lock = store::lock_in(state, &path, LOCK_TIMEOUT)?;
    let mut map = read_map(&path);
    map.insert(record.model.clone(), record);
    let mut records: Vec<EffortRecord> = map.into_values().collect();
    records.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.model.cmp(&b.model)));
    records.truncate(KEEP);
    let file = File {
        version: VERSION,
        records: records.into_iter().map(|r| (r.model.clone(), r)).collect(),
    };
    let text = serde_json::to_string_pretty(&file)
        .map_err(|e| Error::msg(format!("cannot encode the effort record: {e}")))?;
    fsx::write_atomic(&path, text.as_bytes(), Mode::Private)
        .map_err(|e| file_err(&path, format!("cannot save the effort record: {e}")))
}

#[cfg(test)]
mod tests;
