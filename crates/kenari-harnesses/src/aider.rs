//! Aider. DESIGN.md §13: Env plus Flags (`--model`, `--model-metadata-file`,
//! `--weak-model`), no router, nothing written to the user's files.
//!
//! Aider talks to any OpenAI-compatible endpoint through litellm: `OPENAI_API_BASE`,
//! `OPENAI_API_KEY` and a model named `openai/<id>` (aider docs, `llms/openai-compat`).
//! It never lists `/v1/models` for such an endpoint, so everything it should know about a
//! model (context window, output limit, image and PDF input) comes from a generated
//! litellm-schema metadata file passed with `--model-metadata-file`.
//!
//! # The key
//!
//! Aider reads the key from `OPENAI_API_KEY`, and Aider's own option for it,
//! `--openai-api-key`, has the environment variable `AIDER_OPENAI_API_KEY`. A key on the
//! command line is never allowed, so the plan sets both variables to the Kenari key
//! (`EnvValue::Key`) and does not set `KENARI_API_KEY`, which Aider never looks at. Those two
//! are the only `EnvValue::Key`s in the plan, and they are the one key.
//!
//! The second variable matters because of the order Aider applies its sources in: the
//! process environment, then `.env` files (home, git root, cwd), which override it, then the
//! option values (from flags, `AIDER_*` variables and `.aider.conf.yml`), which override the
//! environment variable of the same name again. So a project `.env` holding the user's
//! OpenAI key, or a config file with `openai-api-key:`, would silently win and send that key
//! to Kenari. `AIDER_OPENAI_API_KEY` beats a config file, and a generated `--env-file`, the
//! last `.env` Aider loads, repeats both variables and the base URL so Kenari's values also
//! beat any `.env` (docs/smoke/aider.md shows the manual setup losing to a `.env` and
//! to a config file, and this plan winning). The env file is a launch temp file (0600 inside
//! the 0700 per-process run dir, deleted when the session ends) holding `KEY_PLACEHOLDER`.
//! The base URL is also passed as `--openai-api-base`, which beats everything else.

use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, TempId, Tier, KEY_PLACEHOLDER, SMALL_OUTPUT,
};

use crate::common::{notice, override_notice, parse_version, program};
use crate::modelmap::{
    effort_use, native_pdf, not_in_catalog, pick_protocol, required_model, vision, with_extras,
    EffortUse,
};

pub struct Aider;

static META: Meta = Meta {
    id: "aider",
    name: "Aider",
    aliases: &["aider-chat"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Maintenance,
    tier: Tier::One,
    homepage: "https://aider.chat",
    provider_docs: "https://aider.chat/docs/llms/openai-compat.html",
    alternative: None,
};

const METADATA: TempId = TempId("aider-metadata");
const SETTINGS: TempId = TempId("aider-settings");
const ENV_FILE: TempId = TempId("aider-env");

/// What litellm calls the provider of a model named `openai/<id>`.
const LITELLM_PROVIDER: &str = "openai";

impl Harness for Aider {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Nothing beyond the binary and its version decides a launch, so Quick and Full
        // are the same.
        let home = probe.home();
        let mut detection = Detection {
            config_paths: vec![
                home.join(".aider.conf.yml"),
                home.join(".env"),
                home.join(".aider.model.settings.yml"),
                home.join(".aider.model.metadata.json"),
            ],
            ..Detection::default()
        };
        let Some(binary) = probe.which("aider") else {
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

    /// aider-chat 0.86.2 (PyPI, 2026-02-12) is the version the module was written and
    /// smoke-tested against (docs/smoke/aider.md). The canary widens the range.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.86.0, <0.87.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Flags]
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let main = required_model(shared, META.id, META.name)?;
        ensure_chat(main)?;
        let small = match shared.choices.small_model.as_deref() {
            Some(id) => {
                let spec = shared.model(id).ok_or_else(|| not_in_catalog(id))?;
                ensure_chat(spec)?;
                Some(spec)
            }
            None => None,
        };

        let mut extra = vec![main];
        extra.extend(small);
        let listed: Vec<&ModelSpec> = with_extras(shared.models(), &extra)
            .into_iter()
            .filter(|m| pick_protocol(m, &[Protocol::OpenAiChat]).is_some())
            .collect();
        let metadata = render_metadata(&listed);

        let base = shared.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
        let mut plan = LaunchPlan::new(program(cx.detection, "aider"))
            .temp(
                METADATA,
                "model-metadata.json",
                pretty(&Value::Object(metadata)),
            )
            .temp(ENV_FILE, "aider.env", env_file(&base))
            .env("OPENAI_API_BASE", EnvValue::Lit(base.clone()))
            .env("OPENAI_API_KEY", EnvValue::Key)
            .env("AIDER_OPENAI_API_KEY", EnvValue::Key)
            .env("AIDER_OPENAI_API_BASE", EnvValue::Lit(base.clone()));
        // The user's organization id would be sent to Kenari as OpenAI-Organization.
        for name in ["OPENAI_ORGANIZATION", "OPENAI_ORG_ID"] {
            plan = plan.unset(name);
        }

        plan = plan
            .arg("--model")
            .arg(format!("openai/{}", main.id))
            .arg("--model-metadata-file");
        plan.args.push(Arg::TempPath(METADATA));
        plan = plan.arg("--env-file");
        plan.args.push(Arg::TempPath(ENV_FILE));
        plan = plan.arg("--openai-api-base").arg(base);
        if let Some(small) = small {
            plan = plan.arg("--weak-model").arg(format!("openai/{}", small.id));
        }

        let headers = shared.attribution_headers(META.id, cx.detection);
        if !headers.is_empty() {
            plan = plan.temp(SETTINGS, "model-settings.yml", pretty(&settings(&headers)));
            plan = plan.arg("--model-settings-file");
            plan.args.push(Arg::TempPath(SETTINGS));
        }

        if let Some(effort) = &shared.choices.effort {
            let used = effort_use(main, effort);
            if let EffortUse::Unsupported(text) = &used {
                plan.notices
                    .push(notice(NoticeLevel::Warning, text.clone()));
            } else {
                // Aider only forwards `--reasoning-effort` for models it knows accept it,
                // and a generic OpenAI-compatible model is not one of them.
                plan = plan
                    .arg("--reasoning-effort")
                    .arg(effort.as_str())
                    .arg("--no-check-model-accepts-settings");
                if let EffortUse::Adjusted(text) = used {
                    plan.notices.push(notice(NoticeLevel::Warning, text));
                }
            }
        }
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));

        let conflicts: Vec<String> = [
            "OPENAI_API_KEY",
            "OPENAI_API_BASE",
            "OPENAI_ORGANIZATION",
            "OPENAI_ORG_ID",
            "AIDER_OPENAI_API_KEY",
            "AIDER_OPENAI_API_BASE",
        ]
        .into_iter()
        .filter(|name| shared.env(name).is_some())
        .map(str::to_string)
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
                "Aider reaches Kenari through its OpenAI-compatible mode. Create an API key under API Keys in the Kenari dashboard.".into(),
                format!(
                    "Export the endpoint and the key in the shell that runs Aider:\n\nexport OPENAI_API_BASE={base}\nexport OPENAI_API_KEY=$KENARI_API_KEY\naider --model openai/{model}"
                ),
                "The openai/ prefix is required: Aider sends the part after it to Kenari as the model id. Aider never lists Kenari's models, so it warns \"Unknown context window size and costs\" until it is given a metadata file (--model-metadata-file) with the model's limits and whether it reads images. The warning is harmless.".into(),
                "Aider loads .env files after the environment and lets them win: a .env in your project or home directory with OPENAI_API_KEY, or an openai-api-key line in .aider.conf.yml, would send that key to Kenari. Check for them before exporting.".into(),
                "`kenari aider --model <id>` does all of this per session without exporting anything: it generates the metadata file for every model Kenari lists, sets the endpoint and key for that one process, and passes --weak-model when a small model is configured.".into(),
            ],
            links: vec![
                (
                    "Aider: OpenAI-compatible APIs".into(),
                    "https://aider.chat/docs/llms/openai-compat.html".into(),
                ),
                (
                    "Aider: model metadata".into(),
                    "https://aider.chat/docs/config/adv-model-settings.html".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// Aider speaks OpenAI Chat only. A model that does not (an image model, or one the
/// gateway serves over Responses alone) cannot be its main or weak model.
fn ensure_chat(spec: &ModelSpec) -> Result<(), PlanError> {
    if pick_protocol(spec, &[Protocol::OpenAiChat]).is_some() {
        return Ok(());
    }
    Err(PlanError::Invalid(format!(
        "{} is not served over OpenAI Chat, which is the only API Aider speaks. Choose another model: kenari models",
        spec.id
    )))
}

/// The litellm model-metadata entry for one model, keyed `openai/<id>`.
///
/// | `ModelSpec` | litellm field |
/// |---|---|
/// | `context` | `max_input_tokens` |
/// | `max_output` | `max_output_tokens` and `max_tokens` (litellm's older name for it) |
/// | `input` has Image | `supports_vision` |
/// | `input` has Pdf | `supports_pdf_input` |
/// | `tool_call` | `supports_function_calling` |
/// | `reasoning.supported` | `supports_reasoning` |
///
/// Each key is written only when the gateway published the fact. Prices are left out:
/// the catalog's unit is micro-rupiah and litellm's is dollars per token. `File` has no
/// counterpart: Aider sends a PDF as a data URL in an `image_url` part, a shape whose
/// handling by Kenari's document conversion is not verified, so only models that read
/// PDFs themselves are marked.
pub(crate) fn render_metadata(models: &[&ModelSpec]) -> Map<String, Value> {
    let mut out = Map::new();
    for spec in models {
        let mut entry = Map::new();
        entry.insert("litellm_provider".into(), json!(LITELLM_PROVIDER));
        entry.insert("mode".into(), json!("chat"));
        if let Some(context) = spec.context {
            entry.insert("max_input_tokens".into(), json!(context));
        }
        if let Some(max_output) = spec.max_output {
            entry.insert("max_output_tokens".into(), json!(max_output));
            entry.insert("max_tokens".into(), json!(max_output));
        }
        if let Some(v) = vision(spec) {
            entry.insert("supports_vision".into(), json!(v));
        }
        if let Some(v) = native_pdf(spec) {
            entry.insert("supports_pdf_input".into(), json!(v));
        }
        if let Some(v) = spec.tool_call {
            entry.insert("supports_function_calling".into(), json!(v));
        }
        if let Some(v) = spec.reasoning.supported {
            entry.insert("supports_reasoning".into(), json!(v));
        }
        out.insert(format!("openai/{}", spec.id), Value::Object(entry));
    }
    out
}

/// Aider's model-settings file: one `aider/extra_params` entry, which Aider deep-merges
/// into every model's request parameters, carrying the attribution header. JSON is
/// valid YAML, and the file is read by `yaml.safe_load`.
fn settings(headers: &[(String, String)]) -> Value {
    let headers: Map<String, Value> = headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    json!([{
        "name": "aider/extra_params",
        "extra_params": { "extra_headers": headers },
    }])
}

/// The `--env-file` that restores Kenari's values after any `.env` file has had its say.
fn env_file(base: &str) -> String {
    format!(
        "OPENAI_API_BASE={base}\nOPENAI_API_KEY={KEY_PLACEHOLDER}\nAIDER_OPENAI_API_BASE={base}\nAIDER_OPENAI_API_KEY={KEY_PLACEHOLDER}\n"
    )
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("a JSON value always serializes") + "\n"
}

#[cfg(test)]
mod tests;
