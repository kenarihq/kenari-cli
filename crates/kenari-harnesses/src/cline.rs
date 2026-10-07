//! Cline CLI. DESIGN.md §13: Env `CLINE_PROVIDER_SETTINGS_PATH` pointing at a generated
//! `providers.json`.
//!
//! Cline 3.x keeps its provider settings in one file, `~/.cline/data/settings/providers.json`,
//! shared by the VS Code extension and the CLI. `CLINE_PROVIDER_SETTINGS_PATH` names the
//! file to read instead, so a launch writes a per-process one with a single provider,
//! `kenari`, which Cline already knows as an OpenAI-compatible provider, and nothing is
//! written to `~/.cline`. Only the Kenari provider exists for that session: the user's other
//! providers and keys are not visible to it, which is also why nothing of theirs can be sent
//! to Kenari.
//!
//! # The key
//!
//! Cline's settings hold the key literally (`apiKey`), and `cline auth -k` would put it on a
//! command line, which the key never is (DESIGN.md §8). The file is a launch temp file:
//! `apiKey` is `KEY_PLACEHOLDER`, the executor substitutes the key when it writes the file
//! (0600, inside the 0700 per-process run dir) and deletes it when the session ends.
//! Cline itself rewrites that file while it runs, keeping the key in it. No environment
//! variable carries the key, so the plan has no `EnvValue::Key`.
//!
//! # The hub
//!
//! Cline starts a background "hub" daemon on a fixed port the first time it runs, and every
//! later `cline` reuses it. Provider settings are resolved by the hub from the environment
//! it was *started* with, so with a hub already running, `CLINE_PROVIDER_SETTINGS_PATH` is
//! silently ignored and the session runs on whatever provider that hub knows (observed with
//! 3.0.69, docs/smoke/cline.md); a hub started by an earlier `kenari cline` would point at a
//! settings file that no longer exists. `CLINE_SESSION_BACKEND_MODE=local` makes the
//! session run in-process without the hub (and starts none), so the plan sets it.
//!
//! # What the settings carry
//!
//! One provider entry holds one model, so the renderer writes the chosen model only; the
//! rest of the catalog is reachable with `/model`. See [`render_settings`] for the mapping
//! and for which fields were seen to change what Cline sends.

use kenari_core::endpoint::Gateway;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, PlanError, Probe, SharedCx, Strategy, TempId, Tier,
    KEY_PLACEHOLDER, SMALL_OUTPUT,
};

use crate::common::{notice, override_notice, parse_version, program};
use crate::modelmap::{
    effort_use, pick_protocol, required_model, rfc3339_millis, vision, EffortUse,
};

pub struct Cline;

static META: Meta = Meta {
    id: "cline",
    name: "Cline CLI",
    aliases: &["cline-cli"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://cline.bot",
    provider_docs: "https://github.com/cline/cline/blob/main/docs/cli/cli-reference.mdx",
    alternative: None,
};

const SETTINGS: TempId = TempId("cline-providers");

/// The id the provider is stored and selected under (`-P kenari`).
const PROVIDER_ID: &str = "kenari";

/// Variables that choose a provider or model for the process.
const OVERRIDES: [&str; 2] = ["CLINE_PROVIDER", "CLINE_MODEL"];

impl Harness for Cline {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Quick and Full are the same: nothing but the binary and its version decides a
        // launch.
        let home = probe.home();
        let mut detection = Detection {
            config_paths: vec![home.join(".cline/data/settings/providers.json")],
            ..Detection::default()
        };
        let Some(binary) = probe.which("cline") else {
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
        &[kenari_core::Protocol::OpenAiChat]
    }

    /// The CLI release the module was written and smoke-tested against (npm `cline`
    /// 3.0.69, docs/smoke/cline.md). The canary widens the range.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=3.0.69, <3.1.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env]
    }

    /// Cline has one model per session and no small one, so `small_model` is not
    /// accepted under `[harness.cline]`.
    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: OptionSchema::default_models()
                .specs
                .into_iter()
                .filter(|s: &OptionSpec| s.key != "small_model")
                .collect(),
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let main = required_model(shared, META.id, META.name)?;
        if pick_protocol(main, &[Protocol::OpenAiChat]).is_none() {
            return Err(PlanError::Invalid(format!(
                "{} is not served over OpenAI Chat, which Cline uses for Kenari. Choose another model: kenari models",
                main.id
            )));
        }
        let headers = shared.attribution_headers(META.id, cx.detection);
        let mut warning = None;
        let effort = match &shared.choices.effort {
            Some(e) => match effort_use(main, e) {
                EffortUse::Unsupported(text) => {
                    warning = Some(text);
                    None
                }
                EffortUse::Adjusted(text) => {
                    warning = Some(text);
                    Some(e.as_str())
                }
                EffortUse::Send => Some(e.as_str()),
            },
            None => None,
        };
        let settings = render_settings(main, shared.gateway, &headers, effort, shared.now);

        let mut plan = LaunchPlan::new(program(cx.detection, "cline"))
            .temp(SETTINGS, "providers.json", pretty(&settings))
            .env("CLINE_PROVIDER_SETTINGS_PATH", EnvValue::TempPath(SETTINGS))
            .env_lit("CLINE_SESSION_BACKEND_MODE", "local")
            .arg("-P")
            .arg(PROVIDER_ID)
            .arg("-m")
            .arg(&main.id);
        for name in OVERRIDES {
            plan = plan.unset(name);
        }
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));

        if let Some(text) = warning {
            plan.notices.push(notice(NoticeLevel::Warning, text));
        }
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Cline runs in local session mode with Kenari as its only provider: its background hub and your other providers are not used in this session",
        ));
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
                "Cline already lists Kenari as a provider, but its built-in model list is a snapshot from the last Cline release, so recent Kenari models are missing from it. Create an API key under API Keys in the Kenari dashboard.".into(),
                format!(
                    "Configure it with Cline's own command (this writes the key in plain text to ~/.cline/data/settings/providers.json, shared with the Cline extension, and puts it on the command line while it runs):\n\ncline auth kenari -k kn-... -m {model}"
                ),
                format!(
                    "Or edit that file yourself, so the key never appears on a command line: under providers.kenari.settings set provider \"kenari\", apiKey, model \"{model}\" and baseUrl \"{base}\"."
                ),
                "Cline starts a background hub on first use and resolves provider settings from the environment the hub was started with. If you point CLINE_PROVIDER_SETTINGS_PATH at another file while a hub is running, it is ignored; set CLINE_SESSION_BACKEND_MODE=local to run without the hub.".into(),
                "`kenari cline --model <id>` does this per session without touching ~/.cline: it writes a one-provider settings file (with your key, 0600) into a temporary directory, points Cline at it, runs without the hub, and deletes the file when Cline exits.".into(),
            ],
            links: vec![
                (
                    "Cline CLI reference".into(),
                    "https://github.com/cline/cline/blob/main/docs/cli/cli-reference.mdx".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The `providers.json` of one Cline session.
///
/// The per-model fields come from `spec`:
///
/// | `ModelSpec` | settings key | seen on the wire (3.0.69, local mode) |
/// |---|---|---|
/// | `id` | `model` | yes: the request's `model` |
/// | gateway | `baseUrl` | yes: the request goes there |
/// | key | `apiKey` | yes: `Authorization: Bearer` |
/// | attribution | `headers` | yes: `X-Kenari-Client` is sent |
/// | effort pin | `reasoning.effort` | yes: `reasoning_effort` in the body |
/// | `context` | `contextWindow` | no observable effect in a one-shot run |
/// | `max_output` | `maxTokens` | no: `max_tokens` came from Cline's own catalog or its 32000 default |
/// | `tool_call` | `capabilities: tools` | no |
/// | `reasoning.supported` | `capabilities: reasoning` | no |
/// | `input` has Image | `capabilities: vision` | no: images are attached whatever it says |
///
/// The unobserved fields are still written: they are the documented schema, and a Cline
/// release that reads them gets the right values. A capability name outside Cline's list
/// (`reasoning`, `tools`, `vision`, `prompt-cache`, `streaming`, `computer-use`, `oauth`,
/// `popular`) makes Cline reject the whole file and fall back to its own account login, so
/// only those three are ever written. Keys whose fact the gateway did not publish are left
/// out (the tri-state rule): `capabilities` lists `tools` unless `tool_call` is `false`,
/// because that is what Cline assumes for Kenari anyway, and `reasoning` and `vision` only
/// when published as true.
pub(crate) fn render_settings(
    spec: &ModelSpec,
    gateway: &Gateway,
    headers: &[(String, String)],
    effort: Option<&str>,
    now: i64,
) -> Value {
    let mut settings = Map::new();
    settings.insert("provider".into(), json!(PROVIDER_ID));
    settings.insert("apiKey".into(), json!(KEY_PLACEHOLDER));
    settings.insert("model".into(), json!(spec.id));
    settings.insert(
        "baseUrl".into(),
        json!(gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1)),
    );
    if !headers.is_empty() {
        let map: Map<String, Value> = headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        settings.insert("headers".into(), Value::Object(map));
    }
    if let Some(max_output) = spec.max_output {
        settings.insert("maxTokens".into(), json!(max_output));
    }
    if let Some(context) = spec.context {
        settings.insert("contextWindow".into(), json!(context));
    }
    let mut capabilities = Vec::new();
    if spec.tool_call != Some(false) {
        capabilities.push("tools");
    }
    if spec.reasoning.supported == Some(true) {
        capabilities.push("reasoning");
    }
    if vision(spec) == Some(true) {
        capabilities.push("vision");
    }
    settings.insert("capabilities".into(), json!(capabilities));
    if let Some(effort) = effort {
        settings.insert(
            "reasoning".into(),
            json!({ "enabled": true, "effort": effort }),
        );
    }
    json!({
        "version": 1,
        "lastUsedProvider": PROVIDER_ID,
        "providers": {
            PROVIDER_ID: {
                "settings": Value::Object(settings),
                "updatedAt": rfc3339_millis(now),
                "tokenSource": "manual",
            }
        }
    })
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("a JSON value always serializes") + "\n"
}

#[cfg(test)]
mod tests;
