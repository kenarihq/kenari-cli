//! `kenari harnesses`, and the detection the other commands share.

use kenari_core::credentials::ApiKey;
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::Result;
use kenari_exec::probe::RealProbe;
use kenari_plan::{Depth, Detection, Lifecycle, Meta, Tier};
use serde::Serialize;

use crate::ctx::{say, Ctx};
use crate::fmt;

pub const NO_MODULES: &str = "no harness modules yet (M3)";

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

pub fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::One => "1",
        Tier::Two => "2",
        Tier::Three => "3",
        Tier::Unsupported => "unsupported",
    }
}

pub fn lifecycle_label(lifecycle: Lifecycle) -> &'static str {
    match lifecycle {
        Lifecycle::Active => "active",
        Lifecycle::Maintenance => "maintenance",
        Lifecycle::Archived => "archived",
        Lifecycle::Dead => "dead",
    }
}

fn status_label(row: &Row) -> String {
    if row.meta.tier == Tier::Unsupported {
        return if row.detection.installed {
            "installed, unsupported".to_string()
        } else {
            "unsupported".to_string()
        };
    }
    if !row.detection.installed {
        return "not installed".to_string();
    }
    let version = match (&row.detection.version, &row.detection.version_raw) {
        (Some(v), _) => v.to_string(),
        (None, Some(raw)) => raw.clone(),
        (None, None) => "version unknown".to_string(),
    };
    match row.tested {
        Some(false) => format!("installed {version} (outside the tested range)"),
        _ => format!("installed {version}"),
    }
}

/// `kenari harnesses --json` as text, for the support bundle of `kenari trace --bundle`.
pub(crate) fn json_text(ctx: &Ctx) -> String {
    fmt::json(&detect_all(ctx))
}

pub fn harnesses(ctx: &Ctx, json: bool) -> Result<i32> {
    let rows = detect_all(ctx);
    if json {
        say!("{}", fmt::json(&rows));
        return Ok(0);
    }
    if rows.is_empty() {
        say!("{NO_MODULES}");
        return Ok(0);
    }
    let mut table = vec![vec![
        "ID".to_string(),
        "NAME".to_string(),
        "TIER".to_string(),
        "LIFECYCLE".to_string(),
        "STATUS".to_string(),
    ]];
    for row in &rows {
        table.push(vec![
            row.meta.id.to_string(),
            row.meta.name.to_string(),
            tier_label(row.meta.tier).to_string(),
            lifecycle_label(row.meta.lifecycle).to_string(),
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
            say!("{}: use {alternative} instead", row.meta.id);
        }
    }
    Ok(0)
}
