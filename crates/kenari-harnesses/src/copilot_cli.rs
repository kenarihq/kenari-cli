//! GitHub Copilot CLI (`@github/copilot`, binary `copilot`). DESIGN.md §13: Env plus Flags
//! (`--reasoning-effort`) and the router (R90), nothing written to `~/.copilot`.
//!
//! Copilot CLI's BYOK environment interface (`copilot help providers-env`, checked against
//! 1.0.118) points a single run at a custom endpoint without GitHub authentication and
//! ignores models saved in `$COPILOT_HOME/providers.json`:
//!
//! - `COPILOT_PROVIDER_BASE_URL`: router URL (`/v1` for OpenAI Chat and Responses, root for
//!   Anthropic Messages).
//! - `COPILOT_PROVIDER_TYPE`: `"openai"` for Chat and Responses, `"anthropic"` for Messages.
//! - `COPILOT_PROVIDER_WIRE_API`: `"completions"` for Chat, `"responses"` for Responses
//!   (removed for Messages).
//! - `COPILOT_PROVIDER_API_KEY`: the launch's stand-in (`EnvValue::StandIn`, R90). Copilot
//!   CLI reads this fixed variable name (and has no env-var indirection for it), so it is
//!   a native exposure like Aider's `OPENAI_API_KEY`: it holds only the per-launch stand-in,
//!   never the Kenari key, and the router attaches the key and `X-Kenari-Client`.
//! - `COPILOT_MODEL`: the chosen model id (required by Copilot CLI for BYOK).
//! - `COPILOT_PROVIDER_MAX_PROMPT_TOKENS`, `COPILOT_PROVIDER_MAX_OUTPUT_TOKENS`,
//!   `COPILOT_PROVIDER_VISION`: populated from `ModelSpec` when published (silence from the
//!   gateway leaves them unset so Copilot's own catalog defaults stay in charge).
//!
//! # Precedence and inherited variables
//!
//! Per `copilot help providers-env`, `COPILOT_PROVIDERS_CONFIG` wins over `COPILOT_PROVIDER_*`,
//! `COPILOT_PROVIDER_BEARER_TOKEN` wins over `COPILOT_PROVIDER_API_KEY`,
//! `COPILOT_PROVIDER_API_KEY_COMMAND` overrides auth headers, and
//! `COPILOT_PROVIDER_MODEL_ID` / `COPILOT_PROVIDER_WIRE_MODEL` override `COPILOT_MODEL`.
//! The plan removes those variables from the child (along with `COPILOT_PROVIDER_HEADERS`,
//! `COPILOT_PROVIDER_TRANSPORT`, and `COPILOT_PROVIDER_AZURE_API_VERSION`) and prints a
//! notice naming any that were set in the user's environment.

use kenari_core::Protocol;
use semver::{Version, VersionReq};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx, Strategy, Tier,
};

use crate::common::{
    guard_passthrough, override_notice, program, tidy_env, unexpressed_effort, Guard,
};
use crate::gwmodel::{
    base_url, detect_binary, effort_use, guide_model, probe_home, published, required_model,
    select, takes_images, tool_notice, url_style, CHAT_FIRST,
};

pub struct CopilotCli;

static META: Meta = Meta {
    id: "copilot-cli",
    name: "GitHub Copilot CLI",
    aliases: &["github-copilot-cli"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/github/copilot-cli",
    provider_docs:
        "https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/use-byok-models",
    alternative: None,
    unsupported_reason: None,
};

/// R61. GitHub Copilot CLI 1.0.118 (`copilot --help`): no command-line flag sets a provider
/// endpoint, API key, provider type, or providers config path. `--model` chooses among models
/// and `--reasoning-effort` sets the effort level.
pub(crate) const GUARD: Guard = Guard::none(
    "GitHub Copilot CLI 1.0.118 `copilot --help`: no flag sets an endpoint, key, provider or config file",
);

/// The reasoning effort values `copilot --help` lists for `--reasoning-effort`.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Provider variables that can override or conflict with what this launch sets.
const OVERRIDE_VARS: [&str; 16] = [
    "COPILOT_PROVIDERS_CONFIG",
    "COPILOT_PROVIDER_BASE_URL",
    "COPILOT_PROVIDER_TYPE",
    "COPILOT_PROVIDER_WIRE_API",
    "COPILOT_PROVIDER_API_KEY",
    "COPILOT_PROVIDER_API_KEY_COMMAND",
    "COPILOT_PROVIDER_BEARER_TOKEN",
    "COPILOT_PROVIDER_HEADERS",
    "COPILOT_PROVIDER_TRANSPORT",
    "COPILOT_PROVIDER_AZURE_API_VERSION",
    "COPILOT_MODEL",
    "COPILOT_PROVIDER_MODEL_ID",
    "COPILOT_PROVIDER_WIRE_MODEL",
    "COPILOT_PROVIDER_MAX_PROMPT_TOKENS",
    "COPILOT_PROVIDER_MAX_OUTPUT_TOKENS",
    "COPILOT_PROVIDER_VISION",
];

impl Harness for CopilotCli {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_home(probe, "COPILOT_HOME", ".copilot");
        detect_binary(
            probe,
            "copilot",
            vec![home.join("config.json"), home.join("providers.json")],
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
        Some(VersionReq::parse(">=1.0.118, <1.1.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Flags, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the Kenari model GitHub Copilot CLI runs on (COPILOT_MODEL)",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning effort (--reasoning-effort: none, minimal, low, medium, high, xhigh, max)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;

        let main = required_model(shared, META.id, META.name)?;
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| CHAT_FIRST.to_vec(),
            &[("model", Some(&main.id))],
        )?;
        let protocol = selection
            .protocol_of(&main.id)
            .expect("the selected model carries a protocol");

        let mut plan = LaunchPlan::new(program(cx.detection, "copilot"));
        plan.router = Some(cx.router_spec());

        // Clear any inherited BYOK variables first; tidy_env drops those we set below.
        for name in OVERRIDE_VARS {
            plan = plan.unset(name);
        }

        let provider_type = match protocol {
            Protocol::OpenAiChat | Protocol::OpenAiResponses => "openai",
            Protocol::AnthropicMessages => "anthropic",
        };
        plan = plan
            .env(
                "COPILOT_PROVIDER_BASE_URL",
                EnvValue::router_url(protocol, url_style(protocol)),
            )
            .env_lit("COPILOT_PROVIDER_TYPE", provider_type)
            .env("COPILOT_PROVIDER_API_KEY", EnvValue::StandIn)
            .env_lit("COPILOT_MODEL", main.id.clone());

        match protocol {
            Protocol::OpenAiChat => {
                plan = plan.env_lit("COPILOT_PROVIDER_WIRE_API", "completions");
            }
            Protocol::OpenAiResponses => {
                plan = plan.env_lit("COPILOT_PROVIDER_WIRE_API", "responses");
            }
            Protocol::AnthropicMessages => {}
        }

        if let Some(context) = published(main.context) {
            plan = plan.env_lit("COPILOT_PROVIDER_MAX_PROMPT_TOKENS", context.to_string());
        }
        if let Some(output) = published(main.max_output) {
            plan = plan.env_lit("COPILOT_PROVIDER_MAX_OUTPUT_TOKENS", output.to_string());
        }
        if !main.input.is_empty() {
            plan = plan.env_lit(
                "COPILOT_PROVIDER_VISION",
                if takes_images(main) { "true" } else { "false" },
            );
        }

        tidy_env(&mut plan);

        if let Some(effort) = &shared.choices.effort {
            let level = effort.as_str();
            if !EFFORTS.contains(&level) {
                plan.notices.push(unexpressed_effort(
                    shared,
                    META.name,
                    level,
                    &format!(
                        "{} accepts {} for --reasoning-effort",
                        META.name,
                        EFFORTS.join(", ")
                    ),
                    "Choose one of those, or leave --effort off",
                    format!(
                        "ignoring effort \"{level}\": {} accepts {} for --reasoning-effort",
                        META.name,
                        EFFORTS.join(", ")
                    ),
                )?);
            } else {
                let used = effort_use(main, level);
                if used.sent() {
                    plan = plan.arg("--reasoning-effort").arg(level);
                }
                plan.notices.extend(used.notice());
            }
        }

        plan.notices.extend(tool_notice(META.name, main));

        let conflicts: Vec<String> = OVERRIDE_VARS
            .into_iter()
            .filter(|name| shared.env(name).is_some())
            .map(str::to_string)
            .collect();
        plan.notices
            .extend(override_notice(&conflicts, "your environment"));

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
                "GitHub Copilot CLI supports custom endpoints (BYOK) via environment variables without GitHub sign-in. Create an API key under API Keys in the Kenari dashboard.".into(),
                format!(
                    "Export the provider variables for an OpenAI-compatible model:\n\nexport COPILOT_PROVIDER_TYPE=openai\nexport COPILOT_PROVIDER_WIRE_API=completions\nexport COPILOT_PROVIDER_BASE_URL={chat}\nexport COPILOT_PROVIDER_API_KEY=$KENARI_API_KEY\nexport COPILOT_MODEL={model}\ncopilot"
                ),
                format!(
                    "For Anthropic models over the native Messages API, set COPILOT_PROVIDER_TYPE=anthropic and COPILOT_PROVIDER_BASE_URL={messages} (without /v1), and leave COPILOT_PROVIDER_WIRE_API unset. For OpenAI Responses models, set COPILOT_PROVIDER_WIRE_API=responses with {chat}."
                ),
                format!(
                    "`kenari run copilot-cli --model {model}` does this per session without exporting anything: it sets token limits and vision capability from Kenari's catalog, passes --reasoning-effort when configured, and points Copilot CLI at a local router with a per-launch stand-in credential so your Kenari key never enters the tool."
                ),
            ],
            links: vec![
                ("GitHub Copilot CLI BYOK".into(), META.provider_docs.to_string()),
                ("GitHub Copilot CLI".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

#[cfg(test)]
mod tests;
