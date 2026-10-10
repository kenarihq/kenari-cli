//! `kenari status`, and the bare `kenari` that falls back to it.

use std::time::{Duration, Instant};

use kenari_core::catalog::{self, Catalog, CatalogSource};
use kenari_core::config::{Config, Role};
use kenari_core::credentials::KeySource;
use kenari_core::redact::redact;
use kenari_core::Result;
use serde_json::{json, Value};

use crate::cmd::harnesses::detect_all;
use crate::cmd::routing::{self, ModelChoice};
use crate::ctx::{now, say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::fmt;
use crate::i18n::t;

pub(crate) const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// One mixed-routing harness as `status` shows it: its slots and what each one does, or
/// nothing when it has never been configured.
struct Routing {
    id: &'static str,
    roles: Option<Vec<(&'static str, Role)>>,
}

/// Every mixed-routing harness, in registry order. A config that cannot be read shows
/// every harness as not configured: the config problem is reported on its own row.
fn routing_view(config: &Result<Option<kenari_core::config::Parsed>>) -> Vec<Routing> {
    let parsed = config.as_ref().ok().and_then(Option::as_ref);
    kenari_harnesses::all()
        .iter()
        .copied()
        .filter(|h| routing::is_routed(*h))
        .map(|h| {
            let roles = parsed
                .and_then(|p| routing::configured(&p.config, h.meta().id).ok().flatten())
                .map(|roles| routing::effective(h, &roles));
            Routing {
                id: h.meta().id,
                roles,
            }
        })
        .collect()
}

/// Every harness with a default model, in registry order, with what `kenari configure`
/// saved for it, or `None` when nothing was. A config that cannot be read shows every one
/// as not configured; the config problem is reported on its own row.
fn model_view(
    config: &Result<Option<kenari_core::config::Parsed>>,
) -> Vec<(&'static str, Option<ModelChoice>)> {
    let parsed = config.as_ref().ok().and_then(Option::as_ref);
    kenari_harnesses::all()
        .iter()
        .copied()
        .filter(|h| !routing::is_routed(*h) && routing::declares(*h, "model"))
        .map(|h| {
            let id = h.meta().id;
            let choice = parsed
                .map(|p| ModelChoice::from_config(&p.config, id))
                .filter(|c| !c.is_empty());
            (id, choice)
        })
        .collect()
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// `kenari/<model> requested=max (pinned) gated=high 200 5m ago`. Neither absent value
/// borrows the word none, because none is itself a level a client can pick and a gateway
/// can apply: `unset` is a client that sent no level, `unreported` a gateway that sent
/// no header. The `kenari/` prefix matches how the model is named everywhere else the
/// user sees it.
fn effort_summary(record: &kenari_exec::effort::EffortRecord, now_ms: i64) -> String {
    let asked = match &record.requested {
        None => t!("status.effort.unset"),
        Some(level) if record.pinned => t!("status.effort.pinned", level = level),
        Some(level) => level.clone(),
    };
    let age = u64::try_from((now_ms - record.at).max(0) / 1000).unwrap_or(0);
    let gated = record
        .gated
        .clone()
        .unwrap_or_else(|| t!("status.effort.unreported"));
    t!(
        "status.effort.line",
        model = record.model,
        asked = asked,
        gated = gated,
        status = record.status,
        age = fmt::age(age)
    )
}

/// `kenari` with no arguments: on a terminal, on a machine where nothing was set up yet (no
/// saved choices and no setup kenari made), the same as `kenari setup`, which logs in first
/// when it has to. Otherwise, and always without a terminal, the same as `kenari status`.
pub fn bare(ctx: &Ctx) -> Result<i32> {
    if stdin_is_tty() && stdout_is_tty() && nothing_set_up(ctx) {
        return crate::cmd::setup::setup(ctx, &crate::cli::SetupArgs::default());
    }
    status(ctx, false, false)
}

/// No config file, and no setup (persistent or shim) recorded.
fn nothing_set_up(ctx: &Ctx) -> bool {
    !ctx.paths.config_file().exists()
        && kenari_exec::manifest::Manifest::read(&ctx.paths)
            .map(|m| m.harnesses.is_empty())
            .unwrap_or(false)
}

/// One named line of `status --check`: the router self-test or one native provider.
struct Named {
    name: &'static str,
    ok: bool,
    status: Option<u16>,
    error: Option<String>,
    /// Why nothing was tried. A skipped check did not fail.
    skipped: Option<Skip>,
}

/// Why a reachability check was not made.
#[derive(Clone, Copy)]
enum Skip {
    InvalidUrl,
    Credentials,
}

impl Skip {
    fn text(self) -> String {
        match self {
            Skip::InvalidUrl => t!("status.skip.invalid_url"),
            Skip::Credentials => t!("status.skip.credentials"),
        }
    }
}

impl Named {
    fn json(&self) -> Value {
        let mut value = json!({"ok": self.ok});
        if let Some(status) = self.status {
            value["status"] = json!(status);
        }
        if let Some(error) = &self.error {
            value["error"] = json!(error);
        }
        if let Some(why) = self.skipped {
            value["skipped"] = json!(why.text());
        }
        value
    }

    /// `check native_anthropic  ok`, as the Node CLI printed it.
    fn line(&self) -> String {
        let outcome = if let Some(why) = self.skipped {
            t!("status.check.skipped", why = why.text())
        } else if self.ok {
            t!("status.check.ok")
        } else {
            let why = self
                .error
                .clone()
                .or_else(|| self.status.map(|s| format!("HTTP {s}")))
                .unwrap_or_default();
            t!("status.check.failed", why = why)
        };
        format!("{:<17} {outcome}", self.name)
    }
}

/// The provider each mixed-routing harness sends its native slots to, the variable that
/// points the router somewhere else (tests, mirrors), and where it goes by default.
const NATIVE_PROVIDERS: [(&str, &str, &str, &str); 3] = [
    (
        "claude",
        "native_anthropic",
        "KENARI_CLAUDE_NATIVE_BASE_URL",
        "https://api.anthropic.com",
    ),
    (
        "codex",
        "native_openai",
        "KENARI_CODEX_NATIVE_BASE_URL",
        "https://api.openai.com",
    ),
    (
        "grok",
        "native_xai",
        "KENARI_GROK_NATIVE_BASE_URL",
        "https://api.x.ai",
    ),
];

/// A provider is probed only when a launch could send it a request: some slot of its
/// harness is configured native.
fn has_native_slot(route: &Routing) -> bool {
    route
        .roles
        .iter()
        .flatten()
        .any(|(_, role)| matches!(role, Role::Native))
}

/// The router self-test, and the reachability of every provider a configured native slot
/// uses (3 s each, in parallel). R49: what `status --check` printed in the Node CLI.
fn extra_checks(ctx: &Ctx, routes: &[Routing]) -> Vec<Named> {
    let targets: Vec<(&'static str, String)> = NATIVE_PROVIDERS
        .iter()
        .filter(|(id, ..)| routes.iter().any(|r| r.id == *id && has_native_slot(r)))
        .map(|(_, name, var, default)| (*name, ctx.var(var).unwrap_or_else(|| default.to_string())))
        .collect();
    let mut checks = vec![match kenari_exec::launch::router_self_test() {
        Ok(()) => Named {
            name: "router",
            ok: true,
            status: None,
            error: None,
            skipped: None,
        },
        Err(error) => Named {
            name: "router",
            ok: false,
            status: None,
            error: Some(error),
            skipped: None,
        },
    }];
    std::thread::scope(|scope| {
        let probes: Vec<_> = targets
            .iter()
            .map(|(name, url)| scope.spawn(move || reachable(name, url)))
            .collect();
        for probe in probes {
            if let Ok(named) = probe.join() {
                checks.push(named);
            }
        }
    });
    checks
}

/// What a native check may request: the scheme, host and port of `url` and nothing else
/// (R53). `Err` says why nothing is requested: a query or userinfo may hold a credential,
/// and the router refuses such a base URL too.
fn origin_only(url: &str) -> Result<String, Skip> {
    let uri: ureq::http::Uri = url.parse().map_err(|_| Skip::InvalidUrl)?;
    let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
        return Err(Skip::InvalidUrl);
    };
    if uri.query().is_some() || authority.as_str().contains('@') {
        return Err(Skip::Credentials);
    }
    Ok(format!("{scheme}://{}/", authority.as_str()))
}

/// `HEAD` the origin of `url`, answered within [`CHECK_TIMEOUT`]: anything below 500
/// means the provider is there.
fn reachable(name: &'static str, url: &str) -> Named {
    let url = match origin_only(url) {
        Ok(origin) => origin,
        Err(why) => {
            return Named {
                name,
                ok: true,
                status: None,
                error: None,
                skipped: Some(why),
            }
        }
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(CHECK_TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(kenari_core::gateway::user_agent())
        .build()
        .into();
    match agent.head(&url).call() {
        Ok(response) => {
            let code = response.status().as_u16();
            Named {
                name,
                ok: code < 500,
                status: Some(code),
                error: None,
                skipped: None,
            }
        }
        Err(e) => Named {
            name,
            ok: false,
            status: None,
            error: Some(match e {
                ureq::Error::Timeout(_) => "timeout".to_string(),
                other => other.to_string(),
            }),
            skipped: None,
        },
    }
}

/// The outcome of the reachability probe.
pub(crate) struct Check {
    pub ok: bool,
    pub detail: String,
    pub http_status: Option<u16>,
    pub millis: Option<u128>,
}

pub(crate) fn probe_gateway(ctx: &Ctx) -> Check {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(CHECK_TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(kenari_core::gateway::user_agent())
        .build()
        .into();
    let url = ctx.gateway.models_url();
    let started = Instant::now();
    match agent.get(url.as_str()).call() {
        Ok(response) => {
            let code = response.status().as_u16();
            let millis = started.elapsed().as_millis();
            // Any answer below 500 means the gateway is there. A 5xx means it is not
            // serving, which is what a person running --check wants to know.
            Check {
                ok: code < 500,
                detail: t!("status.probe.http", code = code, millis = millis),
                http_status: Some(code),
                millis: Some(millis),
            }
        }
        Err(e) => Check {
            ok: false,
            detail: match e {
                ureq::Error::Timeout(_) => {
                    t!("status.probe.timed_out", secs = CHECK_TIMEOUT.as_secs())
                }
                other => other.to_string(),
            },
            http_status: None,
            millis: None,
        },
    }
}

fn catalog_view(ctx: &Ctx) -> Option<Catalog> {
    // refresh=false never touches the network: status is a local view.
    catalog::load(&ctx.paths, &ctx.client(None), false, now()).ok()
}

pub fn status(ctx: &Ctx, check: bool, json: bool) -> Result<i32> {
    let login = ctx.key();
    let config = Config::load_with_warnings(&ctx.paths.config_file());
    let catalog = catalog_view(ctx);
    let rows = detect_all(ctx);
    let config_unreadable = config.is_err();
    let routes = routing_view(&config);
    let models = model_view(&config);
    let efforts = kenari_exec::effort::load(&ctx.paths.state);
    let probe = check.then(|| probe_gateway(ctx));
    let named = if check {
        extra_checks(ctx, &routes)
    } else {
        Vec::new()
    };
    let check_failed = probe.as_ref().is_some_and(|c| !c.ok) || named.iter().any(|c| !c.ok);

    if json {
        let login_json = match &login {
            Ok(Some((key, source))) => json!({
                "logged_in": true,
                "key": key.masked(),
                "source": match source {
                    KeySource::Env => "env",
                    KeySource::Keychain => "keychain",
                    KeySource::File => "file",
                },
            }),
            Ok(None) => json!({"logged_in": false}),
            Err(e) => json!({"logged_in": false, "error": redact(&e.to_string())}),
        };
        let catalog_json = match &catalog {
            Some(c) => json!({
                "source": c.source,
                "models": c.models.len(),
                "fetched_at": c.fetched_at,
                "gateway": c.gateway,
            }),
            None => Value::Null,
        };
        let config_json = match &config {
            Ok(Some(_)) => json!({"path": ctx.paths.config_file(), "exists": true}),
            Ok(None) => json!({"path": ctx.paths.config_file(), "exists": false}),
            Err(e) => {
                json!({"path": ctx.paths.config_file(), "exists": true, "error": redact(&e.to_string())})
            }
        };
        let mut out = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "login": login_json,
            "gateway": ctx.gateway.origin(),
            "catalog": catalog_json,
            "config": config_json,
            "harnesses": rows,
            "routing": routes.iter().map(|r| {
                let roles = r.roles.as_ref().map(|roles| {
                    roles
                        .iter()
                        .map(|(slot, role)| (slot.to_string(), json!(routing::target(role))))
                        .collect::<serde_json::Map<String, Value>>()
                });
                (r.id.to_string(), json!(roles))
            }).collect::<serde_json::Map<String, Value>>(),
            "models": models.iter().map(|(id, choice)| {
                let value = choice.as_ref().map(|c| json!({
                    "model": c.model,
                    "small_model": c.small_model,
                    "effort": c.effort,
                }));
                (id.to_string(), json!(value))
            }).collect::<serde_json::Map<String, Value>>(),
            "effort_pins": routes.iter().filter_map(|r| {
                let pins: serde_json::Map<String, Value> = r.roles.iter().flatten().filter_map(|(slot, role)| match role {
                    Role::Model { effort: Some(level), .. } => Some((slot.to_string(), json!(level))),
                    _ => None,
                }).collect();
                (!pins.is_empty()).then(|| (r.id.to_string(), Value::Object(pins)))
            }).collect::<serde_json::Map<String, Value>>(),
            "effort": efforts,
        });
        if let Some(c) = &probe {
            out["check"] = json!({
                "ok": c.ok,
                "detail": c.detail,
                "http_status": c.http_status,
                "millis": c.millis,
            });
            out["checks"] = Value::Object(
                named
                    .iter()
                    .map(|c| (c.name.to_string(), c.json()))
                    .collect(),
            );
        }
        say!("{}", fmt::json(&out));
        return Ok(i32::from(check_failed));
    }

    let row =
        |label: &str, value: String| say!("{} {value}", ctx.out.label(&format!("{label:<10}")));
    row(
        &t!("status.label.kenari"),
        env!("CARGO_PKG_VERSION").to_string(),
    );
    row(
        &t!("status.label.login"),
        match &login {
            Ok(Some((key, source))) => t!(
                "status.login.in",
                key = key.masked(),
                source = ctx.describe_source(*source)
            ),
            Ok(None) => t!("status.login.out"),
            Err(e) => t!("status.login.problem", why = e),
        },
    );
    row(&t!("status.label.gateway"), ctx.gateway.origin());
    row(
        &t!("status.label.catalog"),
        match &catalog {
            Some(c) => {
                let source = c
                    .source
                    .as_ref()
                    .map(|s| fmt::catalog_source(s, &c.gateway))
                    .unwrap_or_default();
                if matches!(c.source, Some(CatalogSource::Embedded { .. })) {
                    t!(
                        "status.catalog.models_refresh",
                        count = c.models.len(),
                        source = source
                    )
                } else {
                    t!(
                        "status.catalog.models",
                        count = c.models.len(),
                        source = source
                    )
                }
            }
            None => t!("status.catalog.none"),
        },
    );
    row(
        &t!("status.label.config"),
        match &config {
            Ok(Some(_)) => ctx.paths.config_file().display().to_string(),
            Ok(None) => t!(
                "status.config.missing",
                path = ctx.paths.config_file().display()
            ),
            Err(e) => t!("status.config.invalid", why = e),
        },
    );
    if let Ok(Some(parsed)) = &config {
        for warning in &parsed.warnings {
            ctx.warn_once(warning);
        }
    }
    if rows.is_empty() {
        row(&t!("status.label.harnesses"), t!("harnesses.none"));
    } else {
        // The tools kenari cannot route are listed by `kenari harnesses`, not counted here.
        let supported = rows
            .iter()
            .filter(|r| r.meta.tier != kenari_plan::Tier::Unsupported)
            .count();
        let installed: Vec<String> = rows
            .iter()
            .filter(|r| r.detection.installed && r.meta.tier != kenari_plan::Tier::Unsupported)
            .map(|r| match &r.detection.version {
                Some(v) => format!("{} {v}", r.meta.id),
                None => r.meta.id.to_string(),
            })
            .collect();
        row(
            &t!("status.label.harnesses"),
            if installed.is_empty() {
                t!("status.harnesses.none_installed", supported = supported)
            } else {
                t!(
                    "status.harnesses.installed",
                    installed = installed.len(),
                    supported = supported,
                    list = installed.join(", ")
                )
            },
        );
    }
    // One line per model, newest first. The pre-launch banner lists every fixed slot, so
    // reporting a single global record could not answer what that banner raises.
    let now_ms = now_millis();
    for record in &efforts {
        row(&t!("status.label.effort"), effort_summary(record, now_ms));
    }
    for r in &routes {
        row(
            r.id,
            match &r.roles {
                Some(_) => t!("status.configured"),
                // Advice to configure would be wrong: the file is there and cannot be read.
                None if config_unreadable => t!("status.unreadable"),
                None => t!("status.not_configured", id = r.id),
            },
        );
        for (slot, role) in r.roles.iter().flatten() {
            say!("  {slot:<12} {}", routing::target_with_pin(role));
        }
    }
    // A harness with a default model shows a line once it is configured, or installed and
    // waiting for one; the twelve that are neither would only be noise.
    let default_small_model = config
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .and_then(|p| p.config.defaults.small_model.clone());
    for (id, choice) in &models {
        let installed = rows
            .iter()
            .any(|r| r.meta.id == *id && r.detection.installed);
        let harness = kenari_harnesses::find(id);
        match choice {
            Some(c) => {
                row(id, t!("status.configured"));
                let name = harness.map_or(*id, |h| h.meta().name);
                let default = default_small_model
                    .as_deref()
                    .filter(|_| harness.is_some_and(|h| routing::declares(h, "small_model")));
                for (label, value) in c.lines(name, default) {
                    say!("  {label:<12} {value}");
                }
            }
            None if installed && config_unreadable => row(id, t!("status.unreadable")),
            None if installed => row(id, t!("status.no_model", id = id)),
            None => {}
        }
    }
    if let Some(c) = &probe {
        row(
            &t!("status.label.check"),
            if c.ok {
                t!("status.check.reachable", detail = c.detail)
            } else {
                t!("status.check.unreachable", detail = c.detail)
            },
        );
    }
    for c in &named {
        say!("{}", t!("status.check.line", line = c.line()));
    }
    Ok(i32::from(check_failed))
}
