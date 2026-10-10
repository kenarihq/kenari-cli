//! `kenari doctor [h] [--json] [--probe]` (docs/m4-spec.md D4): one line per check, each
//! ok, warn or fail, and an exit code that is non-zero on any fail. Nothing it prints is a
//! key, and nothing it does changes a file (the quiet retry of a pending revoke, which every
//! command makes, aside).
//!
//! Checks, in this order: `config`, `login`, `keychain`, `gateway`, one `protocol:<name>`
//! per wire protocol with `--probe`, `catalog`, `router`, then per setup `target:<id>` and
//! `key:<id>`, `pending-revoke`, one `shim:<id>` per shim, one `version:<id>` per detected
//! harness.

use std::time::{Duration, Instant};

use kenari_core::catalog::{self, CatalogSource};
use kenari_core::childkeys::{self, fingerprint, short_prefix, ChildKeyError, KeyKind};
use kenari_core::credentials::{ApiKey, KeychainStore};
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Error, Protocol, Result};
use kenari_exec::inspect::{check_target, FileHealth};
use kenari_exec::manifest::Manifest;
use kenari_exec::shim::{self, PathStatus, ShimShell};
use serde_json::json;

use crate::cli::{DoctorArgs, EnvShell};
use crate::cmd::env::detect_shell;
use crate::cmd::harnesses::detect_all;
use crate::cmd::models::load_catalog;
use crate::cmd::persist::{describe_child, Keys};
use crate::cmd::run::unknown_harness;
use crate::cmd::status::{probe_gateway, CHECK_TIMEOUT};
use crate::ctx::{now, say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::fmt;
use crate::i18n::{t, tn};
use crate::prompt::{ask_yes_no, Prompt, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

/// One line of the report.
#[derive(Debug, Clone)]
pub struct Check {
    pub id: String,
    pub status: Status,
    pub summary: String,
    /// What to do about it, for a warn or a fail.
    pub advice: Option<String>,
}

impl Check {
    fn new(id: impl Into<String>, status: Status, summary: impl Into<String>) -> Check {
        Check {
            id: id.into(),
            status,
            summary: summary.into(),
            advice: None,
        }
    }
    fn ok(id: impl Into<String>, summary: impl Into<String>) -> Check {
        Check::new(id, Status::Ok, summary)
    }
    fn warn(id: impl Into<String>, summary: impl Into<String>) -> Check {
        Check::new(id, Status::Warn, summary)
    }
    fn fail(id: impl Into<String>, summary: impl Into<String>) -> Check {
        Check::new(id, Status::Fail, summary)
    }
    fn advise(mut self, advice: impl Into<String>) -> Check {
        self.advice = Some(advice.into());
        self
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// What the checks found: the lines, the login they used, and the keys the server lists for
/// this machine that no record knows.
struct Gathered {
    checks: Vec<Check>,
    login: Option<ApiKey>,
    unrecorded: Option<Vec<childkeys::ChildInfo>>,
}

pub fn doctor(ctx: &Ctx, args: &DoctorArgs) -> Result<i32> {
    let Gathered {
        checks,
        login,
        unrecorded,
    } = gather(ctx, args, Reach::Normal)?;
    let count = |status| checks.iter().filter(|c| c.status == status).count();
    let (ok, warn, fail) = (count(Status::Ok), count(Status::Warn), count(Status::Fail));
    if args.json {
        say!("{}", fmt::json(&report(&checks)));
    } else {
        let width = checks
            .iter()
            .map(|c| c.id.chars().count())
            .max()
            .unwrap_or(0);
        for c in &checks {
            say!("{:<4}  {:<width$}  {}", c.status.word(), c.id, c.summary);
            if let Some(advice) = &c.advice {
                say!("      {:<width$}  -> {advice}", "");
            }
        }
        say!();
        say!("{}", t!("doctor.totals", ok = ok, warn = warn, fail = fail));
    }
    if args.revoke_unrecorded {
        let failed = revoke_unrecorded(ctx, login.as_ref(), unrecorded.as_deref())?;
        return Ok(i32::from(fail > 0 || failed));
    }
    Ok(i32::from(fail > 0))
}

/// How patient the checks of [`gather`] are with the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// The client's own limits (5 s to connect, 10 s in all, per call).
    Normal,
    /// The short limit `status` uses for every call, for the support bundle (M5-10): somebody
    /// whose gateway is down wants the file now.
    Quick,
}

impl Reach {
    /// The client for one call: a login's, or none.
    fn client(self, ctx: &Ctx, key: Option<ApiKey>) -> kenari_core::gateway::Client {
        match self {
            Reach::Normal => ctx.client(key),
            Reach::Quick => kenari_core::gateway::Client::with_timeouts(
                ctx.gateway.clone(),
                key,
                CHECK_TIMEOUT,
                CHECK_TIMEOUT,
            ),
        }
    }
}

/// The document `kenari doctor --json` prints.
fn report(checks: &[Check]) -> serde_json::Value {
    let count = |status| checks.iter().filter(|c| c.status == status).count();
    let (ok, warn, fail) = (count(Status::Ok), count(Status::Warn), count(Status::Fail));
    json!({
        "ok": fail == 0,
        "counts": {"ok": ok, "warn": warn, "fail": fail},
        "checks": checks.iter().map(|c| {
            let mut v = json!({"id": c.id, "status": c.status.word(), "summary": c.summary});
            if let Some(advice) = &c.advice {
                v["advice"] = json!(advice);
            }
            v
        }).collect::<Vec<_>>(),
    })
}

/// `kenari doctor --json` as text, for the support bundle of `kenari trace --bundle`
/// (docs/m5-spec.md D2). The same checks, the same redaction; never `--probe`, and read-only
/// (M5-10): `gather` retries no pending revoke, revokes nothing and changes nothing on the
/// server, and every call has the short timeout `status` uses ([`Reach::Quick`]).
pub(crate) fn json_text(ctx: &Ctx) -> Result<String> {
    // A support bundle is read by support: its JSON is English whatever the person's language.
    crate::i18n::english(|| {
        let gathered = gather(
            ctx,
            &DoctorArgs {
                harness: None,
                json: true,
                probe: false,
                revoke_unrecorded: false,
            },
            Reach::Quick,
        )?;
        Ok(fmt::json(&report(&gathered.checks)))
    })
}

fn gather(ctx: &Ctx, args: &DoctorArgs, reach: Reach) -> Result<Gathered> {
    // A name that is not a harness is an error before any check runs.
    let scope: Option<String> = match &args.harness {
        None => None,
        Some(name) => Some(match kenari_harnesses::find(name) {
            Some(h) => h.meta().id.to_string(),
            None if Manifest::read(&ctx.paths)?.harnesses.contains_key(name) => name.clone(),
            None => return Err(unknown_harness(name)),
        }),
    };
    let in_scope = |id: &str| scope.as_deref().is_none_or(|s| s == id);

    let mut checks: Vec<Check> = Vec::new();
    let login = login_checks(ctx, reach, &mut checks);
    checks.push(keychain_check(ctx));
    checks.push(gateway_check(ctx));
    if args.probe {
        checks.extend(probe_checks(ctx, login.as_ref()));
    }
    checks.push(catalog_check(ctx, reach));
    checks.push(router_check());
    checks.push(config_check(ctx));

    let manifest = Manifest::read(&ctx.paths)?;
    let keys = Keys::new(ctx);
    let listed = login
        .as_ref()
        .map(|key| childkeys::list(&reach.client(ctx, Some(key.clone()))));
    for (id, record) in &manifest.harnesses {
        if shim::harness_of_record(id).is_some() || !in_scope(id) {
            continue;
        }
        checks.push(target_check(ctx, id));
        if let Some(check) = key_copy_check(ctx, id) {
            checks.push(check);
        }
        if let Some(check) = held_key_check(&keys, id, record) {
            checks.push(check);
        }
        if let Some(kind) = record.key_kind {
            checks.push(key_check(
                ctx,
                &keys,
                &manifest,
                id,
                kind,
                login.as_ref(),
                listed.as_ref(),
            ));
        }
    }
    checks.push(pending_check(ctx, &manifest, login.as_ref()));
    checks.push(forget_check(&manifest));
    checks.push(held_release_check(&manifest));
    let unrecorded: Option<Vec<childkeys::ChildInfo>> = match &listed {
        Some(Ok(list)) => Some(unrecorded_children(&manifest, list)),
        _ => None,
    };
    if let Some(list) = &unrecorded {
        checks.push(unrecorded_check(list));
    }
    for id in manifest.harnesses.keys() {
        if let Some(harness) = shim::harness_of_record(id) {
            if in_scope(harness) {
                checks.push(shim_check(ctx, harness));
            }
        }
    }
    for row in detect_all(ctx) {
        if !row.detection.installed || !in_scope(row.meta.id) {
            continue;
        }
        // A tool kenari cannot route has no tested range to compare with.
        if row.meta.tier == kenari_plan::Tier::Unsupported {
            continue;
        }
        let manual = kenari_harnesses::find(row.meta.id)
            .is_some_and(|h| h.strategies(None) == [kenari_plan::Strategy::Manual]);
        if manual {
            checks.push(manual_check(&row));
            // An app kenari never runs often has no version it can read, and saying so on
            // every doctor would only repeat the line above.
            if row.detection.version.is_none() {
                continue;
            }
        }
        checks.push(version_check(&row));
    }

    Ok(Gathered {
        checks,
        login,
        unrecorded,
    })
}

// ---- account ----

/// The login, and the key when there is one that can be used for the checks after it.
fn login_checks(ctx: &Ctx, reach: Reach, checks: &mut Vec<Check>) -> Option<ApiKey> {
    let (key, source) = match ctx.key() {
        Err(e) => {
            checks.push(Check::fail("login", t!("doctor.login.unreadable", why = e)));
            return None;
        }
        Ok(None) => {
            checks.push(
                Check::fail("login", t!("doctor.login.none")).advise(t!("doctor.advice.login")),
            );
            return None;
        }
        Ok(Some(found)) => found,
    };
    let where_ = ctx.describe_source(source);
    match reach.client(ctx, Some(key.clone())).whoami() {
        Ok(_) => checks.push(Check::ok(
            "login",
            t!("doctor.login.ok", key = key.masked(), source = where_),
        )),
        Err(Error::Unauthorized { status }) => {
            checks.push(
                Check::fail(
                    "login",
                    t!("doctor.login.rejected", key = key.masked(), status = status),
                )
                .advise(t!("doctor.advice.login")),
            );
            return None;
        }
        Err(e) => checks.push(
            Check::warn(
                "login",
                t!(
                    "doctor.login.unchecked",
                    key = key.masked(),
                    source = where_,
                    why = e
                ),
            )
            .advise(t!("doctor.advice.connection")),
        ),
    }
    Some(key)
}

fn keychain_check(ctx: &Ctx) -> Check {
    if ctx.file_store_forced() {
        return Check::ok(
            "keychain",
            t!(
                "doctor.keychain.file_forced",
                path = ctx.paths.credentials_file().display()
            ),
        );
    }
    if KeychainStore::from_env(&RealEnv).is_available() {
        Check::ok("keychain", t!("doctor.keychain.ok"))
    } else {
        Check::warn(
            "keychain",
            t!(
                "doctor.keychain.unavailable",
                path = ctx.paths.credentials_file().display()
            ),
        )
        .advise(t!("doctor.advice.keychain"))
    }
}

fn gateway_check(ctx: &Ctx) -> Check {
    let probe = probe_gateway(ctx);
    let origin = ctx.gateway.origin();
    let line = t!(
        "doctor.gateway.line",
        origin = origin,
        detail = probe.detail
    );
    if probe.ok {
        Check::ok("gateway", line)
    } else {
        Check::fail("gateway", line).advise(t!("doctor.advice.gateway"))
    }
}

/// One tiny request per wire protocol to a free model (`--probe`).
fn probe_checks(ctx: &Ctx, login: Option<&ApiKey>) -> Vec<Check> {
    let id = |p: Protocol| format!("protocol:{}", p.wire_name());
    let Some(key) = login else {
        return Protocol::ALL
            .into_iter()
            .map(|p| {
                Check::warn(id(p), t!("doctor.probe.needs_login")).advise(t!("doctor.advice.login"))
            })
            .collect();
    };
    let models = match load_catalog(ctx, false) {
        Ok(c) => c.models,
        Err(e) => {
            return Protocol::ALL
                .into_iter()
                .map(|p| Check::warn(id(p), t!("doctor.probe.no_catalog", why = e)))
                .collect()
        }
    };
    Protocol::ALL
        .into_iter()
        .map(|protocol| {
            let model = models
                .iter()
                .find(|m| m.is_chat() && m.is_free() && m.protocols.contains(&protocol));
            match model {
                None => Check::warn(id(protocol), t!("doctor.probe.no_free_model")),
                Some(model) => probe_protocol(ctx, key, protocol, &model.id),
            }
        })
        .collect()
}

fn probe_protocol(ctx: &Ctx, key: &ApiKey, protocol: Protocol, model: &str) -> Check {
    let id = format!("protocol:{}", protocol.wire_name());
    let body = match protocol {
        Protocol::OpenAiChat => json!({
            "model": model, "max_tokens": 8,
            "messages": [{"role": "user", "content": "Reply with: ok"}],
        }),
        Protocol::OpenAiResponses => json!({
            "model": model, "max_output_tokens": 16, "input": "Reply with: ok",
        }),
        Protocol::AnthropicMessages => json!({
            "model": model, "max_tokens": 8,
            "messages": [{"role": "user", "content": "Reply with: ok"}],
        }),
    };
    let url = format!("{}/v1{}", ctx.gateway.origin(), protocol.endpoint_path());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(PROBE_TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(kenari_core::gateway::user_agent())
        .build()
        .into();
    let mut request = agent
        .post(&url)
        .header("authorization", format!("Bearer {}", key.expose()));
    if protocol == Protocol::AnthropicMessages {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let started = Instant::now();
    match request.send_json(&body) {
        Ok(response) => {
            let status = response.status().as_u16();
            let ms = started.elapsed().as_millis();
            let line = t!(
                "doctor.probe.result",
                url = url,
                model = model,
                status = status,
                ms = ms
            );
            match status {
                200..=299 => Check::ok(id, line),
                429 => Check::warn(id, line).advise(t!("doctor.advice.rate_limited")),
                401 | 403 => Check::fail(id, line).advise(t!("doctor.advice.login")),
                _ => Check::fail(id, line).advise(t!("doctor.advice.probe_again")),
            }
        }
        Err(e) => Check::fail(
            id,
            t!(
                "doctor.probe.failed",
                url = url,
                why = match e {
                    ureq::Error::Timeout(_) => t!("doctor.probe.timed_out"),
                    other => other.to_string(),
                }
            ),
        ),
    }
}

fn catalog_check(ctx: &Ctx, reach: Reach) -> Check {
    let loaded = catalog::load(&ctx.paths, &reach.client(ctx, None), false, now());
    match loaded {
        Ok(c) => match c.source {
            Some(CatalogSource::Cache { age_secs }) => Check::ok(
                "catalog",
                t!(
                    "doctor.catalog.fresh",
                    count = c.models.len(),
                    age = fmt::age(age_secs)
                ),
            ),
            Some(CatalogSource::StaleCache { age_secs, .. }) => Check::warn(
                "catalog",
                t!("doctor.catalog.stale", age = fmt::age(age_secs)),
            )
            .advise(t!("doctor.advice.models_refresh")),
            Some(CatalogSource::Embedded { built_at }) => Check::warn(
                "catalog",
                t!("doctor.catalog.embedded", built_at = built_at),
            )
            .advise(t!("doctor.advice.models_refresh")),
            _ => Check::ok(
                "catalog",
                t!("doctor.catalog.count", count = c.models.len()),
            ),
        },
        Err(e) => Check::warn("catalog", t!("doctor.catalog.none", why = e))
            .advise(t!("doctor.advice.models_refresh")),
    }
}

fn router_check() -> Check {
    match kenari_exec::launch::router_self_test() {
        Ok(()) => Check::ok("router", t!("doctor.router.ok")),
        Err(e) => Check::fail("router", t!("doctor.router.failed", why = e))
            .advise(t!("doctor.advice.router")),
    }
}

fn config_check(ctx: &Ctx) -> Check {
    match ctx.load_config() {
        Ok(_) => Check::ok("config", t!("doctor.config.ok")),
        Err(e) => Check::fail("config", t!("doctor.config.failed", why = e)).advise(t!(
            "doctor.advice.config",
            path = ctx.paths.config_file().display()
        )),
    }
}

// ---- persistent targets ----

fn target_check(ctx: &Ctx, id: &str) -> Check {
    let name = format!("target:{id}");
    let check = match check_target(&ctx.paths, id) {
        Ok(Some(check)) => check,
        Ok(None) => return Check::warn(name, t!("doctor.target.no_record")),
        Err(e) => return Check::fail(name, t!("doctor.target.unreadable_record", why = e)),
    };
    if check.removing {
        return Check::fail(name, t!("doctor.target.removing"))
            .advise(t!("doctor.advice.remove", id = id));
    }
    let mut missing = Vec::new();
    let mut unreadable = Vec::new();
    let mut edited = Vec::new();
    let mut drifted = Vec::new();
    let mut outside = 0;
    for file in &check.files {
        let shown = file.path.display().to_string();
        match &file.health {
            FileHealth::Intact => {}
            FileHealth::EditedOutside => outside += 1,
            FileHealth::Missing => missing.push(shown),
            FileHealth::Edited => edited.push(shown),
            FileHealth::Drifted(pointers) => {
                drifted.push(format!("{shown} ({})", pointers.join(", ")))
            }
            FileHealth::Unreadable(why) => unreadable.push(format!("{shown}: {why}")),
        }
    }
    if !missing.is_empty() {
        return Check::fail(name, t!("doctor.target.missing", list = missing.join(", ")))
            .advise(t!("doctor.advice.setup_or_remove", id = id));
    }
    if !unreadable.is_empty() {
        return Check::fail(
            name,
            t!(
                "doctor.target.unreadable",
                list = crate::i18n::join_items(&unreadable)
            ),
        )
        .advise(t!("doctor.advice.fix_file"));
    }
    if !drifted.is_empty() || !edited.is_empty() {
        let summary = match (drifted.is_empty(), edited.is_empty()) {
            (false, true) => t!(
                "doctor.target.drifted",
                drifted = crate::i18n::join_items(&drifted)
            ),
            (true, false) => t!("doctor.target.edited", edited = edited.join(", ")),
            _ => t!(
                "doctor.target.drifted_and_edited",
                drifted = crate::i18n::join_items(&drifted),
                edited = edited.join(", ")
            ),
        };
        return Check::warn(name, summary).advise(t!("doctor.advice.drift", id = id));
    }
    // One or two steps are said in full; a guide of several (a tool kenari only explains)
    // is not repeated here, only counted, with where to read it.
    let manual = match check.manual_steps.len() {
        0 => String::new(),
        1 | 2 => t!(
            "doctor.target.manual_few",
            steps = crate::i18n::join_steps(&check.manual_steps)
        ),
        n => t!("doctor.target.manual_many", n = n, id = id),
    };
    let outside = if outside == 0 {
        String::new()
    } else {
        t!("doctor.target.outside", n = outside)
    };
    Check::ok(
        name,
        t!("doctor.target.ok", outside = outside, manual = manual),
    )
}

/// The keys the person already had where kenari wrote its own (M4-13): the person's, held
/// in the credential store for `remove` to put back. No line when there are none.
fn held_key_check(
    keys: &Keys<'_>,
    id: &str,
    record: &kenari_exec::manifest::HarnessRecord,
) -> Option<Check> {
    if record.held.is_empty() {
        return None;
    }
    let name = format!("held-key:{id}");
    let list: Vec<String> = record
        .held
        .iter()
        .map(|h| format!("{} ({})", h.path.display(), h.prefix))
        .collect();
    let missing: Vec<&kenari_exec::manifest::HeldKey> = record
        .held
        .iter()
        .filter(|h| {
            keys.secrets
                .get(&kenari_exec::install::held_key_name(&h.id), None)
                .ok()
                .flatten()
                .is_none()
        })
        .collect();
    if missing.is_empty() {
        return Some(Check::ok(
            name,
            t!("doctor.held.ok", list = list.join(", "), id = id),
        ));
    }
    Some(
        Check::warn(
            name,
            t!(
                "doctor.held.missing",
                list = missing
                    .iter()
                    .map(|h| format!("{} ({})", h.path.display(), h.prefix))
                    .collect::<Vec<_>>()
                    .join(", "),
                id = id
            ),
        )
        .advise(t!("doctor.advice.held", id = id)),
    )
}

/// A recorded key copy other users can read (M4-31). No line when there is none.
fn key_copy_check(ctx: &Ctx, id: &str) -> Option<Check> {
    let check = check_target(&ctx.paths, id).ok().flatten()?;
    if check.open_copies.is_empty() {
        return None;
    }
    let list: Vec<String> = check
        .open_copies
        .iter()
        .map(|(path, mode)| {
            t!(
                "doctor.key_copy.item",
                path = path.display(),
                mode = format!("{mode:o}")
            )
        })
        .collect();
    Some(
        Check::warn(
            format!("key-copy:{id}"),
            t!("doctor.key_copy.open", list = list.join(", ")),
        )
        .advise(t!("doctor.advice.key_copy", id = id)),
    )
}

fn key_check(
    ctx: &Ctx,
    keys: &Keys<'_>,
    manifest: &Manifest,
    id: &str,
    kind: KeyKind,
    login: Option<&ApiKey>,
    listed: Option<&std::result::Result<Vec<childkeys::ChildInfo>, ChildKeyError>>,
) -> Check {
    let name = format!("key:{id}");
    let copies: Vec<String> = manifest.harnesses[id]
        .secret_copies
        .iter()
        .filter(|c| c.kind == kenari_exec::manifest::SecretKind::File)
        .map(|c| c.path.display().to_string())
        .collect();
    if kind == KeyKind::Login {
        let summary = if copies.is_empty() {
            t!("doctor.key.login")
        } else {
            t!("doctor.key.login_copies", copies = copies.join(", "))
        };
        return Check::warn(name, summary).advise(t!("doctor.advice.login_key", id = id));
    }
    let Some(record) = manifest.children.get(id) else {
        return Check::fail(name, t!("doctor.key.lost"))
            .advise(t!("doctor.advice.login_then_sync", id = id));
    };
    let described = describe_child(record);
    if record.orphaned || login.is_some_and(|l| fingerprint(l) != record.parent) {
        return Check::warn(name, t!("doctor.key.orphaned", described = described))
            .advise(t!("doctor.advice.sync_replaces", id = id));
    }
    let held = keys.secrets.get(id, record.store).ok().flatten();
    if held
        .as_ref()
        .is_none_or(|(key, _)| short_prefix(key.expose()) != record.prefix)
    {
        return Check::warn(name, t!("doctor.key.not_stored", described = described))
            .advise(t!("doctor.advice.sync", id = id));
    }
    match (login, listed) {
        (None, _) => Check::warn(name, t!("doctor.key.needs_login", described = described))
            .advise(t!("doctor.advice.login")),
        (Some(_), Some(Ok(list))) => match list.iter().find(|c| c.id == record.id) {
            Some(info) => {
                let used = info.last_used_at.map_or_else(
                    || t!("doctor.key.never_used"),
                    |t| t!("doctor.key.last_used", date = fmt::date(t)),
                );
                Check::ok(
                    name,
                    t!("doctor.key.active", described = described, used = used),
                )
            }
            None => Check::fail(name, t!("doctor.key.revoked", described = described))
                .advise(t!("doctor.advice.sync", id = id)),
        },
        (Some(_), Some(Err(e))) => {
            let _ = ctx;
            Check::warn(
                name,
                t!("doctor.key.check_failed", described = described, why = e),
            )
        }
        (Some(_), None) => Check::warn(name, t!("doctor.key.unchecked", described = described)),
    }
}

fn pending_check(ctx: &Ctx, manifest: &Manifest, login: Option<&ApiKey>) -> Check {
    if manifest.pending_revoke.is_empty() {
        return Check::ok("pending-revoke", t!("doctor.pending.none"));
    }
    // A pending revoke can be finished only with the login that made the key: the one this
    // machine holds, or the one a logout kept apart for that.
    let mut reachable = Vec::new();
    if let Some(key) = login {
        reachable.push(fingerprint(key));
    }
    for pending in &manifest.pending_revoke {
        if let Some(key) = crate::cmd::persist::retiring_key(ctx, &pending.parent) {
            reachable.push(fingerprint(&key));
        }
    }
    let describe = |p: &childkeys::PendingRevoke| {
        let state = if reachable.contains(&p.parent) {
            t!("doctor.pending.retry")
        } else {
            t!("doctor.pending.dashboard")
        };
        t!(
            "doctor.pending.item",
            harness = p.harness,
            prefix = short_prefix(&p.prefix),
            label = p.label,
            since = fmt::date(p.since),
            state = state
        )
    };
    let list: Vec<String> = manifest.pending_revoke.iter().map(describe).collect();
    Check::warn(
        "pending-revoke",
        tn!(
            "doctor.pending.some",
            list.len(),
            list = crate::i18n::join_items(&list)
        ),
    )
    .advise(t!(
        "doctor.advice.pending",
        url = kenari_core::credentials::KEYS_URL
    ))
}

/// The tool and host a child's label names: `kenari-cli · <tool> · <host>`.
fn label_parts(label: &str) -> Option<(&str, &str)> {
    label
        .strip_prefix("kenari-cli \u{b7} ")?
        .split_once(" \u{b7} ")
}

/// The server's children labelled for this machine that no record knows (M4-24): not a
/// child of any setup, not waiting to be revoked.
fn unrecorded_children(
    manifest: &Manifest,
    listed: &[childkeys::ChildInfo],
) -> Vec<childkeys::ChildInfo> {
    let host = childkeys::host_name();
    listed
        .iter()
        .filter(|c| label_parts(&c.label).is_some_and(|(_, h)| h == host))
        .filter(|c| !manifest.children.values().any(|r| r.id == c.id))
        .filter(|c| !manifest.pending_revoke.iter().any(|p| p.id == c.id))
        .cloned()
        .collect()
}

fn unrecorded_check(unrecorded: &[childkeys::ChildInfo]) -> Check {
    if unrecorded.is_empty() {
        return Check::ok("unrecorded-keys", t!("doctor.unrecorded.none"));
    }
    let labels: Vec<String> = unrecorded
        .iter()
        .map(|c| format!("{} {}", short_prefix(&c.prefix), c.label))
        .collect();
    Check::warn(
        "unrecorded-keys",
        tn!(
            "doctor.unrecorded.some",
            labels.len(),
            list = crate::i18n::join_items(&labels)
        ),
    )
    .advise(t!(
        "doctor.advice.unrecorded",
        url = kenari_core::credentials::KEYS_URL
    ))
}

/// `--revoke-unrecorded`: list the labels, ask, revoke. Returns whether any revoke failed.
fn revoke_unrecorded(
    ctx: &Ctx,
    login: Option<&ApiKey>,
    unrecorded: Option<&[childkeys::ChildInfo]>,
) -> Result<bool> {
    let login = login.ok_or(Error::LoginRequired)?;
    let Some(unrecorded) = unrecorded else {
        return Err(Error::msg(t!("doctor.revoke.cannot_list")));
    };
    if unrecorded.is_empty() {
        ctx.out.ok(&t!("doctor.revoke.none"));
        return Ok(false);
    }
    if !(stdin_is_tty() && stdout_is_tty()) {
        return Err(Error::msg(t!("doctor.revoke.needs_terminal")));
    }
    let mut prompt = Stdio;
    prompt.say(&t!("doctor.revoke.intro"));
    for c in unrecorded {
        prompt.say(&format!("  {} {}", short_prefix(&c.prefix), c.label));
    }
    if !ask_yes_no(
        &mut prompt,
        &tn!("doctor.revoke.ask", unrecorded.len()),
        false,
    )? {
        ctx.out.ok(&t!("doctor.revoke.declined"));
        return Ok(false);
    }
    let client = ctx.client(Some(login.clone()));
    let mut failed = false;
    for c in unrecorded {
        match childkeys::revoke(&client, &c.id) {
            Ok(()) | Err(ChildKeyError::NotFound) => ctx.out.ok(&t!(
                "doctor.revoke.done",
                prefix = short_prefix(&c.prefix),
                label = c.label
            )),
            Err(e) => {
                failed = true;
                ctx.out.warn(&t!(
                    "doctor.revoke.failed",
                    prefix = short_prefix(&c.prefix),
                    label = c.label,
                    why = e
                ));
            }
        }
    }
    Ok(failed)
}

/// Children whose key was given up and whose secret could not be deleted (M4-11 c).
fn forget_check(manifest: &Manifest) -> Check {
    let waiting: Vec<String> = manifest
        .children
        .iter()
        .filter(|(_, c)| c.forget_pending)
        .map(|(h, c)| format!("{h} ({})", describe_child(c)))
        .collect();
    if waiting.is_empty() {
        return Check::ok("forget-pending", t!("doctor.forget.none"));
    }
    Check::warn(
        "forget-pending",
        tn!(
            "doctor.forget.some",
            waiting.len(),
            list = crate::i18n::join_items(&waiting)
        ),
    )
    .advise(t!("doctor.advice.forget"))
}

/// Copies of a key the person had, kept to put back, that nothing refers to any more and that
/// could not be deleted from the credential store (M4-36).
fn held_release_check(manifest: &Manifest) -> Check {
    if manifest.held_pending_release.is_empty() {
        return Check::ok("held-pending-release", t!("doctor.held_release.none"));
    }
    let list: Vec<String> = manifest
        .held_pending_release
        .iter()
        .map(|k| format!("{} ({})", k.prefix, k.path.display()))
        .collect();
    Check::warn(
        "held-pending-release",
        tn!(
            "doctor.held_release.some",
            list.len(),
            list = crate::i18n::join_items(&list)
        ),
    )
    .advise(t!("doctor.advice.held_release"))
}

// ---- shims ----

fn shim_check(ctx: &Ctx, harness: &str) -> Check {
    let name = format!("shim:{harness}");
    let record = shim::record_id(harness);
    let check = match check_target(&ctx.paths, &record) {
        Ok(Some(check)) => check,
        _ => return Check::warn(name, t!("doctor.target.no_record")),
    };
    let bad: Vec<String> = check
        .files
        .iter()
        .filter(|f| !matches!(f.health, FileHealth::Intact | FileHealth::EditedOutside))
        .map(|f| format!("{} ({})", f.path.display(), health_word(&f.health)))
        .collect();
    if !bad.is_empty() {
        return Check::fail(name, t!("doctor.shim.changed", list = bad.join(", ")))
            .advise(t!("doctor.advice.shim_reinstall", harness = harness));
    }
    let dir = ctx.paths.shim_dir();
    let Some(program) = check
        .files
        .first()
        .and_then(|f| f.path.file_stem().map(|s| s.to_string_lossy().into_owned()))
    else {
        return Check::ok(name, t!("doctor.shim.installed"));
    };
    let os = RealEnv.os();
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    match shim::path_status(&dir, &program, &path_var, os) {
        PathStatus::Ahead => Check::ok(
            name,
            t!("doctor.shim.ahead", program = program, dir = dir.display()),
        ),
        PathStatus::Behind { first } => Check::warn(
            name,
            t!(
                "doctor.shim.behind",
                first = first.display(),
                program = program
            ),
        )
        .advise(path_advice(ctx)),
        PathStatus::NotOnPath => Check::warn(
            name,
            t!(
                "doctor.shim.not_on_path",
                dir = dir.display(),
                program = program
            ),
        )
        .advise(path_advice(ctx)),
    }
}

fn health_word(health: &FileHealth) -> String {
    match health {
        FileHealth::Missing => t!("doctor.health.missing"),
        FileHealth::Edited | FileHealth::Drifted(_) => t!("doctor.health.changed"),
        FileHealth::Unreadable(_) => t!("doctor.health.unreadable"),
        FileHealth::Intact | FileHealth::EditedOutside => t!("doctor.health.intact"),
    }
}

fn path_advice(ctx: &Ctx) -> String {
    let shell = match detect_shell(ctx.var("SHELL").as_deref()) {
        EnvShell::Sh => ShimShell::Sh,
        EnvShell::Fish => ShimShell::Fish,
        EnvShell::Pwsh => ShimShell::Pwsh,
    };
    t!(
        "doctor.advice.path",
        line = shim::path_line(shell, &ctx.paths.shim_dir(), RealEnv.home_dir().as_deref())
    )
}

// ---- tools kenari only explains ----

/// Cursor, JetBrains AI Assistant, Warp and Amp keep their model settings in their own storage
/// or in the person's account (docs/m5-spec.md D1). Kenari wrote nothing there and reads
/// nothing, so it cannot say whether they are set up, and says so instead of an `ok` that
/// would claim otherwise.
fn manual_check(row: &crate::cmd::harnesses::Row) -> Check {
    let (id, name) = (row.meta.id, row.meta.name);
    Check::ok(
        format!("manual:{id}"),
        t!("doctor.manual", name = name, id = id),
    )
}

// ---- versions ----

fn version_check(row: &crate::cmd::harnesses::Row) -> Check {
    let id = format!("version:{}", row.meta.id);
    let name = row.meta.name;
    let harness = kenari_harnesses::find(row.meta.id);
    let range = harness.and_then(|h| h.tested());
    match (&row.detection.version, range) {
        (None, _) => Check::warn(
            id,
            t!(
                "doctor.version.unreadable",
                name = name,
                raw = row
                    .detection
                    .version_raw
                    .clone()
                    .unwrap_or_else(|| t!("doctor.version.no_output"))
            ),
        ),
        (Some(v), None) => Check::ok(id, t!("doctor.version.no_range", name = name, v = v)),
        (Some(v), Some(range)) if range.matches(v) => Check::ok(
            id,
            t!("doctor.version.inside", name = name, v = v, range = range),
        ),
        (Some(v), Some(range)) => Check::warn(
            id,
            t!("doctor.version.outside", name = name, v = v, range = range),
        )
        .advise(t!("doctor.advice.update")),
    }
}
