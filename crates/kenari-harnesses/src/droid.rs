//! Factory Droid. DESIGN.md §13: Overlay, `droid --settings <file>` with `customModels`.
//!
//! Droid merges the file on top of the user's settings for this process only, so the
//! user's own `customModels`, MCP servers and hooks keep working, and nothing is written
//! to `~/.factory`. The file is a temp file in the per-process run directory (mode
//! 0600, removed on exit). It names the key by reference, `"apiKey": "${NAME}"` (Droid
//! expands it from its environment), where `NAME` is this launch's own variable
//! (`SharedCx::key_env`, R81), which holds the launch's stand-in (R90), so no credential is
//! in the file. Every `baseUrl` is the router's address (`{{kenari:router-url}}`, filled in by
//! the executor once the router is up) and the router, which alone holds the Kenari key, adds
//! it and the `X-Kenari-Client` header, so there are no `extraHeaders`. The one
//! `EnvValue::StandIn` the plan carries is that variable.
//!
//! What the file holds, per model (`render_custom_model`):
//!
//! | `ModelSpec` | Droid |
//! |---|---|
//! | `id` | `model` (Droid selects it as `custom:<id>`) |
//! | `name` | `displayName`, prefixed `Kenari ` so it stands apart from the user's own |
//! | protocol | `provider`: `anthropic` (Messages, URL root), `openai` (Responses, `/v1`), `generic-chat-completion-api` (Chat, `/v1`) |
//! | `max_output` | `maxOutputTokens` |
//! | `input` without `Image` | `noImageSupport: true` (image input is on by default, so only a published input list that lacks it turns it off) |
//!
//! Droid has no per-model field for context length, tool calling, document input or
//! reasoning levels. Reasoning is one global setting, `reasoningEffort`, which the
//! chosen effort fills in. The default model is selected through `model` in the same
//! file (`custom:<id>`), which also replaces the user's own default for the session.

use kenari_core::{Modality, ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx, Strategy,
    TempId, Tier,
};

use crate::common::{guard_passthrough, notice, program, Guard};
use crate::gwmodel::{
    base_url, default_pick, detect_binary, effort_level, effort_use, inert_for, left_out_notice,
    pretty, router_url, select, EffortUse, CHAT_FIRST,
};

pub struct Droid;

static META: Meta = Meta {
    id: "droid",
    name: "Factory Droid",
    aliases: &["factory", "factory-droid"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://factory.ai",
    provider_docs: "https://docs.factory.com/cli/configuration/byok",
    alternative: None,
    unsupported_reason: None,
};

const SETTINGS: TempId = TempId("droid-settings");

/// R61. Droid 0.235.0's CLI reference (docs.factory.ai/reference/cli-reference) lists no
/// endpoint or key flag. `--settings` merges another settings file over the user's, and
/// over this plan's when it comes later, so a `customModels` entry or `model` in it
/// would route the session elsewhere.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Droid 0.235.0 CLI reference (docs.factory.ai/reference/cli-reference): --settings is the only option that names configuration",
    flags: &["--settings"],
    ..Guard::none("")
};

/// `reasoningEffort`'s documented values (docs.factory.com/droid-cli/settings).
const EFFORTS: [&str; 9] = [
    "none", "dynamic", "off", "minimal", "low", "medium", "high", "xhigh", "max",
];

impl Harness for Droid {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Nothing beyond the binary and its version is needed to launch, so Quick and
        // Full agree.
        detect_binary(
            probe,
            "droid",
            vec![probe.home().join(".factory").join("settings.json")],
        )
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// 0.235.0 and 0.236.0, the releases the module was run against
    /// (`docs/smoke/droid.md`). The canary of 2026-10-10 (`docs/canary/2026-10-10.md`) ran
    /// Droid 0.238.0 through every step, so the range reaches 0.239.0 (the rule of
    /// `docs/release.md`, item 8).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.235.0, <0.239.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        // Env for the stand-in, Flags for `--settings`, Overlay for the settings file,
        // Router for the key (R90).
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
                    help: "the model Droid starts on",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models Droid lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoningEffort for the session (Droid has one global level, not one per model)",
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
            &protocol_order,
            &[("model", shared.choices.model.as_deref())],
        )?
        .require_any(META.name)?;
        let (default, _, default_note) = default_pick(shared, &selection, META.id)?;

        let mut settings = Map::new();
        settings.insert("model".into(), json!(format!("custom:{}", default.id)));
        let (effort, effort_note) = effort_level(shared, &EFFORTS, META.id)?;
        let mut pin_note = None;
        let effort = effort.filter(|level| match effort_use(default, level) {
            EffortUse::Unsupported(n) => {
                pin_note = Some(n);
                false
            }
            used => {
                pin_note = used.notice();
                true
            }
        });
        if let Some(level) = &effort {
            settings.insert("reasoningEffort".into(), json!(level));
        }
        settings.insert(
            "customModels".into(),
            Value::Array(
                selection
                    .picked
                    .iter()
                    .map(|(m, p)| render_custom_model(m, *p, shared.key_env))
                    .collect(),
            ),
        );

        let mut plan = LaunchPlan::new(program(cx.detection, "droid"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .temp(
                SETTINGS,
                "settings.json",
                pretty(&Value::Object(settings)),
                0,
            )
            .env(shared.key_env, EnvValue::StandIn);
        // Before the user's words, so it parses as Droid's own option even when they
        // start a subcommand (`droid --settings f exec ...` is accepted). The path is
        // only known to the executor.
        plan.args.push(Arg::Lit("--settings".into()));
        plan.args.push(Arg::TempPath(SETTINGS));
        plan.args.extend(cx.args.iter().cloned().map(Arg::Lit));
        plan.notices.extend(default_note);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        // Checked on 0.235.0: the interactive app stops at "Please login with your
        // Factory account to continue" however the models are configured, while
        // `droid exec` runs on custom models without a login. Said before the app takes
        // the terminal, so the prompt is not taken for a kenari failure.
        if cx.args.first().map(String::as_str) != Some("exec") {
            plan.notices.push(notice(
                NoticeLevel::Info,
                "Droid's interactive app asks for a Factory login even with custom models (droid exec does not). That is Factory's requirement; sign in there once and kenari's models are used from then on",
            ));
        }
        plan.notices.extend(effort_note);
        plan.notices.extend(pin_note);
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut steps = vec![
            "Run Droid through kenari: kenari droid. It writes a temporary settings file (customModels for every Kenari model pointed at a local router, and the credential by reference as ${NAME}, a variable made for that run and not KENARI_API_KEY, holding a stand-in: your Kenari key never enters Droid, the router attaches it) and starts droid --settings <file>, which Droid merges over your own settings for that process only. Nothing is written to ~/.factory.".to_string(),
            "Droid keeps its own login. Non-interactive runs (droid exec) work without one; the interactive app asks you to sign in to Factory first (checked on 0.235.0, even with custom models), which is Factory's requirement and not kenari's.".to_string(),
            "Kenari models appear in /model as \"Kenari <name>\"; one is selected as the default for the session. Droid has no per-model context or reasoning metadata for custom models, so its effort is one global setting: kenari run droid --effort high sets reasoningEffort.".to_string(),
        ];
        let by_hand = base_url(cx.gateway, Protocol::OpenAiChat);
        steps.push(format!(
            "By hand, in ~/.factory/settings.json under customModels: {{\"model\": \"<id>\", \"displayName\": \"Kenari <id>\", \"baseUrl\": \"{by_hand}\", \"apiKey\": \"${{KENARI_API_KEY}}\", \"provider\": \"generic-chat-completion-api\"}}. Use \"provider\": \"anthropic\" with baseUrl {} for Claude models, and \"openai\" (Responses) for GPT models. Export KENARI_API_KEY first.",
            base_url(cx.gateway, Protocol::AnthropicMessages)
        ));
        Guide {
            steps,
            links: vec![
                (
                    "Factory custom models (BYOK)".into(),
                    META.provider_docs.into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// What Droid is best at per model: OpenAI's models over Responses (the one Droid
/// documents as required for the newest GPT models), everything else over Chat
/// Completions. Anthropic's own models take Messages by the shared rule.
fn protocol_order(spec: &ModelSpec) -> Vec<Protocol> {
    if spec.owned_by.as_deref() == Some("openai") {
        vec![
            Protocol::OpenAiResponses,
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
        ]
    } else {
        CHAT_FIRST.to_vec()
    }
}

/// One `customModels` entry. The base URL is the router's, in the shape the gateway's would
/// be ([`router_url`]): Droid appends the path itself, `/v1/messages` to the root for
/// `anthropic` and `/chat/completions` or `/responses` to `/v1` for the other two.
pub fn render_custom_model(spec: &ModelSpec, protocol: Protocol, key_env: &str) -> Value {
    let provider = match protocol {
        Protocol::AnthropicMessages => "anthropic",
        Protocol::OpenAiResponses => "openai",
        Protocol::OpenAiChat => "generic-chat-completion-api",
    };
    let mut model = Map::new();
    model.insert("model".into(), json!(spec.id));
    model.insert(
        "displayName".into(),
        json!(format!("Kenari {}", inert_for(META.id).display(spec))),
    );
    model.insert("baseUrl".into(), json!(router_url(protocol)));
    model.insert("apiKey".into(), json!(format!("${{{key_env}}}")));
    model.insert("provider".into(), json!(provider));
    if let Some(max) = spec.max_output {
        model.insert("maxOutputTokens".into(), json!(max));
    }
    // Image input is on unless turned off. An empty input list is "not published", not
    // "text only", so only a list that exists and lacks Image switches it off.
    if !spec.input.is_empty() && !spec.accepts(Modality::Image) {
        model.insert("noImageSupport".into(), json!(true));
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
