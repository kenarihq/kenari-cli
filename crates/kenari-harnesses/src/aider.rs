//! Aider. DESIGN.md §13: Env plus Flags (`--model`, `--model-metadata-file`,
//! `--weak-model`) and the router (R90), nothing written to the user's files.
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
//! `--openai-api-key`, has the environment variable `AIDER_OPENAI_API_KEY`. Aider only reads
//! those two names, so they are the one native exposure of the launch (R81), and since R90
//! they hold the launch's stand-in (`EnvValue::StandIn`), never the Kenari key: the plan
//! points `OPENAI_API_BASE` at the router, which attaches the key when it forwards. A project
//! `.env` that expands `${OPENAI_API_KEY}` into a log file name (the F2 finding) writes the
//! stand-in, which is worthless off this machine. A key on the command line is never allowed
//! (nor the stand-in), and the plan does not set `KENARI_API_KEY`, which Aider never looks at.
//!
//! The second variable matters because of the order Aider applies its sources in: the
//! process environment, then `.env` files (home, git root, cwd), which override it, then the
//! option values (from flags, `AIDER_*` variables and `.aider.conf.yml`), which override the
//! environment variable of the same name again. So a project `.env` holding the user's
//! OpenAI key, or a config file with `openai-api-key:`, would silently win and send that key
//! to the router, which refuses it (it is not the stand-in). `AIDER_OPENAI_API_KEY` beats a config file, and a generated `--env-file`, the
//! last `.env` Aider loads, repeats both variables and the base URL so Kenari's values also
//! beat any `.env` (docs/smoke/aider.md shows the manual setup losing to a `.env` and
//! to a config file, and this plan winning). The env file is a launch temp file (0600 inside
//! the 0700 per-process run dir, deleted when the session ends) holding `STAND_IN_PLACEHOLDER`
//! and the router address. The base URL is also passed as `--openai-api-base`, which beats
//! everything else.
//!
//! # Attribution
//!
//! The router adds `X-Kenari-Client` itself (R90), so the model-settings file that used to
//! carry the header as `extra_headers` is gone, and with it `--model-settings-file`.
//!
//! # What can still win (R69)
//!
//! Read from aider-chat 0.86.2's `main.py` (not run: see docs/smoke/aider.md): after the
//! `.env`s and the option parse, Aider writes `set-env` entries into the environment, then
//! `api-key` entries, then the `openai-api-key`, `openai-api-base` and
//! `openai-organization-id` options, unconditionally. So `set-env` and `api-key` cannot
//! beat the key and base the plan passes (the option variable and the flag are written
//! after them), but an organization id can: the plan empties `OPENAI_ORGANIZATION` and
//! `OPENAI_ORG_ID` in its env file (which beats every `.env`), and a settings file or `.env`
//! of the user's that sets one through `set-env` or `openai-organization-id`, which come
//! later, is refused at launch by name (Full detection reads the files of the home, the git
//! root and the launch directory through the probe). The same variables from the process
//! environment (`AIDER_SET_ENV` naming an organization, `AIDER_OPENAI_ORGANIZATION_ID`) are
//! removed with the usual notice.

use std::path::PathBuf;

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle,
    Meta, NoticeLevel, Part, PlanError, Probe, SharedCx, Strategy, TempId, Tier, SMALL_OUTPUT,
    STAND_IN_PLACEHOLDER,
};

use crate::common::{guard_passthrough, notice, override_notice, program, Guard};
use crate::gwmodel::{
    base_url, detect_binary, effort_use, guide_model, left_out_notice, native_pdf, pretty, reasons,
    required_model, router_url, select, url_style, vision,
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
    unsupported_reason: None,
};

const METADATA: TempId = TempId("aider-metadata");
const ENV_FILE: TempId = TempId("aider-env");

/// R61. aider-chat 0.86.2 (`aider/args.py`): the options that set the endpoint, the key,
/// an env file or `--set-env`, another config file, or the model files whose
/// `extra_params` reach every request. Aider's parser is argparse, which takes any
/// unambiguous prefix of a long option, so `--openai-api-ba` is `--openai-api-base`;
/// `--model` is its own option and a prefix of `--model-settings-file`.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "aider-chat 0.86.2 aider/args.py (argparse, abbreviations on)",
    flags: &[
        "--openai-api-base",
        "--openai-api-key",
        "--anthropic-api-key",
        "--openai-api-type",
        "--openai-api-version",
        "--openai-api-deployment-id",
        "--openai-organization-id",
        "--api-key",
        "--set-env",
        "--env-file",
        "--config",
        "-c",
        "--model-metadata-file",
        "--model-settings-file",
    ],
    abbreviations: true,
    own: &["--model"],
    ..Guard::none("")
};

/// What litellm calls the provider of a model named `openai/<id>`.
const LITELLM_PROVIDER: &str = "openai";

impl Harness for Aider {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe.home();
        let mut detection = detect_binary(
            probe,
            "aider",
            vec![
                home.join(CONFIG),
                home.join(".env"),
                home.join(".aider.model.settings.yml"),
                home.join(".aider.model.metadata.json"),
            ],
        );
        if !detection.installed || depth == Depth::Quick {
            return detection;
        }
        // R69: the files Aider reads for settings and `.env`s, in the three places it
        // looks (home, git root, launch directory), for what it applies after the plan.
        let mut dirs: Vec<PathBuf> = vec![home.to_path_buf()];
        if let Some(root) = git_root(probe) {
            dirs.push(root);
        }
        if let Some(cwd) = probe.cwd() {
            dirs.push(cwd);
        }
        let mut seen = Vec::new();
        let mut layers = Vec::new();
        for dir in dirs {
            if seen.contains(&dir) {
                continue;
            }
            for (name, format, beats) in [
                (
                    CONFIG,
                    Format::Yaml,
                    config_beats as fn(&Value) -> Vec<String>,
                ),
                (".env", Format::DotEnv, dotenv_beats),
            ] {
                let path = dir.join(name);
                let Some(text) = probe.read_to_string(&path) else {
                    continue;
                };
                let (state, beats) = match kenari_edit::parse(format, &text) {
                    Ok(doc) => ("ok", beats(&doc)),
                    Err(_) => ("unreadable", Vec::new()),
                };
                layers.push(json!({
                    "path": path.display().to_string(),
                    "state": state,
                    "beats": beats,
                }));
            }
            seen.push(dir);
        }
        detection.extra = json!({ "layers": layers });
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
        &[
            Strategy::Env,
            Strategy::Flags,
            Strategy::Overlay,
            Strategy::Router,
        ]
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let main = required_model(shared, META.id, META.name)?;
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| vec![Protocol::OpenAiChat],
            &[
                ("model", Some(&main.id)),
                ("small model", shared.choices.small_model.as_deref()),
            ],
        )?;
        let small = shared.chosen_small_model();
        let metadata = render_metadata(&selection.models());
        let mut layer_notices = Vec::new();
        for layer in cx
            .detection
            .extra
            .get("layers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let path = layer["path"].as_str().unwrap_or("a file");
            let beats: Vec<&str> = layer["beats"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !beats.is_empty() {
                return Err(PlanError::Invalid(format!(
                    "{path} sets {}, which Aider applies after everything kenari passes, so this session would send your OpenAI organization id to Kenari. Remove that setting, then run the command again. kenari does not modify it",
                    beats.join(" and ")
                )));
            }
            if layer["state"] == "unreadable" {
                layer_notices.push(notice(
                    NoticeLevel::Warning,
                    format!(
                        "{path} could not be read (is it valid?), so kenari cannot tell whether it sets an OpenAI organization id, which Aider would send to Kenari"
                    ),
                ));
            }
        }

        // Where Aider is pointed: the router (R90). The text files carry the placeholder the
        // executor fills once the router is up; a variable or an argument carries the part.
        let base = EnvValue::router_url(Protocol::OpenAiChat, url_style(Protocol::OpenAiChat));
        let mut plan = LaunchPlan::new(program(cx.detection, "aider"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .temp(
                METADATA,
                "model-metadata.json",
                pretty(&Value::Object(metadata)),
                0,
            )
            .temp(
                ENV_FILE,
                "aider.env",
                env_file(&router_url(Protocol::OpenAiChat)),
                0,
            )
            .env("OPENAI_API_BASE", base.clone())
            .env("OPENAI_API_KEY", EnvValue::StandIn)
            .env("AIDER_OPENAI_API_KEY", EnvValue::StandIn)
            .env("AIDER_OPENAI_API_BASE", base);
        // The user's organization id would be sent to Kenari as OpenAI-Organization.
        for name in ORG_VARS {
            plan = plan.unset(name);
        }
        // So would one Aider reads from its own option variables, applied after `.env`.
        let option_vars: Vec<&str> = AIDER_ORG_OPTIONS
            .iter()
            .copied()
            .filter(|name| {
                shared
                    .env(name)
                    .is_some_and(|v| *name != "AIDER_SET_ENV" || names_organization(v))
            })
            .collect();
        for name in option_vars.iter().copied() {
            plan = plan.unset(name);
        }

        plan = plan
            .arg("--model")
            .arg(format!("openai/{}", main.id))
            .arg("--model-metadata-file");
        plan.args.push(Arg::TempPath(METADATA));
        plan = plan.arg("--env-file");
        plan.args.push(Arg::TempPath(ENV_FILE));
        plan = plan.arg("--openai-api-base");
        plan.args.push(Arg::Concat(vec![Part::router_url(
            Protocol::OpenAiChat,
            url_style(Protocol::OpenAiChat),
        )]));
        if let Some(small) = small {
            plan = plan.arg("--weak-model").arg(format!("openai/{}", small.id));
        }

        if let Some(effort) = &shared.choices.effort {
            let used = effort_use(main, effort.as_str());
            if used.sent() {
                // Aider only forwards `--reasoning-effort` for models it knows accept it,
                // and a generic OpenAI-compatible model is not one of them.
                plan = plan
                    .arg("--reasoning-effort")
                    .arg(effort.as_str())
                    .arg("--no-check-model-accepts-settings");
            }
            plan.notices.extend(used.notice());
        }
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));

        let mut conflicts: Vec<String> = [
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
        conflicts.extend(option_vars.iter().map(|n| n.to_string()));
        plan.notices
            .extend(override_notice(&conflicts, "your environment"));
        plan.notices.extend(layer_notices);
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = base_url(cx.gateway, Protocol::OpenAiChat);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                "Aider reaches Kenari through its OpenAI-compatible mode. Create an API key under API Keys in the Kenari dashboard.".into(),
                format!(
                    "Export the endpoint and the key in the shell that runs Aider:\n\nexport OPENAI_API_BASE={base}\nexport OPENAI_API_KEY=$KENARI_API_KEY\naider --model openai/{model}"
                ),
                "The openai/ prefix is required: Aider sends the part after it to Kenari as the model id. Aider never lists Kenari's models, so it warns \"Unknown context window size and costs\" until it is given a metadata file (--model-metadata-file) with the model's limits and whether it reads images. The warning is harmless.".into(),
                "Aider loads .env files after the environment and lets them win: a .env in your project or home directory with OPENAI_API_KEY, or an openai-api-key line in .aider.conf.yml, would send that key to Kenari. Check for them before exporting. kenari sets the endpoint and the credential again after those files, and refuses to start when a settings file or .env sets an OpenAI organization id (set-env OPENAI_ORGANIZATION, openai-organization-id), which Aider would send to Kenari.".into(),
                format!(
                    "`kenari run aider --model {model}` does all of this per session without exporting anything: it generates the metadata file for every model Kenari lists, points Aider at a local router with a credential made for that one run (your Kenari key is never given to Aider; the router attaches it), and passes --weak-model when a small model is configured. (`kenari aider ...` hands every word after `aider` to Aider, so the model is chosen with `kenari run` or in the config.)"
                ),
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
        if let Some(v) = reasons(spec) {
            entry.insert("supports_reasoning".into(), json!(v));
        }
        out.insert(format!("openai/{}", spec.id), Value::Object(entry));
    }
    out
}

/// The `--env-file` that restores Kenari's values after any `.env` file has had its say:
/// the router's address and the launch's stand-in, both filled in by the executor.
fn env_file(base: &str) -> String {
    format!(
        "OPENAI_API_BASE={base}\nOPENAI_API_KEY={STAND_IN_PLACEHOLDER}\nAIDER_OPENAI_API_BASE={base}\nAIDER_OPENAI_API_KEY={STAND_IN_PLACEHOLDER}\nOPENAI_ORGANIZATION=\nOPENAI_ORG_ID=\n"
    )
}

/// The settings file Aider reads in its home, git root and launch directory.
const CONFIG: &str = ".aider.conf.yml";

/// The two variables an OpenAI client sends as `OpenAI-Organization`: the plan removes
/// them from the process environment and empties them in its env file, which comes after
/// every other `.env`.
const ORG_VARS: [&str; 2] = ["OPENAI_ORGANIZATION", "OPENAI_ORG_ID"];

/// Aider's own option variables that carry an organization id, applied after every
/// `.env` (`set-env` for any variable, `openai-organization-id` for this one).
const AIDER_ORG_OPTIONS: [&str; 2] = ["AIDER_SET_ENV", "AIDER_OPENAI_ORGANIZATION_ID"];

/// Whether an Aider `set-env` text (`NAME=value`, a list of them, or a YAML flow list)
/// assigns one of [`ORG_VARS`].
fn names_organization(text: &str) -> bool {
    ORG_VARS.iter().any(|name| {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|word| word == *name)
    })
}

/// What a settings file sets that Aider applies after the plan's env file and flags
/// (aider-chat 0.86.2 `main.py`, read: `set-env` entries, then `api-key`, then the
/// `openai-api-key`, `openai-api-base` and `openai-organization-id` options). The key and
/// base are set again by the plan's own option variable and flag, so only the
/// organization can still win: `set-env` naming it, or `openai-organization-id`.
fn config_beats(doc: &Value) -> Vec<String> {
    let mut beats = Vec::new();
    let get = |dashed: &str| {
        doc.get(dashed)
            .or_else(|| doc.get(dashed.replace('-', "_")))
    };
    let entries = |v: &Value| -> Vec<String> {
        match v {
            Value::Array(a) => a
                .iter()
                .filter_map(|e| e.as_str().map(str::to_string))
                .collect(),
            Value::String(s) => vec![s.clone()],
            _ => Vec::new(),
        }
    };
    if get("set-env").is_some_and(|v| entries(v).iter().any(|e| names_organization(e))) {
        beats.push("set-env".to_string());
    }
    if get("openai-organization-id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        beats.push("openai-organization-id".to_string());
    }
    beats
}

/// The same for a `.env`: Aider reads `AIDER_*` variables from it as options.
fn dotenv_beats(doc: &Value) -> Vec<String> {
    let mut beats = Vec::new();
    let text = |name: &str| doc.get(name).and_then(Value::as_str).unwrap_or("");
    if names_organization(text("AIDER_SET_ENV")) {
        beats.push("AIDER_SET_ENV".to_string());
    }
    if !text("AIDER_OPENAI_ORGANIZATION_ID").trim().is_empty() {
        beats.push("AIDER_OPENAI_ORGANIZATION_ID".to_string());
    }
    beats
}

/// The git repository root of the launch directory, as Aider finds it. `None` outside a
/// repository or without git.
fn git_root(probe: &dyn Probe) -> Option<PathBuf> {
    let git = probe.which("git")?;
    let out = probe.output(&git, &["rev-parse", "--show-toplevel"], SMALL_OUTPUT)?;
    let line = out.text.trim();
    // Absolute for the system the probe describes, not the one running this code; git on
    // Windows prints `C:/work`.
    (!line.is_empty() && crate::persist::is_absolute_for(probe.os(), line))
        .then(|| PathBuf::from(line))
}

#[cfg(test)]
mod tests;
