//! First-run migration from the v2 Node CLI. DESIGN.md §9.
//!
//! The legacy home (`~/.kenari`, or `KENARI_HOME`) may hold `config.json` and
//! `credentials.json`. Each is imported on its own terms, then the imported originals
//! move to `<legacy>/migrated-<timestamp>/`. Nothing is deleted:
//!
//! - `config.json` is imported only while there is no v3 `config.toml`;
//! - `credentials.json` is imported whenever it exists, `config.toml` or not (R17), so a
//!   key import that failed once is retried on the next launch. It is archived only after
//!   the key is stored, or when a key was already stored.
//!
//! After a successful run the imported legacy files are gone from the legacy home, so a
//! second run finds nothing to do.
//!
//! A step that fails is reported and skipped; it never blocks the command the person
//! actually ran. `KENARI_NO_MIGRATE=1` turns the whole thing off.

use kenari_core::config::{self, Config};
use kenari_core::credentials::{legacy_key, CredentialStore};
use kenari_core::paths::Paths;
use kenari_core::Result;

use crate::cmd::account::store_key_in;
use crate::ctx::{describe_key_source, now, Ctx};
use crate::i18n::t;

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
        ctx.out.note(&t!(
            "migrate.done",
            steps = crate::i18n::join_items(&report.steps),
            dir = dir.display()
        ));
    }
}

/// The migration itself, with the store and the clock injected.
pub fn migrate(paths: &Paths, store: &dyn CredentialStore, now: i64) -> Report {
    let mut report = Report::default();
    let config_file = paths.config_file();
    let legacy = &paths.legacy_home;
    // The config import is skipped once a v3 config exists. The key import is not (R17).
    let has_config = !config_file.exists() && legacy.join("config.json").is_file();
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
                    .push(t!("migrate.step.config", path = config_file.display()));
            }
            Err(e) => report.warnings.push(t!("migrate.config_failed", why = e)),
        }
    }
    if has_credentials {
        match import_key(paths, store) {
            Ok(step) => {
                archive.push("credentials.json");
                report.steps.push(step);
            }
            Err(e) => report
                .warnings
                .push(t!("migrate.credentials_failed", why = e)),
        }
    }

    if !archive.is_empty() {
        match config::archive_legacy(legacy, &archive, now) {
            Ok(dir) => report.archived_to = Some(dir),
            Err(e) => report.warnings.push(t!("migrate.archive_failed", why = e)),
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
        return Ok(t!("migrate.step.no_key"));
    };
    if matches!(store.get(), Ok(Some(_))) {
        return Ok(t!("migrate.step.kept"));
    }
    let stored = store_key_in(store, paths, &key)?;
    Ok(t!(
        "migrate.step.credentials",
        place = describe_key_source(paths, stored.kind)
    ))
}
