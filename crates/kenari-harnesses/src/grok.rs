//! Grok Build. DESIGN.md §13: Env plus Router, mixed native and Kenari models.
//!
//! A port of `buildGrokLaunch` and `resolveGrokNativeBase` in kenarihq/cli
//! `src/runtime/grok.js`. Grok is pointed at the local router through the base-URL
//! variables it reads; nothing is written to `~/.grok`.
//!
//! `detect` records, through the probe, how Grok is logged in, which decides where
//! native requests go. It lands in `Detection::extra`:
//!
//! ```json
//! { "native_override": "https://proxy.example" | null,
//!   "login": "override" | "auth-json" | "xai-api-key" | null,
//!   "native_base": "https://cli-chat-proxy.grok.com" | "https://api.x.ai" | ... | null }
//! ```
//!
//! Router hooks `"grok"` get `{ "roles": ... }`, see [`crate::claude`].
//!
//! R93, who may use the router. Grok Build reads `GROK_CONFIG`, an inline JSON overlay
//! whose `models.extra_headers` ride on every inference request (tried against 1.0.50; the
//! docs ship inside the binary). With every slot on Kenari the router wants the stand-in
//! (`CallerAuth::KenariStandIn`): `XAI_API_KEY` carries it, which is all the model list
//! uses, and the overlay's `Authorization: Bearer <stand-in>` replaces whatever credential
//! inference would have used (a `grok login` session token outranks `XAI_API_KEY`). With a
//! native slot Grok sends its own login on every request, so the router wants the
//! capability header (`CallerAuth::KenariCapability`) and the overlay carries
//! `x-kenari-capability`. The person's own `GROK_CONFIG` is merged, never replaced; a
//! `GROK_CONFIG_PATH` of theirs is set aside for the session because Grok prefers
//! `GROK_CONFIG` to it, and the launch says so.
//!
//! The `/v1/api-key` probe: Grok 1.0.50 probes `XAI_API_KEY` with `GET /v1/api-key` before
//! it starts and says "Not signed in" unless that answers 200. The probe names no model, so
//! the router would send it to the native upstream. With every slot on Kenari the router
//! (the `grok` hooks, `answers_api_key_probe`) answers an authenticated probe itself with
//! `200 {}`, never forwards it and never involves the key; one without the stand-in gets the
//! usual 401. With a native slot the probe goes to the native upstream like any native
//! request (docs/smoke/r93-codex-grok.md, which has the run against the real binary).
//! They derive the rest: Kenari web search (`kenari:web_search`) is added to Kenari
//! requests, and when every slot is fixed the router serves the model list itself.

use kenari_core::config::Role;
use kenari_core::{Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Value};

use kenari_plan::{
    CallerAuth, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle,
    Meta, Notice, NoticeLevel, OptionSchema, Part, PlanError, Probe, RouterSpec, SharedCx,
    Strategy, Tier, CAPABILITY_HEADER,
};

use crate::common::{
    capability_notices, guard_passthrough, notice, override_notice, placeholder_notice, program,
    put, strip_placeholders_value, tidy_env, Guard,
};
use crate::gwmodel::{detect_binary, probe_home};
use crate::roles::{Roles, SlotDef};

pub struct Grok;

/// R61. Grok Build is not installed on any machine this was written on and its release
/// has no `tested()` range, so no option table was read. The list is a fail-closed guess
/// at the names a coding CLI gives its endpoint and key; the canary replaces it with the
/// real option table once it has run (DESIGN.md §10).
pub(crate) const GUARD: Guard = Guard {
    reviewed: "UNVERIFIED: Grok Build was not available to read; fail-closed guess at the endpoint and key option names",
    flags: &["--base-url", "--api-base", "--api-key"],
    ..Guard::none("")
};

static META: Meta = Meta {
    id: "grok",
    name: "Grok Build",
    aliases: &["grok-build"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://x.ai",
    provider_docs: "https://kenari.id/en/docs/cli",
    alternative: None,
    unsupported_reason: None,
};

pub const CHAT_PROXY_ORIGIN: &str = "https://cli-chat-proxy.grok.com";
pub const API_ORIGIN: &str = "https://api.x.ai";

/// Kenari's server-side web search, added to Kenari-routed requests. Native requests
/// keep Grok's own search.
pub const WEB_SEARCH_TOOL: &str = "kenari:web_search";

fn slot_defs() -> Vec<SlotDef> {
    vec![
        SlotDef {
            name: "main",
            extras: &[],
            default: Role::Native,
            help: "the session's model",
        },
        SlotDef {
            name: "subagents",
            extras: &[],
            default: Role::Native,
            help: "always follows roles.main, because Grok's subagents inherit the parent model; accepted when it has the same mode and model (an effort pin on it is ignored in favour of main's), so configs migrated from the Node CLI load",
        },
    ]
}

impl Harness for Grok {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe_home(probe, "GROK_HOME", ".grok");
        let auth = home.join("auth.json");
        let mut detection =
            detect_binary(probe, "grok", vec![home.join("config.toml"), auth.clone()]);
        if !detection.installed || depth == Depth::Quick {
            return detection;
        }

        let override_url = probe
            .env("KENARI_GROK_NATIVE_BASE_URL")
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
        let (native_base, login) = if let Some(url) = &override_url {
            (Some(url.clone()), Some("override"))
        } else if probe.exists(&auth) {
            (Some(CHAT_PROXY_ORIGIN.to_string()), Some("auth-json"))
        } else if probe
            .env("XAI_API_KEY")
            .is_some_and(|k| !k.trim().is_empty())
        {
            (Some(API_ORIGIN.to_string()), Some("xai-api-key"))
        } else {
            (None, None)
        };
        detection.extra = json!({
            "native_override": override_url,
            "login": login,
            "native_base": native_base,
        });
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[kenari_core::Protocol::OpenAiChat]
    }

    /// `None`: the Node CLI records no tested Grok version anywhere (commits,
    /// tests), so nothing was verified. Launch says "not yet verified by the canary"
    /// (DESIGN.md §10) until the canary has run and set an initial range.
    fn tested(&self) -> Option<VersionReq> {
        None
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        let defs = slot_defs();
        OptionSchema {
            specs: ["roles.main", "roles.subagents"]
                .into_iter()
                .zip(&defs)
                .map(|(key, def)| def.spec(key))
                .collect(),
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let mut roles = Roles::resolve("grok", &shared.choices.options, &slot_defs())?;
        // Grok's subagents inherit the parent session's model, so a separate slot was
        // a false choice: it always follows main. A migrated config that holds the same
        // mode and model is fine (only those are compared, as core's `same_grok_slot`
        // and the Node validator do, so the two efforts may differ), a different model
        // is a mistake worth naming.
        let given = shared
            .choices
            .options
            .get("roles")
            .and_then(|r| r.get("subagents"));
        if given.is_some() && !same_slot(roles.get("subagents"), roles.get("main")) {
            return Err(PlanError::Invalid(
                "grok.subagents must match grok.main; Grok subagents inherit the parent model. Set roles.main only".into(),
            ));
        }
        // Main's effort is the pin. A subagents effort that differs is dropped, and the
        // person hears which one.
        let dropped = match (given, roles.get("subagents"), roles.get("main")) {
            (
                Some(_),
                Role::Model {
                    effort: Some(sub), ..
                },
                Role::Model { effort: main, .. },
            ) if main.as_ref() != Some(sub) => Some(notice(
                NoticeLevel::Warning,
                match main {
                    Some(main) => format!(
                        "roles.subagents effort \"{sub}\" is ignored: Grok subagents run on the main model, so main's effort (\"{main}\") applies"
                    ),
                    None => format!(
                        "roles.subagents effort \"{sub}\" is ignored: Grok subagents run on the main model, and main pins no effort. Set an effort on roles.main to pin one"
                    ),
                },
            )),
            _ => None,
        };
        let main = roles.get("main").clone();
        roles.set("subagents", main);
        roles.check_catalog(shared)?;

        let all_kenari = roles.all_fixed();
        let override_url = cx
            .detection
            .extra
            .get("native_override")
            .and_then(Value::as_str);
        // With every slot on Kenari nothing needs a native login, so an unknown login
        // method is no obstacle. Otherwise native requests must have somewhere to go.
        let native = if all_kenari {
            override_url.unwrap_or(API_ORIGIN).to_string()
        } else {
            cx.detection
                .extra
                .get("native_base")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| {
                    PlanError::Invalid(
                        "cannot determine Grok login method. Run: grok login (or set XAI_API_KEY to an xAI key, not a Kenari key)".into(),
                    )
                })?
        };

        let router_base = || EnvValue::RouterUrl { suffix: "/v1" };
        let mut plan = LaunchPlan::new(program(cx.detection, "grok")).args(cx.args.iter().cloned());
        let mut overridden = vec!["GROK_CLI_CHAT_PROXY_BASE_URL"];
        put(&mut plan, "GROK_CLI_CHAT_PROXY_BASE_URL", router_base());
        if native == API_ORIGIN {
            put(&mut plan, "GROK_XAI_API_BASE_URL", router_base());
            overridden.push("GROK_XAI_API_BASE_URL");
        }
        if all_kenari {
            put(&mut plan, "GROK_MODELS_BASE_URL", router_base());
            overridden.push("GROK_MODELS_BASE_URL");
            // The stand-in is not an xAI key, and Grok insists on one. Point API-key
            // inference at the router too, or Grok would send it to api.x.ai.
            put(&mut plan, "XAI_API_KEY", EnvValue::StandIn);
            put(&mut plan, "GROK_XAI_API_BASE_URL", router_base());
            if !overridden.contains(&"GROK_XAI_API_BASE_URL") {
                overridden.push("GROK_XAI_API_BASE_URL");
            }
        }
        if let Some((model, _)) = roles.fixed("main") {
            put(
                &mut plan,
                "GROK_DEFAULT_MODEL",
                EnvValue::Lit(format!("kenari/{model}")),
            );
            overridden.push("GROK_DEFAULT_MODEL");
        }

        // R93: the router attaches the Kenari key only to a request that proves it comes
        // from this launch, and Grok can say so on every inference request through the
        // `GROK_CONFIG` overlay (`models.extra_headers`, tried against Grok 1.0.50).
        //
        // - Every slot on Kenari: the stand-in is Grok's credential. `XAI_API_KEY` carries
        //   it for the model list, which Grok fetches with that variable alone; a
        //   `grok login` session token outranks the variable for inference, so an
        //   `Authorization` header in the overlay replaces whichever credential Grok would
        //   have sent with the stand-in.
        // - A native slot: Grok sends its own login on every request and the router tells
        //   Kenari requests from native ones by the model. The overlay adds the capability
        //   header to inference requests; the router strips it from the native ones.
        let caller_auth = if all_kenari {
            CallerAuth::KenariStandIn
        } else {
            CallerAuth::KenariCapability
        };
        let (overlay, overlay_notices) = config_overlay(shared, all_kenari)?;
        put(&mut plan, "GROK_CONFIG", overlay);
        plan.notices.extend(overlay_notices);
        tidy_env(&mut plan);

        // Only variables this launch actually replaces are reported: a user's own
        // GROK_DEFAULT_MODEL still applies when the main slot is native.
        let conflicts: Vec<String> = overridden
            .iter()
            .filter(|name| shared.env(name).is_some())
            .map(|name| name.to_string())
            .collect();
        plan.notices
            .extend(override_notice(&conflicts, "your environment"));
        plan.notices.extend(dropped);
        // The subagents slot is Grok's own implementation detail, not a choice.
        let mut visible = roles.clone();
        visible.hide("subagents");
        plan.notices
            .extend(capability_notices(&visible, shared.catalog, false));

        plan.router = Some(RouterSpec {
            native_base: Some(native),
            kenari_base: shared
                .gateway
                .base_url(Protocol::OpenAiChat, UrlStyle::Root),
            hooks: "grok",
            hooks_config: roles.hooks_config(),
            caller_auth,
            trace: cx.trace,
        });
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let _ = cx;
        Guide {
            steps: vec![
                "Grok Build has no documented way to point at another provider by hand, so Kenari reaches it through a small local router that kenari starts for the session. Nothing is written to ~/.grok.".into(),
                "Sign in to Kenari: kenari login".into(),
                "Choose the model: set roles.main under [harness.grok] in the kenari config to a Kenari model id, or leave it native. Grok's subagents always use the same model as the main session.".into(),
                "Start Grok through kenari: kenari grok. With a Kenari main model you only need kenari login. With a native one Grok still needs its own login (grok login) or XAI_API_KEY.".into(),
                "For the session, kenari sets GROK_CLI_CHAT_PROXY_BASE_URL (and GROK_MODELS_BASE_URL, GROK_XAI_API_BASE_URL and GROK_DEFAULT_MODEL where needed). Exports of those variables in your shell are ignored for that session, and kenari says which.".into(),
                "Kenari-routed requests include Kenari web search (kenari:web_search). Native requests keep Grok's own search.".into(),
            ],
            links: vec![("kenari CLI".into(), "https://kenari.id/en/docs/cli".into())],
        }
    }
}

/// Stands where the secret goes while the overlay is built as JSON.
const SLOT: &str = "KENARI-GROK-OVERLAY-SLOT-7c1e";

/// The `GROK_CONFIG` value of this launch (R93): the person's own overlay, if they export
/// one, with one request header added under `models.extra_headers`. Grok deep-merges the
/// overlay over its config files and applies those headers to every inference request.
///
/// `all_kenari` adds `Authorization: Bearer <stand-in>`, otherwise the capability header
/// with the router token. A header of the person's under the same name (any case) is
/// replaced; everything else of theirs stays. Text of theirs that holds a kenari
/// placeholder is cleaned first (R98: the executor fills the value in). An overlay that is
/// not a JSON object is dropped, as Grok itself would ignore it, and said.
fn config_overlay(
    shared: &SharedCx<'_>,
    all_kenari: bool,
) -> Result<(EnvValue, Vec<Notice>), PlanError> {
    let mut notices = Vec::new();
    let mut doc = match shared.env("GROK_CONFIG") {
        None => Value::Object(Default::default()),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(doc @ Value::Object(_)) => doc,
            _ => {
                notices.push(notice(
                    NoticeLevel::Warning,
                    "GROK_CONFIG in your environment is not a JSON object, so Grok would have ignored it; it is left out of this session",
                ));
                Value::Object(Default::default())
            }
        },
    };
    if strip_placeholders_value(&mut doc) {
        notices.push(placeholder_notice("GROK_CONFIG"));
    }
    if shared.env("GROK_CONFIG_PATH").is_some() {
        // `GROK_CONFIG` wins over `GROK_CONFIG_PATH` when both are set (Grok's docs).
        notices.push(notice(
            NoticeLevel::Warning,
            "GROK_CONFIG_PATH in your environment is not read in this session: kenari sets GROK_CONFIG, which Grok prefers to it. Put those settings in GROK_CONFIG or in ~/.grok/config.toml to keep them",
        ));
    }

    let (name, prefix, secret) = if all_kenari {
        ("Authorization", "Bearer ", Part::StandIn)
    } else {
        (CAPABILITY_HEADER, "", Part::RouterToken)
    };
    let root = doc.as_object_mut().expect("an object by construction");
    let models = root
        .entry("models")
        .or_insert_with(|| Value::Object(Default::default()));
    if !models.is_object() {
        *models = Value::Object(Default::default());
    }
    let models = models.as_object_mut().expect("an object");
    let headers = models
        .entry("extra_headers")
        .or_insert_with(|| Value::Object(Default::default()));
    if !headers.is_object() {
        *headers = Value::Object(Default::default());
    }
    let headers = headers.as_object_mut().expect("an object");
    headers.retain(|k, _| !k.eq_ignore_ascii_case(name));
    headers.insert(name.to_string(), Value::String(format!("{prefix}{SLOT}")));

    let text = serde_json::to_string(&doc).expect("a JSON value always serializes");
    let mut halves = text.split(SLOT);
    let (before, after) = (halves.next().unwrap_or_default(), halves.next());
    // The slot appears once. Text of theirs that held it would put the secret somewhere
    // else, so such an overlay is refused rather than guessed at.
    let (Some(after), None) = (after, halves.next()) else {
        return Err(PlanError::Invalid(
            "GROK_CONFIG in your environment contains text kenari reserves for itself; remove it and try again".into(),
        ));
    };
    Ok((
        EnvValue::Concat(vec![
            Part::Lit(before.to_string()),
            secret,
            Part::Lit(after.to_string()),
        ]),
        notices,
    ))
}

/// Two slots send a session to the same place: both native, or both on the same Kenari
/// model. Effort is a pin on top of that, not part of where the request goes.
fn same_slot(a: &Role, b: &Role) -> bool {
    match (a, b) {
        (Role::Model { model: a, .. }, Role::Model { model: b, .. }) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests;
