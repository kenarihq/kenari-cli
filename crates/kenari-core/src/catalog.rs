//! The live model list, normalized into [`ModelSpec`]s. DESIGN.md §6.2.
//!
//! Sources, in order: live `GET /v1/models`, a fresh cache (24 h), a stale cache
//! (with a warning), then a snapshot embedded at build time (whenever no usable cache
//! exists, clearly labelled: a first run, or a cache that is missing, corrupt or from
//! another gateway; DESIGN.md §6.2). The cache lives at `Paths::cache()/catalog.json`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;

use crate::endpoint::DEFAULT_GATEWAY;
use crate::model::{is_valid_model_id, PresetName};
use crate::{Effort, Error, Modality, ModelSpec, Preset, Price, Protocol, Reasoning, Result};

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

/// The capture date of the embedded snapshot, in one place: it names the fixture file
/// (`fixtures/catalog/live-<date>.json`) and is what `kenari models` shows as the
/// snapshot's age. A macro, because `include_str!` needs a literal and a `const` is not
/// one. To refresh the snapshot, add the new fixture and change only this date.
macro_rules! embedded_built_at {
    () => {
        "2026-10-07"
    };
}

/// The `/v1/models` body captured on [`EMBEDDED_BUILT_AT`], used whenever no usable
/// cache exists (see [`load`]).
const EMBEDDED_SNAPSHOT: &str = include_str!(concat!(
    "../fixtures/catalog/live-",
    embedded_built_at!(),
    ".json"
));
const EMBEDDED_BUILT_AT: &str = embedded_built_at!();

const SCHEMA_ERROR: &str = "Kenari catalog has an unsupported schema";
const ID_ERROR: &str = "Kenari catalog contains an invalid or duplicate model ID";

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
///
/// Beyond the contract: `sunset_at` is epoch seconds, an RFC 3339 timestamp or a
/// `YYYY-MM-DD` date (anything else reads as no sunset), and `subscriber_only` is a
/// plain boolean field.
pub fn parse_models_response(body: &serde_json::Value) -> Result<Vec<ModelSpec>> {
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::msg(SCHEMA_ERROR))?;
    let mut seen = BTreeSet::new();
    let mut models = Vec::with_capacity(data.len());
    for entry in data {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| is_valid_model_id(id))
            .ok_or_else(|| Error::msg(ID_ERROR))?;
        if !seen.insert(id) {
            return Err(Error::msg(ID_ERROR));
        }
        models.push(parse_model(id, entry));
    }
    Ok(models)
}

fn parse_model(id: &str, m: &Value) -> ModelSpec {
    let str_field = |key: &str| m.get(key).and_then(Value::as_str).map(str::to_owned);
    let bool_field = |key: &str| m.get(key).and_then(Value::as_bool);

    let modalities = |side: &str| -> BTreeSet<Modality> {
        string_items(m.pointer(&format!("/modalities/{side}")))
            .filter_map(Modality::from_wire)
            .collect()
    };

    let mut spec = ModelSpec {
        id: id.to_owned(),
        name: str_field("name"),
        owned_by: str_field("owned_by"),
        context: m.get("context_length").and_then(whole_number),
        // The first field the gateway actually published wins (JS `??`), then it must be
        // a usable number: a negative `max_output_tokens` is no reason to read a stale
        // `output_limit` next to it.
        max_output: ["max_output_tokens", "output_limit", "max_completion_tokens"]
            .iter()
            .filter_map(|key| m.get(*key))
            .find(|v| !v.is_null())
            .and_then(whole_number),
        input: modalities("input"),
        output: modalities("output"),
        endpoints: string_items(m.get("endpoints"))
            .map(str::to_owned)
            .collect(),
        tool_call: bool_field("tool_call"),
        reasoning: Reasoning {
            supported: bool_field("reasoning"),
            efforts: reasoning_options(m.get("reasoning_options")),
            toggle: bool_field("reasoning_toggle"),
            default: m
                .get("reasoning_default")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| Effort(s.to_owned())),
        },
        protocols: BTreeSet::new(),
        protocols_inferred: false,
        price: m.get("pricing").filter(|p| p.is_object()).map(parse_price),
        sunset_at: m.get("sunset_at").and_then(parse_timestamp),
        subscriber_only: bool_field("subscriber_only").unwrap_or(false),
    };

    match m.get("protocols").and_then(Value::as_array) {
        Some(_) => {
            spec.protocols = string_items(m.get("protocols"))
                .filter_map(Protocol::from_wire_name)
                .collect();
        }
        None if spec.is_chat() => {
            spec.protocols = infer_protocols(&spec);
            spec.protocols_inferred = true;
        }
        None => {}
    }
    spec
}

/// The string elements of an array value; anything else yields nothing.
fn string_items(value: Option<&Value>) -> impl Iterator<Item = &str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// A non-negative whole number. The gateway sends integers, but `1.0e6` is still one;
/// negatives, fractions and non-numbers are "not published".
fn whole_number(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    (f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f < u64::MAX as f64).then_some(f as u64)
}

/// `None` means the gateway published nothing, an array means it published a list
/// (possibly empty). Confusing the two was the most repeated defect in the old CLI.
fn reasoning_options(value: Option<&Value>) -> Option<Vec<Effort>> {
    let items = value?.as_array()?;
    let mut efforts: Vec<Effort> = Vec::new();
    for item in items.iter().filter_map(Value::as_str) {
        if !efforts.iter().any(|e| e.as_str() == item) {
            efforts.push(Effort(item.to_owned()));
        }
    }
    Some(efforts)
}

fn parse_price(pricing: &Value) -> Price {
    let free = pricing.get("free").and_then(Value::as_bool) == Some(true);
    // A price in a unit we do not know would print a wrong number, so it stays unknown.
    let known_unit = match pricing.get("unit") {
        None | Some(Value::Null) => true,
        Some(unit) => unit.as_str() == Some("micro_idr_per_1m_tokens"),
    };
    let amount = |key: &str| -> Option<i64> {
        if free {
            Some(0)
        } else if known_unit {
            pricing
                .get(key)
                .and_then(whole_number)
                .and_then(|n| i64::try_from(n).ok())
        } else {
            None
        }
    };
    Price {
        free,
        input: amount("input"),
        output: amount("output"),
        cache_read: amount("cache_read"),
        cache_write: amount("cache_write"),
    }
}

fn parse_timestamp(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => {
            if let Ok(t) = time::OffsetDateTime::parse(s, &Rfc3339) {
                return Some(t.unix_timestamp());
            }
            let date_only = time::macros::format_description!("[year]-[month]-[day]");
            time::Date::parse(s, &date_only)
                .ok()
                .map(|d| d.midnight().assume_utc().unix_timestamp())
        }
        _ => None,
    }
}

/// The fallback while `/v1/models` has no `protocols` field (DESIGN.md §12.1):
/// chat models get OpenAI Chat and Responses, plus Anthropic Messages when
/// `owned_by == "anthropic"`. Non-chat models get nothing.
pub fn infer_protocols(spec: &ModelSpec) -> std::collections::BTreeSet<crate::Protocol> {
    let mut protocols = BTreeSet::new();
    if spec.is_chat() {
        protocols.insert(Protocol::OpenAiChat);
        protocols.insert(Protocol::OpenAiResponses);
        if spec.owned_by.as_deref() == Some("anthropic") {
            protocols.insert(Protocol::AnthropicMessages);
        }
    }
    protocols
}

/// Apply a preset. `now` is epoch seconds. Keeps catalog order.
pub fn select<'a>(models: &'a [ModelSpec], preset: &Preset, now: i64) -> Vec<&'a ModelSpec> {
    let keep: Box<dyn Fn(&ModelSpec) -> bool> = match preset {
        Preset::Named(PresetName::Agentic) => Box::new(move |m| {
            m.is_chat()
                && m.tool_call != Some(false)
                && !m
                    .sunset_at
                    .is_some_and(|t| t <= now.saturating_add(SUNSET_GRACE_SECS))
        }),
        Preset::Named(PresetName::All) => Box::new(|m| m.is_chat()),
        Preset::Named(PresetName::Free) => Box::new(|m| m.is_chat() && m.is_free()),
        Preset::Ids(ids) => Box::new(|m| ids.contains(&m.id)),
    };
    models.iter().filter(|m| keep(m)).collect()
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
///
/// `refresh == false` never touches the network. A stale cache then reports
/// "refresh not requested" as its error. The embedded snapshot is used whenever no
/// usable cache exists and the gateway is the production one, labelled
/// [`CatalogSource::Embedded`] with its build date. It is a copy of the production
/// gateway's list, so it is offered only for that gateway; for staging or local
/// development a wrong list would be worse than a clear error.
pub fn load(
    paths: &crate::paths::Paths,
    fetcher: &dyn CatalogFetcher,
    refresh: bool,
    now: i64,
) -> Result<Catalog> {
    let gateway = fetcher.gateway().trim_end_matches('/').to_owned();
    let cache_file = paths.catalog_cache();

    let mut fetch_error = None;
    if refresh {
        match fetcher
            .fetch_models()
            .and_then(|body| parse_models_response(&body))
        {
            Ok(models) => {
                let catalog = Catalog {
                    version: CACHE_VERSION,
                    fetched_at: now,
                    gateway,
                    source: Some(CatalogSource::Live),
                    models,
                };
                // A cache we cannot write (read-only home, full disk) must not fail a
                // launch that already has a good list in hand.
                let _ = write_cache(&cache_file, &catalog);
                return Ok(catalog);
            }
            Err(e) => fetch_error = Some(e.to_string()),
        }
    }

    if let Some(mut cached) = read_cache(&cache_file, &gateway) {
        let age_secs = u64::try_from(now.saturating_sub(cached.fetched_at)).unwrap_or(0);
        cached.source = Some(if age_secs <= FRESH_SECS {
            CatalogSource::Cache { age_secs }
        } else {
            CatalogSource::StaleCache {
                age_secs,
                error: fetch_error.unwrap_or_else(|| "refresh not requested".to_owned()),
            }
        });
        return Ok(cached);
    }

    if gateway == DEFAULT_GATEWAY {
        return embedded();
    }
    Err(Error::msg(match fetch_error {
        Some(e) => format!(
            "Kenari model catalog unavailable from {gateway}: {e}. Check your connection, then run: kenari models"
        ),
        None => format!(
            "Kenari model catalog for {gateway} is not cached yet. Run: kenari models"
        ),
    }))
}

/// The snapshot built into this binary.
pub fn embedded() -> Result<Catalog> {
    let body: Value = serde_json::from_str(EMBEDDED_SNAPSHOT)
        .map_err(|e| Error::msg(format!("embedded Kenari catalog is corrupt: {e}")))?;
    let built = time::Date::parse(
        EMBEDDED_BUILT_AT,
        time::macros::format_description!("[year]-[month]-[day]"),
    )
    .map_err(|e| Error::msg(format!("embedded Kenari catalog has a bad date: {e}")))?;
    Ok(Catalog {
        version: CACHE_VERSION,
        fetched_at: built.midnight().assume_utc().unix_timestamp(),
        gateway: DEFAULT_GATEWAY.to_owned(),
        source: Some(CatalogSource::Embedded {
            built_at: EMBEDDED_BUILT_AT.to_owned(),
        }),
        models: parse_models_response(&body)?,
    })
}

fn write_cache(path: &std::path::Path, catalog: &Catalog) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(catalog)
        .map_err(|e| Error::msg(format!("cannot serialize the catalog cache: {e}")))?;
    crate::fsx::write_atomic(path, &bytes, crate::fsx::Mode::Private)
}

/// A usable cache for `gateway`, or `None`. Everything wrong with a cache (missing,
/// unreadable, corrupt, other version, other gateway, bad ids) means "no cache": it is
/// regenerable, so blocking a launch over one would trade a refresh for an outage.
fn read_cache(path: &std::path::Path, gateway: &str) -> Option<Catalog> {
    let raw = std::fs::read(path).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    // Checked before the full parse: a newer binary may have changed the shape.
    if value.get("version").and_then(Value::as_u64) != Some(u64::from(CACHE_VERSION)) {
        return None;
    }
    let catalog: Catalog = serde_json::from_value(value).ok()?;
    if catalog.gateway != gateway {
        return None;
    }
    let mut ids = BTreeSet::new();
    catalog
        .models
        .iter()
        .all(|m| is_valid_model_id(&m.id) && ids.insert(m.id.as_str()))
        .then_some(catalog)
}

#[cfg(test)]
mod tests;
