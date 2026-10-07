//! What a model can do, normalized once from the live catalog. DESIGN.md §6.2.
//!
//! Every harness renders these into its own schema. No harness reads image,
//! context or reasoning capability from `/v1/models` correctly on its own, so this
//! type is what makes Kenari models behave properly everywhere.
//!
//! The tri-state rule from the old CLI holds for every `Option` here: `None` means
//! the gateway published nothing, which is not the same as "unsupported". Renderers
//! branch on both cases explicitly. An empty `efforts` list means "no levels"; `None`
//! means "unknown".

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
    /// The model reads PDFs itself.
    Pdf,
    /// Kenari reads attached documents for any chat model (DESIGN.md §6.2). Harnesses
    /// name this differently (`pdf`, `attachment`, ...); the renderer decides.
    File,
    Audio,
    Video,
}

impl Modality {
    pub fn from_wire(name: &str) -> Option<Modality> {
        Some(match name {
            "text" => Modality::Text,
            "image" => Modality::Image,
            "pdf" => Modality::Pdf,
            "file" => Modality::File,
            "audio" => Modality::Audio,
            "video" => Modality::Video,
            _ => return None,
        })
    }
}

/// A reasoning level. The gateway's vocabulary is open (seven levels in production
/// including `minimal`), so unknown values are kept, not rejected. The gateway clamps
/// what a model cannot do.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Effort(pub String);

impl Effort {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reasoning {
    /// `reasoning` from the catalog. `None` when absent.
    pub supported: Option<bool>,
    /// `reasoning_options`. `None` = not published, `Some(vec![])` = no levels.
    pub efforts: Option<Vec<Effort>>,
    /// `reasoning_toggle`: reasoning can be switched off per request.
    pub toggle: Option<bool>,
    /// `reasoning_default` (server field to be added, DESIGN.md §12.1).
    pub default: Option<Effort>,
}

/// Token prices in micro-rupiah per 1M tokens (`micro_idr_per_1m_tokens`). Only set
/// when the catalog used that documented unit; any other unit leaves the price
/// unknown rather than printing a wrong number.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub free: bool,
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    /// The id to send as `model`, e.g. `glm-5-2`. Never contains `/` or whitespace.
    pub id: String,
    pub name: Option<String>,
    pub owned_by: Option<String>,
    pub context: Option<u64>,
    /// `max_output_tokens` (server field to be added, DESIGN.md §12.1).
    pub max_output: Option<u64>,
    pub input: BTreeSet<Modality>,
    pub output: BTreeSet<Modality>,
    /// `endpoints`, e.g. `chat`, `images`. Empty when not published.
    pub endpoints: BTreeSet<String>,
    pub tool_call: Option<bool>,
    pub reasoning: Reasoning,
    /// `protocols` from the catalog, or inferred while the server field is missing
    /// (DESIGN.md §12.1). Never empty for a chat model.
    pub protocols: BTreeSet<Protocol>,
    pub protocols_inferred: bool,
    pub price: Option<Price>,
    /// Epoch seconds.
    pub sunset_at: Option<i64>,
    pub subscriber_only: bool,
}

impl ModelSpec {
    pub fn is_chat(&self) -> bool {
        self.endpoints.contains("chat")
    }

    pub fn accepts(&self, modality: Modality) -> bool {
        self.input.contains(&modality)
    }

    pub fn is_free(&self) -> bool {
        self.price.as_ref().is_some_and(|p| p.free)
    }

    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

/// Which models a harness is given. DESIGN.md §6.2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", untagged)]
pub enum Preset {
    Named(PresetName),
    /// An explicit list of ids.
    Ids(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PresetName {
    /// Chat endpoint, `tool_call != Some(false)`, and not sunsetting within 7 days.
    Agentic,
    /// Every chat model.
    All,
    /// Chat models with `price.free`.
    Free,
}

impl Default for Preset {
    fn default() -> Self {
        Preset::Named(PresetName::Agentic)
    }
}
