//! `config.toml`, schema version 3. DESIGN.md §9.
//!
//! ```toml
//! version = 3
//! [defaults]
//! model = "glm-5-2"
//! small_model = "deepseek-v4-1-flash"
//! preset = "agentic"            # agentic | all | free | ["id", ...]
//! attribution = true
//! [harness.opencode]
//! model = "gpt-6-sol"
//! [harness.claude.roles]
//! main = "native"
//! sonnet = { model = "glm-5-2", effort = "max" }
//! [profiles.cheap]
//! model = "deepseek-v4-1-flash"
//! preset = "free"
//! ```
//!
//! Validation is strict with errors that name the key. Unknown keys inside
//! `[harness.*]` are errors (each harness validates its own options through its
//! `OptionSchema`); unknown keys in `[defaults]` are warnings so a newer config still
//! loads in an older binary.
//!
//! Migration from the v2 Node CLI (`<legacy_home>/config.json`, `version: 2`, tools
//! claude/codex/grok with `roles`) maps each role 1:1: `{mode:"native"}` → `"native"`,
//! `{mode:"fixed", model:"kenari/x", effort?}` → `{ model = "x", effort = ? }`,
//! `picker`/`inherit` kept as strings. The originals move to
//! `<legacy_home>/migrated-<ts>/`, never deleted.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Preset;

pub const CONFIG_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub defaults: Defaults,
    /// Raw per-harness tables; each harness validates its own.
    #[serde(default)]
    pub harness: BTreeMap<String, toml_value::Table>,
    #[serde(default)]
    pub profiles: BTreeMap<String, Defaults>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Defaults {
    pub model: Option<String>,
    pub small_model: Option<String>,
    pub preset: Option<Preset>,
    pub attribution: Option<bool>,
}

/// Placeholder for the TOML value type the implementation picks (`toml::Table`).
pub mod toml_value {
    pub type Table = std::collections::BTreeMap<String, serde_json::Value>;
}
