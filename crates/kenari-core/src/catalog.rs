//! The live model list, normalized into [`ModelSpec`]s. DESIGN.md §6.2.
//!
//! Sources, in order: live `GET /v1/models`, a fresh cache (24 h), a stale cache
//! (with a warning), then a snapshot embedded at build time (first offline run
//! only, clearly labelled). The cache lives at `Paths::cache()/catalog.json`.

use serde::{Deserialize, Serialize};

use crate::{ModelSpec, Preset, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum CatalogSource {
    Live,
    Cache { age_secs: u64 },
    StaleCache { age_secs: u64, error: String },
    Embedded { built_at: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    /// Cache schema version. Any other version is discarded and refetched, never fatal.
    pub version: u32,
    /// Epoch seconds.
    pub fetched_at: i64,
    /// The gateway origin it came from. A cache from another gateway is ignored.
    pub gateway: String,
    #[serde(skip)]
    pub source: Option<CatalogSource>,
    pub models: Vec<ModelSpec>,
}

pub const CACHE_VERSION: u32 = 3;
pub const FRESH_SECS: u64 = 24 * 60 * 60;
/// Models sunsetting within this window are left out of the agentic preset.
pub const SUNSET_GRACE_SECS: i64 = 7 * 24 * 60 * 60;

/// Parse a `GET /v1/models` body into specs. Pure, no I/O.
///
/// Contract (port of `validateCatalogResponse` in kenarihq/cli `src/catalog.js`, plus
/// the new fields):
/// - `body.data` must be an array, else `Err("Kenari catalog has an unsupported schema")`.
/// - Every `id` must be a non-empty string without `/` or whitespace and unique, else
///   `Err("Kenari catalog contains an invalid or duplicate model ID")`.
/// - Prices are trusted only when `pricing.unit` is absent or
///   `micro_idr_per_1m_tokens`. `pricing.free == true` means every price is 0.
/// - `modalities.input/output` map through [`crate::Modality::from_wire`]; unknown
///   values are dropped.
/// - `reasoning_options`: non-array → `None`; array → strings only, de-duplicated,
///   order kept.
/// - `max_output_tokens` (new), falling back to `output_limit`, then
///   `max_completion_tokens`. Negative or non-integer → `None`.
/// - `protocols` (new): wire names via [`crate::Protocol::from_wire_name`]. When the
///   field is absent on a chat model, use [`infer_protocols`] and set
///   `protocols_inferred = true`.
/// - Unknown fields are ignored. Missing optional fields stay `None`.
pub fn parse_models_response(body: &serde_json::Value) -> Result<Vec<ModelSpec>> {
    let _ = body;
    todo!("M1: implement per the contract above")
}

/// The fallback while `/v1/models` has no `protocols` field (DESIGN.md §12.1):
/// chat models get OpenAI Chat and Responses, plus Anthropic Messages when
/// `owned_by == "anthropic"`. Non-chat models get nothing.
pub fn infer_protocols(spec: &ModelSpec) -> std::collections::BTreeSet<crate::Protocol> {
    let _ = spec;
    todo!("M1")
}

/// Apply a preset. `now` is epoch seconds. Keeps catalog order.
pub fn select<'a>(models: &'a [ModelSpec], preset: &Preset, now: i64) -> Vec<&'a ModelSpec> {
    let _ = (models, preset, now);
    todo!("M1: Agentic = chat && tool_call != Some(false) && not sunsetting within SUNSET_GRACE_SECS; All = chat; Free = chat && free; Ids = those ids in catalog order, unknown ids ignored (the caller validates)")
}

/// Where a fresh catalog comes from. Implemented by `gateway::Client` (live HTTP) and
/// by test fakes, so catalog loading and caching are tested without a network.
pub trait CatalogFetcher {
    /// The raw `GET /v1/models` body.
    fn fetch_models(&self) -> Result<serde_json::Value>;
    /// The gateway origin, recorded in the cache.
    fn gateway(&self) -> String;
}

/// Load the catalog: live when `refresh` and the fetch succeeds (then write the cache),
/// else a cache for the same gateway (fresh or stale with the fetch error), else the
/// embedded snapshot, else `Err`. `now` is epoch seconds. DESIGN.md §6.2.
pub fn load(
    paths: &crate::paths::Paths,
    fetcher: &dyn CatalogFetcher,
    refresh: bool,
    now: i64,
) -> Result<Catalog> {
    let _ = (paths, fetcher, refresh, now);
    todo!("M1")
}
