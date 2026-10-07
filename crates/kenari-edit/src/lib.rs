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

use kenari_plan::{Edit, Format};
use serde_json::Value;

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
    /// What was there before (`None`: it did not exist).
    pub previous: Option<Value>,
    /// What kenari wrote.
    pub written: Value,
}

/// Keys the user changed after kenari wrote them.
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    pub pointer: String,
    pub written: Value,
    pub current: Option<Value>,
}

/// Apply `edits` to `text` (empty string = new file). See the crate docs for the
/// preservation and idempotency contract.
pub fn apply(format: Format, text: &str, edits: &[Edit]) -> Result<(String, Applied), EditError> {
    let _ = (format, text, edits);
    todo!("M1")
}

/// Undo `applied`, restoring previous values and removing created keys (and parents
/// kenari created that are now empty).
pub fn revert(format: Format, text: &str, applied: &Applied) -> Result<String, EditError> {
    let _ = (format, text, applied);
    todo!("M1")
}

pub fn drifted(format: Format, text: &str, applied: &Applied) -> Result<Vec<Drift>, EditError> {
    let _ = (format, text, applied);
    todo!("M1")
}

/// Parse to a JSON value (used by ShadowHome merges and `doctor`). Comments dropped.
pub fn parse(format: Format, text: &str) -> Result<Value, EditError> {
    let _ = (format, text);
    todo!("M1")
}

/// Serialize a JSON value in `format` (used for owned files and temporary copies).
pub fn render(format: Format, value: &Value) -> Result<String, EditError> {
    let _ = (format, value);
    todo!("M1")
}
