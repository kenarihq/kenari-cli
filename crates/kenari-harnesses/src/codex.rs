//! Codex CLI. DESIGN.md §13: Flags (`-c`) plus Overlay (`model_catalog_json`) plus
//! Router, mixed native and Kenari models.
//!
//! A port of `buildCodexLaunch`, `codexKenariModels` and `resolveCodexNativeBase` in
//! kenarihq/cli `src/runtime/codex.js`. Codex is started with a provider of its own
//! making (`kenari_router`) that points at the local router, with temporary `-c`
//! overrides in front of the user's arguments. A generated model catalog adds the
//! Kenari models to Codex's picker. Nothing is written to `~/.codex`.
//!
//! `detect` gathers, through the probe, what the plan needs and cannot look up itself:
//! Codex's native model catalog (the entries of the generated one are cloned from it)
//! and the login method (which decides where native requests go). They are stored in
//! `Detection::extra`:
//!
//! ```json
//! { "native_base": "https://chatgpt.com/backend-api/codex" | null,
//!   "login": "override" | "chatgpt" | "api-key" | "env-api-key" | null,
//!   "models": [ ...entries of `codex debug models`... ],
//!   "models_error": null | "<why the catalog could not be read whole>" }
//! ```
//!
//! Router hooks `"codex"` get `{ "roles": ... }`, see [`crate::claude`].
//!
//! R93, who may use the router. Codex sends its own login on a native request, so the
//! router cannot ask for the stand-in. It asks for a capability header instead
//! (`CallerAuth::KenariCapability`, checked on the requests it sends to Kenari only). Codex
//! builds that header from a variable the provider names: `model_providers.kenari_router.
//! env_http_headers = { "x-kenari-capability" = "<variable>" }`, with the token in the
//! per-launch variable (`SharedCx::key_env`) and never on the command line. Tried against
//! Codex 0.144.1: the header is on every request of the provider, native ones included
//! (the router strips it there). A Codex without `env_http_headers` on a provider would
//! have to use `CallerAuth::None`, the documented local-user residual of DESIGN §8.

use kenari_core::config::Role;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    OptionSchema, OptionSpec, OptionValueKind, Part, PlanError, Probe, RouterSpec, SharedCx,
    Strategy, TempId, Tier, SMALL_OUTPUT,
};

use crate::common::{
    capability_notices, guard_passthrough, json_with_array, placeholder_notice, program,
    strip_placeholders_value, tidy_env, Guard, Keyed,
};
use crate::gwmodel::{detect_binary, probe_home};
use crate::roles::{Roles, SlotDef};

pub struct Codex;

/// R61, moved here from the check that was Codex's alone. Flags that would let a session
/// leave the router, or switch off what the router depends on. The router has to see each
/// request's model id before choosing an upstream, and a body compressed by Codex hides
/// it. `-c`/`--config` carry `key=value` overrides in `--config=k=v`, `-ck=v`, `-c=k=v`
/// and as the next argument; clap drops the optional `=` after a short option, so
/// `-c=k=v` is the override `k=v`.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Codex 0.144.1 `codex --help` and config overrides: --oss, --local-provider, -c/--config keys, --enable",
    flags: &["--oss", "--local-provider"],
    keyed: &[
        Keyed {
            flags: &["-c", "--config"],
            keys: &[
                "model_provider",
                "openai_base_url",
                "model_catalog_json",
                "features.enable_request_compression",
            ],
            prefixes: &["model_providers."],
            toml: true,
        },
        Keyed {
            flags: &["--enable"],
            keys: &["enable_request_compression"],
            prefixes: &[],
            toml: false,
        },
    ],
    ..Guard::none("")
};

static META: Meta = Meta {
    id: "codex",
    name: "Codex CLI",
    aliases: &["codex-cli"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/openai/codex",
    provider_docs: "https://kenari.id/en/docs/codex",
    alternative: None,
    unsupported_reason: None,
};

pub const CHATGPT_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
pub const API_BASE_URL: &str = "https://api.openai.com/v1";
const ROUTER_PROVIDER: &str = "kenari_router";
const CATALOG_ID: TempId = TempId("codex-catalog");

fn slot_defs() -> Vec<SlotDef> {
    vec![
        SlotDef {
            name: "main",
            extras: &["picker"],
            default: Role::Native,
            help: "the session's model; picker adds the Kenari models to Codex's model picker",
        },
        SlotDef {
            name: "review",
            extras: &["inherit"],
            default: Role::Inherit,
            help: "the model for /review; inherit follows main",
        },
        SlotDef {
            name: "subagents",
            extras: &["inherit"],
            default: Role::Inherit,
            help: "the default model for subagents; inherit follows main",
        },
    ]
}

impl Harness for Codex {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe_home(probe, "CODEX_HOME", ".codex");
        let mut detection = detect_binary(probe, "codex", vec![home.join("config.toml")]);
        let Some(binary) = detection.binary.clone() else {
            return detection;
        };
        if depth == Depth::Quick {
            return detection;
        }

        let (native_base, login) = native_base(probe, &binary);
        let (models, models_error) = match native_models(probe, &binary) {
            Ok(models) => (models, None),
            Err(reason) => (Vec::new(), Some(reason)),
        };
        detection.extra = json!({
            "native_base": native_base,
            "login": login,
            "models": models,
            "models_error": models_error,
        });
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[kenari_core::Protocol::OpenAiResponses]
    }

    /// The oldest version tested, bounded below the next minor of the newest. The canary of
    /// 2026-10-10 (`docs/canary/2026-10-10.md`) ran Codex 0.162.1 through every step, so the
    /// range reaches 0.163.0 (the rule of `docs/release.md`, item 8). A release past it
    /// launches with a warning instead of claiming it was tested.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.144.1, <0.163.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[
            Strategy::Env,
            Strategy::Flags,
            Strategy::Overlay,
            Strategy::Router,
        ]
    }

    fn options(&self) -> OptionSchema {
        let defs = slot_defs();
        let mut specs: Vec<OptionSpec> = ["roles.main", "roles.review", "roles.subagents"]
            .into_iter()
            .zip(&defs)
            .map(|(key, def)| def.spec(key))
            .collect();
        specs.push(OptionSpec {
            key: "preset",
            kind: OptionValueKind::Preset,
            help: "which Kenari models the picker lists: agentic, all, free, or a list",
        });
        OptionSchema { specs }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough("Codex", cx.args, &GUARD)?;
        let roles = Roles::resolve("codex", &shared.choices.options, &slot_defs())?;
        roles.check_catalog(shared)?;

        // Native requests go to whichever upstream the user's login speaks to. Codex
        // sends its own credential to the router, which forwards it untouched.
        let native = cx
            .detection
            .extra
            .get("native_base")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                PlanError::Invalid(
                    "cannot determine Codex login method. Run: codex login (a ChatGPT account or an OpenAI API key, not a Kenari key)".into(),
                )
            })?;

        let mut plan = LaunchPlan::new(program(cx.detection, "codex"));
        let provider = |key: &str| format!("model_providers.{ROUTER_PROVIDER}.{key}");
        plan.args
            .extend(c_flag(format!("model_provider=\"{ROUTER_PROVIDER}\"")));
        plan.args
            .extend(c_flag(format!("{}=\"OpenAI\"", provider("name"))));
        plan.args.extend([
            Arg::Lit("-c".into()),
            Arg::Concat(vec![
                Part::Lit(format!("{}=\"", provider("base_url"))),
                Part::RouterUrl { suffix: "" },
                Part::Lit("\"".into()),
            ]),
        ]);
        // R93: a Kenari request must carry the launch's capability token, which Codex
        // builds into a header from a variable the provider names (`env_http_headers`,
        // tested with 0.144.1). The token is in the variable, never on the command
        // line. The header goes on native requests too; the router strips it there.
        let token_var = shared.key_env;
        plan = plan.env(token_var, EnvValue::RouterToken);
        plan.args.extend(c_flag(format!(
            "{}={{ {} = {} }}",
            provider("env_http_headers"),
            toml_string(kenari_plan::CAPABILITY_HEADER),
            toml_string(token_var)
        )));
        for line in [
            format!("{}=\"responses\"", provider("wire_api")),
            format!("{}=true", provider("requires_openai_auth")),
            format!("{}=false", provider("supports_websockets")),
            format!("{}=true", provider("supports_standalone_web_search")),
            // The router has to read the model id before choosing an upstream, which a
            // compressed body would hide.
            "features.enable_request_compression=false".to_string(),
        ] {
            plan.args.extend(c_flag(line));
        }

        // Only a catalog that has Kenari models in it is worth generating: a picker
        // that lists them, or a slot fixed to one. The Node CLI wrote it whenever a
        // model cache happened to exist, even for an all-native setup.
        if roles.routes_to_kenari() {
            let models = kenari_models(&roles, shared.models(), shared);
            if let Some(reason) = cx
                .detection
                .extra
                .get("models_error")
                .and_then(Value::as_str)
            {
                return Err(PlanError::Invalid(reason.to_string()));
            }
            let mut native_models: Vec<Value> = cx
                .detection
                .extra
                .get("models")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            // R73(a): the catalog is Codex's own output and carries text the account and
            // the server supplied; it is copied into a file the key is filled into.
            let mut cleaned = false;
            for entry in &mut native_models {
                cleaned |= strip_placeholders_value(entry);
            }
            if cleaned {
                plan.notices
                    .push(placeholder_notice("the output of `codex debug models`"));
            }
            let merged = merged_catalog(&native_models, &models)?;
            let contents = serde_json::to_string_pretty(&json!({ "models": merged }))
                .expect("a JSON value always serializes")
                + "\n";
            plan = plan.temp(CATALOG_ID, "models.json", contents, 0);
            plan.args.extend([
                Arg::Lit("-c".into()),
                Arg::Concat(vec![
                    Part::Lit("model_catalog_json=\"".into()),
                    Part::TempPathToml(CATALOG_ID),
                    Part::Lit("\"".into()),
                ]),
            ]);
        }
        for (slot, key) in [
            ("main", "model"),
            ("review", "review_model"),
            ("subagents", "agents.default_subagent_model"),
        ] {
            if let Some((model, _)) = roles.fixed(slot) {
                plan.args.extend(c_flag(format!(
                    "{key}={}",
                    toml_string(&format!("kenari/{model}"))
                )));
            }
        }
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));
        tidy_env(&mut plan);

        plan.notices
            .extend(capability_notices(&roles, shared.catalog, false));
        plan.router = Some(RouterSpec {
            native_base: Some(native.to_string()),
            kenari_base: shared
                .gateway
                .base_url(Protocol::OpenAiResponses, UrlStyle::V1),
            hooks: "codex",
            hooks_config: roles.hooks_config(),
            caller_auth: kenari_plan::CallerAuth::KenariCapability,
            trace: cx.trace,
        });
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = cx.gateway.base_url(Protocol::OpenAiResponses, UrlStyle::V1);
        let model = cx
            .choices
            .model
            .clone()
            .unwrap_or_else(|| "step-3-7-flash:free".to_string());
        Guide {
            steps: vec![
                format!(
                    "Codex CLI talks to Kenari through a custom provider. Recent Codex versions only use the Responses API format, so the provider must point at /v1/responses. Create or edit ~/.codex/config.toml:\n\nmodel = \"{model}\"\nmodel_provider = \"kenari\"\n\n[model_providers.kenari]\nname = \"kenari\"\nbase_url = \"{base}\"\nwire_api = \"responses\"\nenv_key = \"KENARI_API_KEY\"\nrequires_openai_auth = false"
                ),
                "base_url must be exactly the address above: unlike Claude Code, Codex needs the /v1, and a doubled or missing /v1 is a 405. wire_api must be responses, Codex no longer accepts chat. env_key is the name of the environment variable that holds your key.".into(),
                "Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs Codex: export KENARI_API_KEY=kn-...".into(),
                "Keep the key in the environment, not in Codex's own login. `kenari codex` forwards Codex's login to OpenAI for every slot that stays native, and the router refuses a Kenari key on that route, so a Kenari key stored in ~/.codex/auth.json would break those slots and replace your ChatGPT or OpenAI login.".into(),
                "Start codex and send a short prompt. A reply means the connection works.".into(),
                "`kenari codex` does this per session without editing config.toml, and can keep native models in the same picker as Kenari ones. Under `kenari codex`, Codex keeps its own login (a ChatGPT account or an OpenAI API key, not a Kenari key) for the native slots. To send a slot to Kenari instead, run: kenari configure codex".into(),
            ],
            links: vec![
                (
                    "Codex on Kenari".into(),
                    "https://kenari.id/en/docs/codex".into(),
                ),
                (
                    "Responses API".into(),
                    "https://kenari.id/en/docs/responses".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// `-c <value>`: one temporary config override.
fn c_flag(value: String) -> [Arg; 2] {
    [Arg::Lit("-c".into()), Arg::Lit(value)]
}

/// A TOML basic string, the way the Node CLI wrote every override (`JSON.stringify`).
fn toml_string(value: &str) -> String {
    serde_json::to_string(value).expect("a string always serializes")
}

/// Where native requests go, and how it was decided. Order: the override variable,
/// then what `codex login status` says, then an `OPENAI_API_KEY` in the environment.
fn native_base(
    probe: &dyn Probe,
    binary: &std::path::Path,
) -> (Option<String>, Option<&'static str>) {
    if let Some(url) = probe.env("KENARI_CODEX_NATIVE_BASE_URL") {
        if !url.trim().is_empty() {
            return (Some(url), Some("override"));
        }
    }
    let output = probe
        .output(binary, &["login", "status"], SMALL_OUTPUT)
        .map(|o| o.text)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if output.contains("logged in using chatgpt") {
        return (Some(CHATGPT_BASE_URL.to_string()), Some("chatgpt"));
    }
    if output.contains("logged in using an api key") || output.contains("logged in using api key") {
        return (Some(API_BASE_URL.to_string()), Some("api-key"));
    }
    if probe
        .env("OPENAI_API_KEY")
        .is_some_and(|key| !key.trim().is_empty())
    {
        return (Some(API_BASE_URL.to_string()), Some("env-api-key"));
    }
    (None, None)
}

/// The most bytes of `codex debug models` kept. The catalog carries every model's base
/// instructions, which is far more than a version banner: the live one is a few hundred
/// KiB, and this leaves room to grow.
const CATALOG_LIMIT: usize = 16 * 1024 * 1024;

/// Codex's own model catalog: `codex debug models`, else the one bundled in the binary.
/// Empty when neither prints one. An error when a catalog was there but too large to
/// read whole, which is a different fact from there being none, and the message says
/// what to do about it.
fn native_models(probe: &dyn Probe, binary: &std::path::Path) -> Result<Vec<Value>, String> {
    let mut truncated = false;
    for args in [
        &["debug", "models"][..],
        &["debug", "models", "--bundled"][..],
    ] {
        let Some(output) = probe.output(binary, args, CATALOG_LIMIT) else {
            continue;
        };
        if output.truncated {
            // Half a document parses as nothing, so reporting "no catalog" would send
            // the person to rerun a command that already worked.
            truncated = true;
            continue;
        }
        if let Some(Value::Object(mut parsed)) = json_with_array(&output.text, "models") {
            if let Some(Value::Array(models)) = parsed.remove("models") {
                return Ok(models);
            }
        }
    }
    if truncated {
        return Err(
            "the Codex native model catalog (codex debug models) is larger than 16 MiB or did not finish printing, so kenari could not read it whole. Run `codex debug models` yourself to see its size".into(),
        );
    }
    Ok(Vec::new())
}

/// The models the generated catalog adds: the preset's, plus any model a slot is fixed
/// to that the preset leaves out (a fixed slot must resolve).
fn kenari_models<'a>(
    roles: &Roles,
    preset: Vec<&'a ModelSpec>,
    cx: &'a SharedCx<'_>,
) -> Vec<&'a ModelSpec> {
    let mut models = preset;
    for fixed in roles.fixed_slots() {
        if !models.iter().any(|m| m.id == fixed.model) {
            if let Some(spec) = cx.model(fixed.model) {
                models.push(spec);
            }
        }
    }
    models
}

fn merged_catalog(native: &[Value], kenari: &[&ModelSpec]) -> Result<Vec<Value>, PlanError> {
    let added = kenari_entries(kenari, native)?;
    let mut merged = native.to_vec();
    merged.extend(added);
    Ok(merged)
}

fn normalize_id(id: &str) -> String {
    id.replace('.', "-")
}

/// Catalog entries for Kenari models, each cloned from the native entry with the same
/// slug (dots read as dashes) or else from the first native entry.
///
/// Port of `codexKenariModels`. The gateway's reasoning options replace the template's:
/// `None` (not published) keeps the template's levels, and an explicit empty list means
/// the model has none.
pub(crate) fn kenari_entries(
    models: &[&ModelSpec],
    native: &[Value],
) -> Result<Vec<Value>, PlanError> {
    // No native entry to copy means no catalog to write, with Kenari models to add or
    // not: `{"models":[]}` would tell Codex it has no models at all (R42).
    let Some(fallback) = native.first() else {
        return Err(PlanError::Invalid(
            "cannot read the Codex native model catalog. Run: codex debug models".into(),
        ));
    };
    let base_priority = native
        .iter()
        .filter_map(|m| m.get("priority").and_then(Value::as_i64))
        .fold(0, i64::max);
    let mut entries = Vec::with_capacity(models.len());
    for (index, model) in models.iter().enumerate() {
        let wanted = normalize_id(&model.id);
        let template = native
            .iter()
            .find(|n| {
                n.get("slug")
                    .and_then(Value::as_str)
                    .is_some_and(|slug| normalize_id(slug) == wanted)
            })
            .unwrap_or(fallback);
        let efforts: Vec<String> = match &model.reasoning.efforts {
            None => template
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .map(|levels| {
                    levels
                        .iter()
                        .filter_map(|l| l.get("effort").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            Some(list) => list.iter().map(|e| e.as_str().to_string()).collect(),
        };
        let mut entry: Map<String, Value> = template.as_object().cloned().unwrap_or_default();
        entry.insert("slug".into(), json!(format!("kenari/{}", model.id)));
        entry.insert("display_name".into(), json!(format!("Kenari {}", model.id)));
        entry.insert(
            "description".into(),
            json!(format!("Kenari route for {}", model.id)),
        );
        // `efforts[0] || (efforts.length ? template default : undefined)`. An absent
        // default is an absent key: Codex reads a missing field as "no default level".
        match efforts.first().filter(|e| !e.is_empty()) {
            Some(first) => {
                entry.insert("default_reasoning_level".into(), json!(first));
            }
            None if !efforts.is_empty() => {
                if let Some(default) = template.get("default_reasoning_level") {
                    entry.insert("default_reasoning_level".into(), default.clone());
                } else {
                    entry.shift_remove("default_reasoning_level");
                }
            }
            None => {
                entry.shift_remove("default_reasoning_level");
            }
        }
        entry.insert(
            "supported_reasoning_levels".into(),
            Value::Array(
                efforts
                    .iter()
                    .map(|e| json!({ "effort": e, "description": format!("{e} reasoning") }))
                    .collect(),
            ),
        );
        entry.insert("visibility".into(), json!("list"));
        entry.insert("supported_in_api".into(), json!(true));
        entry.insert("priority".into(), json!(base_priority + index as i64 + 1));
        for key in ["context_window", "max_context_window"] {
            // `model.context_limit || template.context_window`; undefined drops the key.
            match model
                .context
                .filter(|c| *c > 0)
                .map(|c| json!(c))
                .or_else(|| template.get(key).cloned())
            {
                Some(value) => {
                    entry.insert(key.into(), value);
                }
                None => {
                    entry.shift_remove(key);
                }
            }
        }
        entry.insert("upgrade".into(), Value::Null);
        // Kenari-routed models must use classic top-level function tools. The gpt-5.6
        // templates carry OpenAI-private harness modes: in code_mode Codex sends an
        // empty tools array and hides the real definitions in an "additional_tools"
        // input item that only OpenAI's own backend expands, so the model ends up with
        // no tools.
        entry.shift_remove("tool_mode");
        entry.shift_remove("multi_agent_version");
        entry.insert("use_responses_lite".into(), json!(false));
        entries.push(Value::Object(entry));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
