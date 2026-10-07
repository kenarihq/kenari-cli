//! Pi (`@earendil-works/pi-coding-agent`, binary `pi`). DESIGN.md §13: ShadowHome over
//! `PI_CODING_AGENT_DIR` with `models.json` merged, plus Flags (`--provider`, `--model`,
//! `--thinking`).
//!
//! Pi has no inline-config variable and no built-in Kenari provider, and it reads model
//! capabilities from `models.json` only: an entry that does not say `"input":
//! ["text","image"]` is never sent an image. So the plan gives Pi a shadow of its agent
//! directory (every real entry linked, so `auth.json`, sessions, skills and the user's
//! own `models.json` providers stay visible) whose `models.json` is the user's file with
//! one provider, `kenari`, set. The key is never written: the provider says
//! `"apiKey": "$KENARI_API_KEY"` and the child gets that variable.
//!
//! The renderer ([`render_model`]) maps one `ModelSpec` to Pi's model schema:
//!
//! | `ModelSpec` | Pi `models.json` model |
//! |---|---|
//! | `id`, `name` | `id`, `name` |
//! | chosen protocol | `api` (`openai-completions` is the provider default), `baseUrl` |
//! | `context`, `max_output` | `contextWindow`, `maxTokens` (omitted when unknown: Pi uses 128000 and 16384) |
//! | `input` has `Image` | `input: ["text","image"]`, else `["text"]` (Pi has no pdf or file input; Kenari reads attached documents itself) |
//! | reasoning, efforts, toggle | `reasoning`, `thinkingLevelMap` (see [`thinking_level_map`]) |
//! | provider-specific needs | `compat` |
//!
//! `price` is not mapped: Kenari prices are rupiah, Pi's `cost` is dollars, and a wrong
//! number in Pi's cost display is worse than none. `tool_call` has no Pi field.
//!
//! Protocol per model comes from [`pick_protocol`]: Chat Completions normally, Messages
//! (base URL without `/v1`, Pi's Anthropic SDK appends `/v1/messages`) for Anthropic-owned
//! models that publish it, Responses for models that only publish that.

use kenari_core::endpoint::Gateway;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
    ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{notice, program};
use crate::gwmodel::{
    can_turn_off, detect_binary, effort_notice, efforts, has_effort, models_for_run,
    no_model_notice, pick_protocol, probe_home, real_home, reasons, takes_images, tool_notice,
    KEY_ENV, PROVIDER,
};

pub struct Pi;

static META: Meta = Meta {
    id: "pi",
    name: "Pi",
    aliases: &[],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://pi.dev",
    provider_docs:
        "https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/models.md",
    alternative: None,
};

/// What Pi's `api` field calls each wire format. Pi implements all three.
const SUPPORTED: [Protocol; 3] = [
    Protocol::OpenAiChat,
    Protocol::OpenAiResponses,
    Protocol::AnthropicMessages,
];

/// The agent directory variable, and where it defaults to under the home directory.
const HOME_VAR: &str = "PI_CODING_AGENT_DIR";
const HOME_DEFAULT: &str = ".pi/agent";

/// Pi's thinking levels in the order its picker shows them (`getSupportedThinkingLevels`).
const PI_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

impl Harness for Pi {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        detect_binary(
            probe,
            "pi",
            vec![
                home.join("models.json"),
                home.join("settings.json"),
                home.join("auth.json"),
            ],
        )
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// The release the smoke in `docs/smoke/pi.md` ran against, bounded below the next
    /// minor: an initial range, widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.0.4, <1.1.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Flags, Strategy::ShadowHome]
    }

    fn options(&self) -> OptionSchema {
        // No `small_model`: Pi has no background-task model to give it to.
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "Kenari model Pi starts on (--provider kenari --model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models Pi lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "thinking level Pi starts at (--thinking)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let models = models_for_run(shared, "Pi")?;
        let provider = render_provider(shared, cx.detection, &models);

        let mut plan = LaunchPlan::new(program(cx.detection, "pi"))
            // The only place the key is named: `apiKey` in models.json says
            // `$KENARI_API_KEY`, and the executor fills the variable in.
            .env(KEY_ENV, EnvValue::Key)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home(shared, HOME_VAR, HOME_DEFAULT),
            files: vec![ShadowFile {
                rel: "models.json".into(),
                content: ShadowContent::Merge {
                    // Pi strips comments from models.json, so a user file may have them.
                    format: Format::Jsonc,
                    edits: vec![Edit::Set {
                        pointer: format!("/providers/{PROVIDER}"),
                        value: provider,
                    }],
                },
            }],
        });

        match shared.chosen_model() {
            Some(model) => {
                plan = plan.args(["--provider", PROVIDER, "--model", &model.id]);
                plan.notices.extend(tool_notice("Pi", model));
                if let Some(effort) = &shared.choices.effort {
                    match pi_level(effort.as_str()) {
                        Some(level) => {
                            plan = plan.args(["--thinking", level]);
                            plan.notices.extend(effort_notice(model, effort.as_str()));
                        }
                        None => plan.notices.push(notice(
                            NoticeLevel::Warning,
                            format!(
                                "Pi has no thinking level \"{}\" (it knows {}), so it starts at its own default",
                                effort.as_str(),
                                PI_LEVELS.join(", ")
                            ),
                        )),
                    }
                }
            }
            None => {
                plan.notices
                    .push(no_model_notice("Pi", "kenari pi --model <id>"));
                if shared.choices.effort.is_some() {
                    plan.notices.push(notice(
                        NoticeLevel::Warning,
                        "the effort setting applies to a chosen Kenari model, and none is chosen, so Pi starts at its own thinking level",
                    ));
                }
            }
        }
        // After ours, so a person's own `--model` or `--thinking` still wins (Pi reads
        // flags in order).
        plan.args
            .extend(cx.args.iter().map(|a| kenari_plan::Arg::Lit(a.clone())));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = cx.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
        let messages = cx
            .gateway
            .base_url(Protocol::AnthropicMessages, UrlStyle::Root);
        let model = cx
            .choices
            .model
            .clone()
            .unwrap_or_else(|| "glm-5-2".to_string());
        Guide {
            steps: vec![
                format!(
                    "Pi reads custom providers from models.json in its agent directory (~/.pi/agent, or $PI_CODING_AGENT_DIR). Add a provider named kenari:\n\n{{\n  \"providers\": {{\n    \"kenari\": {{\n      \"name\": \"Kenari\",\n      \"baseUrl\": \"{chat}\",\n      \"api\": \"openai-completions\",\n      \"apiKey\": \"$KENARI_API_KEY\",\n      \"models\": [\n        {{ \"id\": \"{model}\", \"input\": [\"text\", \"image\"], \"contextWindow\": 200000 }}\n      ]\n    }}\n  }}\n}}"
                ),
                "List every model you want under models: Pi does not discover them from the gateway. Pi sends images only to a model that says \"input\": [\"text\", \"image\"], and assumes a 128000 token window and 16384 output tokens unless contextWindow and maxTokens are given. `kenari models` shows what each model supports.".into(),
                format!(
                    "Claude models also speak Messages. For those, give the model \"api\": \"anthropic-messages\" and \"baseUrl\": \"{messages}\" (no /v1: Pi's Anthropic client adds /v1/messages), and \"compat\": {{ \"forceAdaptiveThinking\": true }} when it offers the xhigh or max thinking level."
                ),
                "Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs Pi: export KENARI_API_KEY=kn-...  The \"$KENARI_API_KEY\" in models.json is read from the environment, so the key is never written to disk.".into(),
                format!("Start Pi with: pi --provider kenari --model {model}. /model lists the others, and a reply to a short prompt means the connection works."),
                "`kenari pi` does all of this per session without editing models.json: it gives Pi a temporary agent directory that links your own files and carries a generated models.json, listing the live catalog with each model's capabilities.".into(),
            ],
            links: vec![
                (
                    "Pi custom models".into(),
                    META.provider_docs.to_string(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// Pi's level name for a gateway effort: the same word, except that the gateway's
/// `none` is Pi's `off`. `None` for a word Pi has no level for.
fn pi_level(effort: &str) -> Option<&'static str> {
    let effort = if effort == "none" { "off" } else { effort };
    PI_LEVELS.iter().copied().find(|level| *level == effort)
}

/// The `kenari` provider of `models.json`: Chat Completions at `/v1` by default, with
/// models that need another protocol saying so themselves.
fn render_provider(shared: &SharedCx<'_>, detection: &Detection, models: &[&ModelSpec]) -> Value {
    let mut provider = Map::new();
    provider.insert("name".into(), json!("Kenari"));
    provider.insert("baseUrl".into(), json!(default_base(shared.gateway)));
    provider.insert("api".into(), json!(api_name(Protocol::OpenAiChat)));
    provider.insert("apiKey".into(), json!(format!("${KEY_ENV}")));
    let headers: Map<String, Value> = shared
        .attribution_headers("pi", detection)
        .into_iter()
        .map(|(name, value)| (name, Value::String(value)))
        .collect();
    if !headers.is_empty() {
        provider.insert("headers".into(), Value::Object(headers));
    }
    provider.insert(
        "models".into(),
        Value::Array(
            models
                .iter()
                .map(|spec| {
                    // A model none of Pi's protocols reach cannot happen with a chat
                    // catalog; Chat is the fallback that makes the failure the gateway's.
                    let protocol = pick_protocol(spec, &SUPPORTED).unwrap_or(Protocol::OpenAiChat);
                    render_model(shared.gateway, spec, protocol)
                })
                .collect(),
        ),
    );
    Value::Object(provider)
}

fn default_base(gateway: &Gateway) -> String {
    gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1)
}

fn api_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai-completions",
        Protocol::OpenAiResponses => "openai-responses",
        Protocol::AnthropicMessages => "anthropic-messages",
    }
}

/// How Pi wants each protocol's base URL: the OpenAI ones with `/v1`, Anthropic's
/// without (Pi hands the URL to the Anthropic SDK, which adds `/v1/messages`).
fn url_style(protocol: Protocol) -> UrlStyle {
    match protocol {
        Protocol::OpenAiChat | Protocol::OpenAiResponses => UrlStyle::V1,
        Protocol::AnthropicMessages => UrlStyle::Root,
    }
}

/// One `ModelSpec` as a Pi `models.json` model. `protocol` is the one the module chose;
/// `api` and `baseUrl` are written only when they differ from the provider's.
pub(crate) fn render_model(gateway: &Gateway, spec: &ModelSpec, protocol: Protocol) -> Value {
    let mut model = Map::new();
    model.insert("id".into(), json!(spec.id));
    if let Some(name) = &spec.name {
        model.insert("name".into(), json!(name));
    }
    if protocol != Protocol::OpenAiChat {
        model.insert("api".into(), json!(api_name(protocol)));
    }
    let base = gateway.base_url(protocol, url_style(protocol));
    if base != default_base(gateway) {
        model.insert("baseUrl".into(), json!(base));
    }

    // Unknown stays absent so Pi's own defaults apply; only a published "no" is written.
    if let Some(reasoning) = reasons(spec) {
        model.insert("reasoning".into(), json!(reasoning));
    }
    if reasons(spec) == Some(true) {
        if let Some(map) = thinking_level_map(spec) {
            model.insert("thinkingLevelMap".into(), Value::Object(map));
        }
    }
    let input: &[&str] = if takes_images(spec) {
        &["text", "image"]
    } else {
        &["text"]
    };
    model.insert("input".into(), json!(input));
    if let Some(context) = spec.context {
        model.insert("contextWindow".into(), json!(context));
    }
    if let Some(output) = spec.max_output {
        model.insert("maxTokens".into(), json!(output));
    }
    if let Some(compat) = compat(spec, protocol) {
        model.insert("compat".into(), compat);
    }
    Value::Object(model)
}

/// Pi's `thinkingLevelMap`: pi level to the value the provider takes, `null` for a
/// level the model does not have. Pi offers `minimal`, `low`, `medium` and `high` unless
/// told otherwise, and `xhigh` and `max` only when they are mapped, so:
///
/// - a level the model does not advertise becomes `null` (Pi then clamps to a neighbour
///   in its picker instead of sending a level the gateway has to adjust),
/// - `xhigh` and `max` the model advertises are mapped to themselves, which is what
///   makes Pi offer them,
/// - `off` becomes `null` when the gateway says reasoning cannot be switched off,
///   because Pi would otherwise offer "off" and send a request the model cannot honour.
///
/// Nothing when the gateway published no levels: Pi's defaults apply and the gateway
/// clamps what a model cannot do. `none` among the levels is Pi's `off`, which Pi sends
/// as `none` already, so it needs no entry.
fn thinking_level_map(spec: &ModelSpec) -> Option<Map<String, Value>> {
    let list = efforts(spec).filter(|list| !list.is_empty())?;
    let mut map = Map::new();
    if can_turn_off(spec) == Some(false) {
        map.insert("off".into(), Value::Null);
    }
    for level in ["minimal", "low", "medium", "high"] {
        if !has_effort(spec, level) {
            map.insert(level.into(), Value::Null);
        }
    }
    for level in ["xhigh", "max"] {
        if list.iter().any(|e| e.as_str() == level) {
            map.insert(level.into(), json!(level));
        }
    }
    (!map.is_empty()).then_some(map)
}

/// Compatibility switches Pi cannot detect for a gateway it does not know.
///
/// Pi treats an unknown host as OpenAI itself: it sends the system prompt as a
/// `developer` message and a `store` flag. Kenari fronts many vendors, so both are off
/// and the system prompt goes as `system`. Anthropic's adaptive thinking is on for
/// models that advertise `xhigh` or `max` (levels only adaptive-thinking Claude models
/// have), because Pi's default for a model it does not know is the budgeted form older
/// models take, and it has no name-based table of its own for custom providers.
fn compat(spec: &ModelSpec, protocol: Protocol) -> Option<Value> {
    match protocol {
        Protocol::OpenAiChat => {
            Some(json!({"supportsDeveloperRole": false, "supportsStore": false}))
        }
        Protocol::OpenAiResponses => Some(json!({"supportsDeveloperRole": false})),
        Protocol::AnthropicMessages => {
            let adaptive = has_effort(spec, "xhigh") || has_effort(spec, "max");
            adaptive.then(|| json!({"forceAdaptiveThinking": true}))
        }
    }
}

#[cfg(test)]
mod tests;
