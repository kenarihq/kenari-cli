//! Install plans: strategies OwnedFile, ToolCommand, PatchedFile, DeepLink and Manual
//! (DESIGN.md §5.6). Every op is recorded in the ownership manifest so `kenari remove`
//! can undo exactly what kenari did, and nothing else.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::launch::{Arg, Notice, Program};

/// Stands in for the Kenari key inside contents and values that cannot reference an
/// env var. The executor substitutes it at apply time and records a [`SecretCopy`].
/// A plan that contains it without declaring the copy is rejected by the executor.
pub const KEY_PLACEHOLDER: &str = "{{kenari:api-key}}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    Json,
    /// JSON with comments and trailing commas (OpenCode, Kilo, Zed, VS Code).
    Jsonc,
    Toml,
    Yaml,
    /// `KEY=value` lines.
    DotEnv,
}

/// A structural edit addressed by JSON pointer (RFC 6901), also used for TOML and
/// YAML. `/language_models/openai_compatible/kenari`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "op")]
pub enum Edit {
    /// Create parents as objects; replace whatever is at `pointer`.
    Set {
        pointer: String,
        value: serde_json::Value,
    },
    /// Deep-merge an object into whatever object is at `pointer` (created if missing).
    /// Keys kenari sets are recorded; on removal only those keys go.
    Merge {
        pointer: String,
        value: serde_json::Value,
    },
    /// Remove `pointer` if present. Only for `ShadowContent::Merge` (temporary
    /// copies): the persistent editor refuses it, because a revert of a removal is
    /// ambiguous (DESIGN.md §5.6).
    Remove { pointer: String },
    /// For arrays of objects (Copilot's `chatLanguageModels.json`, Continue's
    /// `models`): replace the element whose `key` field equals `value[key]`, or append.
    Upsert {
        pointer: String,
        key: &'static str,
        value: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Op {
    /// A file kenari owns outright. Removal deletes it. Refuses to overwrite a file
    /// that exists and is not in the manifest.
    WriteOwnedFile {
        path: PathBuf,
        contents: String,
        mode: Option<u32>,
    },
    /// Surgical edits in a file the user also owns. Formatting and comments outside
    /// the edited values are preserved byte for byte. Only `Set`, `Merge` and
    /// `Upsert` are accepted, ownership is per object key, arrays are addressed only
    /// by `Upsert`, and a `Set` over an existing TOML table kenari did not create is
    /// refused, so harness plans `Merge` into tables (DESIGN.md §5.6).
    Patch {
        path: PathBuf,
        format: Format,
        edits: Vec<Edit>,
        create_if_missing: bool,
    },
    /// The harness's own CLI (ToolCommand). The Kenari key is never allowed here,
    /// in `args` or in `undo`: the executor refuses `KEY_PLACEHOLDER` on any command
    /// line (DESIGN.md §8). `redact` lists arg indexes to mask in reports and the
    /// manifest for other sensitive values. `undo` reverses the command, when there is one.
    Run {
        program: Program,
        args: Vec<Arg>,
        redact: Vec<usize>,
        undo: Option<Box<Op>>,
    },
    /// DeepLink. The executor opens it, or prints it when there is no browser. A URL
    /// never carries the Kenari key (refused like a command line).
    OpenUrl { url: String },
    /// Manual steps, printed and recorded so `status` can say "needs a manual step".
    Instruct { steps: Vec<String> },
}

/// A place the key now lives in plain text. Shown before applying (consent),
/// updated by `kenari login`, removed by `kenari logout` and `kenari remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretCopy {
    pub path: PathBuf,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InstallPlan {
    pub ops: Vec<Op>,
    pub secret_copies: Vec<SecretCopy>,
    pub notices: Vec<Notice>,
}
