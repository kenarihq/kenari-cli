//! Format-preserving editors. DESIGN.md §5.6.
//!
//! Two engines live here, with different promises.
//!
//! **The persistent editor** ([`apply`], [`revert`], [`drifted`]) edits files the user
//! also owns (JSONC/JSON and TOML; YAML and DotEnv are read and whole-file write only;
//! the [`dotenv`] module reads a dotenv file as python-dotenv does and edits it line by line).
//! Its contract is deliberately narrow, because every shape it refuses is a shape whose
//! revert would be ambiguous:
//!
//! - Ownership is per object key. A pointer is a chain of object keys; a numeric segment
//!   or `-` below an object is just a key. A pointer that would step *into* an array
//!   (an index, `-`, anything) is an error.
//! - Arrays are reached only by [`Edit::Upsert`], whose element identity is the value of
//!   its `key` field: never an index, never the element's content.
//! - [`Edit::Remove`] is an error. It exists for temporary copies ([`apply_value`]).
//! - `Set` needs a key: it cannot replace the whole document (merge at the empty
//!   pointer instead, which creates the document when the file has no value yet).
//! - TOML: `Set` over an existing table or array of tables is an error (use `Merge`,
//!   which only touches the keys it names), `Upsert` will not replace an `[[array]]`
//!   entry, and nothing is edited under a dotted-key table (`a.b = 1`). A `Set` over a
//!   plain TOML value keeps it a value (an object becomes an inline table) so that revert
//!   can give back its exact text.
//!
//! What the persistent editor guarantees:
//! - `apply(text, edits) -> (new_text, Applied)` where `Applied` records, per edit, the
//!   exact keys kenari created or replaced and their previous values.
//! - Bytes outside the edited values are preserved: comments, ordering, indentation,
//!   trailing commas, line endings (CRLF stays CRLF; a file with mixed endings gets the
//!   dominant one in what kenari writes).
//! - `revert(text, applied)` removes only kenari's keys and restores previous values;
//!   with no other changes in between, the result is byte-identical to the original.
//! - `drifted(text, applied)` reports keys the user changed after kenari wrote them;
//!   `sync` and `remove` stop and show a three-way diff instead of overwriting.
//! - All edits in one `apply` succeed or the call fails and returns nothing.
//! - A `Merge` into JSON/JSONC is planned against one reading of the document and written in
//!   one pass (M4-6): a key that is missing is added whole with everything under it, members
//!   added to one object go in together, replacements and insertions are spliced at once. The
//!   record (`Applied`) is the one the leaf-by-leaf walk made, so drift and `revert` read it the
//!   same; `revert` takes a subtree kenari made and that still holds exactly what it wrote out
//!   with one remove. A merge of 500 models (10 thousand changes) is tens of milliseconds, where
//!   101 models took 25 to 53 s when each leaf re-read the document. A container is laid out
//!   once, from the document as it was, so a compact object that receives several multi-line
//!   members keeps them on its line (`tests/merge_one_pass.rs` says what differs). TOML keeps
//!   the leaf-by-leaf walk: its tables are made and filled in order.
//!
//! How a `Change` list reads back (the manifest stores it as JSON):
//! - `created_parent: true`: kenari created that object (or, for an upsert, that array)
//!   only so something else could live in it. Revert removes it once it is empty, and
//!   drift makes no claim on it.
//! - `previous: None`, not a created parent: kenari created that key and answers for its
//!   whole value. An explicit `Set /a = {}` is this, not a created parent.
//! - `previous: Some`: kenari replaced a value. `previous_raw` holds the replaced text
//!   exactly as the user wrote it, so revert restores their formatting and comments
//!   inside it, not just the value.
//! - `element: Some`: the change is an upserted array element. `pointer` names the
//!   array and `element` the identity (`key` field and its value) to find it by.
//! - an edit that found its value already in place still records a change, with
//!   `previous == written`, so a second `apply` is a no-op in text. Fold such a result
//!   into the manifest with [`Applied::merge`], which keeps the first `previous`.
//!
//! Where the contract bends (each is covered by a test):
//! - JSON/JSONC: an empty object written over several lines (`{` newline `}`) comes back
//!   from a revert as `{}`, because both fill to the same text. A document that held only
//!   comments gets a trailing newline when kenari creates its root value, and one that
//!   held only whitespace comes back empty.
//! - TOML: `toml_edit` cannot keep CRLF, so the file's endings are put back around it; a
//!   file with mixed endings keeps them on the untouched lines at its start and end and
//!   takes the dominant one for the lines in between. Comment lines directly above a key
//!   leave with the key when revert removes a key kenari created. An array of tables
//!   (`[[x]]`) can only hold tables, and `null` has no TOML spelling: both are errors that
//!   say so.
//!
//! **Plain values** ([`apply_value`], [`parse`], [`render`]) serve ShadowHome merges and
//! `doctor`: the same four edits on a parsed value, where nothing needs to be restored,
//! so `Remove` and array indexes are fine there.

pub mod dotenv;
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

/// How an upserted array element is found again: the element of the array at
/// [`Change::pointer`] whose `key` field equals `id`. Never an index.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Element {
    pub key: String,
    pub id: Value,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    /// JSON pointer, a chain of object keys, of what kenari created or replaced. For an
    /// upserted element it is the pointer of the array that holds it.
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
    /// formatting included), so revert can restore it byte for byte. Absent for created
    /// keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_raw: Option<String>,
    /// What kenari wrote.
    pub written: Value,
    /// kenari created this object or array only as the parent of something else. Revert
    /// removes it once empty; drift ignores it. Never set for a value an edit asked for.
    #[serde(default, skip_serializing_if = "is_false")]
    pub created_parent: bool,
    /// Set when the change is an array element written by `Edit::Upsert`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<Element>,
    /// When the change was inserted into an empty container (JSON and JSONC), that
    /// container's original text, such as `{\r\n}`, so revert can put it back byte for
    /// byte: an empty container spelled differently fills the same way, so the spelling
    /// cannot be recovered from the result. Absent when the container held anything or
    /// kenari created it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_raw: Option<String>,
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
    /// Fold the result of a later `apply` on the same file into this one. A change is
    /// the same change when its pointer and element identity match. For one both
    /// touched, the first `previous` and `previous_raw` win (they are what the user
    /// had), while `written` and `created_parent` come from the later one (they describe
    /// what is on disk now: a parent kenari created and later wrote explicitly is a
    /// value it answers for). Without this a re-apply, which reports the value it found
    /// as `previous`, would make revert restore kenari's own old value instead of the
    /// user's. A matching record keeps its place. Records after it that lie under the
    /// rewritten value are dropped (the later write superseded them), and records after
    /// it that enclose it are updated to hold the new value (they would otherwise
    /// claim the old one). Changes only the later apply made are appended.
    pub fn merge(&mut self, later: Applied) {
        for ch in later.changes {
            let at = self
                .changes
                .iter()
                .position(|c| c.pointer == ch.pointer && c.element == ch.element);
            match at {
                Some(i) => {
                    // The record keeps its place. Records after it that sit under the
                    // rewritten value were made inside what this one replaced: the
                    // later write superseded them, and the value that stays on disk is
                    // the one `written` below, so keeping them would make drift expect
                    // a stale inner value. Those before it stay: it recorded their
                    // result as what it replaced.
                    if ch.element.is_none() {
                        let tail = self.changes.split_off(i + 1);
                        self.changes.extend(
                            tail.into_iter()
                                .filter(|c| !within(&c.pointer, &ch.pointer)),
                        );
                    }
                    // The other way round: a record after it that encloses this value
                    // (a parent rewritten later) still claims the value from before
                    // this write, and drift replay would let it supersede the fresh
                    // one. Bring those claims up to date, as the edit itself would.
                    if let Ok(segs) = pointer::parse(&ch.pointer) {
                        for later_rec in &mut self.changes[i + 1..] {
                            let Ok(at) = pointer::parse(&later_rec.pointer) else {
                                continue;
                            };
                            let encloses = later_rec.element.is_none()
                                && segs.starts_with(&at)
                                && (at.len() < segs.len()
                                    || (at.len() == segs.len() && ch.element.is_some()));
                            if encloses {
                                engine::fold(&mut later_rec.written, &segs[at.len()..], &ch);
                            }
                        }
                    }
                    let first = &mut self.changes[i];
                    first.written = ch.written;
                    first.created_parent = ch.created_parent;
                }
                None => self.changes.push(ch),
            }
        }
    }
}

/// Whether `pointer` is `parent` or lies below it (by whole segments).
fn within(pointer: &str, parent: &str) -> bool {
    pointer == parent
        || pointer
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Keys the user changed after kenari wrote them.
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    /// The key's JSON pointer. For an upserted array element it is
    /// `<array pointer>[<key>=<id>]` (for example `/models[id="kenari"]`), which names the
    /// element by identity and is not a JSON pointer.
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
    drifted_with(format, text, applied, &[])
}

/// [`drifted`], leaving out the `volatile` keys (JSON pointers): ones the app rewrites in
/// normal use, so a change to one, or to anything inside one, is not the person's edit
/// (M4-1). Everything else inside kenari's keys is compared as before.
pub fn drifted_with(
    format: Format,
    text: &str,
    applied: &Applied,
    volatile: &[String],
) -> Result<Vec<Drift>, EditError> {
    match format {
        Format::Json | Format::Jsonc => jsonc::drifted(format, text, applied, volatile),
        Format::Toml => toml::drifted(text, applied, volatile),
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
