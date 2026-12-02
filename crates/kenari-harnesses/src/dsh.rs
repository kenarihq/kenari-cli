//! DeepSeek Harness (`@deepseek-ai/dsh`, binary `dsh`). DESIGN.md §13: Env plus Flags
//! (`--patch`) plus Overlay (`kenari.patch.yml`) and the router (R90).
//!
//! DeepSeek Harness is a plugin-based agent runtime powered by Cordis (`deepseek-ai/deepseek-harness`,
//! checked against `0.2.2-rc.5`). Any profile (`web`, `headless`, `tui`, or a custom profile)
//! accepts repeatable `--patch <file>` overlays applied after the profile's own
//! `cordis.patch.yml`, so a launch never touches `$DSH_HOME`:
//!
//! - Provider rows (`@deepseek-ai/dsh-llm-pi-ai/provider`) are inserted via `- insert: [...]`
//!   so existing user providers in `llm-pi-ai` stay intact (`packages/llm/llm-pi-ai/README.md`).
//! - Each provider row names `apiKeyEnv: <NAME>`, where `NAME` is this launch's own variable
//!   (`SharedCx::key_env`, R81), which holds the launch's stand-in (`EnvValue::StandIn`, R90).
//!   No credential is written into the overlay file or passed on argv.
//! - Each provider row's `baseURL` is the router's address (`{{kenari:router-url}}` plus `/v1`
//!   for `openai-completions` and `openai-responses`, or the root for `anthropic-messages`).
//!   The router attaches the Kenari key and `X-Kenari-Client`.
//! - An `agent-default-model` entry selects the session's default provider, model, and
//!   optional `reasoningEffort` (`packages/core/agent-default-model`).
//!
//! # Argument order
//!
//! Per `apps/cli/src/args.ts`, `dsh` parses launcher flags (`--profile`, `--patch`) before
//! handing remaining tokens to the profile app (`dsh <profile> --patch <file> [app-args...]`).
//! When no profile is passed, `kenari dsh` defaults to the `web` profile (the documented entry
//! point); when a profile or `--profile <name>` is passed (such as `kenari dsh headless "say hi"`),
//! `--patch` is inserted right after the profile selector so inner app arguments stay verbatim.

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle,
    Meta, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx, Strategy, TempId,
    Tier,
};

use crate::common::{guard_passthrough, program, unexpressed_effort, Guard};
use crate::gwmodel::{
    base_url, default_pick, detect_binary, effort_use, efforts, guide_model, inert_for,
    left_out_notice, probe_home, provider_id, published, router_url, select, takes_images,
    tool_notice, CHAT_FIRST,
};

pub struct Dsh;

static META: Meta = Meta {
    id: "dsh",
    name: "DeepSeek Harness",
    aliases: &["deepseek-harness"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/deepseek-ai/deepseek-harness",
    provider_docs: "https://deepseek-harness.github.io/deepseek-harness/user/guide/providers.html",
    alternative: None,
    unsupported_reason: None,
};

const PATCH: TempId = TempId("dsh-patch");

/// R61. DeepSeek Harness 0.2.2-rc.5 (`apps/cli/src/args.ts`, commander): `--patch` adds an
/// overlay applied in argv order, so a later `--patch` would override the provider rows and
/// `agent-default-model` entry kenari writes.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "DeepSeek Harness 0.2.2-rc.5 `dsh --help` (apps/cli/src/args.ts): --patch overlays after kenari's patch",
    flags: &["--patch"],
    ..Guard::none("")
};

/// Reasoning effort levels written to `agent-default-model` and `reasoningEfforts`.
const EFFORTS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn wire_effort(level: &str) -> Option<&'static str> {
    match level {
        "none" | "off" => Some("off"),
        other => EFFORTS.iter().copied().find(|l| *l == other),
    }
}

fn pi_ai_api(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai-completions",
        Protocol::OpenAiResponses => "openai-responses",
        Protocol::AnthropicMessages => "anthropic-messages",
    }
}

fn display_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "Kenari",
        Protocol::OpenAiResponses => "Kenari (Responses)",
        Protocol::AnthropicMessages => "Kenari (Anthropic)",
    }
}

fn row_id(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "llm-pi-ai-kenari",
        Protocol::OpenAiResponses => "llm-pi-ai-kenari-responses",
        Protocol::AnthropicMessages => "llm-pi-ai-kenari-anthropic",
    }
}

impl Harness for Dsh {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_home(probe, "DSH_HOME", ".dsh");
        detect_binary(
            probe,
            "dsh",
            vec![
                home.join("profiles/web/cordis.patch.yml"),
                home.join(".credentials.yaml"),
            ],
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
        None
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
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the Kenari model DeepSeek Harness starts on (agent-default-model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models DeepSeek Harness lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning effort for agent-default-model (off, minimal, low, medium, high, xhigh, max)",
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

        let mut default_effort: Option<&'static str> = None;
        if let Some(effort) = &shared.choices.effort {
            let level = effort.as_str();
            match wire_effort(level) {
                None => {
                    plan_notices.push(unexpressed_effort(
                        shared,
                        META.name,
                        level,
                        &format!(
                            "{} accepts {} (or none for off)",
                            META.name,
                            EFFORTS.join(", ")
                        ),
                        "Choose one of those, or leave --effort off",
                        format!(
                            "ignoring effort \"{level}\": {} accepts {} (or none for off)",
                            META.name,
                            EFFORTS.join(", ")
                        ),
                    )?);
                }
                Some(sent) => {
                    let used = effort_use(default, level);
                    if used.sent() {
                        default_effort = Some(sent);
                    }
                    plan_notices.extend(used.notice());
                }
            }
        }

        let mut inserts: Vec<Value> = Vec::new();
        for protocol in CHAT_FIRST {
            let models: Vec<Value> = selection
                .picked
                .iter()
                .filter(|(_, p)| *p == protocol)
                .map(|(spec, _)| render_model(spec))
                .collect();
            if models.is_empty() {
                continue;
            }
            inserts.push(json!({
                "id": row_id(protocol),
                "name": "@deepseek-ai/dsh-llm-pi-ai/provider",
                "config": {
                    "provider": provider_id(protocol),
                    "displayName": display_name(protocol),
                    "apiKeyEnv": shared.key_env,
                    "api": pi_ai_api(protocol),
                    "baseURL": router_url(protocol),
                    "models": models,
                },
            }));
        }

        let mut default_config = Map::new();
        default_config.insert("provider".into(), json!(provider_id(default_protocol)));
        default_config.insert("model".into(), json!(default.id));
        if let Some(level) = default_effort {
            default_config.insert("reasoningEffort".into(), json!(level));
        }

        let patch_doc = Value::Array(vec![
            json!({ "insert": inserts }),
            json!({
                "id": "agent-default-model",
                "config": default_config,
            }),
        ]);
        let patch_yaml = kenari_edit::render(Format::Yaml, &patch_doc)
            .map_err(|e| PlanError::Invalid(format!("the dsh patch could not be written: {e}")))?;

        let mut plan = LaunchPlan::new(program(cx.detection, "dsh"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .temp(PATCH, "kenari.patch.yml", patch_yaml, 0)
            .env(shared.key_env, EnvValue::StandIn);

        place_args(&mut plan, cx.args);

        plan.notices.extend(plan_notices);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = base_url(cx.gateway, Protocol::OpenAiChat);
        let messages = base_url(cx.gateway, Protocol::AnthropicMessages);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                "DeepSeek Harness loads custom providers through its pi-ai adapter (`@deepseek-ai/dsh-llm-pi-ai/provider`) in a Cordis patch file (`$DSH_HOME/profiles/<profile>/cordis.patch.yml` or `--patch`).".into(),
                format!(
                    "Export KENARI_API_KEY in your shell and add a custom provider row:\n\n- insert:\n    - id: llm-pi-ai-kenari\n      name: '@deepseek-ai/dsh-llm-pi-ai/provider'\n      config:\n        provider: kenari\n        displayName: Kenari\n        apiKeyEnv: KENARI_API_KEY\n        api: openai-completions\n        baseURL: {chat}\n        models:\n          - id: {model}\n- id: agent-default-model\n  config:\n    provider: kenari\n    model: {model}"
                ),
                format!(
                    "For Anthropic models, add a second row with api: anthropic-messages and baseURL: {messages} (without /v1). For OpenAI Responses models, use api: openai-responses with {chat}."
                ),
                format!(
                    "`kenari dsh` (or `kenari run dsh --model {model} -- headless \"say hi\"`) writes this patch to a temporary overlay file passed via --patch without editing $DSH_HOME, and points it at a local router with a per-launch stand-in credential."
                ),
            ],
            links: vec![
                ("DeepSeek Harness providers".into(), META.provider_docs.to_string()),
                ("DeepSeek Harness".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// Place `--patch <temp>` right after the profile selector so `dsh`'s launcher parser
/// reads it before handing the remaining tokens to the profile app.
fn place_args(plan: &mut LaunchPlan, user_args: &[String]) {
    let push_patch = |plan: &mut LaunchPlan| {
        plan.args.push(Arg::Lit("--patch".into()));
        plan.args.push(Arg::TempPath(PATCH));
    };
    match user_args {
        [] => {
            plan.args.push(Arg::Lit("web".into()));
            push_patch(plan);
        }
        [flag, name, rest @ ..] if flag == "--profile" => {
            plan.args.push(Arg::Lit(flag.clone()));
            plan.args.push(Arg::Lit(name.clone()));
            push_patch(plan);
            plan.args.extend(rest.iter().cloned().map(Arg::Lit));
        }
        [first, rest @ ..] if first.starts_with("--profile=") || !first.starts_with('-') => {
            plan.args.push(Arg::Lit(first.clone()));
            push_patch(plan);
            plan.args.extend(rest.iter().cloned().map(Arg::Lit));
        }
        other => {
            plan.args.push(Arg::Lit("web".into()));
            push_patch(plan);
            plan.args.extend(other.iter().cloned().map(Arg::Lit));
        }
    }
}

/// One `ModelSpec` rendered for `@deepseek-ai/dsh-llm-pi-ai/provider`.
pub(crate) fn render_model(spec: &ModelSpec) -> Value {
    let mut model = Map::new();
    model.insert("id".into(), json!(spec.id));
    if let Some(name) = inert_for(META.id).name(spec) {
        model.insert("name".into(), json!(name));
    }
    if let Some(context) = published(spec.context) {
        model.insert("contextWindow".into(), json!(context));
    }
    if let Some(output) = published(spec.max_output) {
        model.insert("maxTokens".into(), json!(output));
    }
    if !spec.input.is_empty() {
        let input = if takes_images(spec) {
            json!(["text", "image"])
        } else {
            json!(["text"])
        };
        model.insert("input".into(), input);
    }
    if spec.reasoning.supported == Some(false)
        || spec.reasoning.efforts.as_deref() == Some(&[])
    {
        model.insert("reasoningEfforts".into(), json!(false));
    } else if let Some(list) = efforts(spec) {
        let mut map = Map::new();
        for level in list {
            if let Some(wire) = wire_effort(level.as_str()) {
                map.insert(wire.to_string(), json!(wire));
            }
        }
        if !map.is_empty() {
            model.insert("reasoningEfforts".into(), Value::Object(map));
        }
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
