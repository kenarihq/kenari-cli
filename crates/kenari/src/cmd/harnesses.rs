//! `kenari harnesses`, and the detection the other commands share.

use kenari_core::credentials::ApiKey;
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::Result;
use kenari_exec::probe::RealProbe;
use kenari_plan::{Depth, Detection, Lifecycle, Meta, Tier};
use serde::Serialize;

use crate::ctx::{say, Ctx};
use crate::fmt;
use crate::i18n::t;

/// One registry entry with what detection found.
#[derive(Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub meta: &'static Meta,
    #[serde(flatten)]
    pub detection: Detection,
    /// Whether the detected version is inside the range the module was tested with.
    /// `None` when there is no version to compare.
    pub tested: Option<bool>,
}

/// The probe every detection goes through: this machine, minus kenari's own shims. The
/// commands it runs never inherit the Kenari key (R35): `KENARI_API_KEY` is dropped by
/// name, and a variable holding `key` is dropped too when the caller has it.
pub fn real_probe(ctx: &Ctx, key: Option<&ApiKey>) -> RealProbe {
    let home = RealEnv
        .home_dir()
        .unwrap_or_else(|| ctx.paths.legacy_home.clone());
    let probe = RealProbe::from_process(home, &[ctx.paths.shim_dir()]);
    match key {
        Some(key) => probe.without_key(key.expose()),
        None => probe,
    }
}

/// Quick detection for every harness. R54: the key is resolved first, only so the probe
/// can keep it from the commands it runs; with none (or a malformed one) the probe still
/// drops `KENARI_API_KEY` by name.
pub fn detect_all(ctx: &Ctx) -> Vec<Row> {
    let key = ctx.key();
    let probe = real_probe(
        ctx,
        key.as_ref().ok().and_then(Option::as_ref).map(|(k, _)| k),
    );
    kenari_harnesses::all()
        .iter()
        .map(|h| {
            let detection = h.detect(&probe, Depth::Quick);
            let tested = detection
                .version
                .as_ref()
                .and_then(|v| h.tested().map(|range| range.matches(v)));
            Row {
                meta: h.meta(),
                detection,
                tested,
            }
        })
        .collect()
}

pub fn tier_label(tier: Tier) -> String {
    match tier {
        Tier::One => "1".to_string(),
        Tier::Two => "2".to_string(),
        Tier::Three => "3".to_string(),
        Tier::Unsupported => t!("harnesses.tier.unsupported"),
    }
}

pub fn lifecycle_label(lifecycle: Lifecycle) -> String {
    match lifecycle {
        Lifecycle::Active => t!("harnesses.lifecycle.active"),
        Lifecycle::Maintenance => t!("harnesses.lifecycle.maintenance"),
        Lifecycle::Archived => t!("harnesses.lifecycle.archived"),
        Lifecycle::Dead => t!("harnesses.lifecycle.dead"),
    }
}

fn status_label(row: &Row) -> String {
    if row.meta.tier == Tier::Unsupported {
        return if row.detection.installed {
            t!("harnesses.status.installed_unsupported")
        } else {
            t!("harnesses.tier.unsupported")
        };
    }
    if !row.detection.installed {
        return t!("harnesses.status.not_installed");
    }
    let version = match (&row.detection.version, &row.detection.version_raw) {
        (Some(v), _) => v.to_string(),
        (None, Some(raw)) => raw.clone(),
        (None, None) => t!("harnesses.status.version_unknown"),
    };
    match row.tested {
        Some(false) => t!("harnesses.status.outside_range", version = version),
        _ => t!("harnesses.status.installed", version = version),
    }
}

/// `kenari harnesses --json` as text, for the support bundle of `kenari trace --bundle`.
pub(crate) fn json_text(ctx: &Ctx) -> String {
    crate::i18n::english(|| fmt::json(&detect_all(ctx)))
}

pub fn harnesses(ctx: &Ctx, json: bool) -> Result<i32> {
    let rows = detect_all(ctx);
    if json {
        say!("{}", fmt::json(&rows));
        return Ok(0);
    }
    if rows.is_empty() {
        say!("{}", t!("harnesses.none"));
        return Ok(0);
    }
    let mut table = vec![vec![
        t!("harnesses.header.id"),
        t!("harnesses.header.name"),
        t!("harnesses.header.tier"),
        t!("harnesses.header.lifecycle"),
        t!("harnesses.header.status"),
    ]];
    for row in &rows {
        table.push(vec![
            row.meta.id.to_string(),
            row.meta.name.to_string(),
            tier_label(row.meta.tier),
            lifecycle_label(row.meta.lifecycle),
            status_label(row),
        ]);
    }
    say!("{}", fmt::table(&table, &[]).trim_end());
    for row in &rows {
        // A tool kenari cannot route says why and what to use instead, in one line. The other
        // tools that name an alternative (a shut-down one) keep the short form.
        if let Some(line) = crate::cmd::run::unsupported_line(row.meta) {
            say!("{}: {line}", row.meta.id);
        } else if let Some(alternative) = row.meta.alternative {
            say!(
                "{}",
                t!(
                    "harnesses.use_instead",
                    id = row.meta.id,
                    alternative = alternative
                )
            );
        }
    }
    if rows
        .iter()
        .any(|row| row.meta.unsupported_reason.is_some() || row.meta.alternative.is_some())
    {
        crate::i18n::note_module_text(ctx);
    }
    Ok(0)
}
