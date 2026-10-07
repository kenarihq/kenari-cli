//! Qwen Code. DESIGN.md §13: Overlay (`QWEN_CODE_SYSTEM_SETTINGS_PATH`) plus Env.
//!
//! Qwen reads a "system settings" file that overrides every other layer, and the
//! variable moves it to a temp file in the per-process run directory (mode 0600, removed
//! on exit). One file does everything, so no `--auth-type` or `--model` flag is passed
//! (checked against 0.25.0, `docs/smoke/qwen.md`):
//!
//! ```json
//! { "modelProviders": { "openai": [ ... ], "anthropic": [ ... ] },
//!   "security": { "auth": { "selectedType": "openai" } },
//!   "model": { "name": "<default model id>" } }
//! ```
//!
//! The key is named by reference, `envKey: "KENARI_API_KEY"`, so the one `EnvValue::Key`
//! the plan carries is that variable and the key is in no file. The `OPENAI_*` variables
//! of the user's shell do not take over from the file (checked).
//!
//! `modelProviders` is a REPLACE key in Qwen's settings merge, so the system layer's
//! value hides the user's own. `detect` therefore reads the user's `settings.json`
//! through the probe, and the plan appends the user's own entries after Kenari's, so the
//! providers they set up keep working. A file that cannot be read gives a warning
//! instead.
//!
//! Per model (`render_model_entry`):
//!
//! | `ModelSpec` | Qwen |
//! |---|---|
//! | `id`, `name` | `id`, `name` (suffixed ` (Kenari)`) |
//! | protocol | group `openai` (`wireApi: chat-completions` or `responses`, base URL `/v1`) or `anthropic` (Messages, base URL root, Anthropic's SDK appends `/v1/messages`) |
//! | `context` | `generationConfig.contextWindowSize` |
//! | `max_output` | `generationConfig.samplingParams.max_tokens` (a ceiling for Qwen, which clamps it further for model names it knows) |
//! | `tool_call` | `capabilities.agent` |
//! | `input` | `capabilities.vision` and `generationConfig.modalities` (`image`, `pdf`; `File` counts as `pdf`, Kenari reads attached documents for any model; `audio`, `video`) |
//! | `reasoning.efforts`, `reasoning.default` | `capabilities.reasoning` (`profile` by protocol, `efforts` within Qwen's five levels, `defaultEffort`), only for a model with a published default: Qwen requires one and sends it on every request, so a guess would change what the model does |
//! | chosen effort | on the default model, when it publishes that level: it becomes `defaultEffort` and `generationConfig.reasoning.effort`; a level the model does not publish is not applied, with a warning |
//! | attribution | `generationConfig.customHeaders` |
//!
//! An empty `input` is "not published", and then neither `vision` nor `modalities` is
//! written, so Qwen's own detection by model name stays in charge.

use std::collections::BTreeSet;

use kenari_core::endpoint::Gateway;
use kenari_core::{Modality, ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx, Strategy,
    TempId, Tier,
};

use crate::common::{guard_passthrough, notice, override_notice, program, Guard};
use crate::gwmodel::{
    base_url, default_pick, detect_binary, effort_level, efforts, header_map, inert_for,
    left_out_notice, pretty, probe_home, select, CHAT_FIRST, KEY_ENV,
};

pub struct Qwen;

static META: Meta = Meta {
    id: "qwen",
    name: "Qwen Code",
    aliases: &["qwen-code"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/QwenLM/qwen-code",
    provider_docs:
        "https://qwenlm.github.io/qwen-code-docs/en/users/configuration/model-providers/",
    alternative: None,
};

const SETTINGS: TempId = TempId("qwen-settings");
const SETTINGS_ENV: &str = "QWEN_CODE_SYSTEM_SETTINGS_PATH";

/// Qwen's reasoning ladder (`core/reasoning-effort.ts`): a model declaration with any
/// other level is invalid.
const LADDER: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// R61. Qwen Code 0.25.0 (`packages/cli/src/config/config.ts`, yargs): the options that
/// name an endpoint, a key, the auth type or a proxy. yargs also reads each hyphenated
/// option as camelCase, so `--openaiBaseUrl` is the same flag. They would beat the
/// `modelProviders` entries (and so the key reference) the plan writes.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Qwen Code 0.25.0 packages/cli/src/config/config.ts (yargs): openai-base-url, openai-api-key, auth-type, proxy",
    flags: &["--openai-base-url", "--openai-api-key", "--auth-type", "--proxy"],
    camel_case: true,
    ..Guard::none("")
};

impl Harness for Qwen {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe_home(probe, "QWEN_HOME", ".qwen");
        let settings = home.join("settings.json");
        let mut detection = detect_binary(probe, "qwen", vec![settings.clone()]);
        if !detection.installed || depth == Depth::Quick {
            return detection;
        }
        detection.extra = match probe.read_to_string(&settings) {
            None => json!({ "user_settings": "absent", "user_model_providers": null }),
            Some(text) => match serde_json::from_str::<Value>(&strip_comments(&text)) {
                Ok(doc) => json!({
                    "user_settings": "ok",
                    "user_model_providers": doc.get("modelProviders").cloned().unwrap_or(Value::Null),
                }),
                Err(_) => json!({ "user_settings": "unreadable", "user_model_providers": null }),
            },
        };
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// Initial range: 0.25.0, the release the module was run against
    /// (`docs/smoke/qwen.md`), bounded below the next minor. Widened by the canary
    /// (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.25.0, <0.26.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Overlay]
    }

    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the model Qwen Code starts on",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models /model lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning level of the default model (low, medium, high, xhigh, max)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let headers = shared.attribution_headers(META.id, cx.detection);

        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| CHAT_FIRST.to_vec(),
            &[("model", shared.choices.model.as_deref())],
        )?
        .require_any(META.name)?;
        let usable = &selection.picked;
        let (default, default_protocol, default_note) = default_pick(shared, &selection, META.id)?;

        let (effort, effort_note) = effort_level(shared, &LADDER, META.id);
        // Qwen sends a level only for a model that declares its levels, and a declaration
        // needs a default (below), so a pin the gateway published no such level for
        // cannot be sent. Said, not dropped silently.
        let pin_note = effort
            .as_deref()
            .filter(|level| !levels(default).contains(level))
            .map(|level| {
                notice(
                    NoticeLevel::Warning,
                    format!(
                        "effort {level} is not applied: {} does not publish that level, which Qwen Code needs to send one",
                        default.id
                    ),
                )
            });

        let mut openai: Vec<Value> = Vec::new();
        let mut anthropic: Vec<Value> = Vec::new();
        for (spec, protocol) in usable {
            let pin = (spec.id == default.id)
                .then_some(effort.as_deref())
                .flatten();
            let entry = render_model_entry(shared.gateway, spec, *protocol, &headers, pin);
            match protocol {
                Protocol::AnthropicMessages => anthropic.push(entry),
                Protocol::OpenAiChat | Protocol::OpenAiResponses => openai.push(entry),
            }
        }
        let mut providers = Map::new();
        if !openai.is_empty() {
            providers.insert("openai".into(), Value::Array(openai));
        }
        if !anthropic.is_empty() {
            providers.insert("anthropic".into(), Value::Array(anthropic));
        }
        let mut plan_notices = Vec::new();
        match cx
            .detection
            .extra
            .get("user_settings")
            .and_then(Value::as_str)
        {
            Some("unreadable") => plan_notices.push(notice(
                NoticeLevel::Warning,
                "your Qwen settings.json could not be read (is it valid JSON?), so the providers it defines are not available in this session",
            )),
            _ => {
                if let Some(Value::Object(theirs)) = cx.detection.extra.get("user_model_providers")
                {
                    merge_user_providers(&mut providers, theirs);
                }
            }
        }

        let selected = match default_protocol {
            Protocol::AnthropicMessages => "anthropic",
            Protocol::OpenAiChat | Protocol::OpenAiResponses => "openai",
        };
        let settings = json!({
            "modelProviders": providers,
            "security": { "auth": { "selectedType": selected } },
            "model": { "name": default.id },
        });

        let mut plan = LaunchPlan::new(program(cx.detection, "qwen"))
            .temp(SETTINGS, "settings.json", pretty(&settings))
            .env(KEY_ENV, EnvValue::Key)
            .env(SETTINGS_ENV, EnvValue::TempPath(SETTINGS))
            .args(cx.args.iter().cloned());
        let replaced: Vec<String> = [SETTINGS_ENV]
            .into_iter()
            .filter(|name| shared.env(name).is_some())
            .map(str::to_string)
            .collect();
        plan.notices
            .extend(override_notice(&replaced, "your environment"));
        plan.notices.extend(plan_notices);
        plan.notices.extend(default_note);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        plan.notices.extend(effort_note);
        plan.notices.extend(pin_note);
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let steps = vec![
            "Run Qwen Code through kenari: kenari qwen. It writes a temporary settings file (modelProviders for every Kenari model, the key by reference as envKey KENARI_API_KEY) and points QWEN_CODE_SYSTEM_SETTINGS_PATH at it, which Qwen reads above every other settings layer for that process only. Nothing is written to ~/.qwen.".to_string(),
            "That variable replaces the system settings path, so an administrator's /etc/qwen-code/settings.json does not apply to that session. modelProviders is replaced, not merged, by Qwen, so kenari adds your own entries from ~/.qwen/settings.json after Kenari's.".to_string(),
            format!(
                "By hand, in ~/.qwen/settings.json: {{\"modelProviders\": {{\"openai\": [{{\"id\": \"<id>\", \"name\": \"<id> (Kenari)\", \"baseUrl\": \"{}\", \"envKey\": \"KENARI_API_KEY\"}}]}}, \"security\": {{\"auth\": {{\"selectedType\": \"openai\"}}}}, \"model\": {{\"name\": \"<id>\"}}}}, then export KENARI_API_KEY. For Claude models use the \"anthropic\" group, with baseUrl {} (the root, without /v1).",
                base_url(cx.gateway, Protocol::OpenAiChat),
                base_url(cx.gateway, Protocol::AnthropicMessages),
            ),
            "Qwen cannot detect image or document input from a Kenari model id, so the generated entries set capabilities.vision and generationConfig.modalities from the catalog. Written by hand, add them or Qwen replaces attached images with text.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                (
                    "Qwen Code model providers".into(),
                    META.provider_docs.into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// One `modelProviders` entry. `pin` is the chosen effort, set on the default model only.
pub fn render_model_entry(
    gateway: &Gateway,
    spec: &ModelSpec,
    protocol: Protocol,
    headers: &[(String, String)],
    pin: Option<&str>,
) -> Value {
    let mut entry = Map::new();
    entry.insert("id".into(), json!(spec.id));
    entry.insert(
        "name".into(),
        json!(format!("{} (Kenari)", inert_for(META.id).display(spec))),
    );
    entry.insert("baseUrl".into(), json!(base_url(gateway, protocol)));
    entry.insert("envKey".into(), json!(KEY_ENV));
    match protocol {
        Protocol::OpenAiChat => {
            entry.insert("wireApi".into(), json!("chat-completions"));
        }
        Protocol::OpenAiResponses => {
            entry.insert("wireApi".into(), json!("responses"));
        }
        Protocol::AnthropicMessages => {}
    }

    // The level the declaration defaults to, which Qwen sends on every request: the
    // pin when the model has that level, else the gateway's own default (so sending it
    // changes nothing), else nothing is declared.
    let pin = pin.filter(|level| levels(spec).contains(level));
    let default_effort = pin.or_else(|| {
        let published = spec.reasoning.default.as_ref()?.as_str();
        levels(spec).into_iter().find(|level| *level == published)
    });
    let mut capabilities = Map::new();
    if !spec.input.is_empty() {
        capabilities.insert("vision".into(), json!(spec.accepts(Modality::Image)));
    }
    // `agent` is Qwen's "can run the tool loop", which its vision bridge reads to pick a
    // model that can take a whole turn. Unknown stays unwritten.
    if let Some(tools) = spec.tool_call {
        capabilities.insert("agent".into(), json!(tools));
    }
    if let Some(reasoning) = default_effort.and_then(|d| reasoning_capability(spec, protocol, d)) {
        capabilities.insert("reasoning".into(), reasoning);
    }
    if !capabilities.is_empty() {
        entry.insert("capabilities".into(), Value::Object(capabilities));
    }

    let mut generation = Map::new();
    if let Some(context) = spec.context {
        generation.insert("contextWindowSize".into(), json!(context));
    }
    if !spec.input.is_empty() {
        let mut modalities = Map::new();
        modalities.insert("image".into(), json!(spec.accepts(Modality::Image)));
        // `File` is Kenari reading an attached document for any model, which Qwen's
        // opt-in `pdf` input makes it send.
        modalities.insert(
            "pdf".into(),
            json!(spec.accepts(Modality::Pdf) || spec.accepts(Modality::File)),
        );
        for (modality, key) in [(Modality::Audio, "audio"), (Modality::Video, "video")] {
            if spec.accepts(modality) {
                modalities.insert(key.into(), json!(true));
            }
        }
        generation.insert("modalities".into(), Value::Object(modalities));
    }
    if let Some(max) = spec.max_output {
        generation.insert("samplingParams".into(), json!({ "max_tokens": max }));
    }
    if let Some(level) = pin {
        generation.insert("reasoning".into(), json!({ "effort": level }));
    }
    if let Some(custom) = header_map(headers) {
        generation.insert("customHeaders".into(), Value::Object(custom));
    }
    if !generation.is_empty() {
        entry.insert("generationConfig".into(), Value::Object(generation));
    }
    Value::Object(entry)
}

/// The levels the gateway published for `spec` that Qwen's ladder has, in published
/// order. Empty for a model whose levels are unknown (`None`), none (`Some([])`), or
/// all outside the ladder.
fn levels(spec: &ModelSpec) -> Vec<&str> {
    if spec.reasoning.supported == Some(false) {
        return Vec::new();
    }
    efforts(spec)
        .into_iter()
        .flatten()
        .map(|e| e.as_str())
        .filter(|e| LADDER.contains(e))
        .collect()
}

/// `capabilities.reasoning` for a model with levels. Qwen requires `defaultEffort` for
/// every profile except the toggle-only ones, and sends it, so it is an argument and
/// never a guess.
fn reasoning_capability(spec: &ModelSpec, protocol: Protocol, default: &str) -> Option<Value> {
    let efforts = levels(spec);
    if efforts.is_empty() {
        return None;
    }
    let profile = match protocol {
        Protocol::OpenAiChat => "openai-effort",
        Protocol::OpenAiResponses => "openai-reasoning",
        Protocol::AnthropicMessages => "anthropic-adaptive",
    };
    Some(json!({ "profile": profile, "efforts": efforts, "defaultEffort": default }))
}

/// Add the user's own `modelProviders` after Kenari's. An entry of theirs with the same
/// id and base URL as one of ours is dropped, so a hand-written Kenari entry does not
/// list a model twice.
fn merge_user_providers(ours: &mut Map<String, Value>, theirs: &Map<String, Value>) {
    for (provider, entries) in theirs {
        let Some(entries) = entries.as_array() else {
            continue;
        };
        let taken: BTreeSet<(String, String)> = ours
            .get(provider)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|e| Some((text(e, "id")?, text(e, "baseUrl")?)))
            .collect();
        let kept = entries
            .iter()
            .filter(|e| match (text(e, "id"), text(e, "baseUrl")) {
                (Some(id), Some(url)) => !taken.contains(&(id, url)),
                _ => true,
            });
        match ours.get_mut(provider).and_then(Value::as_array_mut) {
            Some(list) => list.extend(kept.cloned()),
            None => {
                ours.insert(provider.clone(), Value::Array(kept.cloned().collect()));
            }
        }
    }
}

fn text(entry: &Value, key: &str) -> Option<String> {
    entry.get(key)?.as_str().map(str::to_string)
}

/// `//` and `/* */` comments removed outside strings, for settings files written as
/// JSONC (Qwen reads them with a comment stripper, so users have them).
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = '\0';
                for next in chars.by_ref() {
                    if prev == '*' && next == '/' {
                        break;
                    }
                    prev = next;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests;
