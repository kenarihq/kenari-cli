//! Format-preserving editors. DESIGN.md §5.6.
//!
//! Contract for every format (JSONC/JSON first; TOML via `toml_edit`; YAML and
//! DotEnv read and whole-file write only):
//! - `apply(text, edits) -> (new_text, Applied)` where `Applied` records, per edit,
//!   the exact keys kenari created or replaced and their previous values.
//! - Bytes outside the edited values are preserved exactly: comments, ordering,
//!   indentation, trailing commas, line endings (CRLF stays CRLF).
//! - Idempotent: applying the same edits to the output changes nothing.
//! - `revert(text, applied)` removes only kenari's keys and restores previous values;
//!   with no other changes in between, the result is byte-identical to the original.
//! - `drifted(text, applied)` reports keys the user changed after kenari wrote them;
//!   `sync` and `remove` stop and show a three-way diff instead of overwriting.
//!
//! How a `Change` list reads back (the manifest stores it as JSON):
//! - `previous: None` and `written` a non-empty value: kenari created that key.
//! - `previous: None` and `written` an empty object or array: kenari created that
//!   container only as the parent of something else. Revert removes it once empty, and
//!   drift ignores it.
//! - `removed: true`: kenari removed that key (`Edit::Remove`); `previous` is what it held.
//! - anything else with `previous: Some`: kenari replaced a value. `previous_raw` holds
//!   the replaced text exactly as the user wrote it, so revert restores their
//!   formatting and comments inside it, not just the value.
//! - an edit that found its value already in place still records a change, with
//!   `previous == written`, so a second `apply` is a no-op in text. Fold such a result
//!   into the manifest with [`Applied::merge`], which keeps the first `previous`.
//!
//! Where the contract bends (each is covered by a test):
//! - A removed key goes back at the end of its object, and a removed array element at
//!   its old index, not at its old position among the object's keys. `Edit::Remove` also
//!   takes the comment trailing the removed line; revert does not bring that comment back.
//! - JSON/JSONC: an empty object written over several lines (`{` newline `}`) comes back
//!   from a revert as `{}`, because both fill to the same text. A document that held only
//!   comments gets a trailing newline when kenari creates its root value.
//! - TOML: `toml_edit` cannot keep CRLF, so the file's endings are put back around it; a
//!   file with mixed endings keeps them on the untouched lines at its start and end and
//!   takes the dominant one for the lines in between. A replaced `[table]` is restored
//!   from its value, so comments inside it are not; replaced plain values are restored
//!   exactly. Comment lines directly above a key leave with the key. An array of tables
//!   (`[[x]]`) can only hold tables, and `null` has no TOML spelling: both are errors that
//!   say so.
//!
//! The edits mean the same in every format. `Set` replaces what is at the pointer and
//! creates missing parents as objects; `Merge` sets only the leaves it is given;
//! `Upsert` replaces the array element whose `key` field matches, else appends; `-` as
//! the last pointer segment appends to an array. All edits in one `apply` succeed or the
//! call fails and returns nothing.

mod engine;
mod jsonc;
mod plain;
pub mod pointer;
mod syntax;
mod toml;
mod value;

use kenari_plan::{Edit, Format};
use serde_json::Value;

pub use value::apply_value;

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("cannot parse {format:?}: {message}")]
    Parse { format: Format, message: String },
    #[error("{pointer}: {message}")]
    Pointer { pointer: String, message: String },
    #[error("{format:?} supports whole-file writes only, not surgical edits")]
    Unsupported { format: Format },
}

/// What one `apply` changed, enough to revert it exactly and detect drift. Stored in
/// the ownership manifest as JSON.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Applied {
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    /// JSON pointer of a leaf or object kenari created or replaced.
    pub pointer: String,
    /// What was there before (`None`: it did not exist). Absent from the JSON when
    /// `None`, so that a previous `null` is not mistaken for "did not exist".
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "some"
    )]
    pub previous: Option<Value>,
    /// The replaced value exactly as it was written in the file (comments and
    /// formatting included), so revert can restore it byte for byte. Absent in
    /// manifests written before this field existed and for created keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_raw: Option<String>,
    /// kenari removed this key (`Edit::Remove`); `written` is then `null` and means
    /// "nothing", not the JSON value.
    #[serde(default, skip_serializing_if = "is_false")]
    pub removed: bool,
    /// What kenari wrote.
    pub written: Value,
}

/// A present key is `Some`, even when it holds `null` (serde would read that as `None`).
fn some<'de, D>(d: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    <Value as serde::Deserialize>::deserialize(d).map(Some)
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Applied {
    /// Fold the result of a later `apply` on the same file into this one. For a key
    /// both touched, the first `previous` wins (it is what the user had) and the later
    /// `written` wins (it is what is on disk now). Without this a re-apply, which
    /// reports the value it found as `previous`, would make revert restore kenari's
    /// own old value instead of the user's.
    pub fn merge(&mut self, later: Applied) {
        for ch in later.changes {
            match self.changes.iter_mut().find(|c| c.pointer == ch.pointer) {
                Some(first) => first.written = ch.written,
                None => self.changes.push(ch),
            }
        }
    }
}

/// Keys the user changed after kenari wrote them.
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    pub pointer: String,
    pub written: Value,
    pub current: Option<Value>,
}

/// Apply `edits` to `text` (empty string = new file). See the crate docs for the
/// preservation and idempotency contract. All or nothing: on error nothing is returned.
pub fn apply(format: Format, text: &str, edits: &[Edit]) -> Result<(String, Applied), EditError> {
    match format {
        Format::Json | Format::Jsonc => jsonc::apply(format, text, edits),
        Format::Toml => toml::apply(text, edits),
        Format::Yaml | Format::DotEnv => Err(EditError::Unsupported { format }),
    }
}

/// Undo `applied`, restoring previous values and removing created keys (and parents
/// kenari created that are now empty).
pub fn revert(format: Format, text: &str, applied: &Applied) -> Result<String, EditError> {
    match format {
        Format::Json | Format::Jsonc => jsonc::revert(format, text, applied),
        Format::Toml => toml::revert(text, applied),
        Format::Yaml | Format::DotEnv => Err(EditError::Unsupported { format }),
    }
}

pub fn drifted(format: Format, text: &str, applied: &Applied) -> Result<Vec<Drift>, EditError> {
    match format {
        Format::Json | Format::Jsonc => jsonc::drifted(format, text, applied),
        Format::Toml => toml::drifted(text, applied),
        Format::Yaml | Format::DotEnv => Err(EditError::Unsupported { format }),
    }
}

/// Parse to a JSON value (used by ShadowHome merges and `doctor`). Comments dropped.
/// An empty file is an empty object.
pub fn parse(format: Format, text: &str) -> Result<Value, EditError> {
    match format {
        Format::Json | Format::Jsonc => jsonc::parse_value(format, text),
        Format::Toml => toml::parse(text),
        Format::Yaml => plain::parse_yaml(text),
        Format::DotEnv => plain::parse_dotenv(text),
    }
}

/// Serialize a JSON value in `format` (used for owned files and temporary copies).
pub fn render(format: Format, value: &Value) -> Result<String, EditError> {
    match format {
        Format::Json | Format::Jsonc => Ok(jsonc::render(value)),
        Format::Toml => toml::render(value),
        Format::Yaml => plain::render_yaml(value),
        Format::DotEnv => plain::render_dotenv(value),
    }
}
