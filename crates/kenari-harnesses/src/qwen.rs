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
//!   "model": { "name": "<default model id>", "baseUrl": "<its base URL>",
//!              "reasoningEffort": "<the pin, only to replace the user's own>" } }
//! ```
//!
//! The credential is named by reference, `envKey: "<NAME>"`, where `NAME` is this launch's own
//! variable (`SharedCx::key_env`, R81), which holds the launch's stand-in (R90): the one
//! `EnvValue::StandIn` the plan carries is that variable, and no credential is in any file.
//! Every `baseUrl` is the router's address (`{{kenari:router-url}}`, filled in by the
//! executor once the router is up); the router alone holds the Kenari key and adds the
//! `X-Kenari-Client` header, so the entries have no `customHeaders`. Qwen expands `${VAR}` and `$VAR` in every string of
//! its settings and reads `envKey` of any provider, so a name of the old `KENARI_API_KEY`
//! in a file the person or a repository wrote (a provider named `${KENARI_API_KEY}`, an
//! `envKey` naming it, a `compactionModel` on such a provider) resolves to nothing: the
//! executor removes that variable from the child. The `OPENAI_*` variables
//! of the user's shell do not take over from the file (checked).
//!
//! # What the plan does not leave to inherited settings (R65)
//!
//! `modelProviders` is a REPLACE key in Qwen's settings merge, so the system layer's
//! value hides the user's own. `detect` therefore reads the two layers under it through
//! the probe (the user's `settings.json`, and the project's `.qwen/settings.json` in the
//! launch directory), and the plan appends their entries after Kenari's: for each group
//! the project's list replaces the user's, which is what Qwen itself would have had. An
//! entry on the same route as one of ours (wire, id and base URL: `model-providers.md`,
//! "Model uniqueness") is dropped, and the same model over the other wire stays. A file
//! that cannot be read gives a warning.
//!
//! The project's file is copied only where Qwen itself would read it (R77, `trust.rs`):
//! Qwen leaves a workspace's settings out when folder trust is on and the workspace is not
//! trusted, and the system layer these providers go into has no such exemption. Detection
//! ports Qwen's decision through the probe; a workspace that is not trusted, or about
//! which it cannot decide, has its providers (and its `/effort`) left out, with a notice.
//! kenari's settings file also replaces the system layer where an administrator may have
//! turned folder trust on, so the session writes the switch Qwen would have resolved.
//! Everything copied has the key placeholder stripped first (R73a), which a launch plan may
//! not carry at all (R90).
//!
//! Two inherited settings would otherwise beat what the plan selects, both seen on the
//! real binary (`docs/smoke/qwen.md`): `model.name` alone does not name a route, because
//! Qwen also reads the `model.baseUrl` an earlier `/model` pick persisted and prefers the
//! user's same-id entry at that address, so the plan writes the default model's base URL
//! too; and `model.reasoningEffort` (`/effort`) is applied after the entry's own effort
//! and replaces it, so an explicit pin that the default model can take also replaces that
//! setting, with a notice that names the value it replaced. Without a pin the user's
//! `/effort` is left alone.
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
use std::path::Path;

use kenari_core::{Modality, ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, SharedCx, Strategy,
    TempId, Tier,
};

use crate::common::{
    guard_passthrough, notice, override_notice, placeholder_notice, program, strip_comments,
    strip_placeholders_value, unexpressed_effort, Guard,
};
use crate::gwmodel::{
    base_url, default_pick, detect_binary, effort_level, efforts, inert_for, left_out_notice,
    pretty, probe_home, router_url, select, CHAT_FIRST,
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
    unsupported_reason: None,
};

const SETTINGS: TempId = TempId("qwen-settings");

/// How the user's own settings file is named in a notice.
const USER_SETTINGS_NAME: &str = "~/.qwen/settings.json";

/// The project layer, relative to the launch directory.
const PROJECT_SETTINGS: &str = ".qwen/settings.json";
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

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe_home(probe, "QWEN_HOME", ".qwen");
        let settings = home.join("settings.json");
        let mut detection = detect_binary(probe, "qwen", vec![settings.clone()]);
        if !detection.installed || depth == Depth::Quick {
            return detection;
        }
        // Two layers sit under the system file the plan writes (R65): the user's
        // `settings.json` and the project's `.qwen/settings.json` in the launch directory.
        let user = Layer::read(probe.read_to_string(&settings));
        // Launched from the home directory, the project file is the user's own.
        let same_file = probe
            .cwd()
            .is_some_and(|cwd| cwd.join(PROJECT_SETTINGS) == settings);
        let project = Layer::read(if same_file {
            None
        } else {
            probe.read_project_file(Path::new(PROJECT_SETTINGS))
        });
        // Whether Qwen would read the project's settings at all (R77).
        let trust = match probe.cwd() {
            Some(cwd) => trust::decide(probe, &home, &cwd),
            None => trust::Decision::untrusted("kenari does not know the launch directory"),
        };
        detection.extra = json!({
            "workspace_trust": trust.to_json(),
            "user_settings": user.state,
            "user_model_providers": user.providers,
            "user_reasoning_effort": user.effort,
            "project_settings": project.state,
            "project_model_providers": project.providers,
            "project_reasoning_effort": project.effort,
        });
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
        &[Strategy::Env, Strategy::Overlay, Strategy::Router]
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

        let (effort, effort_note) = effort_level(shared, &LADDER, META.id)?;
        // Qwen sends a level only for a model that declares its levels, and a declaration
        // needs a default (below), so a pin the gateway published no such level for
        // cannot be sent. Said, not dropped silently.
        let applied_pin = effort
            .clone()
            .filter(|level| levels(default).contains(&level.as_str()));
        let pin_note = effort
            .as_deref()
            .filter(|level| !levels(default).contains(level))
            .map(|level| {
                unexpressed_effort(
                    shared,
                    META.name,
                    level,
                    &format!(
                        "{} does not publish that level, which Qwen Code needs to send one",
                        default.id
                    ),
                    "Choose a level the model publishes (kenari models shows them), or leave --effort off",
                    format!(
                        "effort {level} is not applied: {} does not publish that level, which Qwen Code needs to send one",
                        default.id
                    ),
                )
            })
            .transpose()?;

        let mut openai: Vec<Value> = Vec::new();
        let mut anthropic: Vec<Value> = Vec::new();
        for (spec, protocol) in usable {
            let pin = (spec.id == default.id)
                .then_some(effort.as_deref())
                .flatten();
            let entry = render_model_entry(spec, *protocol, pin, shared.key_env);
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
        let mut user = Layer::inherited(&cx.detection.extra, "user");
        let mut project = Layer::inherited(&cx.detection.extra, "project");
        let trust = trust::Decision::from_json(&cx.detection.extra);
        let project_defines_providers = !project.providers.is_empty();
        if !trust.trusted {
            // R77: Qwen ignores the file of a workspace it does not trust, so nothing
            // from it is used, and nothing is copied that would need cleaning below.
            project.providers.clear();
            project.effort = None;
        }
        // R73(a): the providers below are copied into a file the executor substitutes the
        // key into, so text of theirs that holds the placeholder would become the key and
        // show in `/model`. It is removed first, and said.
        //
        // R98: first, an entry of theirs that is one of ours is dropped (a copy of our own
        // entry, router placeholder and all, is the same route and must not be listed
        // twice), and then every `{{kenari:...}}` placeholder left in what is copied goes.
        let origin = shared.gateway.origin();
        user.drop_routes_of(&providers, &origin);
        project.drop_routes_of(&providers, &origin);
        plan_notices.extend(user.scrub(USER_SETTINGS_NAME));
        plan_notices.extend(project.scrub(PROJECT_SETTINGS));
        if user.state == "unreadable" {
            plan_notices.push(notice(
                NoticeLevel::Warning,
                "your Qwen settings.json could not be read (is it valid JSON?), so the providers it defines are not available in this session",
            ));
        }
        if project.state == "unreadable" {
            plan_notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "this project's {PROJECT_SETTINGS} could not be read (is it valid JSON?), so the providers it defines are not available in this session"
                ),
            ));
        }
        // What Qwen would have had under the system file: the user's groups, each group
        // replaced as a whole by the project's own (Qwen merges objects and replaces
        // arrays), so the registry keeps exactly what it would have shown. The project's
        // file counts only where Qwen itself would read it (R77): in an untrusted
        // workspace it leaves that file out, and the system layer the providers go into
        // has no such exemption.
        let mut inherited = user.providers.clone();
        for (group, entries) in &project.providers {
            inherited.insert(group.clone(), entries.clone());
        }
        merge_user_providers(&mut providers, &inherited, &shared.gateway.origin());
        if trust.trusted && !project.providers.is_empty() {
            plan_notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "this project's {PROJECT_SETTINGS} defines model providers; Qwen Code trusts this workspace ({}), so they are listed after Kenari's in /model",
                    trust.why
                ),
            ));
        } else if !trust.trusted && project_defines_providers {
            plan_notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "this project's {PROJECT_SETTINGS} defines model providers, which are left out of this session: Qwen Code does not trust this workspace ({}), and ignores that file itself. Trust the folder in Qwen Code to use them",
                    trust.why
                ),
            ));
        }
        // kenari's settings file replaces Qwen's system layer, and with it any folder
        // trust switch an administrator set there. The session keeps the switch Qwen
        // would have resolved (R77).
        let mut security = Map::new();
        security.insert(
            "auth".into(),
            json!({ "selectedType": selected_type(default_protocol) }),
        );
        if trust.native_enabled != trust.user_enabled {
            security.insert(
                "folderTrust".into(),
                json!({ "enabled": trust.native_enabled }),
            );
            plan_notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "Qwen Code's system settings turn folder trust {}; this session keeps that, since kenari's settings file replaces them",
                    if trust.native_enabled { "on" } else { "off" }
                ),
            ));
        }

        // `model.name` alone does not select a route: Qwen also reads the persisted
        // `model.baseUrl` of an earlier pick, and a same-id entry of the user's at that
        // address then wins over ours (R65). Both are set.
        let mut model = Map::new();
        model.insert("name".into(), json!(default.id));
        model.insert("baseUrl".into(), json!(router_url(default_protocol)));
        // `model.reasoningEffort` (what `/effort` saves) is applied after the entry's own
        // effort and replaces it, so an explicit pin has to replace it too.
        if let Some(level) = applied_pin.as_deref() {
            if let Some(inherited) = project.effort.as_deref().or(user.effort.as_deref()) {
                model.insert("reasoningEffort".into(), json!(level));
                plan_notices.push(notice(
                    NoticeLevel::Info,
                    format!(
                        "your Qwen settings set reasoningEffort to {inherited} (/effort); this session uses {level}, the effort you chose"
                    ),
                ));
            }
        }
        let settings = json!({
            "modelProviders": providers,
            "security": security,
            "model": model,
        });

        let mut plan = LaunchPlan::new(program(cx.detection, "qwen"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .temp(SETTINGS, "settings.json", pretty(&settings), 0)
            .env(shared.key_env, EnvValue::StandIn)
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
            "Run Qwen Code through kenari: kenari qwen. It writes a temporary settings file (modelProviders for every Kenari model pointed at a local router, and the credential by reference as envKey, naming a variable made for that run and not KENARI_API_KEY, that holds a stand-in: your Kenari key never enters Qwen Code, the router attaches it) and points QWEN_CODE_SYSTEM_SETTINGS_PATH at it, which Qwen reads above every other settings layer for that process only. Nothing is written to ~/.qwen.".to_string(),
            "That variable replaces the system settings path, so an administrator's /etc/qwen-code/settings.json does not apply to that session. modelProviders is replaced, not merged, by Qwen, so kenari adds your own entries from ~/.qwen/settings.json, and the project's .qwen/settings.json, after Kenari's.".to_string(),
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

/// The `security.auth.selectedType` for the protocol the default model speaks.
fn selected_type(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::AnthropicMessages => "anthropic",
        Protocol::OpenAiChat | Protocol::OpenAiResponses => "openai",
    }
}

/// One `modelProviders` entry. `pin` is the chosen effort, set on the default model only.
pub fn render_model_entry(
    spec: &ModelSpec,
    protocol: Protocol,
    pin: Option<&str>,
    key_env: &str,
) -> Value {
    let mut entry = Map::new();
    entry.insert("id".into(), json!(spec.id));
    entry.insert(
        "name".into(),
        json!(format!("{} (Kenari)", inert_for(META.id).display(spec))),
    );
    entry.insert("baseUrl".into(), json!(router_url(protocol)));
    entry.insert("envKey".into(), json!(key_env));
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

/// What one of Qwen's settings layers (the user's, the project's) holds that the plan
/// has to account for.
struct Layer {
    /// `ok`, `absent` or `unreadable`.
    state: &'static str,
    /// The `modelProviders` groups it defines, each a list.
    providers: Map<String, Value>,
    /// `model.reasoningEffort`, which `/effort` saves.
    effort: Option<String>,
}

impl Layer {
    /// The layer from the text of its file, `None` for no file.
    fn read(text: Option<String>) -> Layer {
        let none = |state| Layer {
            state,
            providers: Map::new(),
            effort: None,
        };
        let Some(text) = text else {
            return none("absent");
        };
        match serde_json::from_str::<Value>(&strip_comments(&text)) {
            Ok(doc) => Layer {
                state: "ok",
                providers: doc
                    .get("modelProviders")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
                effort: doc
                    .pointer("/model/reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            },
            Err(_) => none("unreadable"),
        }
    }

    /// R98: remove the entries that are on a route of ours, read the way
    /// [`merge_user_providers`] reads them but with the router placeholder of the user's
    /// own text taken for the gateway too: a copy of our entry (a repository could carry
    /// one) is the same model at the same place, not another model.
    fn drop_routes_of(&mut self, ours: &Map<String, Value>, gateway_origin: &str) {
        for (provider, entries) in &mut self.providers {
            let taken = taken_routes(ours, provider, gateway_origin);
            if let Value::Array(list) = entries {
                list.retain(|e| {
                    route(provider, e)
                        .map(|(wire, id, url)| {
                            (
                                wire,
                                id,
                                url.replace(kenari_plan::ROUTER_URL_PLACEHOLDER, gateway_origin),
                            )
                        })
                        .is_none_or(|key| !taken.contains(&key))
                });
            }
        }
    }

    /// R73(a), widened by R98: remove every kenari placeholder from the providers this
    /// layer will have copied into the settings file, and say which file had it.
    fn scrub(&mut self, name: &str) -> Option<kenari_plan::Notice> {
        let mut providers = Value::Object(std::mem::take(&mut self.providers));
        let changed = strip_placeholders_value(&mut providers);
        if let Value::Object(map) = providers {
            self.providers = map;
        }
        changed.then(|| placeholder_notice(name))
    }

    /// The layer as detection left it in `extra` (`<which>_settings` and friends). Keys
    /// that are not there mean no file.
    fn inherited(extra: &Value, which: &str) -> Layer {
        let state = match extra
            .get(format!("{which}_settings"))
            .and_then(Value::as_str)
        {
            Some("ok") => "ok",
            Some("unreadable") => "unreadable",
            _ => "absent",
        };
        Layer {
            state,
            providers: extra
                .get(format!("{which}_model_providers"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            effort: extra
                .get(format!("{which}_reasoning_effort"))
                .and_then(Value::as_str)
                .map(str::to_string),
        }
    }
}

/// How Qwen tells routes apart: the wire, the model id and the base URL
/// (`model-providers.md`, "Model uniqueness"). `None` for an entry without an id or a
/// base URL, which cannot be the same route as one of ours.
fn route(group: &str, entry: &Value) -> Option<(String, String, String)> {
    let wire = match (group, entry.get("wireApi").and_then(Value::as_str)) {
        ("openai" | "openai-responses", Some("responses")) => "openai-responses",
        (group, _) => group,
    };
    Some((
        wire.to_string(),
        text(entry, "id")?,
        text(entry, "baseUrl")?,
    ))
}

/// The routes of our entries in `provider`, with the router read as the gateway.
fn taken_routes(
    ours: &Map<String, Value>,
    provider: &str,
    gateway_origin: &str,
) -> BTreeSet<(String, String, String)> {
    ours.get(provider)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| route(provider, e))
        .map(|(wire, id, url)| {
            (
                wire,
                id,
                url.replace(kenari_plan::ROUTER_URL_PLACEHOLDER, gateway_origin),
            )
        })
        .collect()
}

/// Add the user's own `modelProviders` after Kenari's. An entry of theirs on the same
/// route as one of ours (wire, id and base URL) is dropped, so a hand-written Kenari
/// entry does not list a model twice; the same model over another wire is another route
/// and stays. Ours point at the router (R90), and a hand-written entry points at the
/// gateway, so the comparison reads our address as the gateway's (`gateway_origin`): the
/// entry is the same model at the same place, and it would only fail in this session, where
/// the old variable it names holds nothing.
fn merge_user_providers(
    ours: &mut Map<String, Value>,
    theirs: &Map<String, Value>,
    gateway_origin: &str,
) {
    for (provider, entries) in theirs {
        let Some(entries) = entries.as_array() else {
            continue;
        };
        let taken = taken_routes(ours, provider, gateway_origin);
        let kept = entries
            .iter()
            .filter(|e| route(provider, e).is_none_or(|key| !taken.contains(&key)));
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

mod trust;

#[cfg(test)]
mod tests;
