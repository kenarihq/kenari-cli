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
//!     "options": { "apiKey": "{env:KENARI_API_KEY}", "baseURL": "<gateway>/v1",
//!                  "headers": { "X-Kenari-Client": "..." } },
//!     "blacklist": [], "whitelist": ["<id>", ...],
//!     "models": { "<id>": { "id", "provider": { "npm", "api" }, "name", "attachment",
//!                           "reasoning", "tool_call", "modalities", "limit",
//!                           "variants" } } } } }
//! ```
//!
//! ## Routing is explicit (R60)
//!
//! Both tools deep-merge the user's global and project config under this overlay, so every
//! field that decides where a request goes is set here, and nothing is left to be inherited:
//! `options.baseURL` (which beats every `api`, so a user's old proxy cannot survive), the
//! provider's `npm` and `api`, and for **every** model, Chat ones included, its own
//! `provider.{npm,api}` and its API `id`. `blacklist` is emptied so the user's cannot hide a
//! listed model. All three wires share one URL, `<gateway>/v1`: the AI SDK packages add
//! `/chat/completions`, `/messages` or `/responses` themselves. `options.baseURL` is
//! therefore safe even though it beats a model's `provider.api`: the two are the same.
//!
//! `whitelist` hides every model of the models.dev entry that is not in the selection, so
//! the picker shows what the preset chose (agentic by default) and nothing dead. It is left
//! out only when the catalog itself is empty, so an empty catalog cannot hide the whole
//! provider. A preset that selects nothing from a catalog that has models is refused: the
//! tool's built-in list would answer it with models the person did not choose.
//!
//! ## Variants the user's configs define (R79)
//!
//! A variant is deep-merged with what the tool derived, and only a `disabled` entry per name
//! removes one, so a name the user's own config gave a Kenari model (`"custom": {
//! "reasoningEffort": "high" }`) would stay selectable and send a level the model does not
//! have. Full detection reads the configs the tool itself merges (`config_sources`: the global
//! directory, `OPENCODE_CONFIG`, `<name>.json[c]` in the launch directory and every directory
//! above it, the `.opencode`-style directories, `OPENCODE_CONFIG_DIR`, checked in 1.18.35 and
//! Kilo 7.8.3) and keeps the names under `provider.kenari.models.<id>.variants`. The overlay
//! disables each of them, together with the fixed list, for a model that does not reason or
//! lists its levels (and leaves a model with unpublished levels alone, as before). Quick
//! detection reads nothing and keeps the fixed list. A name with characters the tools treat
//! as substitution syntax is not copied, with a warning; a config that cannot be read is
//! named in a warning.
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
//! | `reasoning`, `efforts` | `reasoning`, and `variants`: one per advertised effort, every other name the tools derive (`DERIVED_NAMES`) `disabled`; every name `disabled` for a model that does not reason or lists no level, because the tools reuse inherited variants whatever `reasoning` says. The names the user's own configs give the model are disabled too (R79, below) | `efforts: None` and no negative `reasoning` leave the tools' own derivation (low, medium, high) |
//! | `protocols`, `owned_by` | the wire: Messages for Anthropic-owned models that speak it, else Chat, else Responses | Chat |
//!
//! Not mapped: `price` (Kenari prices are IDR micro and both tools want USD), and
//! `reasoning.toggle` (no variant switches reasoning off in a way both gateways agree on).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_core::{Modality, ModelSpec, Protocol, UrlStyle};
use kenari_plan::{
    Depth, Detection, EnvValue, LaunchCx, LaunchPlan, NoticeLevel, OptionSchema, OptionSpec,
    OptionValueKind, PlanError, Probe,
};
use serde_json::{json, Map, Value};

use crate::common::{guard_passthrough, notice, parse_jsonc, program, put, Guard};
use crate::gwmodel::{
    detect_binaries, efforts, header_map, inert_for, pick_protocol, pointer_token, reasons, select,
    Selection, CHAT_FIRST, KEY_ENV,
};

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
    /// What the passthrough may not carry (R61).
    pub guard: &'static Guard,
    /// R79: the file names the tool reads project config under (`<name>.jsonc`,
    /// `<name>.json`), in the launch directory and every directory above it.
    pub project_names: &'static [&'static str],
    /// The directories it also reads those names from, in the same places and in the
    /// home directory.
    pub project_dirs: &'static [&'static str],
    /// The variable naming one more config file.
    pub config_file_env: &'static str,
    /// The variable naming one more config directory.
    pub config_dir_env: &'static str,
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

/// The wire a model is rendered for: the shared rule with all three protocols, which both
/// tools implement. Chat is what they support best, and the only one the models.dev entry
/// offers. Messages is used for Anthropic-owned models that speak it (native thinking,
/// prompt caching, PDF), and for any model that speaks nothing else. Responses only for
/// a model that offers no other. A model the gateway lists no protocol for never gets
/// here (see [`selection`]); Chat is what the renderer says if it somehow does.
pub(crate) fn wire_for(spec: &ModelSpec) -> Wire {
    match pick_protocol(spec, &CHAT_FIRST) {
        Some(Protocol::AnthropicMessages) => Wire::Messages,
        Some(Protocol::OpenAiResponses) => Wire::Responses,
        Some(Protocol::OpenAiChat) | None => Wire::Chat,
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

/// Quick: the binary and its version. Nothing else is needed to launch. Full also reads
/// the user's own configs for the variants they give the models kenari serves (R79), so
/// the overlay can disable them.
pub(crate) fn detect(flavor: &Flavor, probe: &dyn Probe, depth: Depth) -> Detection {
    let dir = xdg_config(probe, flavor.config_dir);
    let mut detection = detect_binaries(
        probe,
        flavor.binaries,
        flavor.config_files.iter().map(|f| dir.join(f)).collect(),
    );
    if detection.installed && depth == Depth::Full {
        detection.extra = inherited_variants(flavor, probe, &dir);
    }
    detection
}

/// Longest chain of directories above the launch directory that is searched. Real trees
/// are far shallower; the bound keeps a pathological path from costing a read each.
const MAX_ANCESTORS: usize = 64;

/// The config files the tool would merge for a launch, in the order it loads them, as far
/// as the probe can say. The tool stops its upward search at the project's git root; the
/// probe cannot see where that is, so every ancestor is read, which can only add names
/// that get disabled without having been inherited.
fn config_sources(flavor: &Flavor, probe: &dyn Probe, global: &Path) -> Vec<PathBuf> {
    let mut sources: Vec<PathBuf> = flavor.config_files.iter().map(|f| global.join(f)).collect();
    let from_dir = |dir: &Path, out: &mut Vec<PathBuf>| {
        for name in flavor.project_names {
            out.push(dir.join(format!("{name}.json")));
            out.push(dir.join(format!("{name}.jsonc")));
        }
    };
    if let Some(file) = probe.env(flavor.config_file_env) {
        sources.push(PathBuf::from(file));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(cwd) = probe.cwd() {
        roots.extend(cwd.ancestors().take(MAX_ANCESTORS).map(Path::to_path_buf));
    }
    roots.push(probe.home().to_path_buf());
    // Outermost first, so a nearer file is read later, as the tool merges them.
    for root in roots.iter().rev() {
        from_dir(root, &mut sources);
        for dir in flavor.project_dirs {
            from_dir(&root.join(dir), &mut sources);
        }
    }
    if let Some(dir) = probe.env(flavor.config_dir_env) {
        from_dir(Path::new(&dir), &mut sources);
    }
    let mut seen = BTreeSet::new();
    sources.retain(|path| seen.insert(path.clone()));
    sources
}

/// `provider.kenari.models.<id>.variants.<name>` of every readable config, as
/// `{"variants": {"<id>": ["<name>", ...]}}`, plus the files that exist and could not be
/// read as `"unreadable"`. Null when there is nothing to report.
fn inherited_variants(flavor: &Flavor, probe: &dyn Probe, global: &Path) -> Value {
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unreadable: Vec<String> = Vec::new();
    for path in config_sources(flavor, probe, global) {
        let Some(text) = probe.read_to_string(&path) else {
            // A file that is there and cannot be read is not the same as no file.
            if probe.exists(&path) {
                unreadable.push(path.display().to_string());
            }
            continue;
        };
        let Some(doc) = parse_jsonc(&text) else {
            unreadable.push(path.display().to_string());
            continue;
        };
        let Some(models) = doc
            .pointer(&format!("/provider/{PROVIDER}/models"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        for (model, entry) in models {
            if let Some(variants) = entry.get("variants").and_then(Value::as_object) {
                names
                    .entry(model.clone())
                    .or_default()
                    .extend(variants.keys().cloned());
            }
        }
    }
    if names.is_empty() && unreadable.is_empty() {
        return Value::Null;
    }
    json!({ "variants": names, "unreadable": unreadable })
}

/// The variant names detection found for `model`, safe to write as keys of the overlay
/// (R79), and how many it had to leave out. Both tools substitute `{env:...}` and
/// `{file:...}` in config text, and `{{kenari:api-key}}` is kenari's, so a name that
/// is not plain is not copied (R73a).
fn inherited_names(extra: &Value, model: &str) -> (Vec<String>, usize) {
    let Some(list) = extra
        .pointer(&format!("/variants/{}", pointer_token(model)))
        .and_then(Value::as_array)
    else {
        return (Vec::new(), 0);
    };
    let (mut kept, mut left_out) = (Vec::new(), 0);
    for name in list.iter().filter_map(Value::as_str) {
        if name.len() <= 64
            && !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '+' | '-'))
        {
            kept.push(name.to_string());
        } else {
            left_out += 1;
        }
    }
    (kept, left_out)
}

/// Every variant name the tools derive on their own for a model of the three SDKs used here
/// (`provider/transform.ts`, `variants`, OpenCode 1.18.35 and Kilo 7.8.3): the effort lists of
/// `@ai-sdk/openai-compatible`, `@ai-sdk/openai` and `@ai-sdk/anthropic`, GLM-5.2's `high` and
/// `max`, and the `none` and `thinking` pair of MiniMax M3. Only a `disabled` entry per name
/// removes one, and a name outside this list that a models.dev entry carries stays (the
/// catalog of that entry is not known here).
const DERIVED_NAMES: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "thinking",
];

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
///
/// The tools derive variants from the model id and keep them unless the config disables the
/// name, and they reuse the variants of a models.dev entry of the same id whatever `reasoning`
/// says (`provider.ts`). So a model the catalog says does not reason, or lists no level, gets
/// every name disabled, and one with levels gets the others disabled ([`DERIVED_NAMES`]).
fn variants(
    spec: &ModelSpec,
    wire: Wire,
    reasoning: Option<bool>,
    inherited: &[String],
) -> Option<Value> {
    let listed = efforts(spec);
    if reasoning != Some(false) && listed.is_none() {
        return None;
    }
    let mut out = Map::new();
    // Nothing is listed for a model that does not reason, whatever the catalog also says.
    for effort in listed
        .filter(|_| reasoning != Some(false))
        .unwrap_or_default()
    {
        out.insert(
            effort.as_str().to_string(),
            variant_for(wire, effort.as_str()),
        );
    }
    // The tools' own names, and every name the user's configs gave this model (R79).
    for name in DERIVED_NAMES
        .iter()
        .copied()
        .chain(inherited.iter().map(String::as_str))
    {
        if !out.contains_key(name) {
            out.insert(name.to_string(), json!({ "disabled": true }));
        }
    }
    Some(Value::Object(out))
}

/// One model in the tool's own schema, with no inherited variants.
#[cfg(test)]
pub(crate) fn render_model(spec: &ModelSpec, gateway: &Gateway) -> Value {
    render_model_with(spec, gateway, &[])
}

/// [`render_model`], with the variant names the user's configs gave this model.
pub(crate) fn render_model_with(
    spec: &ModelSpec,
    gateway: &Gateway,
    inherited: &[String],
) -> Value {
    let wire = wire_for(spec);
    let mut model = Map::new();
    // Routing is written for every model, whatever the wire (R60). Both tools deep-merge
    // the config files, so a field left out here would be whatever a user's own global or
    // project config says: another package, another URL, another API model id.
    model.insert("id".into(), json!(spec.id));
    model.insert(
        "provider".into(),
        json!({
            "npm": wire.npm(),
            "api": gateway.base_url(wire.protocol(), UrlStyle::V1),
        }),
    );
    if let Some(name) = inert_for("opencode").name(spec) {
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
    let reasoning = reasons(spec);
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
    if let Some(variants) = variants(spec, wire, reasoning, inherited) {
        model.insert("variants".into(), variants);
    }
    Value::Object(model)
}

/// The models the overlay lists: the preset's usable ones, plus the chosen default and
/// small model when the preset left them out (a person who names a model gets it). May
/// be empty, which the overlay says.
pub(crate) fn selection<'a>(
    cx: &LaunchCx<'a>,
    flavor: &Flavor,
) -> Result<Selection<'a>, PlanError> {
    let shared = &cx.shared;
    select(
        shared,
        flavor.name,
        &Protocol::ALL,
        &|_| CHAT_FIRST.to_vec(),
        &[
            ("model", shared.choices.model.as_deref()),
            ("small model", shared.choices.small_model.as_deref()),
        ],
    )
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
    let base = gateway.base_url(provider_wire.protocol(), UrlStyle::V1);
    let mut notices = Vec::new();

    let mut options = Map::new();
    options.insert("apiKey".into(), json!(format!("{{env:{KEY_ENV}}}")));
    // `options.baseURL` beats every `api` in both tools, a user's included, so the plan
    // sets it. All three wires share this URL (the SDKs add their own path), and each
    // model still names its own `provider.{npm,api}` (R60).
    options.insert("baseURL".into(), json!(base));
    let headers = shared.attribution_headers(flavor.id, cx.detection);
    if let Some(headers) = header_map(&headers) {
        options.insert("headers".into(), Value::Object(headers));
    }

    let mut provider = Map::new();
    provider.insert("name".into(), json!("Kenari"));
    provider.insert("npm".into(), json!(provider_wire.npm()));
    provider.insert("api".into(), json!(base));
    provider.insert("env".into(), json!([KEY_ENV]));
    provider.insert("options".into(), Value::Object(options));
    if models.is_empty() {
        // Only reached with an empty catalog (see `launch`).
        notices.push(notice(
            NoticeLevel::Warning,
            format!(
                "Kenari's model list is empty, so {} shows its own built-in list for Kenari, which may be out of date. Run: kenari models",
                flavor.name
            ),
        ));
    } else {
        for path in cx
            .detection
            .extra
            .get("unreadable")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "{path} could not be read (is it valid JSON?), so kenari cannot tell which reasoning variants it gives Kenari's models, and any it defines stay selectable"
                ),
            ));
        }
        // A user's own blacklist would hide models the plan lists.
        provider.insert("blacklist".into(), json!([]));
        provider.insert(
            "whitelist".into(),
            Value::Array(models.iter().map(|m| json!(m.id)).collect()),
        );
        let mut rendered = Map::new();
        let mut left_out = 0;
        for model in models {
            let (inherited, skipped) = inherited_names(&cx.detection.extra, &model.id);
            left_out += skipped;
            rendered.insert(
                model.id.clone(),
                render_model_with(model, gateway, &inherited),
            );
        }
        provider.insert("models".into(), Value::Object(rendered));
        if left_out > 0 {
            notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "{left_out} reasoning variant name(s) in your {} config use characters kenari will not copy into the session's config ({{, }}, spaces and the like), so they were not disabled for Kenari's models and stay selectable. Rename them to plain letters, digits and - _ . : +",
                    flavor.name
                ),
            ));
        }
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
    guard_passthrough(flavor.name, cx.args, flavor.guard)?;
    let models = selection(cx, flavor)?.models();
    // An empty catalog leaves the tool's own Kenari list (and says so). A catalog with
    // models and a selection with none is the person's preset, which a built-in list
    // would silently ignore, paid models included (R56).
    if models.is_empty() && !cx.shared.catalog.is_empty() {
        return Err(PlanError::Invalid(format!(
            "the preset selects no Kenari model {} can use, so its list would be empty. Choose another preset, or run: kenari models",
            flavor.name
        )));
    }
    let (config, mut notices) = overlay(flavor, cx, &models);

    // The session's config is this one. An inline config the person (or a tool that starts
    // this one) already exported is not folded in: it can hold their own provider keys, and
    // it would then be printed with the rest of the plan by `--dry-run`. It is named, so the
    // person knows to move it into a file, which still applies underneath.
    if cx.shared.env(flavor.config_env).is_some() {
        notices.push(notice(
            NoticeLevel::Warning,
            format!(
                "ignoring {} from your environment; this session sets its own for Kenari. If it holds settings you want, move it into a config file such as ~/.config/{}/{}, which still applies underneath.",
                flavor.config_env, flavor.config_dir, flavor.config_files[0]
            ),
        ));
    }

    let mut plan =
        LaunchPlan::new(program(cx.detection, flavor.binaries[0])).args(cx.args.iter().cloned());
    put(&mut plan, KEY_ENV, EnvValue::Key);
    put(
        &mut plan,
        flavor.config_env,
        EnvValue::Lit(config.to_string()),
    );
    plan.notices.extend(notices);
    Ok(plan)
}

#[cfg(test)]
mod tests;
