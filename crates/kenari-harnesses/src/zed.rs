//! Zed. DESIGN.md §13: PatchedFile `settings.json` `language_models.openai_compatible` and
//! `anthropic_compatible`, the key pasted into Zed.
//!
//! Read against Zed **1.23.x**: the repository at the commit of 2026-10-09 (stable 1.23.2 was
//! tagged 2026-10-07), `docs/src/ai/use-api-access.md`, `crates/language_models`,
//! `crates/settings_content`, `crates/paths`. Zed is a windowed editor that needs a GPU, so it
//! was **not run** here: nothing below was observed on a running Zed, and the tested range is
//! the release the source was read at (`docs/smoke/zed.md` says what was and was not checked).
//!
//! # What Zed reads
//!
//! `settings.json` (JSON with comments and trailing commas) in `~/.config/zed` on Linux and
//! macOS (`$FLATPAK_XDG_CONFIG_HOME` or `$XDG_CONFIG_HOME` first on Linux) and `%APPDATA%\Zed`
//! on Windows. A custom OpenAI-compatible endpoint is `language_models.openai_compatible.<id>`
//! with `api_url` and `available_models`; Zed does **not** ask the endpoint for its models
//! (`open_ai_compatible.rs` only uses `available_models`), so the catalog is rendered into the
//! file and `sync` refreshes it. An Anthropic-compatible one is
//! `language_models.anthropic_compatible.<id>`. Zed appends `/chat/completions` or
//! `/responses` to the first `api_url` (so `<origin>/v1`) and `/v1/messages` to the second (so
//! the origin). A model with `capabilities.chat_completions: false` goes to Responses. The
//! model fields are `name`, `display_name`, `max_tokens` (required: the context window),
//! `max_output_tokens`, `reasoning_effort` and `capabilities`; the capability booleans
//! (`tools`, `images`, `parallel_tool_calls`, `prompt_cache_key`; `tools`, `images`,
//! `prompt_caching`) are required when the object is present, so the renderer always writes all
//! of them. A provider id that is in both maps is read as the OpenAI one only
//! (`language_models.rs`), which is why the two ids differ.
//!
//! # The key
//!
//! Zed keeps a provider's key in the **system keychain** (entered in Settings, AI, LLM
//! Providers) or reads it from the environment variable named after the provider id:
//! `format!("{id}_API_KEY").to_case(Case::UpperSnake)` (`api_compatible.rs`), and a non-empty
//! variable beats the keychain. There is no key in `settings.json` ("Do not put API keys in
//! `settings.json`"), and `custom_headers` cannot carry it: Zed ignores an attempt to override
//! `Authorization` or any header it manages, and a provider with no key is not authenticated at
//! all, so its models are not offered. kenari cannot write the keychain, and a GUI app started
//! from a launcher does not see a shell's exports. So the only placement is **`Paste`**: the
//! plan writes no key anywhere, kenari shows the child key once on the terminal, and the person
//! pastes it into the provider's page, once per provider in use.
//!
//! The ids are `kenari-zed` and `kenari-zed-messages`, not `kenari`: the id is also the
//! variable's name, `kenari` would read `KENARI_API_KEY`, and a shell that exports the login key
//! for kenari itself would then hand that key to Zed ahead of the child key in the keychain
//! (`KENARI_ZED_API_KEY` and `KENARI_ZED_MESSAGES_API_KEY` are the variables of the two). A
//! single variable cannot serve both providers, which is why `Env` is not offered: the
//! placement names one variable.
//!
//! Pasting changes nothing in `settings.json`, so there is no drift to explain afterwards.
//!
//! # What is not written
//!
//! `agent.default_model` is the person's; the plan tells them how to pick a Kenari model. The
//! Anthropic models' `mode` (extended thinking) and `extra_beta_headers` are left at Zed's
//! defaults. `reasoning_effort` is set only for a model that says it reasons and has a level
//! Zed knows, preferring the catalog's own default.
//!
//! Volatile keys (M4-1): none known. Zed was not run (docs/smoke/zed.md), so this is read from its source, which
//! saves `settings.json` only when the person changes a setting in the UI.

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use kenari_plan::{
    Depth, Detection, Edit, Format, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, NoticeLevel, Op, OptionSchema, PasteKey, PlanError, Probe, SharedCx, Strategy,
    Tier, SMALL_OUTPUT,
};
use semver::{Version, VersionReq};
use serde_json::{json, Value};

use crate::common::{notice, parse_version};
use crate::gwmodel::{
    efforts, inert_for, left_out_notice, published, reasons, select, takes_images, CHAT_FIRST,
};
use crate::persist::{empty_list_notice, env, preset_options, refuse_placement};

pub struct Zed;

/// The ids of the two providers, which are also the names of their variables.
pub const OPENAI_ID: &str = "kenari-zed";
pub const MESSAGES_ID: &str = "kenari-zed-messages";

/// The context window written for a model that publishes none: Zed requires one.
pub const DEFAULT_CONTEXT: u64 = 128_000;

/// The reasoning levels Zed's settings accept, besides `none`.
const ZED_EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

static META: Meta = Meta {
    id: "zed",
    name: "Zed",
    aliases: &["zed-editor"],
    kind: Kind::App,
    lifecycle: Lifecycle::Active,
    tier: Tier::Two,
    homepage: "https://zed.dev/",
    provider_docs: "https://zed.dev/docs/ai/use-api-access",
    alternative: None,
    unsupported_reason: None,
};

/// The settings file, as Zed resolves it.
fn settings_path(os: Os, home: &Path, get: impl Fn(&str) -> Option<String>) -> PathBuf {
    match os {
        Os::Windows => get("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("Zed")
            .join("settings.json"),
        Os::MacOs => home.join(".config").join("zed").join("settings.json"),
        Os::Linux => get("FLATPAK_XDG_CONFIG_HOME")
            .or_else(|| get("XDG_CONFIG_HOME"))
            .filter(|p| crate::persist::is_absolute_for(os, p))
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("zed")
            .join("settings.json"),
    }
}

impl Harness for Zed {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let settings = settings_path(probe.os(), probe.home(), |name| env(probe, name));
        let mut detection = Detection {
            config_paths: vec![settings.clone()],
            ..Detection::default()
        };
        if let Some(binary) = ["zed", "zeditor", "zed-editor"]
            .iter()
            .find_map(|name| probe.which(name))
        {
            if let Some(output) = probe.output(&binary, &["--version"], SMALL_OUTPUT) {
                (detection.version, detection.version_raw) = parse_version(&output.text);
            }
            detection.installed = true;
            detection.binary = Some(binary);
        } else if probe.exists(&settings)
            || (probe.os() == Os::MacOs && probe.exists(Path::new("/Applications/Zed.app")))
        {
            detection.installed = true;
        }
        detection
    }

    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.23.0, <1.24.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::PatchedFile]
    }

    fn options(&self) -> OptionSchema {
        preset_options()
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Paste]
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        if !self.key_placements().contains(&cx.placement) {
            return Err(refuse_placement(META.name));
        }
        let shared = &cx.shared;
        let path = settings_path(shared.os, shared.home, |name| {
            shared.env(name).map(str::to_string)
        });
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_: &ModelSpec| CHAT_FIRST.to_vec(),
            &[],
        )?;
        let on_openai: Vec<_> = selection
            .picked
            .iter()
            .filter(|(_, p)| *p != Protocol::AnthropicMessages)
            .collect();
        let on_messages: Vec<_> = selection
            .picked
            .iter()
            .filter(|(_, p)| *p == Protocol::AnthropicMessages)
            .collect();

        let mut edits = Vec::new();
        let mut ids = Vec::new();
        if !on_openai.is_empty() {
            edits.push(Edit::Merge {
                pointer: format!("/language_models/openai_compatible/{OPENAI_ID}"),
                value: json!({
                    "api_url": shared.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1),
                    "available_models": on_openai
                        .iter()
                        .map(|(m, p)| openai_model(m, *p))
                        .collect::<Vec<_>>(),
                }),
            });
            ids.push(OPENAI_ID);
        }
        if !on_messages.is_empty() {
            edits.push(Edit::Merge {
                pointer: format!("/language_models/anthropic_compatible/{MESSAGES_ID}"),
                value: json!({
                    "api_url": shared.gateway.base_url(Protocol::AnthropicMessages, UrlStyle::Root),
                    "available_models": on_messages
                        .iter()
                        .map(|(m, _)| anthropic_model(m))
                        .collect::<Vec<_>>(),
                }),
            });
            ids.push(MESSAGES_ID);
        }

        let mut plan = InstallPlan::default();
        if edits.is_empty() {
            plan.notices.push(empty_list_notice(META.name));
        } else {
            plan.ops.push(Op::Patch {
                path,
                format: Format::Jsonc,
                edits,
                create_if_missing: true,
                volatile: Vec::new(),
            });
            let places = ids.join(" and ");
            let into = format!("Zed > Settings > AI > LLM Providers > {places} > API key");
            let once_each = if ids.len() > 1 {
                " (the same key in each: Zed keeps one key per provider)"
            } else {
                ""
            };
            plan.ops.push(Op::Instruct {
                steps: vec![format!("Paste the Kenari key into: {into}{once_each}")],
            });
            plan.paste = Some(PasteKey { into });
            plan.notices.push(notice(
                NoticeLevel::Info,
                "after the paste, pick a Kenari model in the Agent Panel's model selector, or set agent.default_model in settings.json",
            ));
            let unknown: Vec<&str> = selection
                .picked
                .iter()
                .filter(|(m, _)| published(m.context).is_none())
                .map(|(m, _)| m.id.as_str())
                .collect();
            if !unknown.is_empty() {
                plan.notices.push(notice(
                    NoticeLevel::Info,
                    format!(
                        "Zed needs a context window for every model and Kenari publishes none for {}, so {DEFAULT_CONTEXT} was written for {}",
                        shown_ids(&unknown),
                        if unknown.len() == 1 { "it" } else { "them" }
                    ),
                ));
            }
        }
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = cx.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
        let steps = vec![
            "Zed lists no model of an OpenAI-compatible endpoint by itself: put the models in settings.json (Zed: open settings, or ~/.config/zed/settings.json).".to_string(),
            format!(
                "  \"language_models\": {{ \"openai_compatible\": {{ \"{OPENAI_ID}\": {{ \"api_url\": \"{chat}\", \"available_models\": [{{ \"name\": \"glm-5-2\", \"display_name\": \"GLM 5.2\", \"max_tokens\": 200000, \"capabilities\": {{ \"tools\": true, \"images\": false, \"parallel_tool_calls\": false, \"prompt_cache_key\": false }} }}] }} }} }}"
            ),
            "Claude models can use Zed's Anthropic route: language_models.anthropic_compatible.<name> with api_url https://kenari.id (Zed adds /v1/messages) and capabilities { tools, images, prompt_caching }.".to_string(),
            format!(
                "Enter the key made for Zed (`kenari setup zed --persist` shows one, or use API Keys in the Kenari dashboard) in Settings > AI > LLM Providers > {OPENAI_ID} > API key. Zed keeps it in the system keychain; there is no key in settings.json. Or start Zed from a shell that exports {} (the variable is the provider name in upper case plus _API_KEY, and beats the keychain). Do not name the provider kenari: Zed would read KENARI_API_KEY, which is the variable kenari itself uses for your login key.",
                format!("{}_API_KEY", OPENAI_ID.replace('-', "_").to_uppercase())
            ),
            "kenari setup zed --persist writes the settings for you and shows a separate per-tool key once, for you to paste.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                ("Zed API access".into(), META.provider_docs.into()),
                (
                    "Zed LLM providers".into(),
                    "https://zed.dev/docs/ai/llm-providers".into(),
                ),
            ],
        }
    }
}

/// `a`, `b` and `c more`, short enough for a notice.
fn shown_ids(ids: &[&str]) -> String {
    const SHOWN: usize = 4;
    if ids.len() <= SHOWN {
        ids.join(", ")
    } else {
        format!("{} and {} more", ids[..SHOWN].join(", "), ids.len() - SHOWN)
    }
}

/// The fields every model of either provider shares.
fn model_head(spec: &ModelSpec) -> serde_json::Map<String, Value> {
    let mut model = serde_json::Map::new();
    model.insert("name".into(), json!(spec.id));
    model.insert(
        "display_name".into(),
        json!(inert_for(META.id).display(spec)),
    );
    model.insert(
        "max_tokens".into(),
        json!(published(spec.context).unwrap_or(DEFAULT_CONTEXT)),
    );
    if let Some(max) = published(spec.max_output) {
        model.insert("max_output_tokens".into(), json!(max));
    }
    model
}

/// One `openai_compatible` model, on Chat Completions or (`chat_completions: false`) Responses.
fn openai_model(spec: &ModelSpec, protocol: Protocol) -> Value {
    let mut model = model_head(spec);
    if let Some(level) = reasoning_effort(spec) {
        model.insert("reasoning_effort".into(), json!(level));
    }
    model.insert(
        "capabilities".into(),
        json!({
            "tools": spec.tool_call != Some(false),
            "images": takes_images(spec),
            "parallel_tool_calls": false,
            "prompt_cache_key": false,
            "chat_completions": protocol == Protocol::OpenAiChat,
            "interleaved_reasoning": false,
            "max_tokens_parameter": false,
        }),
    );
    Value::Object(model)
}

/// One `anthropic_compatible` model.
fn anthropic_model(spec: &ModelSpec) -> Value {
    let mut model = model_head(spec);
    model.insert(
        "capabilities".into(),
        json!({
            "tools": spec.tool_call != Some(false),
            "images": takes_images(spec),
            "prompt_caching": false,
        }),
    );
    Value::Object(model)
}

/// The level to pin for a model that reasons: the catalog's own default when Zed knows it, else
/// `medium`, else the first level the model lists that Zed knows. Nothing when the catalog says
/// the model does not reason or lists no level (Zed's own default then applies).
fn reasoning_effort(spec: &ModelSpec) -> Option<&str> {
    if reasons(spec) != Some(true) {
        return None;
    }
    let listed = efforts(spec)?;
    let known = |level: &str| ZED_EFFORTS.contains(&level);
    let offered = |level: &str| listed.iter().any(|e| e.as_str() == level);
    if let Some(default) = spec.reasoning.default.as_ref().map(|e| e.as_str()) {
        if known(default) && offered(default) {
            return ZED_EFFORTS.iter().copied().find(|l| *l == default);
        }
    }
    if offered("medium") {
        return Some("medium");
    }
    listed
        .iter()
        .map(|e| e.as_str())
        .find(|l| known(l))
        .and_then(|l| ZED_EFFORTS.iter().copied().find(|k| *k == l))
}

#[cfg(test)]
mod tests;
