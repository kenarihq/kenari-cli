//! Codewhale (`codewhale-hq/Codewhale`, formerly DeepSeek-TUI; npm `codewhale`, binary
//! `codewhale` / `codew`). DESIGN.md §13: Env plus ShadowHome over `CODEWHALE_HOME` with
//! `config.toml` merged, and the router (R90).
//!
//! Codewhale reads its configuration from `$CODEWHALE_HOME/config.toml` (default
//! `~/.codewhale/config.toml`) and supports custom `[providers.<name>]` tables with:
//!
//! - `kind`: `"openai-compatible"` (required on every custom provider table).
//! - `wire`: `"openai"` (Chat Completions, `/v1`), `"responses"` (OpenAI Responses, `/v1`),
//!   or `"anthropic"` (Anthropic Messages, root).
//! - `base_url`: the router's address (`{{kenari:router-url}}` plus the protocol suffix;
//!   Codewhale permits loopback HTTP without `allow_insecure_http`, `provider_toml.rs`).
//! - `api_key_env`: this launch's own variable (`SharedCx::key_env`, R81), holding the
//!   launch's stand-in (`EnvValue::StandIn`, R90). No credential is ever written to disk.
//! - `model`, `context_window`, and `model_context_windows`: populated from `ModelSpec`.
//!
//! Mirroring `$CODEWHALE_HOME` in a shadow home keeps sessions, receipts, constitutions,
//! plugins, and other providers visible while never editing `~/.codewhale/config.toml`.
//! Environment variables that override the active provider, model, base URL, or config path
//! (`CODEWHALE_PROVIDER`, `DEEPSEEK_PROVIDER`, `CODEWHALE_BASE_URL`, `DEEPSEEK_BASE_URL`,
//! etc., `crates/config/src/env_overrides.rs`) are removed from the child with a notice.

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, ShadowContent,
    ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{guard_passthrough, override_notice, program, unexpressed_effort, Guard};
use crate::gwmodel::{
    base_url, default_pick, detect_binaries, effort_use, guide_model, left_out_notice, probe_home,
    provider_id, published, real_home, router_url, select, tool_notice, CHAT_FIRST,
};

pub struct Codewhale;

static META: Meta = Meta {
    id: "codewhale",
    name: "Codewhale",
    aliases: &["codew", "deepseek", "deepseek-tui"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/codewhale-hq/Codewhale",
    provider_docs: "https://github.com/codewhale-hq/Codewhale/blob/main/docs/PROVIDERS.md",
    alternative: None,
    unsupported_reason: None,
};

const HOME_VAR: &str = "CODEWHALE_HOME";
const HOME_DEFAULT: &str = ".codewhale";

/// R61. Codewhale 0.10.4 (`codewhale --help`, clap): `--config`, `--profile`, `--provider`,
/// `--api-key`, and `--base-url` override the config file, provider route, credential, or
/// endpoint of this launch.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Codewhale 0.10.4 `codewhale --help` (clap): --config, --profile, --provider, --api-key, --base-url",
    flags: &["--config", "--profile", "--provider", "--api-key", "--base-url"],
    ..Guard::none("")
};

/// Reasoning effort values written to `reasoning_effort` in `config.toml`.
const EFFORTS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

/// Environment overrides (`crates/config/src/env_overrides.rs`) that would override the
/// shadow `config.toml`'s provider, model, base URL, or config file location.
const OVERRIDE_VARS: [&str; 12] = [
    "CODEWHALE_PROVIDER",
    "DEEPSEEK_PROVIDER",
    "CODEWHALE_MODEL",
    "DEEPSEEK_MODEL",
    "CODEWHALE_BASE_URL",
    "DEEPSEEK_BASE_URL",
    "CODEWHALE_CONFIG",
    "CODEWHALE_CONFIG_PATH",
    "CODEWHALE_PROFILE",
    "CODEWHALE_AUTH_MODE",
    "CODEWHALE_HTTP_HEADERS",
    "DEEPSEEK_HTTP_HEADERS",
];

fn wire_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai",
        Protocol::OpenAiResponses => "responses",
        Protocol::AnthropicMessages => "anthropic",
    }
}

impl Harness for Codewhale {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        detect_binaries(
            probe,
            &["codewhale", "codew"],
            vec![home.join("config.toml"), home.join("settings.toml")],
        )
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
            Protocol::OpenAiResponses,
        ]
    }

    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.10.4, <0.11.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::ShadowHome, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the Kenari model Codewhale starts on (default_text_model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models supply context windows in config.toml: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning effort (reasoning_effort: none, low, medium, high, xhigh, max)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;

        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| CHAT_FIRST.to_vec(),
            &[("model", shared.choices.model.as_deref())],
        )?
        .require_any(META.name)?;
        let (default, default_protocol, default_note) = default_pick(shared, &selection, META.id)?;

        let mut plan_notices = Vec::new();
        plan_notices.extend(default_note);
        plan_notices.extend(tool_notice(META.name, default));

        let mut edits = vec![
            Edit::Set {
                pointer: "/provider".into(),
                value: json!(provider_id(default_protocol)),
            },
            Edit::Set {
                pointer: "/default_text_model".into(),
                value: json!(default.id),
            },
        ];

        for protocol in CHAT_FIRST {
            let group: Vec<&ModelSpec> = selection
                .picked
                .iter()
                .filter(|(_, p)| *p == protocol)
                .map(|(spec, _)| *spec)
                .collect();
            if group.is_empty() {
                continue;
            }
            let route_default = if protocol == default_protocol {
                default
            } else {
                group[0]
            };
            edits.push(Edit::Set {
                pointer: format!("/providers/{}", provider_id(protocol)),
                value: render_provider(protocol, route_default, &group, shared.key_env),
            });
        }

        if let Some(effort) = &shared.choices.effort {
            let level = effort.as_str();
            if !EFFORTS.contains(&level) {
                plan_notices.push(unexpressed_effort(
                    shared,
                    META.name,
                    level,
                    &format!(
                        "{} accepts {} for reasoning_effort",
                        META.name,
                        EFFORTS.join(", ")
                    ),
                    "Choose one of those, or leave --effort off",
                    format!(
                        "ignoring effort \"{level}\": {} accepts {} for reasoning_effort",
                        META.name,
                        EFFORTS.join(", ")
                    ),
                )?);
            } else {
                let used = effort_use(default, level);
                if used.sent() {
                    edits.push(Edit::Set {
                        pointer: "/reasoning_effort".into(),
                        value: json!(level),
                    });
                }
                plan_notices.extend(used.notice());
            }
        }

        let mut plan = LaunchPlan::new(program(cx.detection, "codewhale"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));

        let mut conflicts = Vec::new();
        for name in OVERRIDE_VARS {
            plan = plan.unset(name);
            if shared.env(name).is_some() {
                conflicts.push(name.to_string());
            }
        }
        plan_notices.extend(override_notice(&conflicts, "your environment"));

        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home(shared, HOME_VAR, HOME_DEFAULT),
            files: vec![ShadowFile {
                rel: "config.toml".into(),
                content: ShadowContent::Merge {
                    format: Format::Toml,
                    edits,
                },
            }],
        });

        plan.notices.extend(plan_notices);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = base_url(cx.gateway, Protocol::OpenAiChat);
        let messages = base_url(cx.gateway, Protocol::AnthropicMessages);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                format!(
                    "Codewhale (formerly DeepSeek-TUI) reads providers from ~/.codewhale/config.toml (or $CODEWHALE_HOME/config.toml). Add Kenari:\n\nprovider = \"kenari\"\ndefault_text_model = \"{model}\"\n\n[providers.kenari]\nkind = \"openai-compatible\"\nwire = \"openai\"\nbase_url = \"{chat}\"\napi_key_env = \"KENARI_API_KEY\"\nmodel = \"{model}\""
                ),
                "Export KENARI_API_KEY in the shell that runs codewhale so no secret is stored in config.toml.".into(),
                format!(
                    "For Anthropic models over the native Messages API, add a [providers.kenari-anthropic] table with kind = \"openai-compatible\", wire = \"anthropic\", and base_url = \"{messages}\" (without /v1). For OpenAI Responses models, use wire = \"responses\" with {chat}."
                ),
                format!(
                    "`kenari codewhale` (or `kenari run codewhale --model {model} -- exec \"say hi\"`) runs this per session in a shadow CODEWHALE_HOME without modifying ~/.codewhale/config.toml, pointed at a local router with a per-launch stand-in credential."
                ),
            ],
            links: vec![
                ("Codewhale providers".into(), META.provider_docs.to_string()),
                ("Codewhale".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// One `[providers.<id>]` table for Codewhale (`crates/config/src/provider_toml.rs`).
fn render_provider(
    protocol: Protocol,
    route_default: &ModelSpec,
    models: &[&ModelSpec],
    key_env: &str,
) -> Value {
    let mut table = Map::new();
    table.insert("kind".into(), json!("openai-compatible"));
    table.insert("wire".into(), json!(wire_name(protocol)));
    table.insert("base_url".into(), json!(router_url(protocol)));
    table.insert("api_key_env".into(), json!(key_env));
    table.insert("model".into(), json!(route_default.id));
    if let Some(context) = published(route_default.context) {
        table.insert("context_window".into(), json!(context));
    }
    let mut windows = Map::new();
    for spec in models {
        if let Some(context) = published(spec.context) {
            windows.insert(spec.id.clone(), json!(context));
        }
    }
    if !windows.is_empty() {
        table.insert("model_context_windows".into(), Value::Object(windows));
    }
    Value::Object(table)
}

#[cfg(test)]
mod tests;
