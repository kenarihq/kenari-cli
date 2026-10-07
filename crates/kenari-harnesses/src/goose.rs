//! Goose. DESIGN.md §13: ShadowHome with an owned `custom_providers/kenari.json`.
//!
//! Goose finds custom providers as `*.json` files in `<config dir>/custom_providers/`.
//! The plan owns one file there (two when some models go over Messages) and starts Goose
//! with `GOOSE_PROVIDER` and `GOOSE_MODEL` pointing at it, so the user's own config,
//! providers, sessions and extensions are untouched: the config directory is a mirror of
//! the real one made of links (DESIGN.md §5.4) with the owned files added, and the key is
//! named by reference (`api_key_env`), so the one `EnvValue::Key` is `KENARI_API_KEY`.
//!
//! # Where the shadow goes
//!
//! `GOOSE_PATH_ROOT` relocates Goose's config, data and state as three siblings
//! (`<root>/config`, `<root>/data`, `<root>/state`, and `<root>/.agents`). That is exactly
//! one mirrored directory when the user already sets `GOOSE_PATH_ROOT`, and the plan then
//! mirrors that root. Without it Goose keeps the three apart (on Linux and macOS
//! `~/.config/goose`, `~/.local/share/goose` and `~/.local/state/goose`), and one
//! `ShadowSpec::real` cannot mirror three unrelated directories: a `GOOSE_PATH_ROOT`
//! shadow would start Goose with no sessions and no history. So on Linux and macOS the
//! plan moves only the config, through `XDG_CONFIG_HOME` (Goose derives its config dir
//! from it; verified with 1.53.0, `docs/smoke/goose.md`): the shadow mirrors the real
//! `$XDG_CONFIG_HOME` and sessions and logs stay where they are. On Windows Goose's
//! three directories sit under one `%APPDATA%\Block\goose`, which `GOOSE_PATH_ROOT`
//! mirrors; Goose's `~/.agents` (skills, plugins) is then not visible in the session, and
//! that case has not been run (no Windows host).
//!
//! The Env-only fallback needs no files and gives up the model list and metadata (see
//! [`Goose::guide`]).
//!
//! # Per model
//!
//! Goose's custom-provider schema has `context_limit` and `reasoning` and nothing for
//! images, output limit, tools or documents: image support comes from Goose's own
//! catalog by model name, and the output limit is Goose's default.
//!
//! | `ModelSpec` | Goose |
//! |---|---|
//! | `id` | `name` |
//! | `context` | `context_limit` |
//! | `reasoning` | `reasoning` |
//! | protocol | provider file: `kenari` (`engine: openai`, `base_url` ends in `/v1`) for Chat, `kenari-messages` (`engine: anthropic`, root URL) for Anthropic's models |
//! | attribution | provider `headers` |

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, ShadowContent,
    ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier, SMALL_OUTPUT,
};

use crate::common::{notice, override_notice, parse_version, program};
use crate::direct::{
    anthropic_owned, default_model, effort_level, listed, pick_protocol, unadvertised_effort,
    KEY_ENV,
};

pub struct Goose;

static META: Meta = Meta {
    id: "goose",
    name: "Goose",
    aliases: &[],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/aaif-goose/goose",
    provider_docs: "https://goose-docs.ai/docs/getting-started/providers/",
    alternative: None,
};

/// The provider ids, which are also the file names under `custom_providers/`.
const OPENAI_PROVIDER: &str = "kenari";
const MESSAGES_PROVIDER: &str = "kenari-messages";

/// `GOOSE_THINKING_EFFORT`'s values (Goose's provider docs).
const EFFORTS: [&str; 5] = ["off", "low", "medium", "high", "max"];

/// How the real config directory is reached and moved for one run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    /// `GOOSE_PATH_ROOT=<shadow of real>`: config is `<root>/config`.
    PathRoot { real: PathBuf },
    /// `XDG_CONFIG_HOME=<shadow of real>`: config is `<xdg config home>/goose`.
    XdgConfig { real: PathBuf },
}

impl Mode {
    fn of(os: Os, home: &Path, get: &dyn Fn(&str) -> Option<String>) -> Mode {
        let absolute = |name: &str| get(name).map(PathBuf::from).filter(|p| p.is_absolute());
        // Goose ignores a relative `GOOSE_PATH_ROOT` and so does this.
        if let Some(root) = absolute("GOOSE_PATH_ROOT") {
            return Mode::PathRoot { real: root };
        }
        match os {
            Os::Windows => Mode::PathRoot {
                real: absolute("APPDATA")
                    .unwrap_or_else(|| home.join("AppData").join("Roaming"))
                    .join("Block")
                    .join("goose"),
            },
            Os::Linux | Os::MacOs => Mode::XdgConfig {
                real: absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            },
        }
    }

    /// The variable that points Goose at the shadow.
    fn env_name(&self) -> &'static str {
        match self {
            Mode::PathRoot { .. } => "GOOSE_PATH_ROOT",
            Mode::XdgConfig { .. } => "XDG_CONFIG_HOME",
        }
    }

    fn real(&self) -> &Path {
        match self {
            Mode::PathRoot { real } | Mode::XdgConfig { real } => real,
        }
    }

    /// Goose's config directory below the mirrored one.
    fn config_rel(&self) -> &'static str {
        match self {
            Mode::PathRoot { .. } => "config",
            Mode::XdgConfig { .. } => "goose",
        }
    }

    /// The real Goose config directory, for `config.yaml` and `status`.
    fn config_dir(&self) -> PathBuf {
        self.real().join(self.config_rel())
    }
}

impl Harness for Goose {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Where the config lives is a function of the environment, which the launch
        // reads from its own snapshot, so Quick and Full agree.
        let mode = Mode::of(probe.os(), probe.home(), &|name| probe.env(name));
        let mut detection = Detection {
            config_paths: vec![mode.config_dir().join("config.yaml")],
            ..Detection::default()
        };
        let Some(binary) = probe.which("goose") else {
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
        ]
    }

    /// Initial range: 1.53.0, the release the module was run against
    /// (`docs/smoke/goose.md`), bounded below the next minor. Widened by the canary
    /// (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.53.0, <1.54.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::ShadowHome]
    }

    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the model Goose starts on",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models the provider lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "GOOSE_THINKING_EFFORT for the session (off, low, medium, high, max)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let headers = shared.attribution_headers(META.id, cx.detection);
        let mode = Mode::of(shared.os, shared.home, &|name| {
            shared.env(name).map(str::to_string)
        });

        let all = listed(shared);
        let usable: Vec<(&ModelSpec, Protocol)> = all
            .iter()
            .filter_map(|m| pick_protocol(m, &protocol_order(m)).map(|p| (*m, p)))
            .collect();
        let specs: Vec<&ModelSpec> = usable.iter().map(|(m, _)| *m).collect();
        let (default, default_note) = default_model(
            shared,
            &specs,
            META.id,
            "it publishes only the Responses API, and Goose's custom providers do not select it",
        )?;
        let default_protocol = usable
            .iter()
            .find(|(m, _)| m.id == default.id)
            .map(|(_, p)| *p)
            .expect("the default came from the usable list");

        let of = |protocol: Protocol| -> Vec<&ModelSpec> {
            usable
                .iter()
                .filter(|(_, p)| *p == protocol)
                .map(|(m, _)| *m)
                .collect()
        };
        let mut files = Vec::new();
        let chat = of(Protocol::OpenAiChat);
        let messages = of(Protocol::AnthropicMessages);
        for (name, display, protocol, models) in [
            (OPENAI_PROVIDER, "Kenari", Protocol::OpenAiChat, &chat),
            (
                MESSAGES_PROVIDER,
                "Kenari (Messages)",
                Protocol::AnthropicMessages,
                &messages,
            ),
        ] {
            if models.is_empty() {
                continue;
            }
            let provider =
                render_provider(shared.gateway, name, display, protocol, models, &headers);
            files.push(ShadowFile {
                rel: [
                    mode.config_rel(),
                    "custom_providers",
                    &format!("{name}.json"),
                ]
                .iter()
                .collect(),
                content: ShadowContent::Replace {
                    contents: serde_json::to_string_pretty(&provider).expect("plain JSON"),
                },
            });
        }

        let provider = match default_protocol {
            Protocol::AnthropicMessages => MESSAGES_PROVIDER,
            Protocol::OpenAiChat | Protocol::OpenAiResponses => OPENAI_PROVIDER,
        };
        let mut plan = LaunchPlan::new(program(cx.detection, "goose"))
            .args(cx.args.iter().cloned())
            .env(KEY_ENV, EnvValue::Key)
            .env("GOOSE_PROVIDER", EnvValue::Lit(provider.into()))
            .env("GOOSE_MODEL", EnvValue::Lit(default.id.clone()))
            .env(mode.env_name(), EnvValue::ShadowPath(ShadowId("home")));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: mode.real().to_path_buf(),
            files,
        });

        let (effort, effort_note) = effort_level(shared, &EFFORTS, META.id);
        let pin_note = effort
            .as_deref()
            .and_then(|level| unadvertised_effort(default, level));
        let mut replaced = vec!["GOOSE_PROVIDER", "GOOSE_MODEL"];
        if let Some(level) = effort {
            plan.env_set
                .push(("GOOSE_THINKING_EFFORT".into(), EnvValue::Lit(level)));
            replaced.push("GOOSE_THINKING_EFFORT");
        }
        let replaced: Vec<String> = replaced
            .into_iter()
            .filter(|name| shared.env(name).is_some())
            .map(str::to_string)
            .collect();
        plan.notices
            .extend(override_notice(&replaced, "your environment"));
        plan.notices.extend(default_note);
        plan.notices.extend(effort_note);
        plan.notices.extend(pin_note);

        let left_out = all.len() - usable.len();
        if left_out > 0 {
            plan.notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "{left_out} Kenari model(s) are not listed: they publish only the Responses API, which Goose's custom providers do not select"
                ),
            ));
        }
        // Only the default Windows layout hides it: a `GOOSE_PATH_ROOT` of the user's
        // already has `.agents` inside it.
        if matches!(mode, Mode::PathRoot { .. })
            && shared.os == Os::Windows
            && shared.env("GOOSE_PATH_ROOT").is_none()
        {
            plan.notices.push(notice(
                NoticeLevel::Warning,
                "on Windows Goose is moved as a whole for this session, so skills and plugins under ~/.agents are not visible in it",
            ));
        }
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = cx.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
        let steps = vec![
            "Run Goose through kenari: kenari goose. It adds a custom provider file (kenari, and kenari-messages for Claude models) to a mirror of your Goose config directory, with the key by reference (api_key_env KENARI_API_KEY), and starts Goose with GOOSE_PROVIDER and GOOSE_MODEL set. Your own config, sessions and extensions are unchanged.".to_string(),
            "Goose runs one provider at a time. kenari starts on kenari for most models and on kenari-messages when the default is one of Anthropic's models, so /model lists the models of that provider; the other is available through goose configure.".to_string(),
            "Without kenari, per process and with no files (no model list, no context or reasoning metadata, Chat Completions only):".to_string(),
            format!(
                "  GOOSE_PROVIDER=openai GOOSE_MODEL=<id> OPENAI_BASE_URL={chat} OPENAI_API_KEY=\"$KENARI_API_KEY\" goose session"
            ),
            format!(
                "Persistently, save the provider file as custom_providers/kenari.json in Goose's config directory: {{\"name\": \"kenari\", \"engine\": \"openai\", \"display_name\": \"Kenari\", \"api_key_env\": \"KENARI_API_KEY\", \"base_url\": \"{chat}\", \"dynamic_models\": false, \"models\": [{{\"name\": \"<id>\", \"context_limit\": 200000}}]}}. The desktop app lists it under Custom Providers."
            ),
            "Goose has no field for image or document support, so it decides images from its own model catalog by name.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                ("Goose providers".into(), META.provider_docs.into()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// Chat Completions for everything, Messages for Anthropic's own models. Responses is not
/// in the list: a custom provider selects it only through its base path, and a provider
/// that does would send every model there.
fn protocol_order(spec: &ModelSpec) -> Vec<Protocol> {
    if anthropic_owned(spec) {
        vec![Protocol::AnthropicMessages, Protocol::OpenAiChat]
    } else {
        vec![Protocol::OpenAiChat]
    }
}

/// One `custom_providers/<name>.json` for `protocol`, listing exactly `models`
/// (`dynamic_models: false`, so Goose does not add everything the gateway serves, image
/// and video models included). The base URL is Goose's: `/v1` for the openai engine,
/// which appends `chat/completions`, and the root for the anthropic engine, which
/// appends `v1/messages`.
pub fn render_provider(
    gateway: &Gateway,
    name: &str,
    display_name: &str,
    protocol: Protocol,
    models: &[&ModelSpec],
    headers: &[(String, String)],
) -> Value {
    let (engine, style) = match protocol {
        Protocol::AnthropicMessages => ("anthropic", UrlStyle::Root),
        Protocol::OpenAiChat | Protocol::OpenAiResponses => ("openai", UrlStyle::V1),
    };
    let mut provider = Map::new();
    provider.insert("name".into(), json!(name));
    provider.insert("engine".into(), json!(engine));
    provider.insert("display_name".into(), json!(display_name));
    provider.insert("api_key_env".into(), json!(KEY_ENV));
    provider.insert("base_url".into(), json!(gateway.base_url(protocol, style)));
    provider.insert("requires_auth".into(), json!(true));
    provider.insert("supports_streaming".into(), json!(true));
    provider.insert("dynamic_models".into(), json!(false));
    if !headers.is_empty() {
        let map: Map<String, Value> = headers
            .iter()
            .map(|(name, value)| (name.clone(), json!(value)))
            .collect();
        provider.insert("headers".into(), Value::Object(map));
    }
    provider.insert(
        "models".into(),
        Value::Array(models.iter().map(|m| render_model(m)).collect()),
    );
    Value::Object(provider)
}

/// One `models` entry (Goose's `ModelInfo`).
pub fn render_model(spec: &ModelSpec) -> Value {
    let mut model = Map::new();
    model.insert("name".into(), json!(spec.id));
    if let Some(context) = spec.context {
        model.insert("context_limit".into(), json!(context));
    }
    // The flag, or levels published when it is absent: either says the model reasons. A
    // flag that says no wins, and unknown stays off, which is Goose's default.
    let reasons = match spec.reasoning.supported {
        Some(flag) => flag,
        None => spec
            .reasoning
            .efforts
            .as_ref()
            .is_some_and(|e| !e.is_empty()),
    };
    if reasons {
        model.insert("reasoning".into(), json!(true));
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
