//! `kenari models`, and the catalog loading `run` shares.

use kenari_core::catalog::{self, Catalog, CatalogSource};
use kenari_core::config::Config;
use kenari_core::{Modality, ModelSpec, Preset, Result};
use serde_json::json;

use crate::cli::PresetArg;
use crate::ctx::{now, say, Ctx};
use crate::fmt;
use crate::i18n::{t, tn};

/// The catalog for a command that needs the list: a fresh cache without touching the
/// network, otherwise the gateway, and when that fails the best thing we have, with
/// the reason in `source`. `refresh` skips the fresh-cache shortcut.
pub fn load_catalog(ctx: &Ctx, refresh: bool) -> Result<Catalog> {
    let key = ctx.key()?.map(|(key, _)| key);
    let client = ctx.client(key);
    if !refresh {
        if let Ok(cached) = catalog::load(&ctx.paths, &client, false, now()) {
            if matches!(cached.source, Some(CatalogSource::Cache { .. })) {
                return Ok(cached);
            }
        }
    }
    catalog::load(&ctx.paths, &client, true, now())
}

/// What to tell the person when the list in hand is not a fresh one (R49): a stale cache
/// says why the refresh failed, and the embedded snapshot, which is only ever a fallback,
/// is labelled as one. `None` for a list that came from the gateway or a fresh cache.
pub fn fallback_notice(source: &CatalogSource) -> Option<String> {
    match source {
        CatalogSource::Live | CatalogSource::Cache { .. } => None,
        CatalogSource::StaleCache { error, .. } => Some(t!("models.fallback.stale", error = error)),
        CatalogSource::Embedded { built_at } => {
            Some(t!("models.fallback.embedded", built_at = built_at))
        }
    }
}

/// [`fallback_notice`] as a warning, once per command, then whatever the catalog parse
/// dropped or cleaned (R59).
pub fn warn_on_fallback(ctx: &Ctx, catalog: &Catalog) {
    if let Some(notice) = catalog.source.as_ref().and_then(fallback_notice) {
        ctx.warn_once(&notice);
    }
    for warning in &catalog.warnings {
        ctx.warn_once(warning);
    }
}

pub fn models(ctx: &Ctx, json: bool, preset: Option<PresetArg>, refresh: bool) -> Result<i32> {
    let catalog = load_catalog(ctx, refresh)?;
    for warning in &catalog.warnings {
        ctx.warn_once(warning);
    }
    let preset = match preset {
        Some(arg) => Preset::Named(arg.name()),
        None => configured_preset(ctx)?,
    };
    let chosen = catalog::select(&catalog.models, &preset, now());

    if let Some(source) = &catalog.source {
        ctx.out.note(&t!(
            "models.catalog_line",
            source = fmt::catalog_source(source, &catalog.gateway),
            chosen = chosen.len(),
            total = catalog.models.len(),
            preset = preset_label(&preset)
        ));
    }

    if json {
        let out = json!({
            "source": catalog.source,
            "fetched_at": catalog.fetched_at,
            "gateway": catalog.gateway,
            "preset": preset,
            "models": chosen,
        });
        say!("{}", fmt::json(&out));
        return Ok(0);
    }

    let mut rows = vec![[
        t!("models.header.id"),
        t!("models.header.context"),
        t!("models.header.max_out"),
        t!("models.header.input"),
        t!("models.header.tools"),
        t!("models.header.reasoning"),
        t!("models.header.in_price"),
        t!("models.header.out_price"),
        t!("models.header.sunset"),
    ]
    .to_vec()];
    rows.extend(chosen.iter().map(|m| model_row(m)));
    let right = [false, true, true, false, false, false, true, true, false];
    say!("{}", fmt::table(&rows, &right).trim_end());
    Ok(0)
}

/// `[defaults] preset` from the config, else agentic. A broken config is an error
/// here: silently listing a different set than `run` would use is worse.
fn configured_preset(ctx: &Ctx) -> Result<Preset> {
    Ok(Config::load(&ctx.paths.config_file())?
        .and_then(|c| c.defaults.preset)
        .unwrap_or_default())
}

fn preset_label(preset: &Preset) -> String {
    match preset {
        Preset::Named(name) => name.as_str().to_string(),
        Preset::Ids(ids) => tn!("models.preset_ids", ids.len()),
    }
}

fn model_row(m: &ModelSpec) -> Vec<String> {
    vec![
        m.id.clone(),
        m.context.map_or("-".into(), fmt::compact_count),
        m.max_output.map_or("-".into(), fmt::compact_count),
        input_modalities(m),
        match m.tool_call {
            Some(true) => t!("models.tools.yes"),
            Some(false) => t!("models.tools.no"),
            None => "?".into(),
        },
        reasoning(m),
        price(m, |p| p.input),
        price(m, |p| p.output),
        m.sunset_at.map_or("-".into(), fmt::date),
    ]
}

/// The modalities a person cares about, in a fixed order. `file` is left out: Kenari
/// converts attached documents for every chat model, so it says nothing about the
/// model itself (the full set is in `--json`).
fn input_modalities(m: &ModelSpec) -> String {
    let order = [
        (Modality::Text, "text"),
        (Modality::Image, "image"),
        (Modality::Pdf, "pdf"),
        (Modality::Audio, "audio"),
        (Modality::Video, "video"),
    ];
    let shown: Vec<&str> = order
        .iter()
        .filter(|(modality, _)| m.input.contains(modality))
        .map(|(_, name)| *name)
        .collect();
    if shown.is_empty() {
        "-".into()
    } else {
        shown.join(",")
    }
}

/// Three states, never collapsed: `unknown` (the gateway published nothing),
/// `unsupported` (published, and there are no levels), or the levels.
fn reasoning(m: &ModelSpec) -> String {
    match &m.reasoning.efforts {
        Some(levels) if !levels.is_empty() => levels
            .iter()
            .map(|e| e.as_str())
            .collect::<Vec<_>>()
            .join(","),
        Some(_) => t!("models.reasoning.unsupported"),
        None if m.reasoning.supported == Some(false) => t!("models.reasoning.unsupported"),
        None => t!("models.reasoning.unknown"),
    }
}

fn price(m: &ModelSpec, pick: impl Fn(&kenari_core::Price) -> Option<i64>) -> String {
    match &m.price {
        Some(p) if p.free => fmt::rp(0),
        Some(p) => pick(p).map_or("-".into(), fmt::rp_from_micro),
        None => "-".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kenari_core::{Effort, Price, Reasoning};

    fn spec(id: &str) -> ModelSpec {
        serde_json::from_value(json!({"id": id})).unwrap()
    }

    #[test]
    fn reasoning_keeps_unknown_unsupported_and_levels_apart() {
        let mut m = spec("a");
        assert_eq!(reasoning(&m), "unknown");
        m.reasoning = Reasoning {
            efforts: Some(vec![]),
            ..Reasoning::default()
        };
        assert_eq!(reasoning(&m), "unsupported");
        m.reasoning.efforts = Some(vec![Effort("low".into()), Effort("high".into())]);
        assert_eq!(reasoning(&m), "low,high");
        m.reasoning = Reasoning {
            supported: Some(false),
            ..Reasoning::default()
        };
        assert_eq!(reasoning(&m), "unsupported");
    }

    #[test]
    fn free_models_show_rp0_and_missing_prices_show_a_dash() {
        let mut m = spec("a");
        assert_eq!(price(&m, |p| p.input), "-");
        m.price = Some(Price {
            free: true,
            ..Price::default()
        });
        assert_eq!(price(&m, |p| p.input), "Rp0");
        m.price = Some(Price {
            input: Some(2_500_000_000),
            ..Price::default()
        });
        assert_eq!(price(&m, |p| p.input), "Rp2.500");
        assert_eq!(price(&m, |p| p.output), "-");
    }

    #[test]
    fn file_modality_is_not_shown_as_a_model_input() {
        let m: ModelSpec =
            serde_json::from_value(json!({"id": "a", "input": ["text", "image", "file", "pdf"]}))
                .unwrap();
        assert_eq!(input_modalities(&m), "text,image,pdf");
    }

    // R49: a list that is not fresh says so, whoever uses it (`run`, `configure`).
    #[test]
    fn a_stale_or_built_in_list_is_labelled_and_a_fresh_one_is_not() {
        assert_eq!(fallback_notice(&CatalogSource::Live), None);
        assert_eq!(
            fallback_notice(&CatalogSource::Cache { age_secs: 60 }),
            None
        );
        let stale = fallback_notice(&CatalogSource::StaleCache {
            age_secs: 90_000,
            error: "timed out".into(),
        })
        .unwrap();
        assert_eq!(
            stale,
            "using a stale model list (refresh failed: timed out)"
        );
        let embedded = fallback_notice(&CatalogSource::Embedded {
            built_at: "2026-10-07".into(),
        })
        .unwrap();
        assert!(
            embedded.contains("built into kenari (2026-10-07)"),
            "{embedded}"
        );
        assert!(embedded.contains("may be out of date"), "{embedded}");
        assert!(embedded.contains("kenari models --refresh"), "{embedded}");
    }
}
