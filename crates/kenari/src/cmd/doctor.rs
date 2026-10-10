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
use crate::cmd::status::probe_gateway;
use crate::ctx::{now, say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::fmt;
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
    } = gather(ctx, args)?;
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
        say!("{ok} ok, {warn} to look at, {fail} failed");
    }
    if args.revoke_unrecorded {
        let failed = revoke_unrecorded(ctx, login.as_ref(), unrecorded.as_deref())?;
        return Ok(i32::from(fail > 0 || failed));
    }
    Ok(i32::from(fail > 0))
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
/// (docs/m5-spec.md D2). The same checks, the same redaction; never `--probe` and never a
/// revoke.
pub(crate) fn json_text(ctx: &Ctx) -> Result<String> {
    let gathered = gather(
        ctx,
        &DoctorArgs {
            harness: None,
            json: true,
            probe: false,
            revoke_unrecorded: false,
        },
    )?;
    Ok(fmt::json(&report(&gathered.checks)))
}

fn gather(ctx: &Ctx, args: &DoctorArgs) -> Result<Gathered> {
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
    let login = login_checks(ctx, &mut checks);
    checks.push(keychain_check(ctx));
    checks.push(gateway_check(ctx));
    if args.probe {
        checks.extend(probe_checks(ctx, login.as_ref()));
    }
    checks.push(catalog_check(ctx));
    checks.push(router_check());
    checks.push(config_check(ctx));

    let manifest = Manifest::read(&ctx.paths)?;
    let keys = Keys::new(ctx);
    let listed = login
        .as_ref()
        .map(|key| childkeys::list(&ctx.client(Some(key.clone()))));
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
fn login_checks(ctx: &Ctx, checks: &mut Vec<Check>) -> Option<ApiKey> {
    let (key, source) = match ctx.key() {
        Err(e) => {
            checks.push(Check::fail(
                "login",
                format!("the stored key cannot be read: {e}"),
            ));
            return None;
        }
        Ok(None) => {
            checks.push(Check::fail("login", "not logged in").advise("run: kenari login"));
            return None;
        }
        Ok(Some(found)) => found,
    };
    let where_ = ctx.describe_source(source);
    match ctx.client(Some(key.clone())).whoami() {
        Ok(_) => checks.push(Check::ok(
            "login",
            format!("logged in with {} ({where_}), and the gateway accepts it", key.masked()),
        )),
        Err(Error::Unauthorized { status }) => {
            checks.push(
                Check::fail(
                    "login",
                    format!("the gateway rejected the key {} (HTTP {status}): it was revoked or is wrong", key.masked()),
                )
                .advise("run: kenari login"),
            );
            return None;
        }
        Err(e) => checks.push(
            Check::warn(
                "login",
                format!("logged in with {} ({where_}); could not check that the gateway accepts it: {e}", key.masked()),
            )
            .advise("check your connection, then run: kenari doctor"),
        ),
    }
    Some(key)
}

fn keychain_check(ctx: &Ctx) -> Check {
    if ctx.file_store_forced() {
        return Check::ok(
            "keychain",
            format!(
                "not used: KENARI_CREDENTIAL_STORE=file keeps keys in {}",
                ctx.paths.credentials_file().display()
            ),
        );
    }
    if KeychainStore::from_env(&RealEnv).is_available() {
        Check::ok("keychain", "the OS keychain answers; keys are kept there")
    } else {
        Check::warn(
            "keychain",
            format!(
                "no OS keychain is available, so keys are kept in a private file ({})",
                ctx.paths.credentials_file().display()
            ),
        )
        .advise("this is fine on a server or in a container; on a desktop, start your keyring (GNOME Keyring, KWallet) and run: kenari login")
    }
}

fn gateway_check(ctx: &Ctx) -> Check {
    let probe = probe_gateway(ctx);
    let origin = ctx.gateway.origin();
    if probe.ok {
        Check::ok(
            "gateway",
            format!("GET {origin}/v1/models: {}", probe.detail),
        )
    } else {
        Check::fail(
            "gateway",
            format!("GET {origin}/v1/models: {}", probe.detail),
        )
        .advise("check your connection, a proxy (HTTPS_PROXY) and KENARI_BASE_URL")
    }
}

/// One tiny request per wire protocol to a free model (`--probe`).
fn probe_checks(ctx: &Ctx, login: Option<&ApiKey>) -> Vec<Check> {
    let id = |p: Protocol| format!("protocol:{}", p.wire_name());
    let Some(key) = login else {
        return Protocol::ALL
            .into_iter()
            .map(|p| {
                Check::warn(id(p), "not tried: it needs a login key").advise("run: kenari login")
            })
            .collect();
    };
    let models = match load_catalog(ctx, false) {
        Ok(c) => c.models,
        Err(e) => {
            return Protocol::ALL
                .into_iter()
                .map(|p| Check::warn(id(p), format!("not tried: no model list ({e})")))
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
                None => Check::warn(
                    id(protocol),
                    "not tried: no free model speaks it, and a probe never spends credit",
                ),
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
            let line = format!("POST {url} with {model}: HTTP {status} in {ms} ms");
            match status {
                200..=299 => Check::ok(id, line),
                429 => Check::warn(id, line).advise("the gateway is limiting requests; try again in a minute"),
                401 | 403 => Check::fail(id, line).advise("run: kenari login"),
                _ => Check::fail(id, line).advise("run: kenari doctor --probe again; if it persists, report it with `kenari trace`"),
            }
        }
        Err(e) => Check::fail(
            id,
            format!(
                "POST {url}: {}",
                match e {
                    ureq::Error::Timeout(_) => "timed out".to_string(),
                    other => other.to_string(),
                }
            ),
        ),
    }
}

fn catalog_check(ctx: &Ctx) -> Check {
    let loaded = catalog::load(&ctx.paths, &ctx.client(None), false, now());
    match loaded {
        Ok(c) => match c.source {
            Some(CatalogSource::Cache { age_secs }) => Check::ok(
                "catalog",
                format!(
                    "the cached model list is fresh ({} models, {} old)",
                    c.models.len(),
                    fmt::age(age_secs)
                ),
            ),
            Some(CatalogSource::StaleCache { age_secs, .. }) => Check::warn(
                "catalog",
                format!("the cached model list is {} old", fmt::age(age_secs)),
            )
            .advise("run: kenari models --refresh"),
            Some(CatalogSource::Embedded { built_at }) => Check::warn(
                "catalog",
                format!(
                    "no cached model list; kenari would use the one built into it ({built_at})"
                ),
            )
            .advise("run: kenari models --refresh"),
            _ => Check::ok("catalog", format!("{} models", c.models.len())),
        },
        Err(e) => Check::warn("catalog", format!("no model list is cached ({e})"))
            .advise("run: kenari models --refresh"),
    }
}

fn router_check() -> Check {
    match kenari_exec::launch::router_self_test() {
        Ok(()) => Check::ok(
            "router",
            "the local router starts and answers its self-test",
        ),
        Err(e) => Check::fail(
            "router",
            format!("the local router failed its self-test: {e}"),
        )
        .advise("a firewall or security tool may be blocking local sockets on 127.0.0.1"),
    }
}

fn config_check(ctx: &Ctx) -> Check {
    match ctx.load_config() {
        Ok(_) => Check::ok("config", "the configuration reads cleanly"),
        Err(e) => Check::fail("config", format!("the configuration cannot be read: {e}")).advise(
            format!("fix or delete {}", ctx.paths.config_file().display()),
        ),
    }
}

// ---- persistent targets ----

fn target_check(ctx: &Ctx, id: &str) -> Check {
    let name = format!("target:{id}");
    let check = match check_target(&ctx.paths, id) {
        Ok(Some(check)) => check,
        Ok(None) => return Check::warn(name, "kenari has no record of it"),
        Err(e) => return Check::fail(name, format!("cannot read what kenari recorded: {e}")),
    };
    if check.removing {
        return Check::fail(name, "a remove started and did not finish")
            .advise(format!("run: kenari remove {id}"));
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
        return Check::fail(name, format!("missing: {}", missing.join(", "))).advise(format!(
            "run: kenari setup {id} (or kenari remove {id} to forget it)"
        ));
    }
    if !unreadable.is_empty() {
        return Check::fail(name, format!("cannot read: {}", unreadable.join("; ")))
            .advise("fix the file's permissions or syntax, then run: kenari doctor");
    }
    if !drifted.is_empty() || !edited.is_empty() {
        let mut parts = Vec::new();
        if !drifted.is_empty() {
            parts.push(format!(
                "you changed what kenari wrote at {}",
                drifted.join("; ")
            ));
        }
        if !edited.is_empty() {
            parts.push(format!(
                "you changed {} after kenari wrote it",
                edited.join(", ")
            ));
        }
        return Check::warn(name, parts.join("; ")).advise(format!(
            "kenari sync {id} shows the difference and changes nothing; kenari sync --force {id} puts kenari's values back (a backup is kept); kenari remove {id} undoes the setup"
        ));
    }
    // One or two steps are said in full; a guide of several (a tool kenari only explains)
    // is not repeated here, only counted, with where to read it.
    let manual = match check.manual_steps.len() {
        0 => String::new(),
        1 | 2 => format!("; still yours to do: {}", check.manual_steps.join("; ")),
        n => format!("; {n} steps are still yours to do (`kenari setup {id} --plan` lists them)"),
    };
    let outside = if outside == 0 {
        String::new()
    } else {
        format!(" ({outside} changed outside kenari's keys, which is yours)")
    };
    Check::ok(
        name,
        format!("unchanged since kenari wrote it{outside}{manual}"),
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
            format!(
                "holds the key of yours that was in {}: it is yours, kept so `kenari remove {id}` puts it back",
                list.join(", ")
            ),
        ));
    }
    Some(
        Check::warn(
            name,
            format!(
                "the key of yours that was in {} is not in the credential store any more, so `kenari remove {id}` cannot put it back",
                missing
                    .iter()
                    .map(|h| format!("{} ({})", h.path.display(), h.prefix))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .advise(format!(
            "restore the value by hand from the copy of the file in kenari's backups folder, then run: kenari remove {id} --force"
        )),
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
        .map(|(path, mode)| format!("{} (mode {mode:o})", path.display()))
        .collect();
    Some(
        Check::warn(
            format!("key-copy:{id}"),
            format!(
                "a file that holds the key can be read by other users: {}",
                list.join(", ")
            ),
        )
        .advise(format!(
            "run: kenari sync {id} (it makes the file private again)"
        )),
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
        let where_ = if copies.is_empty() {
            String::new()
        } else {
            format!(" in plain text at {}", copies.join(", "))
        };
        return Check::warn(
            name,
            format!("it holds your login key itself{where_}, not a key of its own"),
        )
        .advise(format!(
            "log in with the browser (kenari login), then: kenari remove {id} && kenari setup {id}"
        ));
    }
    let Some(record) = manifest.children.get(id) else {
        return Check::fail(name, "kenari no longer has the key it made for this setup")
            .advise(format!("run: kenari login, then: kenari sync {id}"));
    };
    let described = describe_child(record);
    if record.orphaned || login.is_some_and(|l| fingerprint(l) != record.parent) {
        return Check::warn(
            name,
            format!("its key {described} was made under an earlier login"),
        )
        .advise(format!("run: kenari sync {id} (it replaces the key; the old one can only be revoked in the dashboard)"));
    }
    let held = keys.secrets.get(id, record.store).ok().flatten();
    if held
        .as_ref()
        .is_none_or(|(key, _)| short_prefix(key.expose()) != record.prefix)
    {
        return Check::warn(
            name,
            format!("its key {described} is not in kenari's credential store any more"),
        )
        .advise(format!("run: kenari sync {id}"));
    }
    match (login, listed) {
        (None, _) => Check::warn(
            name,
            format!("its key {described} cannot be checked without a login"),
        )
        .advise("run: kenari login"),
        (Some(_), Some(Ok(list))) => match list.iter().find(|c| c.id == record.id) {
            Some(info) => {
                let used = info.last_used_at.map_or("never used".to_string(), |t| {
                    format!("last used {}", fmt::date(t))
                });
                Check::ok(
                    name,
                    format!("its key {described} is active on the server ({used})"),
                )
            }
            None => Check::fail(name, format!("its key {described} was revoked"))
                .advise(format!("run: kenari sync {id}")),
        },
        (Some(_), Some(Err(e))) => {
            let _ = ctx;
            Check::warn(
                name,
                format!("its key {described} could not be checked on the server: {e}"),
            )
        }
        (Some(_), None) => Check::warn(name, format!("its key {described} could not be checked")),
    }
}

fn pending_check(ctx: &Ctx, manifest: &Manifest, login: Option<&ApiKey>) -> Check {
    if manifest.pending_revoke.is_empty() {
        return Check::ok("pending-revoke", "no key is waiting to be revoked");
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
            "will be tried again"
        } else {
            "only the dashboard can revoke it"
        };
        format!(
            "{} ({} {}, since {}; {state})",
            p.harness,
            short_prefix(&p.prefix),
            p.label,
            fmt::date(p.since)
        )
    };
    let list: Vec<String> = manifest.pending_revoke.iter().map(describe).collect();
    Check::warn(
        "pending-revoke",
        format!(
            "{} key{} could not be revoked: {}",
            list.len(),
            if list.len() == 1 { "" } else { "s" },
            list.join("; ")
        ),
    )
    .advise(format!(
        "any kenari command with a connection, logged in with the login that made them, retries; or revoke them in the dashboard ({}), where revoking the login key revokes them too",
        kenari_core::credentials::KEYS_URL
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
        return Check::ok(
            "unrecorded-keys",
            "every key the server lists for this machine is one kenari knows",
        );
    }
    let labels: Vec<String> = unrecorded
        .iter()
        .map(|c| format!("{} {}", short_prefix(&c.prefix), c.label))
        .collect();
    Check::warn(
        "unrecorded-keys",
        format!(
            "{} key{} made for this machine {} no record here: {}",
            labels.len(),
            if labels.len() == 1 { "" } else { "s" },
            if labels.len() == 1 { "has" } else { "have" },
            labels.join("; ")
        ),
    )
    .advise(format!(
        "if you do not use them, run: kenari doctor --revoke-unrecorded (or revoke them in the dashboard, {})",
        kenari_core::credentials::KEYS_URL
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
        return Err(Error::msg(
            "could not list the keys on the server, so there is nothing to revoke. Check your connection and run this again",
        ));
    };
    if unrecorded.is_empty() {
        ctx.out.ok("no unrecorded key to revoke");
        return Ok(false);
    }
    if !(stdin_is_tty() && stdout_is_tty()) {
        return Err(Error::msg(
            "--revoke-unrecorded asks for a confirmation, which needs a terminal. Run it on one, or revoke the keys listed above in the dashboard",
        ));
    }
    let mut prompt = Stdio;
    prompt.say("These keys were made for this machine and kenari has no record of them. Another kenari install here, with its own KENARI_HOME, may still use them:");
    for c in unrecorded {
        prompt.say(&format!("  {} {}", short_prefix(&c.prefix), c.label));
    }
    if !ask_yes_no(
        &mut prompt,
        &format!(
            "Revoke {} key{}?",
            unrecorded.len(),
            if unrecorded.len() == 1 { "" } else { "s" }
        ),
        false,
    )? {
        ctx.out.ok("nothing was revoked");
        return Ok(false);
    }
    let client = ctx.client(Some(login.clone()));
    let mut failed = false;
    for c in unrecorded {
        match childkeys::revoke(&client, &c.id) {
            Ok(()) | Err(ChildKeyError::NotFound) => {
                ctx.out
                    .ok(&format!("revoked {} {}", short_prefix(&c.prefix), c.label))
            }
            Err(e) => {
                failed = true;
                ctx.out.warn(&format!(
                    "could not revoke {} {}: {e}",
                    short_prefix(&c.prefix),
                    c.label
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
        return Check::ok("forget-pending", "no key is waiting to be deleted");
    }
    Check::warn(
        "forget-pending",
        format!(
            "the stored secret of {} could not be deleted yet: {}",
            if waiting.len() == 1 { "a key" } else { "some keys" },
            waiting.join("; ")
        ),
    )
    .advise("the next kenari command tries again; if it keeps failing, fix the credential store (the keychain, or the child-keys file in kenari's config directory) and run: kenari doctor")
}

/// Copies of a key the person had, kept to put back, that nothing refers to any more and that
/// could not be deleted from the credential store (M4-36).
fn held_release_check(manifest: &Manifest) -> Check {
    if manifest.held_pending_release.is_empty() {
        return Check::ok(
            "held-pending-release",
            "no kept key is waiting to be deleted",
        );
    }
    let list: Vec<String> = manifest
        .held_pending_release
        .iter()
        .map(|k| format!("{} ({})", k.prefix, k.path.display()))
        .collect();
    Check::warn(
        "held-pending-release",
        format!(
            "kenari still keeps a copy of {} key{} you had before it set up your tools, and could not delete {}: {}",
            list.len(),
            if list.len() == 1 { "" } else { "s" },
            if list.len() == 1 { "it" } else { "them" },
            list.join("; ")
        ),
    )
    .advise("the next kenari command tries again; if it keeps failing, fix the credential store (the keychain, or the child-keys file in kenari's config directory)")
}

// ---- shims ----

fn shim_check(ctx: &Ctx, harness: &str) -> Check {
    let name = format!("shim:{harness}");
    let record = shim::record_id(harness);
    let check = match check_target(&ctx.paths, &record) {
        Ok(Some(check)) => check,
        _ => return Check::warn(name, "kenari has no record of it"),
    };
    let bad: Vec<String> = check
        .files
        .iter()
        .filter(|f| !matches!(f.health, FileHealth::Intact | FileHealth::EditedOutside))
        .map(|f| format!("{} ({})", f.path.display(), health_word(&f.health)))
        .collect();
    if !bad.is_empty() {
        return Check::fail(
            name,
            format!(
                "the shim file is not as kenari wrote it: {}",
                bad.join(", ")
            ),
        )
        .advise(format!(
            "run: kenari shim remove {harness}; kenari shim install {harness}"
        ));
    }
    let dir = ctx.paths.shim_dir();
    let Some(program) = check
        .files
        .first()
        .and_then(|f| f.path.file_stem().map(|s| s.to_string_lossy().into_owned()))
    else {
        return Check::ok(name, "installed");
    };
    let os = RealEnv.os();
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    match shim::path_status(&dir, &program, &path_var, os) {
        PathStatus::Ahead => Check::ok(
            name,
            format!(
                "a plain `{program}` finds the shim in {} first",
                dir.display()
            ),
        ),
        PathStatus::Behind { first } => Check::warn(
            name,
            format!(
                "{} comes before the shim directory on PATH, so a plain `{program}` skips the shim",
                first.display()
            ),
        )
        .advise(path_advice(ctx)),
        PathStatus::NotOnPath => Check::warn(
            name,
            format!(
                "{} is not on PATH, so a plain `{program}` skips the shim",
                dir.display()
            ),
        )
        .advise(path_advice(ctx)),
    }
}

fn health_word(health: &FileHealth) -> &'static str {
    match health {
        FileHealth::Missing => "missing",
        FileHealth::Edited | FileHealth::Drifted(_) => "changed",
        FileHealth::Unreadable(_) => "unreadable",
        FileHealth::Intact | FileHealth::EditedOutside => "intact",
    }
}

fn path_advice(ctx: &Ctx) -> String {
    let shell = match detect_shell(ctx.var("SHELL").as_deref()) {
        EnvShell::Sh => ShimShell::Sh,
        EnvShell::Fish => ShimShell::Fish,
        EnvShell::Pwsh => ShimShell::Pwsh,
    };
    format!(
        "add this to your shell profile: {}",
        shim::path_line(shell, &ctx.paths.shim_dir(), RealEnv.home_dir().as_deref())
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
        format!(
            "{name} is installed. kenari cannot see inside it, so it cannot check whether Kenari is set up there; `kenari setup {id} --plan` shows the steps to check by hand"
        ),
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
            format!(
                "{name}: kenari could not read the version ({})",
                row.detection.version_raw.as_deref().unwrap_or("no output")
            ),
        ),
        (Some(v), None) => Check::ok(id, format!("{name} {v}: no tested range recorded yet")),
        (Some(v), Some(range)) if range.matches(v) => Check::ok(
            id,
            format!("{name} {v} is inside the tested range ({range})"),
        ),
        (Some(v), Some(range)) => Check::warn(
            id,
            format!("{name} {v} is outside the range kenari tested ({range}); it may still work"),
        )
        .advise("run: kenari update; if something breaks, report it with `kenari trace`"),
    }
}
