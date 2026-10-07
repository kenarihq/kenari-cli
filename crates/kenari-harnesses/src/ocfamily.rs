//! What OpenCode and Kilo CLI share. Kilo's CLI is a fork of OpenCode (`packages/opencode`
//! in Kilo-Org/kilocode), and the part kenari touches is identical: a provider table in an
//! inline JSON config that is merged on top of the user's own files.
//!
//! Strategy (DESIGN.md §5, §13): Env plus Overlay.
//!
//! - **Env.** `KENARI_API_KEY` carries the key, by name, and nothing else does. Both tools
//!   read it through the provider's `env` list and through `{env:KENARI_API_KEY}`, so the
//!   key is never written into the overlay (R1, DESIGN.md §8).
//! - **Overlay.** `OPENCODE_CONFIG_CONTENT` / `KILO_CONFIG_CONTENT` holds the whole
//!   `provider.kenari` block, generated from the live catalog, because the models.dev entry
//!   both tools would otherwise use lags it (60 models against 101 when this was written)
//!   and says nothing about base URLs other than production. The inline content loads after
//!   the user's global and project config and before only managed config, so their MCP
//!   servers, permissions and themes keep working.
//!
//! The block, with `...` standing for what changes per model:
//!
//! ```json
//! { "model": "kenari/<id>", "small_model": "kenari/<id>",
//!   "provider": { "kenari": {
//!     "name": "Kenari", "npm": "@ai-sdk/openai-compatible", "api": "<gateway>/v1",
//!     "env": ["KENARI_API_KEY"],
//!     "options": { "apiKey": "{env:KENARI_API_KEY}", "headers": { "X-Kenari-Client": "..." } },
//!     "whitelist": ["<id>", ...],
//!     "models": { "<id>": { "name", "attachment", "reasoning", "tool_call",
//!                           "modalities", "limit", "variants", "provider" } } } } }
//! ```
//!
//! Why the base URL is `api` and not `options.baseURL`: an `options.baseURL` wins over every
//! per-model `provider.api`, which would send Anthropic-owned models to the chat path. With
//! `api` each model resolves its own URL, so Chat models use `@ai-sdk/openai-compatible`
//! at `<gateway>/v1` and Messages models carry `provider: { npm: "@ai-sdk/anthropic", api:
//! "<gateway>/v1" }` (the AI SDK appends `/messages`, so this is the V1 style for both).
//!
//! `whitelist` hides every model of the models.dev entry that is not in the selection, so
//! the picker shows what the preset chose (agentic by default) and nothing dead. It is left
//! out when the selection is empty, so an empty catalog cannot hide the whole provider.
//!
//! ## What the model renderer maps
//!
//! | `ModelSpec` | per-model field | when the gateway said nothing |
//! |---|---|---|
//! | `name` | `name` | omitted (the tool shows the id) |
//! | `context`, `max_output` | `limit.context`, `limit.output` | `0` for the missing one: both tools read 0 as unknown (no compaction, output capped at 32000), and omitted when both are unknown |
//! | `input` | `modalities.input` (`text` always, `image`, `pdf`, `audio`, `video`) and `attachment` | omitted: no claim about images |
//! | `File` | `pdf` (and `attachment`): Kenari reads attached documents for any chat model | |
//! | `output` | `modalities.output` | omitted |
//! | `tool_call` | `tool_call` | omitted (the tools default to true) |
//! | `reasoning`, `efforts` | `reasoning`, and `variants`: one per advertised effort, the standard names the model does not advertise `disabled` | `efforts: None` leaves the tools' own derivation (low, medium, high) |
//! | `protocols`, `owned_by` | the wire: Messages for Anthropic-owned models that speak it, else Chat, else Responses | Chat |
//!
//! Not mapped: `price` (Kenari prices are IDR micro and both tools want USD), and
//! `reasoning.toggle` (no variant switches reasoning off in a way both gateways agree on).

use std::collections::BTreeSet;

use kenari_core::endpoint::Gateway;
use kenari_core::{Modality, ModelSpec, Protocol, UrlStyle};
use kenari_plan::{
    Depth, Detection, EnvValue, LaunchCx, LaunchPlan, NoticeLevel, OptionSchema, OptionSpec,
    OptionValueKind, PlanError, Probe, SharedCx, SMALL_OUTPUT,
};
use serde_json::{json, Map, Value};

use crate::common::{notice, parse_version, program, put};

/// The provider id both tools show: `kenari/<model>`.
pub(crate) const PROVIDER: &str = "kenari";

/// One tool of the family.
pub(crate) struct Flavor {
    pub id: &'static str,
    pub name: &'static str,
    /// The inline-config variable.
    pub config_env: &'static str,
    /// Binary names, most specific first.
    pub binaries: &'static [&'static str],
    /// The directory under `$XDG_CONFIG_HOME` (or `~/.config`).
    pub config_dir: &'static str,
    /// Config files in that directory, for `status` and `doctor`.
    pub config_files: &'static [&'static str],
}

/// The wire protocol a model is rendered for, and with it the AI SDK package that speaks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wire {
    Chat,
    Responses,
    Messages,
}

impl Wire {
    pub(crate) fn npm(self) -> &'static str {
        match self {
            Wire::Chat => "@ai-sdk/openai-compatible",
            Wire::Responses => "@ai-sdk/openai",
            Wire::Messages => "@ai-sdk/anthropic",
        }
    }

    pub(crate) fn protocol(self) -> Protocol {
        match self {
            Wire::Chat => Protocol::OpenAiChat,
            Wire::Responses => Protocol::OpenAiResponses,
            Wire::Messages => Protocol::AnthropicMessages,
        }
    }
}

/// The protocol to use for a model. Chat is what both tools support best, and the only one
/// the models.dev entry offers. Messages is used for Anthropic-owned models that speak it
/// (native thinking, prompt caching, PDF), and for any model that speaks nothing else.
/// Responses only for a model that offers no other. An unpublished list is Chat.
pub(crate) fn wire_for(spec: &ModelSpec) -> Wire {
    let has = |p| spec.protocols.contains(&p);
    let anthropic = spec.owned_by.as_deref() == Some("anthropic");
    if anthropic && has(Protocol::AnthropicMessages) {
        Wire::Messages
    } else if has(Protocol::OpenAiChat) || spec.protocols.is_empty() {
        Wire::Chat
    } else if has(Protocol::AnthropicMessages) {
        Wire::Messages
    } else {
        Wire::Responses
    }
}

/// `model`, `small_model` and `preset`. Reasoning levels are variants the person cycles in
/// the session, so there is no `effort` to pin.
pub(crate) fn options() -> OptionSchema {
    OptionSchema {
        specs: vec![
            OptionSpec {
                key: "model",
                kind: OptionValueKind::Model,
                help: "default Kenari model",
            },
            OptionSpec {
                key: "small_model",
                kind: OptionValueKind::Model,
                help: "model for titles and summaries",
            },
            OptionSpec {
                key: "preset",
                kind: OptionValueKind::Preset,
                help: "which models the picker lists: agentic, all, free, or a list",
            },
        ],
    }
}

/// `$XDG_CONFIG_HOME/<name>` or `~/.config/<name>`, which is where both tools (and Crush)
/// look on every platform, Windows included.
pub(crate) fn xdg_config(probe: &dyn Probe, name: &str) -> std::path::PathBuf {
    match probe.env("XDG_CONFIG_HOME") {
        Some(dir) if !dir.trim().is_empty() => std::path::PathBuf::from(dir).join(name),
        _ => probe.home().join(".config").join(name),
    }
}

/// Quick: the binary and its version. Nothing else is needed to launch, so Full adds
/// nothing.
pub(crate) fn detect(flavor: &Flavor, probe: &dyn Probe, depth: Depth) -> Detection {
    let _ = depth;
    let dir = xdg_config(probe, flavor.config_dir);
    let mut detection = Detection {
        config_paths: flavor.config_files.iter().map(|f| dir.join(f)).collect(),
        ..Detection::default()
    };
    let Some(binary) = flavor.binaries.iter().find_map(|name| probe.which(name)) else {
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

const STANDARD_EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn modality_names(set: &BTreeSet<Modality>) -> Vec<&'static str> {
    // Both tools take text, audio, image, video and pdf. `File` is Kenari's document
    // reading, which is what `pdf` means to them.
    let mut names = Vec::new();
    for (wanted, name) in [
        (set.contains(&Modality::Text), "text"),
        (set.contains(&Modality::Audio), "audio"),
        (set.contains(&Modality::Image), "image"),
        (set.contains(&Modality::Video), "video"),
        (
            set.contains(&Modality::Pdf) || set.contains(&Modality::File),
            "pdf",
        ),
    ] {
        if wanted {
            names.push(name);
        }
    }
    names
}

fn variant_for(wire: Wire, effort: &str) -> Value {
    match wire {
        Wire::Messages if effort == "none" => json!({ "thinking": { "type": "disabled" } }),
        Wire::Messages => json!({ "thinking": { "type": "adaptive" }, "effort": effort }),
        Wire::Chat | Wire::Responses => json!({ "reasoningEffort": effort }),
    }
}

/// `variants` for a model, or None to leave the tool's own derivation alone.
fn variants(spec: &ModelSpec, wire: Wire) -> Option<Value> {
    let efforts = spec.reasoning.efforts.as_ref()?;
    let mut out = Map::new();
    for effort in efforts {
        out.insert(
            effort.as_str().to_string(),
            variant_for(wire, effort.as_str()),
        );
    }
    // The tools derive low, medium and high (and a few more for some ids) on their own.
    // A model that advertises other levels, or none, must not be offered those.
    for name in STANDARD_EFFORTS {
        if !out.contains_key(name) {
            out.insert(name.to_string(), json!({ "disabled": true }));
        }
    }
    Some(Value::Object(out))
}

/// One model in the tool's own schema.
pub(crate) fn render_model(spec: &ModelSpec, gateway: &Gateway, provider_wire: Wire) -> Value {
    let wire = wire_for(spec);
    let mut model = Map::new();
    if let Some(name) = &spec.name {
        model.insert("name".into(), json!(name));
    }
    if !spec.input.is_empty() {
        let mut input = spec.input.clone();
        // `modalities.input` without `text` would switch text off.
        input.insert(Modality::Text);
        let names = modality_names(&input);
        model.insert(
            "attachment".into(),
            json!(names.iter().any(|n| *n != "text")),
        );
        let mut modalities = Map::new();
        modalities.insert("input".into(), json!(names));
        if !spec.output.is_empty() {
            modalities.insert("output".into(), json!(modality_names(&spec.output)));
        }
        model.insert("modalities".into(), Value::Object(modalities));
    }
    let reasoning = spec.reasoning.supported.or_else(|| {
        spec.reasoning
            .efforts
            .as_ref()
            .filter(|e| !e.is_empty())
            .map(|_| true)
    });
    if let Some(reasoning) = reasoning {
        model.insert("reasoning".into(), json!(reasoning));
    }
    if let Some(tool_call) = spec.tool_call {
        model.insert("tool_call".into(), json!(tool_call));
    }
    if spec.context.is_some() || spec.max_output.is_some() {
        model.insert(
            "limit".into(),
            json!({
                "context": spec.context.unwrap_or(0),
                "output": spec.max_output.unwrap_or(0),
            }),
        );
    }
    if reasoning != Some(false) {
        if let Some(variants) = variants(spec, wire) {
            model.insert("variants".into(), variants);
        }
    }
    if wire != provider_wire {
        model.insert(
            "provider".into(),
            json!({
                "npm": wire.npm(),
                "api": gateway.base_url(wire.protocol(), UrlStyle::V1),
            }),
        );
    }
    Value::Object(model)
}

/// The models the overlay lists: the preset's selection, plus the chosen default and small
/// model when the preset left them out (a person who names a model gets it).
pub(crate) fn selection<'a>(
    shared: &SharedCx<'a>,
    flavor: &Flavor,
) -> Result<Vec<&'a ModelSpec>, PlanError> {
    let mut list = shared.models();
    for (what, id) in [
        ("model", shared.choices.model.as_deref()),
        ("small_model", shared.choices.small_model.as_deref()),
    ] {
        let Some(id) = id else { continue };
        if list.iter().any(|m| m.id == id) {
            continue;
        }
        match shared.model(id) {
            Some(spec) => list.push(spec),
            None => {
                return Err(PlanError::Invalid(format!(
                    "{} {what} \"{id}\" is not in Kenari's model list. Run: kenari models",
                    flavor.name
                )))
            }
        }
    }
    Ok(list)
}

/// Deep merge, `over` winning, objects only: what two inline configs mean when stacked.
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(slot) => merge(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (slot, over) => *slot = over,
    }
}

/// The inline config for this launch.
pub(crate) fn overlay(
    flavor: &Flavor,
    cx: &LaunchCx<'_>,
    models: &[&ModelSpec],
) -> (Value, Vec<kenari_plan::Notice>) {
    let shared = &cx.shared;
    let gateway = shared.gateway;
    let provider_wire = Wire::Chat;
    let mut notices = Vec::new();

    let mut options = Map::new();
    options.insert("apiKey".into(), json!("{env:KENARI_API_KEY}"));
    let headers = shared.attribution_headers(flavor.id, cx.detection);
    if !headers.is_empty() {
        options.insert(
            "headers".into(),
            Value::Object(
                headers
                    .into_iter()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect(),
            ),
        );
    }

    let mut provider = Map::new();
    provider.insert("name".into(), json!("Kenari"));
    provider.insert("npm".into(), json!(provider_wire.npm()));
    provider.insert(
        "api".into(),
        json!(gateway.base_url(provider_wire.protocol(), UrlStyle::V1)),
    );
    provider.insert("env".into(), json!(["KENARI_API_KEY"]));
    provider.insert("options".into(), Value::Object(options));
    if models.is_empty() {
        notices.push(notice(
            NoticeLevel::Warning,
            format!(
                "Kenari's model list is empty, so {} shows its own built-in list for Kenari, which may be out of date. Run: kenari models",
                flavor.name
            ),
        ));
    } else {
        provider.insert(
            "whitelist".into(),
            Value::Array(models.iter().map(|m| json!(m.id)).collect()),
        );
        provider.insert(
            "models".into(),
            Value::Object(
                models
                    .iter()
                    .map(|m| (m.id.clone(), render_model(m, gateway, provider_wire)))
                    .collect(),
            ),
        );
    }

    let mut root = Map::new();
    if let Some(id) = &shared.choices.model {
        root.insert("model".into(), json!(format!("{PROVIDER}/{id}")));
    }
    if let Some(id) = &shared.choices.small_model {
        root.insert("small_model".into(), json!(format!("{PROVIDER}/{id}")));
    }
    root.insert(
        "provider".into(),
        json!({ PROVIDER: Value::Object(provider) }),
    );
    (Value::Object(root), notices)
}

/// The launch plan: Env `KENARI_API_KEY`, Overlay `<config_env>`, the user's arguments
/// untouched.
pub(crate) fn launch(flavor: &Flavor, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
    let models = selection(&cx.shared, flavor)?;
    let (mut config, mut notices) = overlay(flavor, cx, &models);

    // A config the person (or a tool that starts this one) put in the variable stays:
    // ours goes on top of it.
    if let Some(existing) = cx.shared.env(flavor.config_env) {
        match serde_json::from_str::<Value>(existing) {
            Ok(mut theirs @ Value::Object(_)) => {
                merge(&mut theirs, config);
                config = theirs;
                notices.push(notice(
                    NoticeLevel::Info,
                    format!(
                        "{} from your environment is kept, with Kenari's provider merged on top of it.",
                        flavor.config_env
                    ),
                ));
            }
            _ => notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "ignoring {} from your environment (it is not a JSON object); this session uses Kenari's provider only.",
                    flavor.config_env
                ),
            )),
        }
    }

    let mut plan =
        LaunchPlan::new(program(cx.detection, flavor.binaries[0])).args(cx.args.iter().cloned());
    put(&mut plan, "KENARI_API_KEY", EnvValue::Key);
    put(
        &mut plan,
        flavor.config_env,
        EnvValue::Lit(config.to_string()),
    );
    if cx.shared.choices.effort.is_some() {
        notices.push(notice(
            NoticeLevel::Warning,
            format!(
                "an effort was given, but {} picks the reasoning level per session. Cycle the variant in the session (ctrl+t); it is not pinned by kenari.",
                flavor.name
            ),
        ));
    }
    plan.notices.extend(notices);
    Ok(plan)
}

#[cfg(test)]
mod tests;
