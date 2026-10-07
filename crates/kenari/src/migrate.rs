//! First-run migration from the v2 Node CLI. DESIGN.md §9.
//!
//! If there is no v3 `config.toml` and the legacy home (`~/.kenari`, or `KENARI_HOME`)
//! holds `config.json` or `credentials.json`, import them: config first, then the key,
//! and only then move the originals to `<legacy>/migrated-<timestamp>/`. Nothing is
//! deleted. After a successful run the legacy files are gone from the legacy home and
//! the v3 config exists, so a second run finds nothing to do.
//!
//! A step that fails is reported and skipped; it never blocks the command the person
//! actually ran. `KENARI_NO_MIGRATE=1` turns the whole thing off.

use kenari_core::config::{self, Config};
use kenari_core::credentials::{legacy_key, CredentialStore};
use kenari_core::paths::Paths;
use kenari_core::Result;

use crate::cmd::account::store_key_in;
use crate::ctx::{describe_key_source, now, Ctx};

/// What a migration did, for the one-line report.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub steps: Vec<String>,
    pub archived_to: Option<std::path::PathBuf>,
    pub warnings: Vec<String>,
}

pub fn run(ctx: &Ctx) {
    if ctx.var("KENARI_NO_MIGRATE").as_deref() == Some("1") {
        return;
    }
    let store = ctx.credential_store();
    let report = migrate(&ctx.paths, store.as_ref(), now());
    for warning in &report.warnings {
        ctx.out.warn(warning);
    }
    if let Some(dir) = &report.archived_to {
        ctx.out.note(&format!(
            "migrated from the previous kenari: {}. The originals were moved to {}",
            report.steps.join("; "),
            dir.display()
        ));
    }
}

/// The migration itself, with the store and the clock injected.
pub fn migrate(paths: &Paths, store: &dyn CredentialStore, now: i64) -> Report {
    let mut report = Report::default();
    let config_file = paths.config_file();
    let legacy = &paths.legacy_home;
    if config_file.exists() {
        return report;
    }
    let has_config = legacy.join("config.json").is_file();
    let has_credentials = legacy.join("credentials.json").is_file();
    if !has_config && !has_credentials {
        return report;
    }

    let mut archive: Vec<&str> = Vec::new();

    if has_config {
        match import_config(paths) {
            Ok(()) => {
                archive.push("config.json");
                report
                    .steps
                    .push(format!("config.json to {}", config_file.display()));
            }
            Err(e) => report.warnings.push(format!(
                "could not migrate config.json (left in place): {e}"
            )),
        }
    }
    if has_credentials {
        match import_key(paths, store) {
            Ok(step) => {
                archive.push("credentials.json");
                report.steps.push(step);
            }
            Err(e) => report.warnings.push(format!(
                "could not migrate credentials.json (left in place): {e}"
            )),
        }
    }

    if !archive.is_empty() {
        match config::archive_legacy(legacy, &archive, now) {
            Ok(dir) => report.archived_to = Some(dir),
            Err(e) => report.warnings.push(format!(
                "migrated, but could not archive the originals: {e}"
            )),
        }
    }
    report
}

fn import_config(paths: &Paths) -> Result<()> {
    match config::read_v2(&paths.legacy_home)? {
        Some(config) => Config::save(&config, &paths.config_file()),
        None => Ok(()),
    }
}

/// Store the legacy key unless a key is already stored, and say where it went.
fn import_key(paths: &Paths, store: &dyn CredentialStore) -> Result<String> {
    let Some(key) = legacy_key(paths)? else {
        return Ok("credentials.json held no key".to_string());
    };
    if matches!(store.get(), Ok(Some(_))) {
        return Ok("credentials.json (a key was already stored, so it was kept)".to_string());
    }
    let stored = store_key_in(store, paths, &key)?;
    Ok(format!(
        "credentials.json to {}",
        describe_key_source(paths, stored.kind)
    ))
}
