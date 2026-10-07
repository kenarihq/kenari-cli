//! Hermes Agent. DESIGN.md §13: ShadowHome over `HERMES_HOME` with a merged
//! `config.yaml`, plus the key in the environment.
//!
//! Hermes keeps everything (config, sessions, skills, its `.env`) under one directory,
//! `HERMES_HOME` (default `~/.hermes`, `%LOCALAPPDATA%\hermes` on Windows). Its
//! `config.yaml` may define named custom providers under `providers:`; one of them named by
//! `model.provider` is what a session runs on. The plan redirects `HERMES_HOME` to a
//! shadow home that mirrors the real one with symlinks, except `config.yaml`, which is the
//! user's file (parsed) with the Kenari provider and model merged in, so sessions, skills
//! and MCP config keep working and nothing is written to `~/.hermes` (DESIGN.md §5.4).
//!
//! # The key
//!
//! A provider names its key variable with `key_env`, so the config holds
//! `key_env: KENARI_API_KEY` and the plan sets `KENARI_API_KEY` to the Kenari key
//! (`EnvValue::Key`), the one variable the harness reads it from. The key is never written
//! into the config.
//!
//! # Providers and protocols
//!
//! One provider carries one transport, so models are grouped by the protocol they are
//! reached over, the best-supported first: `chat_completions` (provider `kenari`, base
//! `…/v1`), then `anthropic_messages` (`kenari-messages`, base is the gateway root: the
//! Anthropic SDK appends `/v1/messages`), then `codex_responses` (`kenari-responses`,
//! `…/v1`). Nearly every model speaks Chat, so the other two providers appear only for a
//! model that lacks it. The chosen model's provider is `model.provider`.
//!
//! The `model:` block is replaced whole, not merged: Hermes resolves `model.base_url`,
//! `model.api_key` and `model.supports_vision` ahead of the provider's own, so keys left
//! over from the user's previous setup would send the session elsewhere.

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
    ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier, SMALL_OUTPUT,
};

use crate::common::{notice, override_notice, parse_version, program};
use crate::modelmap::{effort_use, pick_protocol, required_model, vision, with_extras, EffortUse};

pub struct Hermes;

static META: Meta = Meta {
    id: "hermes",
    name: "Hermes Agent",
    aliases: &["hermes-agent"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/NousResearch/hermes-agent",
    provider_docs: "https://hermes-agent.nousresearch.com/docs/integrations/providers",
    alternative: None,
};

/// Best-supported first. Chat is Hermes's default and what every Kenari model speaks.
const PROTOCOL_ORDER: [Protocol; 3] = [
    Protocol::OpenAiChat,
    Protocol::AnthropicMessages,
    Protocol::OpenAiResponses,
];

/// The variable a Hermes provider reads its key from.
const KEY_ENV: &str = "KENARI_API_KEY";

/// Variables that choose a provider or model for the process, ahead of `config.yaml`.
const OVERRIDES: [&str; 3] = [
    "HERMES_INFERENCE_PROVIDER",
    "HERMES_INFERENCE_MODEL",
    "HERMES_MODEL",
];

/// How a `providers:` entry for one protocol looks.
struct Route {
    protocol: Protocol,
    id: &'static str,
    name: &'static str,
    transport: &'static str,
    style: UrlStyle,
}

const ROUTES: [Route; 3] = [
    Route {
        protocol: Protocol::OpenAiChat,
        id: "kenari",
        name: "Kenari",
        transport: "chat_completions",
        style: UrlStyle::V1,
    },
    Route {
        protocol: Protocol::AnthropicMessages,
        id: "kenari-messages",
        name: "Kenari (Messages)",
        transport: "anthropic_messages",
        style: UrlStyle::Root,
    },
    Route {
        protocol: Protocol::OpenAiResponses,
        id: "kenari-responses",
        name: "Kenari (Responses)",
        transport: "codex_responses",
        style: UrlStyle::V1,
    },
];

fn route(protocol: Protocol) -> &'static Route {
    ROUTES
        .iter()
        .find(|r| r.protocol == protocol)
        .expect("every protocol has a route")
}

/// Where Hermes keeps its state: `HERMES_HOME`, else `~/.hermes` (plus
/// `HERMES_DATA_DIR_SUFFIX`), else `%LOCALAPPDATA%\hermes` on Windows. A leading `~` in
/// `HERMES_HOME` is the home directory, as Hermes expands it.
fn hermes_home(env: &dyn Fn(&str) -> Option<String>, home: &Path, os: Os) -> PathBuf {
    if let Some(dir) = env("HERMES_HOME").filter(|d| !d.trim().is_empty()) {
        let dir = dir.trim();
        return match dir.strip_prefix('~') {
            Some("") => home.to_path_buf(),
            Some(rest) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
            _ => PathBuf::from(dir),
        };
    }
    let suffix = env("HERMES_DATA_DIR_SUFFIX").unwrap_or_default();
    if os == Os::Windows {
        let base = env("LOCALAPPDATA")
            .filter(|d| !d.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        return base.join(format!("hermes{suffix}"));
    }
    home.join(format!(".hermes{suffix}"))
}

impl Harness for Hermes {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Nothing beyond the binary and its version decides a launch, so Quick and Full
        // are the same.
        let env = |name: &str| probe.env(name);
        let dir = hermes_home(&env, probe.home(), probe.os());
        let mut detection = Detection {
            config_paths: vec![dir.join("config.yaml"), dir.join(".env")],
            ..Detection::default()
        };
        let Some(binary) = probe.which("hermes") else {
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

    /// Hermes releases are dated (`2026.9.24`); the range is one calendar month of them,
    /// from the release the module was written and smoke-tested against
    /// (docs/smoke/hermes.md). The canary widens it.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2026.9.24, <2026.10.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::ShadowHome]
    }

    /// Hermes has no use for a small model (its auxiliary models are chosen inside the
    /// app), so `small_model` is not accepted under `[harness.hermes]`.
    fn options(&self) -> OptionSchema {
        let all = OptionSchema::default_models();
        OptionSchema {
            specs: all
                .specs
                .into_iter()
                .filter(|s: &OptionSpec| {
                    s.key != "small_model" && !matches!(s.kind, OptionValueKind::Role { .. })
                })
                .collect(),
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let main = required_model(shared, META.id, META.name)?;
        let main_route = pick_protocol(main, &PROTOCOL_ORDER).map(route).ok_or_else(|| {
            PlanError::Invalid(format!(
                "{} is not served over a protocol Hermes speaks (chat, messages or responses). Choose another model: kenari models",
                main.id
            ))
        })?;

        // Models grouped by the route they take, catalog order kept.
        let listed = with_extras(shared.models(), &[main]);
        let mut edits = Vec::new();
        for r in &ROUTES {
            let models: Vec<&ModelSpec> = listed
                .iter()
                .copied()
                .filter(|m| {
                    pick_protocol(m, &PROTOCOL_ORDER).map(|p| p == r.protocol) == Some(true)
                })
                .collect();
            if models.is_empty() {
                continue;
            }
            let default = (r.protocol == main_route.protocol).then_some(main.id.as_str());
            edits.push(Edit::Set {
                pointer: format!("/providers/{}", r.id),
                value: render_provider(r, shared.gateway, &models, default, &headers(cx)),
            });
        }
        edits.push(Edit::Set {
            pointer: "/model".into(),
            value: json!({ "provider": main_route.id, "default": main.id }),
        });
        let mut plan = LaunchPlan::new(program(cx.detection, "hermes"));
        if let Some(effort) = &shared.choices.effort {
            match effort_use(main, effort) {
                EffortUse::Unsupported(text) => {
                    plan.notices.push(notice(NoticeLevel::Warning, text));
                }
                used => {
                    edits.push(Edit::Merge {
                        pointer: "/agent".into(),
                        value: json!({ "reasoning_effort": effort.as_str() }),
                    });
                    if let EffortUse::Adjusted(text) = used {
                        plan.notices.push(notice(NoticeLevel::Warning, text));
                    }
                }
            }
        }

        let env = |name: &str| shared.env(name).map(str::to_string);
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: hermes_home(&env, shared.home, shared.os),
            files: vec![ShadowFile {
                rel: PathBuf::from("config.yaml"),
                content: ShadowContent::Merge {
                    format: Format::Yaml,
                    edits,
                },
            }],
        });
        plan = plan
            .env(KEY_ENV, EnvValue::Key)
            .env("HERMES_HOME", EnvValue::ShadowPath(ShadowId("home")));
        for name in OVERRIDES {
            plan = plan.unset(name);
        }
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));

        let conflicts: Vec<String> = OVERRIDES
            .iter()
            .filter(|name| shared.env(name).is_some())
            .map(|name| name.to_string())
            .collect();
        plan.notices
            .extend(override_notice(&conflicts, "your environment"));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = cx.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
        let model = cx
            .choices
            .model
            .clone()
            .unwrap_or_else(|| "glm-5-2".to_string());
        Guide {
            steps: vec![
                "Create an API key under API Keys in the Kenari dashboard and export it where Hermes runs: export KENARI_API_KEY=kn-...".into(),
                format!(
                    "Add Kenari as a named provider in ~/.hermes/config.yaml and select it:\n\nproviders:\n  kenari:\n    name: Kenari\n    api: {base}\n    key_env: KENARI_API_KEY\n    transport: chat_completions\n    models:\n      {model}:\n        context_length: 200000\n        supports_vision: true\nmodel:\n  provider: kenari\n  default: {model}"
                ),
                "Hermes does not infer image support from Kenari's model list. Set supports_vision per model (as above), or images are described by its vision_analyze tool instead of seen by the model. Context length is also read from the list, but a value in config.yaml wins.".into(),
                "For a model that is only served over Messages, add a second entry with transport: anthropic_messages and api: the gateway root (no /v1: the Anthropic client adds it).".into(),
                "`kenari hermes` does this per session: it mirrors ~/.hermes into a temporary home, writes the provider and the models' limits into that copy of config.yaml, and sets KENARI_API_KEY for the process. Your own config.yaml is not touched.".into(),
            ],
            links: vec![
                (
                    "Hermes: custom providers".into(),
                    "https://hermes-agent.nousresearch.com/docs/integrations/providers".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

fn headers(cx: &LaunchCx<'_>) -> Vec<(String, String)> {
    cx.shared.attribution_headers(META.id, cx.detection)
}

/// One `providers.<id>` entry: the endpoint, the key's variable, the transport, and the
/// per-model metadata of `models`.
fn render_provider(
    route: &Route,
    gateway: &Gateway,
    models: &[&ModelSpec],
    default: Option<&str>,
    headers: &[(String, String)],
) -> Value {
    let mut entry = Map::new();
    entry.insert("name".into(), json!(route.name));
    entry.insert(
        "api".into(),
        json!(gateway.base_url(route.protocol, route.style)),
    );
    entry.insert("key_env".into(), json!(KEY_ENV));
    entry.insert("transport".into(), json!(route.transport));
    if let Some(id) = default {
        entry.insert("default_model".into(), json!(id));
    }
    if !headers.is_empty() {
        let map: Map<String, Value> = headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        entry.insert("extra_headers".into(), Value::Object(map));
    }
    let rendered: Map<String, Value> = models
        .iter()
        .map(|m| (m.id.clone(), render_model(m)))
        .collect();
    entry.insert("models".into(), Value::Object(rendered));
    Value::Object(entry)
}

/// The Hermes per-model entry (`providers.<id>.models.<model>`).
///
/// | `ModelSpec` | key |
/// |---|---|
/// | `context` | `context_length` |
/// | `input` has Image | `supports_vision` |
/// | `reasoning.supported` | `supports_reasoning` |
/// | `tool_call` | `supports_tools` |
///
/// Written only when the gateway published the fact. `max_output` has no key: Hermes no
/// longer reads an output limit from config, and sends the server's default. Reasoning
/// levels are one session-wide setting (`agent.reasoning_effort`), not per model. A PDF
/// goes through Hermes's own document extraction whatever the model, so `Pdf` and `File`
/// have no key either.
pub(crate) fn render_model(spec: &ModelSpec) -> Value {
    let mut entry = Map::new();
    if let Some(context) = spec.context {
        entry.insert("context_length".into(), json!(context));
    }
    if let Some(v) = vision(spec) {
        entry.insert("supports_vision".into(), json!(v));
    }
    if let Some(v) = spec.reasoning.supported {
        entry.insert("supports_reasoning".into(), json!(v));
    }
    if let Some(v) = spec.tool_call {
        entry.insert("supports_tools".into(), json!(v));
    }
    Value::Object(entry)
}

#[cfg(test)]
mod tests;
