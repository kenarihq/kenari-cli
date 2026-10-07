//! The live model list, normalized into [`ModelSpec`]s. DESIGN.md §6.2.
//!
//! Sources, in order: live `GET /v1/models`, a fresh cache (24 h), a stale cache
//! (with a warning), then a snapshot embedded at build time (first offline run
//! only, clearly labelled). The cache lives at `Paths::cache()/catalog.json`.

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

/// The `/v1/models` body captured on [`EMBEDDED_BUILT_AT`], for the first run on a
/// machine that is offline and has never cached anything.
const EMBEDDED_SNAPSHOT: &str = include_str!("../fixtures/catalog/live-2026-10-07.json");
const EMBEDDED_BUILT_AT: &str = "2026-10-07";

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
/// "refresh not requested" as its error. The embedded snapshot is a copy of the
/// production gateway's list, so it is offered only for that gateway; for staging or
/// local development a wrong list would be worse than a clear error.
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
    crate::paths::write_private_atomic(path, &bytes)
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
mod tests {
    use std::cell::{Cell, RefCell};

    use serde_json::json;

    use super::*;
    use crate::paths::testing::FakeEnv;
    use crate::paths::{Os, Paths};

    const LIVE: &str = include_str!("../fixtures/catalog/live-2026-10-07.json");
    const RICH: &str = include_str!("../fixtures/catalog/rich.json");
    const SPARSE: &str = include_str!("../fixtures/catalog/sparse.json");
    /// 2026-10-07T00:00:00Z
    const NOW: i64 = 1_791_331_200;
    const HOUR: i64 = 3600;

    fn parse(text: &str) -> Result<Vec<ModelSpec>> {
        parse_models_response(&serde_json::from_str(text).unwrap())
    }

    fn one(model: Value) -> ModelSpec {
        let mut model = model;
        model["id"] = json!("model");
        parse_models_response(&json!({ "data": [model] }))
            .unwrap()
            .remove(0)
    }

    // ---- parse_models_response

    #[test]
    fn catalog_normalizes_reasoning_options_into_three_distinct_states() {
        // Null means the gateway published nothing, [] means "no levels". Confusing the
        // two was the most repeated defect in the old CLI, so every case is pinned.
        let cases = [
            (json!({}), None),
            (json!({ "reasoning_options": [] }), Some(vec![])),
            (
                json!({ "reasoning_options": ["high", "xhigh"] }),
                Some(vec!["high", "xhigh"]),
            ),
            (
                json!({ "reasoning_options": ["high", "high", "xhigh"] }),
                Some(vec!["high", "xhigh"]),
            ),
            (
                json!({ "reasoning_options": ["high", 5, null] }),
                Some(vec!["high"]),
            ),
            (json!({ "reasoning_options": "high" }), None),
            (json!({ "reasoning_options": null }), None),
        ];
        for (model, expected) in cases {
            let spec = one(model.clone());
            let expected =
                expected.map(|v: Vec<&str>| v.into_iter().map(|s| Effort(s.into())).collect());
            assert_eq!(spec.reasoning.efforts, expected, "{model}");
        }
    }

    #[test]
    fn unknown_reasoning_levels_are_kept_in_order() {
        let spec = one(json!({ "reasoning_options": ["minimal", "ultra", "low"] }));
        let levels: Vec<_> = spec
            .reasoning
            .efforts
            .unwrap()
            .iter()
            .map(|e| e.0.clone())
            .collect();
        assert_eq!(levels, ["minimal", "ultra", "low"]);
    }

    #[test]
    fn rejects_a_body_without_a_data_array() {
        for body in [
            json!({ "models": [] }),
            json!({ "data": {} }),
            json!({ "data": "x" }),
            json!([]),
            json!(null),
        ] {
            let err = parse_models_response(&body).unwrap_err().to_string();
            assert_eq!(err, "Kenari catalog has an unsupported schema", "{body}");
        }
        assert!(parse(include_str!("../fixtures/catalog/invalid-no-data.json")).is_err());
        assert_eq!(
            parse_models_response(&json!({ "data": [] })).unwrap(),
            vec![]
        );
    }

    #[test]
    fn rejects_invalid_or_duplicate_ids() {
        for text in [
            include_str!("../fixtures/catalog/invalid-duplicate-id.json"),
            include_str!("../fixtures/catalog/invalid-id-slash.json"),
            include_str!("../fixtures/catalog/invalid-id-space.json"),
            include_str!("../fixtures/catalog/invalid-id-type.json"),
        ] {
            let err = parse(text).unwrap_err().to_string();
            assert_eq!(
                err, "Kenari catalog contains an invalid or duplicate model ID",
                "{text}"
            );
        }
        for model in [
            json!({}),
            json!(5),
            json!(null),
            json!({ "id": "" }),
            json!({ "id": null }),
        ] {
            assert!(parse_models_response(&json!({ "data": [model] })).is_err());
        }
    }

    #[test]
    fn a_sparse_catalog_leaves_everything_unknown() {
        let models = parse(SPARSE).unwrap();
        assert_eq!(models.len(), 2);
        let m = &models[0];
        assert_eq!(m.id, "glm-5-2");
        assert_eq!((m.name.as_deref(), m.owned_by.as_deref()), (None, None));
        assert_eq!(
            (m.context, m.max_output, m.tool_call, m.sunset_at),
            (None, None, None, None)
        );
        assert_eq!(m.reasoning, Reasoning::default());
        assert!(m.input.is_empty() && m.output.is_empty() && m.endpoints.is_empty());
        assert_eq!(m.price, None);
        assert!(!m.subscriber_only);
        // No endpoints published means "not known to be chat": nothing is guessed.
        assert!(m.protocols.is_empty() && !m.protocols_inferred);
        assert_eq!(m.display_name(), "glm-5-2");
    }

    #[test]
    fn a_rich_catalog_carries_every_field() {
        let models = parse(RICH).unwrap();
        assert_eq!(models.len(), 4);
        let fable = &models[0];
        assert_eq!(fable.name.as_deref(), Some("Claude Fable 5"));
        assert_eq!(fable.owned_by.as_deref(), Some("anthropic"));
        assert_eq!(fable.context, Some(1_000_000));
        assert_eq!(fable.max_output, Some(128_000));
        assert_eq!(
            fable.input,
            BTreeSet::from([
                Modality::Text,
                Modality::Image,
                Modality::Pdf,
                Modality::File
            ])
        );
        assert_eq!(fable.output, BTreeSet::from([Modality::Text]));
        assert!(fable.is_chat());
        assert_eq!(fable.tool_call, Some(true));
        assert_eq!(fable.reasoning.supported, Some(true));
        assert_eq!(fable.reasoning.efforts.as_ref().unwrap().len(), 5);
        assert_eq!(fable.reasoning.toggle, Some(false));
        assert_eq!(fable.reasoning.default, Some(Effort("high".into())));
        assert_eq!(fable.protocols, BTreeSet::from(Protocol::ALL));
        assert!(!fable.protocols_inferred);
        assert_eq!(
            fable.price,
            Some(Price {
                free: false,
                input: Some(210_000_000_000),
                output: Some(1_000_000_000_000),
                cache_read: Some(21_000_000_000),
                cache_write: Some(260_000_000_000),
            })
        );
        assert_eq!(fable.sunset_at, None);
        assert!(fable.subscriber_only);
    }

    #[test]
    fn pricing_is_trusted_only_in_the_documented_unit() {
        let models = parse(RICH).unwrap();
        // `legacy-chat-1` is priced in an unknown unit: the numbers are not shown.
        let legacy = &models[2];
        assert_eq!(
            legacy.price,
            Some(Price {
                free: false,
                input: None,
                output: None,
                cache_read: None,
                cache_write: None
            })
        );
        // A price object with no unit is read as the documented unit.
        let spec = one(json!({ "pricing": { "input": 10, "output": 20 } }));
        assert_eq!(spec.price.unwrap().output, Some(20));
        // Negative or fractional prices are not prices.
        let spec = one(json!({ "pricing": { "input": -1, "output": 1.5 } }));
        let price = spec.price.unwrap();
        assert_eq!((price.input, price.output), (None, None));
        // No pricing object at all is unknown, not free.
        assert_eq!(one(json!({ "pricing": null })).price, None);
        assert_eq!(one(json!({})).price, None);
    }

    #[test]
    fn free_means_every_price_is_zero_even_in_an_unknown_unit() {
        let models = parse(RICH).unwrap();
        let free = &models[1];
        assert!(free.is_free());
        assert_eq!(
            free.price,
            Some(Price {
                free: true,
                input: Some(0),
                output: Some(0),
                cache_read: Some(0),
                cache_write: Some(0)
            })
        );
        let spec = one(json!({ "pricing": { "free": true, "unit": "usd_per_1k", "input": 9 } }));
        assert_eq!(spec.price.unwrap().input, Some(0));
        // Only a real boolean counts.
        assert!(!one(json!({ "pricing": { "free": "true" } })).is_free());
    }

    #[test]
    fn unknown_modalities_and_protocols_are_dropped_not_fatal() {
        let models = parse(RICH).unwrap();
        let agnes = &models[1];
        assert_eq!(
            agnes.input,
            BTreeSet::from([Modality::Text, Modality::Image, Modality::File]),
            "hologram is not a modality we know"
        );
        assert_eq!(agnes.protocols, BTreeSet::from([Protocol::OpenAiChat]));
        assert!(
            !agnes.protocols_inferred,
            "an explicit list is never inferred"
        );
    }

    #[test]
    fn max_output_prefers_the_new_field_then_falls_back() {
        let models = parse(RICH).unwrap();
        assert_eq!(models[0].max_output, Some(128_000), "max_output_tokens");
        assert_eq!(models[1].max_output, Some(16_384), "output_limit");
        assert_eq!(models[2].max_output, Some(4_096), "max_completion_tokens");
        assert_eq!(
            one(json!({ "max_output_tokens": 1, "output_limit": 2, "max_completion_tokens": 3 }))
                .max_output,
            Some(1)
        );
        assert_eq!(
            one(json!({ "max_output_tokens": null, "output_limit": 2 })).max_output,
            Some(2)
        );
    }

    #[test]
    fn max_output_and_context_reject_negative_and_fractional_numbers() {
        for bad in [
            json!(-5),
            json!(2.5),
            json!("4096"),
            json!(true),
            json!(null),
        ] {
            let spec = one(json!({ "max_output_tokens": bad, "context_length": bad }));
            assert_eq!(spec.max_output, None, "{bad}");
            assert_eq!(spec.context, None, "{bad}");
        }
        // A bad first field does not fall through to a stale second one.
        assert_eq!(
            one(json!({ "max_output_tokens": -1, "output_limit": 8 })).max_output,
            None
        );
        // A whole number written as a float is still whole.
        assert_eq!(
            one(json!({ "context_length": 1.0e6 })).context,
            Some(1_000_000)
        );
        assert_eq!(one(json!({ "context_length": 0 })).context, Some(0));
    }

    #[test]
    fn protocols_are_inferred_for_chat_models_that_do_not_publish_them() {
        let spec = one(json!({ "endpoints": ["chat"], "owned_by": "openai" }));
        assert_eq!(
            spec.protocols,
            BTreeSet::from([Protocol::OpenAiChat, Protocol::OpenAiResponses])
        );
        assert!(spec.protocols_inferred);

        let spec = one(json!({ "endpoints": ["chat"], "owned_by": "anthropic" }));
        assert_eq!(spec.protocols, BTreeSet::from(Protocol::ALL));
        assert!(spec.protocols_inferred);

        // Non-chat models get nothing and are not marked inferred.
        let spec = one(json!({ "endpoints": ["images"], "owned_by": "anthropic" }));
        assert!(spec.protocols.is_empty() && !spec.protocols_inferred);

        // An explicit but empty list is the gateway saying "none"; do not override it.
        let spec = one(json!({ "endpoints": ["chat"], "protocols": [] }));
        assert!(spec.protocols.is_empty() && !spec.protocols_inferred);

        // A malformed `protocols` is treated as absent.
        let spec = one(json!({ "endpoints": ["chat"], "protocols": "openai-chat" }));
        assert!(spec.protocols_inferred);
    }

    #[test]
    fn infer_protocols_ignores_what_the_spec_already_holds() {
        let mut spec = one(json!({ "endpoints": ["chat"], "owned_by": "anthropic" }));
        spec.protocols.clear();
        assert_eq!(infer_protocols(&spec), BTreeSet::from(Protocol::ALL));
        spec.endpoints.clear();
        assert!(infer_protocols(&spec).is_empty());
    }

    #[test]
    fn sunset_accepts_epoch_seconds_rfc3339_and_dates() {
        let models = parse(RICH).unwrap();
        assert_eq!(models[1].sunset_at, Some(1_791_590_400), "RFC 3339");
        assert_eq!(models[2].sunset_at, Some(NOW), "epoch seconds");
        assert_eq!(
            one(json!({ "sunset_at": "2026-10-07" })).sunset_at,
            Some(NOW)
        );
        assert_eq!(
            one(json!({ "sunset_at": "2026-10-07T07:00:00+07:00" })).sunset_at,
            Some(NOW)
        );
        for junk in [
            json!("soon"),
            json!(null),
            json!(true),
            json!([]),
            json!(""),
        ] {
            assert_eq!(one(json!({ "sunset_at": junk })).sunset_at, None, "{junk}");
        }
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let spec = one(json!({ "wibble": [1, 2, 3], "modalities": { "weird": true } }));
        assert!(spec.input.is_empty());
    }

    #[test]
    fn the_live_snapshot_parses_and_matches_what_production_sent() {
        let models = parse(LIVE).unwrap();
        assert_eq!(models.len(), 101);
        let chat: Vec<_> = models.iter().filter(|m| m.is_chat()).collect();
        assert!(chat.len() > 50);
        // Every chat model can be reached over at least one protocol.
        assert!(chat.iter().all(|m| !m.protocols.is_empty()));
        // The server does not publish `protocols` yet, so all of them were inferred.
        assert!(chat.iter().all(|m| m.protocols_inferred));
        let fable = models.iter().find(|m| m.id == "claude-fable-5").unwrap();
        assert!(fable.protocols.contains(&Protocol::AnthropicMessages));
        assert_eq!(fable.context, Some(1_000_000));
        assert_eq!(fable.price.as_ref().unwrap().input, Some(210_000_000_000));
        let free = models
            .iter()
            .find(|m| m.id == "agnes-2-0-flash:free")
            .unwrap();
        assert!(free.is_free());
        // Ids with `:` and `.` are real and valid.
        assert!(models.iter().any(|m| m.id.contains('.')));
        let non_chat = models.iter().find(|m| m.id == "gpt-image-2").unwrap();
        assert!(!non_chat.is_chat() && non_chat.protocols.is_empty());
    }

    // ---- select

    fn presets_fixture() -> Vec<ModelSpec> {
        let mk = |v: Value| one(v);
        let mut models = vec![
            mk(json!({ "endpoints": ["chat"], "tool_call": true })),
            mk(json!({ "endpoints": ["chat"] })),
            mk(json!({ "endpoints": ["chat"], "tool_call": false })),
            mk(json!({ "endpoints": ["chat"], "tool_call": true, "pricing": { "free": true } })),
            mk(json!({ "endpoints": ["images"], "tool_call": true })),
            mk(json!({ "endpoints": ["chat"], "tool_call": true, "sunset_at": NOW + 3 * 86_400 })),
            mk(json!({ "endpoints": ["chat"], "tool_call": true, "sunset_at": NOW + 30 * 86_400 })),
            mk(json!({ "endpoints": ["chat"], "tool_call": true, "sunset_at": NOW - 86_400 })),
        ];
        for (i, m) in models.iter_mut().enumerate() {
            m.id = format!("m{i}");
        }
        models
    }

    fn ids<'a>(models: &[&'a ModelSpec]) -> Vec<&'a str> {
        models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn agentic_drops_non_chat_no_tools_and_near_sunset() {
        let models = presets_fixture();
        let picked = select(&models, &Preset::default(), NOW);
        // m2: tool_call false. m4: not chat. m5: sunsets in 3 days. m7: already gone.
        // m1 publishes nothing about tools, which is not the same as "no tools".
        assert_eq!(ids(&picked), ["m0", "m1", "m3", "m6"]);
    }

    #[test]
    fn agentic_sunset_boundary_is_exactly_the_grace_window() {
        let mut models = presets_fixture();
        models.truncate(1);
        models[0].sunset_at = Some(NOW + SUNSET_GRACE_SECS);
        assert!(
            select(&models, &Preset::default(), NOW).is_empty(),
            "sunsets exactly at the edge"
        );
        models[0].sunset_at = Some(NOW + SUNSET_GRACE_SECS + 1);
        assert_eq!(select(&models, &Preset::default(), NOW).len(), 1);
    }

    #[test]
    fn all_keeps_every_chat_model_and_free_keeps_the_free_ones() {
        let models = presets_fixture();
        let all = select(&models, &Preset::Named(PresetName::All), NOW);
        assert_eq!(ids(&all), ["m0", "m1", "m2", "m3", "m5", "m6", "m7"]);
        let free = select(&models, &Preset::Named(PresetName::Free), NOW);
        assert_eq!(ids(&free), ["m3"]);
    }

    #[test]
    fn explicit_ids_keep_catalog_order_ignore_unknowns_and_need_not_be_chat() {
        let models = presets_fixture();
        let preset = Preset::Ids(vec!["m4".into(), "nope".into(), "m0".into(), "m4".into()]);
        assert_eq!(ids(&select(&models, &preset, NOW)), ["m0", "m4"]);
        assert!(select(&models, &Preset::Ids(vec![]), NOW).is_empty());
    }

    #[test]
    fn select_on_an_empty_catalog_is_empty() {
        assert!(select(&[], &Preset::default(), NOW).is_empty());
    }

    // ---- load and the cache

    struct FakeFetcher {
        body: RefCell<Result<Value, String>>,
        gateway: String,
        calls: Cell<u32>,
    }

    impl FakeFetcher {
        fn ok(body: Value) -> FakeFetcher {
            FakeFetcher {
                body: RefCell::new(Ok(body)),
                gateway: "https://kenari.id".into(),
                calls: Cell::new(0),
            }
        }
        fn failing(message: &str) -> FakeFetcher {
            FakeFetcher {
                body: RefCell::new(Err(message.into())),
                gateway: "https://kenari.id".into(),
                calls: Cell::new(0),
            }
        }
        fn at(mut self, gateway: &str) -> FakeFetcher {
            self.gateway = gateway.into();
            self
        }
    }

    impl CatalogFetcher for FakeFetcher {
        fn fetch_models(&self) -> Result<Value> {
            self.calls.set(self.calls.get() + 1);
            self.body.borrow().clone().map_err(Error::msg)
        }
        fn gateway(&self) -> String {
            self.gateway.clone()
        }
    }

    fn temp_paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let env =
            FakeEnv::new(Os::Linux, "/unused").with("KENARI_HOME", dir.path().to_str().unwrap());
        let paths = Paths::resolve(&env).unwrap();
        (dir, paths)
    }

    fn body(ids: &[&str]) -> Value {
        json!({ "data": ids.iter().map(|id| json!({ "id": id, "endpoints": ["chat"], "context_length": 1000 })).collect::<Vec<_>>() })
    }

    fn seed_cache(paths: &Paths, gateway: &str, fetched_at: i64, ids: &[&str]) {
        let models = parse_models_response(&body(ids)).unwrap();
        let catalog = Catalog {
            version: CACHE_VERSION,
            fetched_at,
            gateway: gateway.into(),
            source: None,
            models,
        };
        write_cache(&paths.catalog_cache(), &catalog).unwrap();
    }

    fn model_ids(c: &Catalog) -> Vec<&str> {
        c.models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn catalog_refresh_failure_falls_back_to_the_cache_with_its_age() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW - 3 * HOUR, &["glm-5"]);
        let fetcher = FakeFetcher::failing("cannot reach https://kenari.id: timed out");
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert_eq!(model_ids(&c), ["glm-5"]);
        assert_eq!(c.source, Some(CatalogSource::Cache { age_secs: 3 * 3600 }));
        assert_eq!(c.models[0].context, Some(1000));
    }

    #[test]
    fn a_stale_cache_carries_the_fetch_error_for_the_warning() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW - 30 * HOUR, &["glm-5"]);
        let fetcher = FakeFetcher::failing("cannot reach https://kenari.id: timed out");
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert_eq!(
            c.source,
            Some(CatalogSource::StaleCache {
                age_secs: 30 * 3600,
                error: "cannot reach https://kenari.id: timed out".into()
            })
        );
    }

    #[test]
    fn the_freshness_boundary_is_24_hours_inclusive() {
        let (_dir, paths) = temp_paths();
        let fetcher = FakeFetcher::failing("down");
        seed_cache(&paths, "https://kenari.id", NOW - FRESH_SECS as i64, &["a"]);
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert!(matches!(c.source, Some(CatalogSource::Cache { .. })));
        seed_cache(
            &paths,
            "https://kenari.id",
            NOW - FRESH_SECS as i64 - 1,
            &["a"],
        );
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert!(matches!(c.source, Some(CatalogSource::StaleCache { .. })));
    }

    #[test]
    fn catalog_always_fetches_despite_a_recent_cache_when_refreshing() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW - 60, &["old-model"]);
        let fetcher = FakeFetcher::ok(body(&["fresh-model"]));
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert_eq!(fetcher.calls.get(), 1);
        assert_eq!(model_ids(&c), ["fresh-model"]);
        assert_eq!(c.source, Some(CatalogSource::Live));
        assert_eq!(
            (c.fetched_at, c.gateway.as_str()),
            (NOW, "https://kenari.id")
        );
    }

    #[test]
    fn a_live_fetch_is_written_to_the_cache_and_read_back() {
        let (_dir, paths) = temp_paths();
        let live = load(&paths, &FakeFetcher::ok(body(&["a", "b"])), true, NOW).unwrap();
        let fetcher = FakeFetcher::failing("offline");
        let cached = load(&paths, &fetcher, false, NOW + HOUR).unwrap();
        assert_eq!(
            fetcher.calls.get(),
            0,
            "refresh=false never touches the network"
        );
        assert_eq!(cached.models, live.models);
        assert_eq!(cached.source, Some(CatalogSource::Cache { age_secs: 3600 }));
    }

    #[cfg(unix)]
    #[test]
    fn the_cache_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, paths) = temp_paths();
        load(&paths, &FakeFetcher::ok(body(&["a"])), true, NOW).unwrap();
        let mode = std::fs::metadata(paths.catalog_cache())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn without_refresh_a_stale_cache_is_used_and_says_why() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW - 48 * HOUR, &["a"]);
        let fetcher = FakeFetcher::ok(body(&["b"]));
        let c = load(&paths, &fetcher, false, NOW).unwrap();
        assert_eq!(fetcher.calls.get(), 0);
        assert_eq!(model_ids(&c), ["a"]);
        assert_eq!(
            c.source,
            Some(CatalogSource::StaleCache {
                age_secs: 48 * 3600,
                error: "refresh not requested".into()
            })
        );
    }

    #[test]
    fn a_cache_from_another_gateway_is_never_reused() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://old.example", NOW - 60, &["old-model"]);
        let fetcher = FakeFetcher::failing("nope").at("https://new.example");
        let err = load(&paths, &fetcher, true, NOW).unwrap_err().to_string();
        assert!(
            err.contains("https://new.example") && err.contains("nope"),
            "{err}"
        );
        assert!(err.contains("run: kenari models"), "{err}");
        // Not even when the caller never asked for a refresh.
        let err = load(&paths, &fetcher, false, NOW).unwrap_err().to_string();
        assert!(
            err.contains("not cached yet") && err.contains("Run: kenari models"),
            "{err}"
        );
    }

    #[test]
    fn a_trailing_slash_on_the_gateway_still_matches_its_cache() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW - 60, &["a"]);
        let fetcher = FakeFetcher::failing("down").at("https://kenari.id/");
        assert_eq!(
            model_ids(&load(&paths, &fetcher, true, NOW).unwrap()),
            ["a"]
        );
    }

    #[test]
    fn a_catalog_cache_of_any_other_version_is_discarded_never_fatal() {
        let (_dir, paths) = temp_paths();
        // Version 4 stands for a file written by a newer kenari, 2 for an older one.
        // Discarding beats failing: the cache is regenerable.
        for version in [0u32, 2, 4] {
            let text = json!({
                "version": version,
                "fetched_at": NOW,
                "gateway": "https://kenari.id",
                "models": [{ "id": "x", "future_shape": 1 }],
                "something_new": true
            });
            std::fs::create_dir_all(&paths.cache).unwrap();
            std::fs::write(paths.catalog_cache(), text.to_string()).unwrap();
            assert!(
                read_cache(&paths.catalog_cache(), "https://kenari.id").is_none(),
                "version {version}"
            );
            let fetcher = FakeFetcher::failing("down");
            let c = load(&paths, &fetcher, true, NOW).unwrap();
            assert!(
                matches!(c.source, Some(CatalogSource::Embedded { .. })),
                "version {version}"
            );
        }
    }

    #[test]
    fn a_cached_model_missing_fields_reads_as_unknown_not_missing() {
        let (_dir, paths) = temp_paths();
        // A cache written before a field existed loads, with that field unknown, so no
        // consumer has to guard for it.
        std::fs::create_dir_all(&paths.cache).unwrap();
        std::fs::write(
            paths.catalog_cache(),
            json!({
                "version": CACHE_VERSION,
                "fetched_at": NOW,
                "gateway": "https://kenari.id",
                "models": [{ "id": "glm-5-2" }, { "id": "gpt-5-6-luna", "reasoning": { "efforts": ["high"] } }]
            })
            .to_string(),
        )
        .unwrap();
        let c = load(&paths, &FakeFetcher::failing("x"), false, NOW).unwrap();
        assert_eq!(c.models[0].reasoning.efforts, None);
        assert_eq!(c.models[0].protocols, BTreeSet::new());
        assert_eq!(
            c.models[1].reasoning.efforts,
            Some(vec![Effort("high".into())])
        );
    }

    #[test]
    fn unreadable_corrupt_or_inconsistent_caches_are_ignored() {
        let (_dir, paths) = temp_paths();
        std::fs::create_dir_all(&paths.cache).unwrap();
        let good = |models: Value| json!({ "version": CACHE_VERSION, "fetched_at": NOW, "gateway": "https://kenari.id", "models": models });
        let cases = [
            "".to_owned(),
            "{ not json".to_owned(),
            "[]".to_owned(),
            json!({ "version": CACHE_VERSION }).to_string(),
            good(json!([{ "id": "a" }, { "id": "a" }])).to_string(),
            good(json!([{ "id": "a/b" }])).to_string(),
            good(json!([{ "id": "" }])).to_string(),
            good(json!([{ "name": "no id" }])).to_string(),
            good(json!("models")).to_string(),
        ];
        for text in cases {
            std::fs::write(paths.catalog_cache(), &text).unwrap();
            assert!(
                read_cache(&paths.catalog_cache(), "https://kenari.id").is_none(),
                "{text}"
            );
        }
        std::fs::write(
            paths.catalog_cache(),
            good(json!([{ "id": "ok" }])).to_string(),
        )
        .unwrap();
        assert!(read_cache(&paths.catalog_cache(), "https://kenari.id").is_some());
    }

    #[test]
    fn a_future_fetched_at_reads_as_age_zero() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW + 5 * HOUR, &["a"]);
        let c = load(&paths, &FakeFetcher::failing("x"), false, NOW).unwrap();
        assert_eq!(c.source, Some(CatalogSource::Cache { age_secs: 0 }));
    }

    #[test]
    fn a_bad_live_body_counts_as_a_failed_fetch() {
        let (_dir, paths) = temp_paths();
        seed_cache(&paths, "https://kenari.id", NOW - 30 * HOUR, &["a"]);
        let fetcher = FakeFetcher::ok(json!({ "error": "maintenance" }));
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert_eq!(model_ids(&c), ["a"]);
        match c.source {
            Some(CatalogSource::StaleCache { error, .. }) => {
                assert_eq!(error, "Kenari catalog has an unsupported schema");
            }
            other => panic!("{other:?}"),
        }
        // And it did not clobber the cache with garbage.
        assert!(read_cache(&paths.catalog_cache(), "https://kenari.id").is_some());
    }

    #[test]
    fn offline_first_run_on_the_default_gateway_uses_the_embedded_snapshot() {
        let (_dir, paths) = temp_paths();
        let fetcher = FakeFetcher::failing("cannot reach https://kenari.id: offline");
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert_eq!(
            c.source,
            Some(CatalogSource::Embedded {
                built_at: "2026-10-07".into()
            })
        );
        assert_eq!(c.models.len(), 101);
        assert_eq!(c.fetched_at, NOW, "built_at is the fixture date");
        assert_eq!(c.gateway, "https://kenari.id");
        // The snapshot is a fallback, not a cache: it is never written down.
        assert!(!paths.catalog_cache().exists());
        // Without a refresh request it is used too.
        let c = load(&paths, &FakeFetcher::ok(body(&["x"])), false, NOW).unwrap();
        assert!(matches!(c.source, Some(CatalogSource::Embedded { .. })));
    }

    #[test]
    fn an_unwritable_cache_does_not_fail_a_good_live_fetch() {
        let dir = tempfile::tempdir().unwrap();
        // The cache "directory" is a file, so the write must fail.
        let blocker = dir.path().join("cache");
        std::fs::write(&blocker, "in the way").unwrap();
        let env =
            FakeEnv::new(Os::Linux, "/unused").with("KENARI_HOME", dir.path().to_str().unwrap());
        let paths = Paths::resolve(&env).unwrap();
        assert_eq!(paths.cache, blocker);
        let c = load(&paths, &FakeFetcher::ok(body(&["a"])), true, NOW).unwrap();
        assert_eq!(c.source, Some(CatalogSource::Live));
    }

    #[test]
    fn the_embedded_snapshot_matches_its_fixture() {
        let c = embedded().unwrap();
        assert_eq!(c.models, parse(LIVE).unwrap());
        assert_eq!(c.version, CACHE_VERSION);
    }
}
