//! Claude Code. DESIGN.md §13: Env plus Router, mixed native and Kenari model slots.
//!
//! A port of `buildClaudeLaunch` and friends in kenarihq/cli `src/runtime/claude.js`.
//! Nothing here touches the machine: `detect` goes through the probe, `launch` turns
//! the context into a [`LaunchPlan`].
//!
//! The session is pointed at the local router (`ANTHROPIC_BASE_URL`), which sends the
//! slots the user fixed to Kenari and everything else to Anthropic with the user's own
//! credential. No Claude Code settings file is written.
//!
//! Router hooks `"claude"` get this configuration (`RouterSpec::hooks_config`), the
//! shape of the Node CLI's config so the router port is mechanical:
//!
//! ```json
//! { "roles": { "main": {"mode": "native"},
//!              "sonnet": {"mode": "fixed", "model": "kenari/glm-5-2", "effort": "max"},
//!              "opus": ..., "haiku": ..., "fable": ..., "subagents": ... } }
//! ```
//!
//! Effort pins are on the roles only; the router derives its per-model pins from them.

use kenari_core::config::Role;
use kenari_core::{Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Value};

use kenari_plan::{
    Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    OptionSchema, Part, PlanError, Probe, RouterSpec, SharedCx, Strategy, Tier,
};

use crate::common::{
    capability_notices, guard_passthrough, override_notice, placeholder_notice, program, put,
    strip_placeholders, tidy_env, Guard,
};
use crate::gwmodel::{detect_binary, probe_home};
use crate::roles::{Roles, SlotDef};

pub struct Claude;

/// R61. Claude Code 2.1 (`claude --help`): `--settings` merges another settings file or
/// JSON over the user's, and its `env` block can point `ANTHROPIC_BASE_URL` somewhere else
/// than the router the plan sets. The key never reaches Claude (the router holds it and
/// Claude sees a stand-in), so a redirect sends the prompts, not the key.
pub(crate) const GUARD: Guard = Guard {
    reviewed:
        "Claude Code 2.1.x `claude --help`: --settings (env block can set ANTHROPIC_BASE_URL)",
    flags: &["--settings"],
    ..Guard::none("")
};

static META: Meta = Meta {
    id: "claude",
    name: "Claude Code",
    aliases: &["claude-code"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://claude.com/product/claude-code",
    provider_docs: "https://kenari.id/en/docs/claude-code",
    alternative: None,
    unsupported_reason: None,
};

/// The role slots and the variable that selects each one's model.
const ROLE_ENV: [(&str, &str); 6] = [
    ("main", "ANTHROPIC_MODEL"),
    ("opus", "ANTHROPIC_DEFAULT_OPUS_MODEL"),
    ("sonnet", "ANTHROPIC_DEFAULT_SONNET_MODEL"),
    ("haiku", "ANTHROPIC_DEFAULT_HAIKU_MODEL"),
    ("fable", "ANTHROPIC_DEFAULT_FABLE_MODEL"),
    ("subagents", "CLAUDE_CODE_SUBAGENT_MODEL"),
];

/// The name and description Claude Code shows in `/model` for a slot it can label.
const SLOT_LABEL_ENV: [(&str, &str, &str); 4] = [
    (
        "opus",
        "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
        "ANTHROPIC_DEFAULT_OPUS_MODEL_DESCRIPTION",
    ),
    (
        "sonnet",
        "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
        "ANTHROPIC_DEFAULT_SONNET_MODEL_DESCRIPTION",
    ),
    (
        "haiku",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL_DESCRIPTION",
    ),
    (
        "fable",
        "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
        "ANTHROPIC_DEFAULT_FABLE_MODEL_DESCRIPTION",
    ),
];

/// The variables this launch replaces. Names a person's own exports of them.
const OVERRIDDEN_ENV: [&str; 3] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
];

const DEFAULT_NATIVE_BASE: &str = "https://api.anthropic.com";

fn slot_defs() -> Vec<SlotDef> {
    [
        ("main", "the session's main model"),
        ("opus", "the opus slot (and the model behind /model opus)"),
        ("sonnet", "the sonnet slot"),
        ("haiku", "the haiku slot (background and small requests)"),
        ("fable", "the fable slot"),
        ("subagents", "models used by subagents"),
    ]
    .into_iter()
    .map(|(name, help)| SlotDef {
        name,
        extras: &[],
        default: Role::Native,
        help,
    })
    .collect()
}

impl Harness for Claude {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let dir = probe_home(probe, "CLAUDE_CONFIG_DIR", ".claude");
        let settings = dir.join("settings.json");
        let mut detection = detect_binary(probe, "claude", vec![settings.clone()]);
        if !detection.installed || depth == Depth::Quick {
            return detection;
        }
        // Settings that name the variables kenari takes over are reported at launch,
        // so they are read here, where reading is allowed. Never written.
        let conflicts = probe
            .read_to_string(&settings)
            .map(|text| settings_conflicts(&text))
            .unwrap_or_default();
        detection.extra = json!({ "settings_conflicts": conflicts });
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[kenari_core::Protocol::AnthropicMessages]
    }

    /// 2.1.206 is the oldest version tested; 2.1.282 is the release the Node
    /// CLI's last Claude fix targeted (background requests carry built-in ids,
    /// `--bare` reads only `ANTHROPIC_API_KEY`). Bounded below the next minor: an
    /// initial range, widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2.1.206, <2.2.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        const KEYS: [&str; 6] = [
            "roles.main",
            "roles.opus",
            "roles.sonnet",
            "roles.haiku",
            "roles.fable",
            "roles.subagents",
        ];
        OptionSchema {
            specs: slot_defs()
                .iter()
                .zip(KEYS)
                .map(|(def, key)| def.spec(key))
                .collect(),
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let roles = Roles::resolve("claude", &shared.choices.options, &slot_defs())?;
        roles.check_catalog(shared)?;
        let uses_kenari = roles.any_fixed();
        if uses_kenari
            && cx
                .args
                .iter()
                .any(|a| a == "--fallback-model" || a.starts_with("--fallback-model="))
        {
            return Err(PlanError::Invalid(
                "Claude fallback models are disabled for mixed Kenari routing".into(),
            ));
        }

        let mut plan =
            LaunchPlan::new(program(cx.detection, "claude")).args(cx.args.iter().cloned());
        put(
            &mut plan,
            "ANTHROPIC_BASE_URL",
            EnvValue::RouterUrl { suffix: "" },
        );
        // Claude Code names the request class in headers (compaction, subagent, ...)
        // only when asked, and the router's remap needs it.
        put(
            &mut plan,
            "CLAUDE_CODE_GATEWAY_HINT_HEADERS",
            EnvValue::Lit("1".into()),
        );
        if uses_kenari {
            put(
                &mut plan,
                "CLAUDE_CODE_NO_MODEL_FALLBACK",
                EnvValue::Lit("1".into()),
            );
        }
        // The router requires its capability token on every request, so nothing else
        // on the machine can use it. Claude Code sends whatever is in this variable as
        // headers, and the person's own lines stay.
        // R98: their lines are copied into a value the executor fills, so a kenari
        // placeholder in them is taken out first (and said).
        let mut existing = shared
            .env("ANTHROPIC_CUSTOM_HEADERS")
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty());
        let mut cleaned = false;
        if let Some(headers) = existing.as_mut() {
            cleaned = strip_placeholders(headers);
        }
        let existing = existing.as_deref();
        let lead = match existing {
            Some(headers) => format!("{headers}\nX-Kenari-Capability: "),
            None => "X-Kenari-Capability: ".to_string(),
        };
        put(
            &mut plan,
            "ANTHROPIC_CUSTOM_HEADERS",
            EnvValue::Concat(vec![Part::Lit(lead), Part::RouterToken]),
        );
        if cleaned {
            plan.notices
                .push(placeholder_notice("ANTHROPIC_CUSTOM_HEADERS"));
        }
        plan.env_remove.push("ANTHROPIC_AUTH_TOKEN".into());
        plan.env_remove.push("ANTHROPIC_API_KEY".into());
        // Claude Code refuses to send anything without a credential of its own, and
        // dropping both of these left "Not logged in, please run /login" for anyone with
        // no Anthropic subscription, even with all six slots on Kenari. A native slot is
        // why they go: the router forwards the client's credential verbatim to
        // api.anthropic.com, where a Kenari key would 401. With every slot fixed there
        // is no native slot to forward to, so a stand-in gets Claude Code past its own
        // check. The router replaces it with the real Kenari credential on the way out,
        // and it is deliberately not the Kenari key: should anything still reach
        // Anthropic, it costs a 401 and not the key.
        // `--bare` / CLAUDE_CODE_SIMPLE reads only ANTHROPIC_API_KEY. Interactive
        // all-Kenari keeps AUTH_TOKEN so a leftover API key cannot take over the session.
        if routes_every_slot(&roles) {
            let name = if is_bare_mode(cx.args, |n| shared.env(n)) {
                "ANTHROPIC_API_KEY"
            } else {
                "ANTHROPIC_AUTH_TOKEN"
            };
            put(&mut plan, name, EnvValue::StandIn);
            put(
                &mut plan,
                "CLAUDE_CODE_SKIP_FAST_MODE_NETWORK_ERRORS",
                EnvValue::Lit("1".into()),
            );
        }
        for (slot, variable) in ROLE_ENV {
            if let Some((model, _)) = roles.fixed(slot) {
                put(
                    &mut plan,
                    variable,
                    EnvValue::Lit(format!("kenari/{model}")),
                );
            }
        }
        match roles.fixed("subagents") {
            Some((model, _)) => put(
                &mut plan,
                "CLAUDE_CODE_SUBAGENT_MODEL_FORCE",
                EnvValue::Lit(format!("kenari/{model}")),
            ),
            None => plan
                .env_remove
                .push("CLAUDE_CODE_SUBAGENT_MODEL_FORCE".into()),
        }
        for (slot, name_var, description_var) in SLOT_LABEL_ENV {
            if let Some((model, _)) = roles.fixed(slot) {
                put(&mut plan, name_var, EnvValue::Lit(model.to_string()));
                put(
                    &mut plan,
                    description_var,
                    EnvValue::Lit(format!("Kenari {model}")),
                );
            }
        }
        plan.env_remove.push("ANTHROPIC_SMALL_FAST_MODEL".into());
        tidy_env(&mut plan);

        // Notices, in the order the person reads them: what was ignored, then what
        // will run. Built only now that the launch is known to be viable. Printed
        // earlier, a run that then died would lead with several lines of capability
        // advice and end in a fatal error, which reads as though the advice caused it.
        let conflicts: Vec<String> = OVERRIDDEN_ENV
            .iter()
            .filter(|name| shared.env(name).is_some())
            .map(|name| name.to_string())
            .collect();
        plan.notices
            .extend(override_notice(&conflicts, "your environment"));
        let from_settings: Vec<String> = cx
            .detection
            .extra
            .get("settings_conflicts")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        plan.notices
            .extend(override_notice(&from_settings, "Claude settings"));
        plan.notices
            .extend(capability_notices(&roles, shared.catalog, true));

        let native = shared
            .env("KENARI_CLAUDE_NATIVE_BASE_URL")
            .unwrap_or(DEFAULT_NATIVE_BASE);
        plan.router = Some(RouterSpec {
            native_base: Some(native.to_string()),
            kenari_base: shared
                .gateway
                .base_url(Protocol::AnthropicMessages, UrlStyle::Root),
            hooks: "claude",
            hooks_config: roles.hooks_config(),
            caller_auth: kenari_plan::CallerAuth::Capability,
            trace: cx.trace,
        });
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = cx
            .gateway
            .base_url(Protocol::AnthropicMessages, UrlStyle::Root);
        let model = cx
            .choices
            .model
            .clone()
            .unwrap_or_else(|| "step-3-7-flash:free".to_string());
        Guide {
            steps: vec![
                "Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs Claude Code: export KENARI_API_KEY=kn-...".into(),
                format!(
                    "Point Claude Code at Kenari. The base URL has no /v1, Claude Code adds /v1/messages itself:\n  export ANTHROPIC_BASE_URL={base}\n  export ANTHROPIC_AUTH_TOKEN=$KENARI_API_KEY\n  export ANTHROPIC_MODEL={model}"
                ),
                format!(
                    "Claude Code needs a chat model that supports tool calling. List them with:\n  curl -s {} | jq -r '.data[] | select(.tool_call == true) | .id'",
                    cx.gateway.models_url()
                ),
                "ANTHROPIC_API_KEY also works in place of ANTHROPIC_AUTH_TOKEN. To keep the variables between sessions, add the export lines to your shell profile together with the KENARI_API_KEY line, or put them in the env block of Claude Code's settings.json. That file stores the key in plain text, so keep it out of version control. Use these variables only for sessions that skip `kenari claude`: with a native slot, Claude Code would send that Kenari key to Anthropic, and the router refuses it. Under `kenari claude`, native slots use Claude Code's own login (not a Kenari key); to send a slot to Kenari, run: kenari configure claude".into(),
                "Start claude and send any message. A reply means the connection works.".into(),
                "Claude Code also sends background requests to a small default model that Kenari may not carry. If you see model_not_found for a model you did not choose, set ANTHROPIC_DEFAULT_HAIKU_MODEL to a catalog model id.".into(),
                "The variables send every Claude Code session to one model. `kenari claude` routes only the sessions you start with it, and lets you put a different model behind each role (opus, sonnet, haiku, fable, subagents). Pick one of the two: if you leave the variables set, `kenari claude` overrides them for its own session.".into(),
            ],
            links: vec![
                (
                    "Claude Code on Kenari".into(),
                    "https://kenari.id/en/docs/claude-code".into(),
                ),
                (
                    "Messages API".into(),
                    "https://kenari.id/en/docs/messages".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// True when no slot can produce a request for api.anthropic.com, which is what makes
/// it safe to hand Claude Code a stand-in credential.
fn routes_every_slot(roles: &Roles) -> bool {
    ROLE_ENV.iter().all(|(slot, _)| roles.is_fixed(slot))
}

/// `--bare` and `CLAUDE_CODE_SIMPLE` make Claude Code read only `ANTHROPIC_API_KEY`.
fn is_bare_mode<'a>(args: &[String], env: impl Fn(&str) -> Option<&'a str>) -> bool {
    if args.iter().any(|a| a == "--bare") {
        return true;
    }
    env("CLAUDE_CODE_SIMPLE").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// The settings that name the variables kenari takes over: `env.ANTHROPIC_*` with a
/// value, and an `apiKeyHelper`. Text that is not a JSON object has none.
fn settings_conflicts(text: &str) -> Vec<String> {
    let Ok(Value::Object(settings)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(Value::Object(env)) = settings.get("env") {
        for name in OVERRIDDEN_ENV {
            if env
                .get(name)
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
            {
                found.push(format!("settings.env.{name}"));
            }
        }
    }
    if settings
        .get("apiKeyHelper")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.trim().is_empty())
    {
        found.push("settings.apiKeyHelper".to_string());
    }
    found
}

#[cfg(test)]
mod tests;
