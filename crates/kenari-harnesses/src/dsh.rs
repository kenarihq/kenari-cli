//! DeepSeek Harness (`@deepseek-ai/dsh`, binary `dsh`). DESIGN.md §13: Env plus Flags
//! (`--patch`) plus Overlay (`kenari.patch.yml`) and the router (R90).
//!
//! DeepSeek Harness is a plugin-based agent runtime powered by Cordis (`deepseek-ai/deepseek-harness`,
//! checked against `0.2.2-rc.5`). Any profile (`web`, `headless`, `tui`, or a custom profile)
//! accepts repeatable `--patch <file>` overlays applied after the profile's own
//! `cordis.patch.yml`. The overlay replaces `llm-pi-ai`'s config for the session (hiding any
//! other `llm-pi-ai` providers until exit) and pins `agent-default-model`, while `dsh` still
//! reads and initializes `$DSH_HOME/profiles/<profile>/` (and saving a matching Kenari default
//! from dsh's UI can persist `provider: kenari*` into `cordis.patch.yml`):
//!
//! - Provider routes are configured on the built-in `llm-pi-ai` row (`@deepseek-ai/dsh-llm-pi-ai`,
//!   `packages/llm/llm-pi-ai/README.md`) under `config.providers`.
//! - Each provider route names `apiKeyEnv: <NAME>`, where `NAME` is this launch's own variable
//!   (`SharedCx::key_env`, R81), which holds the launch's stand-in (`EnvValue::StandIn`, R90).
//!   No credential is written into the overlay file or passed on argv.
//! - Each provider route's `baseURL` is the router's address (`{{kenari:router-url}}` plus `/v1`
//!   for `openai-completions` and `openai-responses`, or the root for `anthropic-messages`).
//!   The router attaches the Kenari key and `X-Kenari-Client`.
//! - Each model with a published `context` sets `contextWindow` directly; `defaultContextWindow`
//!   is intentionally left unset so models where the gateway is silent keep dsh's own default
//!   (`1,000,000` in `dsh-llm-pi-ai/src/config.ts`) rather than an invented limit (DESIGN.md §6.2).
//! - An `agent-default-model` entry selects the session's default provider, model, and
//!   optional `reasoningEffort` (`packages/core/agent-default-model`).
//!
//! # Argument order
//!
//! Per `apps/cli/src/args.ts`, `dsh` parses launcher flags (`--profile`, `--from-default-profile`,
//! `--patch`, `--dump-*`) before handing remaining tokens to the profile app
//! (`dsh <profile> --patch <file> [app-args...]`). When no profile is passed, `kenari dsh`
//! defaults to the `web` profile (the documented entry point); when a profile or `--profile <name>`
//! is passed (such as `kenari dsh headless "say hi"`), `--patch` is inserted right after the
//! launcher flags so inner app arguments stay verbatim. Top-level `--help`, `-h`, `--version`,
//! and `-V` pass through untouched; `dsh plugin ...` is refused because it forwards to pnpm and
//! does not run an LLM session.

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle,
    Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx,
    Strategy, TempId, Tier,
};

use crate::common::{guard_passthrough, notice, program, unexpressed_effort, Guard};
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

/// R61. DeepSeek Harness 0.2.2-rc.5 (`@deepseek-ai/dsh@0.2.2-rc.5/src/args.ts:170`, commander):
/// `--patch` is long-only (no `-p` short flag; `-p` passes through to the profile app) and adds
/// an overlay applied in argv order, so a later `--patch` would override the provider rows and
/// `agent-default-model` entry kenari writes.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "DeepSeek Harness 0.2.2-rc.5 src/args.ts:170: --patch is long-only (no -p) and overlays after kenari's patch",
    flags: &["--patch"],
    ..Guard::none("")
};

/// Reasoning effort selector keys accepted by `agent-default-model` and `reasoningEfforts`
/// (`@deepseek-ai/dsh-llm-pi-ai@0.2.2-rc.5/src/catalog.ts`, `THINKING_LEVELS`).
const EFFORTS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Map a user or catalog effort name to DSH's `ThinkingLevel` selector key.
fn dsh_selector(level: &str) -> Option<&'static str> {
    match level {
        "none" | "off" => Some("off"),
        other => EFFORTS.iter().copied().find(|l| *l == other),
    }
}

/// Build a model's `reasoningEfforts` dict (`selector -> wire value`) from R59-filtered catalog
/// efforts. Keys are DSH's `ThinkingLevel` names (`off` for `none`); values are the wire
/// `reasoning_effort` strings sent to the gateway (`off: "none"` matches Kenari's spelling, as
/// `pi.rs` does). Returns `None` when the model is non-reasoning, has no published efforts, or
/// only `off` remains (`dsh-llm-pi-ai/src/catalog.ts:760` rejects a dict with no level beyond
/// `off`).
fn model_reasoning_efforts(spec: &ModelSpec) -> Option<Map<String, Value>> {
    if spec.reasoning.supported == Some(false) {
        return None;
    }
    let list = efforts(spec)?;
    if list.is_empty() {
        return None;
    }
    let mut map = Map::new();
    for level in list {
        if let Some(selector) = dsh_selector(level.as_str()) {
            let wire = if selector == "off" { "none" } else { selector };
            map.insert(selector.to_string(), json!(wire));
        }
    }
    if map.keys().any(|k| k != "off") {
        Some(map)
    } else {
        None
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

fn is_help_or_version(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("--help" | "-h" | "--version" | "-V")
    )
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

    /// Prerelease policy: `>=0.2.2-rc.5, <0.3.0` covers `0.2.2-rc.5` (canary-verified), later
    /// `0.2.2` release candidates, and stable `0.2.x` releases. Under Rust `semver`'s prerelease
    /// rule, prereleases on later patches (such as `0.2.3-rc.1`) fall outside the range and warn
    /// until the canary verifies them, which is intentional while `dsh` is pre-1.0.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.2.2-rc.5, <0.3.0").expect("a valid range"))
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
        if cx.args.first().map(String::as_str) == Some("plugin") {
            return Err(PlanError::Invalid(
                "dsh plugin manages profile packages with pnpm and does not run an LLM session. Run `dsh plugin ...` directly without kenari.".into(),
            ));
        }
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
            match dsh_selector(level) {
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
                Some(selector) => {
                    let gw_level = if level == "off" { "none" } else { level };
                    let used = effort_use(default, gw_level);
                    if !used.sent() {
                        plan_notices.extend(used.notice());
                    } else {
                        match model_reasoning_efforts(default) {
                            Some(map) if map.contains_key(selector) => {
                                default_effort = Some(selector);
                                plan_notices.extend(used.notice());
                            }
                            Some(map) => {
                                let offered: Vec<&str> = map.keys().map(String::as_str).collect();
                                plan_notices.push(unexpressed_effort(
                                    shared,
                                    META.name,
                                    level,
                                    &format!(
                                        "{} only offers {} for {}",
                                        META.name,
                                        offered.join(", "),
                                        default.id
                                    ),
                                    "Choose one of those, or leave --effort off",
                                    format!(
                                        "ignoring effort \"{level}\" for {}: {} only offers {}",
                                        default.id,
                                        META.name,
                                        offered.join(", ")
                                    ),
                                )?);
                            }
                            None => {
                                plan_notices.push(unexpressed_effort(
                                    shared,
                                    META.name,
                                    level,
                                    &format!(
                                        "{} cannot send reasoning effort for {} because the catalog published no selectable effort levels for it",
                                        META.name, default.id
                                    ),
                                    "Choose a model with published reasoning efforts, or leave --effort off",
                                    format!(
                                        "ignoring effort \"{level}\" for {}: {} cannot send reasoning effort without published effort levels",
                                        default.id, META.name
                                    ),
                                )?);
                            }
                        }
                    }
                }
            }
        }

        let mut providers = Map::new();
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
            providers.insert(
                provider_id(protocol).into(),
                json!({
                    "displayName": display_name(protocol),
                    "apiKeyEnv": shared.key_env,
                    "api": pi_ai_api(protocol),
                    "baseURL": router_url(protocol),
                    "models": models,
                }),
            );
        }

        let mut default_config = Map::new();
        default_config.insert("provider".into(), json!(provider_id(default_protocol)));
        default_config.insert("model".into(), json!(default.id));
        if let Some(level) = default_effort {
            default_config.insert("reasoningEffort".into(), json!(level));
        }

        let patch_doc = Value::Array(vec![
            json!({
                "id": "llm-pi-ai",
                "config": {
                    "providers": providers,
                },
            }),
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

        if !is_help_or_version(cx.args) {
            plan_notices.push(notice(
                NoticeLevel::Info,
                "DeepSeek Harness overlays llm-pi-ai with Kenari for this session, replacing other llm-pi-ai providers until exit. Saving a Kenari model in the UI writes provider kenari to the profile's cordis.patch.yml, which a later plain dsh run cannot resolve.",
            ));
        }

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
                "DeepSeek Harness loads custom providers through its built-in pi-ai adapter (`llm-pi-ai`, `@deepseek-ai/dsh-llm-pi-ai`) in a Cordis patch file (`$DSH_HOME/profiles/<profile>/cordis.patch.yml` or `--patch`).".into(),
                format!(
                    "Export KENARI_API_KEY in your shell and add Kenari under `llm-pi-ai`:\n\n- id: llm-pi-ai\n  config:\n    providers:\n      kenari:\n        displayName: Kenari\n        apiKeyEnv: KENARI_API_KEY\n        api: openai-completions\n        baseURL: {chat}\n        models:\n          - id: {model}\n- id: agent-default-model\n  config:\n    provider: kenari\n    model: {model}"
                ),
                format!(
                    "For Anthropic models, add a `kenari-anthropic` entry with api: anthropic-messages and baseURL: {messages} (without /v1). For OpenAI Responses models, use api: openai-responses with {chat}."
                ),
                format!(
                    "`kenari dsh` (or `kenari run dsh --model {model} -- headless \"say hi\"`) passes this patch via `--patch` and routes through a local router with a per-launch stand-in credential. The overlay replaces `llm-pi-ai` providers for the session, and saving a Kenari model in dsh's UI can write `provider: kenari` into `$DSH_HOME/profiles/<profile>/cordis.patch.yml` (which a later plain `dsh` run cannot resolve)."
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

/// Consume leading `dsh` launcher flags (`src/args.ts`) and return the index after them along
/// with whether `--profile` was supplied.
fn leading_launcher_flags(args: &[String]) -> (usize, bool) {
    let mut i = 0;
    let mut has_profile = false;
    while i < args.len() {
        let token = args[i].as_str();
        if token == "--profile" {
            has_profile = true;
            i = (i + 2).min(args.len());
        } else if token.starts_with("--profile=") {
            has_profile = true;
            i += 1;
        } else if token == "--from-default-profile" {
            i = (i + 2).min(args.len());
        } else if token.starts_with("--from-default-profile=")
            || matches!(
                token,
                "--dump-config" | "--dump-config-schema" | "--dump-default-config"
            )
        {
            i += 1;
        } else {
            break;
        }
    }
    (i, has_profile)
}

/// Place `--patch <temp>` right after the profile selector and leading launcher flags so `dsh`'s
/// launcher parser reads it before handing the remaining tokens to the profile app. Top-level
/// help and version flags pass through untouched.
fn place_args(plan: &mut LaunchPlan, user_args: &[String]) {
    if is_help_or_version(user_args) {
        plan.args.extend(user_args.iter().cloned().map(Arg::Lit));
        return;
    }
    let push_patch = |plan: &mut LaunchPlan| {
        plan.args.push(Arg::Lit("--patch".into()));
        plan.args.push(Arg::TempPath(PATCH));
    };
    match user_args {
        [] => {
            plan.args.push(Arg::Lit("web".into()));
            push_patch(plan);
        }
        [first, rest @ ..] if !first.starts_with('-') => {
            plan.args.push(Arg::Lit(first.clone()));
            let (lead, _) = leading_launcher_flags(rest);
            plan.args
                .extend(rest[..lead].iter().cloned().map(Arg::Lit));
            push_patch(plan);
            plan.args
                .extend(rest[lead..].iter().cloned().map(Arg::Lit));
        }
        other => {
            let (lead, has_profile) = leading_launcher_flags(other);
            if has_profile {
                plan.args
                    .extend(other[..lead].iter().cloned().map(Arg::Lit));
                push_patch(plan);
                plan.args
                    .extend(other[lead..].iter().cloned().map(Arg::Lit));
            } else {
                plan.args.push(Arg::Lit("web".into()));
                plan.args
                    .extend(other[..lead].iter().cloned().map(Arg::Lit));
                push_patch(plan);
                plan.args
                    .extend(other[lead..].iter().cloned().map(Arg::Lit));
            }
        }
    }
}

/// One `ModelSpec` rendered for `@deepseek-ai/dsh-llm-pi-ai`.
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
    let disabled = spec.reasoning.supported == Some(false)
        || efforts(spec).is_some_and(|list| list.is_empty());
    if disabled {
        model.insert("reasoningEfforts".into(), json!(false));
    } else if let Some(map) = model_reasoning_efforts(spec) {
        model.insert("reasoningEfforts".into(), Value::Object(map));
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
