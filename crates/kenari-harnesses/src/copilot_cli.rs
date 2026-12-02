//! GitHub Copilot CLI (`@github/copilot`, binary `copilot`). DESIGN.md §13: Env plus Flags
//! (`--reasoning-effort`) plus ShadowHome over `COPILOT_HOME` (neutralizing `providers.json`)
//! and the router (R90), nothing edited in `~/.copilot`.
//!
//! Copilot CLI's BYOK environment interface (`copilot help providers-env`, checked against
//! 1.0.119) points a single run at a custom endpoint without GitHub authentication:
//!
//! - `COPILOT_PROVIDER_BASE_URL`: router URL (`/v1` for OpenAI Chat and Responses, root for
//!   Anthropic Messages).
//! - `COPILOT_PROVIDER_TYPE`: `"openai"` for Chat and Responses, `"anthropic"` for Messages.
//! - `COPILOT_PROVIDER_WIRE_API`: `"completions"` for Chat, `"responses"` for Responses
//!   (removed for Messages).
//! - `COPILOT_PROVIDER_API_KEY`: the launch's stand-in (`EnvValue::StandIn`, R90). Copilot
//!   CLI reads this fixed variable name (its `COPILOT_PROVIDER_API_KEY_COMMAND` hook invokes a
//!   shell command per fetch, which adds platform-specific shell surface without changing that
//!   the child already holds only the stand-in), so it is a native exposure like Aider's
//!   `OPENAI_API_KEY`: it holds only the per-launch stand-in, never the Kenari key, and the
//!   router attaches the key and `X-Kenari-Client`.
//! - `COPILOT_MODEL`: the chosen model id (required by Copilot CLI for BYOK). A child `--model`
//!   flag is refused because it outranks `COPILOT_MODEL` and can pair one model id with another
//!   model's wire protocol, limits, and vision capability.
//! - `COPILOT_PROVIDER_MAX_PROMPT_TOKENS`, `COPILOT_PROVIDER_MAX_OUTPUT_TOKENS`,
//!   `COPILOT_PROVIDER_VISION`: populated from `ModelSpec` when published (silence from the
//!   gateway leaves them unset so Copilot's own catalog defaults stay in charge).
//!
//! # Precedence, `providers.json`, XDG migration, and inherited variables
//!
//! Per `copilot help providers-env` (1.0.119), `COPILOT_PROVIDER_*` takes precedence over
//! `$COPILOT_HOME/providers.json` while a file named in `COPILOT_PROVIDERS_CONFIG` outranks
//! `COPILOT_PROVIDER_*`. In headless `-p --silent` runs against 1.0.119, a colliding
//! `$COPILOT_HOME/providers.json` entry (`decoy/glm-5-2` pointing at a closed port) lost to
//! `COPILOT_PROVIDER_*`, whereas passing the same file via `COPILOT_PROVIDERS_CONFIG` routed
//! to the decoy and passing `{}` via `COPILOT_PROVIDERS_CONFIG` fell back to
//! `COPILOT_PROVIDER_*`; a malformed `$COPILOT_HOME/providers.json` still failed startup even
//! with `COPILOT_PROVIDER_*` set. To neutralize any existing `providers.json` without
//! touching `~/.copilot` or writing credentials to disk, kenari mirrors `COPILOT_HOME` in a
//! shadow home whose `providers.json` is replaced with `{}` (`key_slots = 0`) while
//! symlinking sessions, settings, and history.
//!
//! Per `copilot help environment` (1.0.119), `XDG_CONFIG_HOME` and `XDG_STATE_HOME` do not
//! relocate Copilot CLI's home (`$COPILOT_HOME`, default `~/.copilot`), but when
//! `COPILOT_HOME` is unset, Copilot migrates legacy `.copilot` data from those XDG
//! directories into `~/.copilot` at startup. Setting `COPILOT_HOME` to a shadow directory
//! skips that migration, so when `COPILOT_HOME` is unset and legacy XDG `.copilot` data
//! exists without `~/.copilot`, kenari leaves `COPILOT_HOME` unset and sets
//! `COPILOT_PROVIDERS_CONFIG` to a kenari temp file holding `{}` (`key_slots = 0`) so
//! Copilot completes its migration while any unshadowed `providers.json` is still bypassed.
//! Inherited `COPILOT_PROVIDERS_CONFIG`, `COPILOT_PROVIDER_BEARER_TOKEN`,
//! `COPILOT_PROVIDER_API_KEY_COMMAND`, `COPILOT_PROVIDER_MODEL_ID`,
//! `COPILOT_PROVIDER_WIRE_MODEL`, `COPILOT_PROVIDER_HEADERS`, `COPILOT_PROVIDER_TRANSPORT`,
//! and `COPILOT_PROVIDER_AZURE_API_VERSION` are removed (or replaced for
//! `COPILOT_PROVIDERS_CONFIG` during migration) with a notice.

use kenari_core::paths::Os;
use kenari_core::Protocol;
use semver::{Version, VersionReq};
use serde_json::json;

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, ShadowContent,
    ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, TempFile, TempId, Tier,
};

use crate::common::{
    guard_passthrough, has_model_flag, notice, override_notice, program, tidy_env,
    unexpressed_effort, Guard,
};
use crate::gwmodel::{
    base_url, detect_binary, effort_use, expand_home, guide_model, probe_home, published,
    real_home, required_model, select, takes_images, tool_notice, url_style, CHAT_FIRST,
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

const HOME_VAR: &str = "COPILOT_HOME";
const HOME_DEFAULT: &str = ".copilot";
const NEEDS_XDG_MIGRATION: &str = "needs_xdg_migration";
const EMPTY_PROVIDERS: TempId = TempId("providers");

fn xdg_copilot_dir(probe: &dyn Probe, var: &str, default_rel: &str) -> std::path::PathBuf {
    match probe
        .env(var)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(dir) => expand_home(&dir, probe.home()).join(HOME_DEFAULT),
        None => probe.home().join(default_rel).join(HOME_DEFAULT),
    }
}

/// R61. GitHub Copilot CLI 1.0.118 (`copilot --help`): `--config-dir` redirects the config
/// directory away from the shadowed `COPILOT_HOME`, which can load an arbitrary `providers.json`
/// that outranks `COPILOT_PROVIDER_*`.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "GitHub Copilot CLI 1.0.118 `copilot --help`: --config-dir redirects COPILOT_HOME and can load another providers.json",
    flags: &["--config-dir"],
    ..Guard::none("")
};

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

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let explicit_home = probe
            .env(HOME_VAR)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        let mut detection = detect_binary(
            probe,
            "copilot",
            vec![home.join("config.json"), home.join("providers.json")],
        );
        if depth == Depth::Full && explicit_home.is_none() && probe.os() != Os::Windows {
            let has_legacy_xdg =
                probe.exists(&xdg_copilot_dir(probe, "XDG_CONFIG_HOME", ".config"))
                    || probe.exists(&xdg_copilot_dir(probe, "XDG_STATE_HOME", ".local/state"));
            if has_legacy_xdg && !probe.exists(&home) {
                detection.extra = json!({ NEEDS_XDG_MIGRATION: true });
            }
        }
        detection
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
            Protocol::OpenAiResponses,
        ]
    }

    /// Bounded by patch because GitHub documents `COPILOT_PROVIDER_*` as legacy: widen this
    /// range only as the canary verifies newer patch releases.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.0.118, <1.0.120").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[
            Strategy::Env,
            Strategy::Flags,
            Strategy::Overlay,
            Strategy::ShadowHome,
            Strategy::Router,
        ]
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
        if has_model_flag(cx.args) {
            return Err(PlanError::Invalid(
                "GitHub Copilot CLI's `--model` outranks `COPILOT_MODEL` and can pair one model id with another model's wire protocol, limits, and vision setting. Choose the model with kenari instead: `kenari run copilot-cli --model <id>`.".into(),
            ));
        }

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

        let explicit_home = shared
            .env(HOME_VAR)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .is_some();
        let needs_migration = !explicit_home
            && cx.detection.extra[NEEDS_XDG_MIGRATION]
                .as_bool()
                .unwrap_or(false);

        let provider_type = match protocol {
            Protocol::OpenAiChat | Protocol::OpenAiResponses => "openai",
            Protocol::AnthropicMessages => "anthropic",
        };
        if needs_migration {
            plan.temp_files.push(TempFile {
                id: EMPTY_PROVIDERS,
                name: "providers.json".into(),
                contents: "{}\n".into(),
                key_slots: 0,
            });
            plan = plan.env(
                "COPILOT_PROVIDERS_CONFIG",
                EnvValue::TempPath(EMPTY_PROVIDERS),
            );
        } else {
            plan = plan.env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));
        }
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

        if needs_migration {
            plan.notices.push(notice(
                NoticeLevel::Info,
                "leaving COPILOT_HOME unset so GitHub Copilot CLI can complete its XDG migration into ~/.copilot",
            ));
        } else {
            // Neutralize any `$COPILOT_HOME/providers.json` whichever side wins across versions
            // without modifying `~/.copilot` or writing credentials to disk.
            plan.shadows.push(ShadowSpec {
                id: ShadowId("home"),
                real: real_home(shared, HOME_VAR, HOME_DEFAULT),
                files: vec![ShadowFile {
                    rel: "providers.json".into(),
                    content: ShadowContent::Replace {
                        contents: "{}\n".into(),
                        key_slots: 0,
                    },
                }],
            });
        }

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
                    "`kenari run copilot-cli --model {model}` does this per session without exporting anything: it shadows COPILOT_HOME so any existing providers.json does not override the session, sets token limits and vision capability from Kenari's catalog, passes --reasoning-effort when configured, and points Copilot CLI at a local router with a per-launch stand-in credential so your Kenari key never enters the tool."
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
