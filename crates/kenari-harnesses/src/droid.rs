//! Factory Droid. DESIGN.md §13: Overlay, `droid --settings <file>` with `customModels`.
//!
//! Droid merges the file on top of the user's settings for this process only, so the
//! user's own `customModels`, MCP servers and hooks keep working, and nothing is written
//! to `~/.factory`. The file is a temp file in the per-process run directory (mode
//! 0600, removed on exit). It names the key by reference, `"apiKey": "${KENARI_API_KEY}"`
//! (Droid expands it from its environment), so the key itself is never in a file. The one
//! `EnvValue::Key` the plan carries is that variable.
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
//! | attribution | `extraHeaders` |
//!
//! Droid has no per-model field for context length, tool calling, document input or
//! reasoning levels. Reasoning is one global setting, `reasoningEffort`, which the
//! chosen effort fills in. The default model is selected through `model` in the same
//! file (`custom:<id>`), which also replaces the user's own default for the session.

use kenari_core::endpoint::Gateway;
use kenari_core::{Modality, ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx, Strategy,
    TempId, Tier, SMALL_OUTPUT,
};

use crate::common::{notice, parse_version, program};
use crate::direct::{
    anthropic_owned, default_model, effort_level, listed, pick_protocol, unadvertised_effort,
    KEY_ENV,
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
};

const SETTINGS: TempId = TempId("droid-settings");

/// `reasoningEffort`'s documented values (docs.factory.com/droid-cli/settings).
const EFFORTS: [&str; 9] = [
    "none", "dynamic", "off", "minimal", "low", "medium", "high", "xhigh", "max",
];

impl Harness for Droid {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Nothing beyond the binary and its version is needed to launch, so Quick and
        // Full agree.
        let mut detection = Detection {
            config_paths: vec![probe.home().join(".factory").join("settings.json")],
            ..Detection::default()
        };
        let Some(binary) = probe.which("droid") else {
            return detection;
        };
        if let Some(output) = probe
            .output(&binary, &["--version"], SMALL_OUTPUT)
            .map(|o| o.text)
        {
            (detection.version, detection.version_raw) = parse_version(&output);
        }
        detection.installed = true;
        detection.binary = Some(binary);
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// Initial range: 0.235.0, the release the module was run against (`docs/smoke/droid.md`),
    /// bounded below the next minor. Widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.235.0, <0.236.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Overlay]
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
        let headers = shared.attribution_headers(META.id, cx.detection);

        let usable: Vec<(&ModelSpec, Protocol)> = listed(shared)
            .into_iter()
            .filter_map(|m| pick_protocol(m, &protocol_order(m)).map(|p| (m, p)))
            .collect();
        let specs: Vec<&ModelSpec> = usable.iter().map(|(m, _)| *m).collect();
        let (default, default_note) = default_model(
            shared,
            &specs,
            META.id,
            "it publishes no protocol Droid speaks (Chat Completions, Responses or Messages)",
        )?;

        let mut settings = Map::new();
        settings.insert("model".into(), json!(format!("custom:{}", default.id)));
        let (effort, effort_note) = effort_level(shared, &EFFORTS, META.id);
        if let Some(level) = &effort {
            settings.insert("reasoningEffort".into(), json!(level));
        }
        settings.insert(
            "customModels".into(),
            Value::Array(
                usable
                    .iter()
                    .map(|(m, p)| render_custom_model(shared.gateway, m, *p, &headers))
                    .collect(),
            ),
        );

        let mut plan = LaunchPlan::new(program(cx.detection, "droid"))
            .temp(
                SETTINGS,
                "settings.json",
                serde_json::to_string_pretty(&Value::Object(settings)).expect("plain JSON"),
            )
            .env(KEY_ENV, EnvValue::Key);
        // Before the user's words, so it parses as Droid's own option even when they
        // start a subcommand (`droid --settings f exec ...` is accepted). The path is
        // only known to the executor.
        plan.args.push(Arg::Lit("--settings".into()));
        plan.args.push(Arg::TempPath(SETTINGS));
        plan.args.extend(cx.args.iter().cloned().map(Arg::Lit));
        plan.notices.extend(default_note);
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
        plan.notices.extend(
            effort
                .as_deref()
                .and_then(|level| unadvertised_effort(default, level)),
        );
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut steps = vec![
            "Run Droid through kenari: kenari droid. It writes a temporary settings file (customModels for every Kenari model, the key by reference as ${KENARI_API_KEY}) and starts droid --settings <file>, which Droid merges over your own settings for that process only. Nothing is written to ~/.factory.".to_string(),
            "Droid keeps its own login. Non-interactive runs (droid exec) work without one; the interactive app asks you to sign in to Factory first (checked on 0.235.0, even with custom models), which is Factory's requirement and not kenari's.".to_string(),
            "Kenari models appear in /model as \"Kenari <name>\"; one is selected as the default for the session. Droid has no per-model context or reasoning metadata for custom models, so its effort is one global setting: kenari run droid --effort high sets reasoningEffort.".to_string(),
        ];
        let by_hand = cx.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
        steps.push(format!(
            "By hand, in ~/.factory/settings.json under customModels: {{\"model\": \"<id>\", \"displayName\": \"Kenari <id>\", \"baseUrl\": \"{by_hand}\", \"apiKey\": \"${{KENARI_API_KEY}}\", \"provider\": \"generic-chat-completion-api\"}}. Use \"provider\": \"anthropic\" with baseUrl {} for Claude models, and \"openai\" (Responses) for GPT models. Export KENARI_API_KEY first.",
            cx.gateway.base_url(Protocol::AnthropicMessages, UrlStyle::Root)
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

/// What Droid is best at per model: Anthropic's own models over Messages and OpenAI's
/// over Responses (the two providers Factory tests, and the one Droid documents as
/// required for the newest GPT models), everything else over Chat Completions.
fn protocol_order(spec: &ModelSpec) -> Vec<Protocol> {
    if anthropic_owned(spec) {
        vec![
            Protocol::AnthropicMessages,
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
        ]
    } else if spec.owned_by.as_deref() == Some("openai") {
        vec![
            Protocol::OpenAiResponses,
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
        ]
    } else {
        vec![
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    }
}

/// One `customModels` entry. The base URL always comes from [`Gateway::base_url`]:
/// Droid appends the path itself, `/v1/messages` to the root for `anthropic` and
/// `/chat/completions` or `/responses` to `/v1` for the other two.
pub fn render_custom_model(
    gateway: &Gateway,
    spec: &ModelSpec,
    protocol: Protocol,
    headers: &[(String, String)],
) -> Value {
    let (provider, style) = match protocol {
        Protocol::AnthropicMessages => ("anthropic", UrlStyle::Root),
        Protocol::OpenAiResponses => ("openai", UrlStyle::V1),
        Protocol::OpenAiChat => ("generic-chat-completion-api", UrlStyle::V1),
    };
    let mut model = Map::new();
    model.insert("model".into(), json!(spec.id));
    model.insert(
        "displayName".into(),
        json!(format!("Kenari {}", spec.display_name())),
    );
    model.insert("baseUrl".into(), json!(gateway.base_url(protocol, style)));
    model.insert("apiKey".into(), json!(format!("${{{KEY_ENV}}}")));
    model.insert("provider".into(), json!(provider));
    if let Some(max) = spec.max_output {
        model.insert("maxOutputTokens".into(), json!(max));
    }
    // Image input is on unless turned off. An empty input list is "not published", not
    // "text only", so only a list that exists and lacks Image switches it off.
    if !spec.input.is_empty() && !spec.accepts(Modality::Image) {
        model.insert("noImageSupport".into(), json!(true));
    }
    if !headers.is_empty() {
        let extra: Map<String, Value> = headers
            .iter()
            .map(|(name, value)| (name.clone(), json!(value)))
            .collect();
        model.insert("extraHeaders".into(), Value::Object(extra));
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
