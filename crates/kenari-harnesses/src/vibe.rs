//! Mistral Vibe (`mistral-vibe`, binary `vibe`). DESIGN.md §13: ShadowHome over
//! `VIBE_HOME` with `config.toml` merged.
//!
//! Vibe reads providers (`[[providers]]`) and models (`[[models]]`) from
//! `$VIBE_HOME/config.toml` and an API key from the environment variable a provider
//! names in `api_key_env_var`. So the plan gives Vibe a shadow of its home (every real
//! entry linked, so `.env`, history, trusted folders and logs stay visible) whose
//! `config.toml` is the user's file with Kenari's providers and models upserted, and
//! gives the child the launch's stand-in (R90) under this launch's own variable name
//! (`SharedCx::key_env`, R81: `KENARI_KEY_` and 16 random hex digits), which the provider
//! names in `api_key_env_var`. Every provider's `api_base` is the router's address
//! (`{{kenari:router-url}}`, filled in by the executor once the router is up); the router
//! alone holds the Kenari key and adds the `X-Kenari-Client` header, so the providers carry
//! no `extra_headers`. The key is never in the process or on disk. The model is
//! pinned twice (R76): by `active_model` in that file, and by `VIBE_ACTIVE_MODEL` in the
//! child's environment on every launch that has a model. The second is the one that
//! holds. Vibe's layers, lowest to highest (`core/config/default_orchestrator.py`), are
//! the user's `config.toml`, the project's `.vibe/config.toml`, `VIBE_*` variables read
//! without regard to case, then runtime overrides and an administrator's enforced config.
//! So the environment beats whichever project file Vibe ends up reading, including the one
//! of a `--workdir` it changes into after kenari has looked at its own directory, and no
//! detection is needed to be sure of it (confirmed on the real binary, docs/smoke/vibe.md).
//! The cost: a `/model` switch inside Vibe is saved to the file and does not outvote the
//! variable, so it does not stick. An exported `VIBE_ACTIVE_MODEL` in any spelling
//! (`vibe_active_model`, `Vibe_Active_Model`) is removed from the child with a notice.
//! What kenari cannot reach: an agent profile (`--agent lean` sets `active_model` above the
//! environment) and an administrator's enforced config.
//!
//! Vibe's configuration has more layers than the user's file (R71). `$VIBE_HOME/.env` is
//! loaded into the environment first for every variable the process does not already have.
//! So the shadow owns `.env` too: the names that would beat the plan
//! (`VIBE_ACTIVE_MODEL` when a model is chosen, the legacy `KENARI_API_KEY` always, each in every
//! spelling the file uses) are removed from it, every other line is kept byte for byte
//! (R78). python-dotenv expands `${NAME}` in every value (R74): a line that stays and refers
//! to a name the plan removes or sets would take the value kenari chose instead of the
//! one the person wrote (`MISTRAL_API_KEY="${KENARI_API_KEY}"` would hand the Kenari key to
//! Mistral), so such a line refuses the launch, naming the file, the line and the two
//! variables. Detection (Full) reads `.env` through the probe for this and keeps names and
//! line numbers, never values. Detection also reads the project file through the probe,
//! for the notice that says it is being outvoted.
//!
//! The renderer ([`render_model`]) maps one `ModelSpec` to a Vibe `[[models]]` entry:
//!
//! | `ModelSpec` | Vibe model |
//! |---|---|
//! | `id`, `name` | `name`, `display_name`, with `alias` `kenari/<id>` |
//! | protocol | `provider` (`kenari`, `kenari-responses`, `kenari-anthropic`) |
//! | `context` | `max_context_length` (left out when unknown: Vibe then has no window to compact against) |
//! | `Image` input | `supports_images` (Vibe has no pdf, file, audio or video input) |
//! | efforts, toggle | `thinking_levels`, `thinking` (see [`thinking_levels`] and [`vibe_level`]) |
//!
//! `max_output` has no Vibe field (its Anthropic style asks for 32768 tokens when thinking
//! and 8192 otherwise), `tool_call` none either, and `price` is not mapped: Kenari's is
//! rupiah, Vibe's is per-million dollars.
//!
//! Protocol per model comes from [`pick_protocol`], one provider each: `kenari`
//! (`api_style = "openai"`, base URL with `/v1`), `kenari-responses`
//! (`openai-responses`, same base) and `kenari-anthropic` (`anthropic`, base URL without
//! `/v1`, because Vibe appends `/v1/messages`). The `reasoning` style is Mistral's own
//! thinking-block format and is not used. Only the providers a model uses are written.

use std::path::Path;

use kenari_core::endpoint::LEGACY_KEY_ENVS;
use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
    ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{
    dotenv_facts, guard_passthrough, notice, override_notice, program, refuse_dotenv_references,
    tidy_env, unexpressed_effort, Guard,
};
use kenari_edit::dotenv::fold_eq;

use crate::gwmodel::{
    alias, base_url, can_turn_off, detect_binary, effort_use, efforts, guide_model, inert_for,
    left_out_notice, no_model_notice, pointer_token, probe_home, provider_id, real_home, reasons,
    router_url, select, takes_images, tool_notice, CHAT_FIRST,
};

pub struct Vibe;

static META: Meta = Meta {
    id: "vibe",
    name: "Mistral Vibe",
    aliases: &["mistral-vibe"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/mistralai/mistral-vibe",
    provider_docs: "https://github.com/mistralai/mistral-vibe#configuration",
    alternative: None,
    unsupported_reason: None,
};

/// R61. Mistral Vibe 2.26.0 (`vibe/cli/entrypoint.py`, argparse): no option names an
/// endpoint, a key, a provider or a config file. `--workdir` and `--trust` decide which
/// project `.vibe/config.toml` applies, which is detection's business (R71).
pub(crate) const GUARD: Guard = Guard::none(
    "Mistral Vibe 2.26.0 cli/entrypoint.py: no option sets an endpoint, key, provider or config file",
);

const HOME_VAR: &str = "VIBE_HOME";
const HOME_DEFAULT: &str = ".vibe";
/// The variable Vibe's environment layer reads `active_model` from.
const ACTIVE_MODEL_VAR: &str = "VIBE_ACTIVE_MODEL";

/// What Full detection leaves in `Detection::extra`: the path of the project config file
/// that sets `active_model` (or null), and whether the user's `config.toml` spells `models`
/// as a table of aliases instead of `[[models]]`.
const PROJECT_ACTIVE_MODEL: &str = "project_active_model";
const MODELS_TABLE: &str = "models_table";
/// And what it found in `$VIBE_HOME/.env` (R74, R76): the file's `${NAME}` references
/// ([`dotenv_facts`]) and the spellings of the names kenari removes that the file uses
/// (Vibe's loaders ignore case). Variable names and line numbers only, never a value.
const DOTENV_FACTS: &str = "dotenv";
const DOTENV_SPELLINGS: &str = "dotenv_spellings";

/// The levels Vibe's `thinking` and `thinking_levels` accept, in its picker order
/// (`vibe/config_values.py`).
const VIBE_LEVELS: [&str; 5] = ["off", "low", "medium", "high", "max"];

impl Harness for Vibe {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        let mut detection = detect_binary(
            probe,
            "vibe",
            vec![home.join("config.toml"), home.join(".env")],
        );
        if depth == Depth::Full {
            let env_path = home.join(".env");
            // R82: `read` remembers a file that is there and was not read, which is not
            // the same as no file; `launch` refuses on it.
            let dotenv = detection.read(probe, &env_path);
            detection.extra = json!({
                PROJECT_ACTIVE_MODEL: project_active_model(probe, &home),
                MODELS_TABLE: models_table(probe, &home),
                DOTENV_FACTS: dotenv
                    .as_deref()
                    .map_or(Value::Null, |text| dotenv_facts(&env_path.display().to_string(), text)),
                DOTENV_SPELLINGS: dotenv
                    .as_deref()
                    .map(dotenv_spellings)
                    .unwrap_or_default(),
            });
        }
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// The release the smoke in `docs/smoke/vibe.md` ran against, bounded below the next
    /// minor: an initial range, widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2.26.0, <2.27.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::ShadowHome, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        // No `small_model`: Vibe's utility models are chosen by Vibe itself.
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "Kenari model Vibe starts on (active_model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models Vibe lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "thinking level Vibe starts the chosen model at",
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
        let chosen_id = shared.choices.model.as_deref();
        let mut notices = Vec::new();

        let picked = &selection.picked;

        let facts = &cx.detection.extra;
        let table = facts[MODELS_TABLE].as_bool() == Some(true);
        let mut edits = Vec::new();
        for protocol in CHAT_FIRST {
            if picked.iter().any(|(_, p)| *p == protocol) {
                edits.push(Edit::Upsert {
                    pointer: "/providers".into(),
                    key: "name",
                    value: render_provider(protocol, shared.key_env),
                });
            }
        }
        for (spec, protocol) in picked {
            let mut model = render_model(spec, *protocol);
            if Some(spec.id.as_str()) == chosen_id {
                notices.extend(pin_effort(shared, spec, *protocol, &mut model)?);
            }
            edits.push(if table {
                // `[models.<alias>]`, a spelling Vibe reads as readily as `[[models]]`
                // and an array upsert cannot merge into. The entry names its own alias,
                // which Vibe checks against the key.
                Edit::Set {
                    pointer: format!("/models/{}", pointer_token(&alias(&spec.id))),
                    value: model,
                }
            } else {
                Edit::Upsert {
                    pointer: "/models".into(),
                    key: "alias",
                    value: model,
                }
            });
        }

        let mut plan = LaunchPlan::new(program(cx.detection, "vibe"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));
        match shared.chosen_model() {
            Some(model) => {
                // In the shadow config too, so the file the session writes reads the same.
                edits.push(Edit::Set {
                    pointer: "/active_model".into(),
                    value: json!(alias(&model.id)),
                });
                notices.extend(tool_notice("Mistral Vibe", model));
                // And always in the environment (R76): that layer is the highest one a
                // plan can reach, above the user's file and above whichever project
                // `.vibe/config.toml` Vibe ends up reading, including the one of a
                // `--workdir` kenari never looked at. A `/model` switch inside Vibe is
                // saved to the file and does not outvote it.
                plan = plan.env(ACTIVE_MODEL_VAR, EnvValue::Lit(alias(&model.id)));
                // Vibe reads `VIBE_*` without regard to case, so `vibe_active_model` is
                // the same setting as `VIBE_ACTIVE_MODEL`: every spelling the person has
                // exported goes, and they hear about it.
                let spellings = exported_spellings(shared);
                plan.env_remove.extend(spellings.iter().cloned());
                notices.extend(override_notice(&spellings, "your environment"));
                if let Some(path) = facts[PROJECT_ACTIVE_MODEL].as_str() {
                    notices.push(notice(
                        NoticeLevel::Warning,
                        format!(
                            "{path} sets active_model, which outranks your own Vibe config, so this session selects {} with {ACTIVE_MODEL_VAR}, which outranks that file. A /model switch inside Vibe will not stick; edit that file to change what plain vibe starts on.",
                            model.id
                        ),
                    ));
                }
            }
            None => {
                notices.push(no_model_notice("Mistral Vibe", "kenari vibe --model <id>"));
                if shared.choices.effort.is_some() {
                    notices.push(notice(
                        NoticeLevel::Warning,
                        "the effort setting applies to a chosen Kenari model, and none is chosen, so Vibe keeps its own thinking level",
                    ));
                }
            }
        }
        // R82: a `.env` that is there and was not read (too large, no permission, a
        // transient error) cannot be checked, and the executor reads it later without the
        // limit that stopped detection, so the launch fails closed.
        let env_path = real_home(shared, HOME_VAR, HOME_DEFAULT).join(".env");
        cx.detection.refuse_if_unread(
            &[env_path.as_path()],
            "lines that expand the variables this session sets",
        )?;
        // R74: the lines of `.env` that stay must not pick up a name kenari removes or sets.
        let model_chosen = shared.chosen_model().is_some();
        let removals = dotenv_removals(model_chosen, &facts[DOTENV_SPELLINGS]);
        let removed = canonical_removals(model_chosen);
        // The names the plan sets as well: this launch's key variable, which no file can
        // name, is watched all the same (R81, defence in depth).
        let mut watched = removed.clone();
        watched.push(shared.key_env);
        refuse_dotenv_references(&facts[DOTENV_FACTS], &removed, &watched, true)?;
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home(shared, HOME_VAR, HOME_DEFAULT),
            files: vec![
                ShadowFile {
                    rel: "config.toml".into(),
                    content: ShadowContent::Merge {
                        format: Format::Toml,
                        edits,
                    },
                },
                // Vibe loads this file into every variable the process lacks, before it
                // reads its layers. The two that would beat the plan are removed from the
                // shadow's copy; the rest, the person's other keys, stay (R64, R71).
                ShadowFile {
                    rel: ".env".into(),
                    content: ShadowContent::Merge {
                        format: Format::DotEnv,
                        edits: removals,
                    },
                },
            ],
        });
        tidy_env(&mut plan);
        plan.notices.extend(notices);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        plan.args
            .extend(cx.args.iter().map(|a| kenari_plan::Arg::Lit(a.clone())));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = base_url(cx.gateway, Protocol::OpenAiChat);
        let messages = base_url(cx.gateway, Protocol::AnthropicMessages);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                format!(
                    "Mistral Vibe reads providers and models from ~/.vibe/config.toml (or $VIBE_HOME/config.toml). Add Kenari:\n\nactive_model = \"kenari/{model}\"\n\n[[providers]]\nname = \"kenari\"\napi_base = \"{chat}\"\napi_key_env_var = \"KENARI_API_KEY\"\napi_style = \"openai\"\nbackend = \"generic\"\n\n[[models]]\nname = \"{model}\"\nprovider = \"kenari\"\nalias = \"kenari/{model}\"\nsupports_images = true\nmax_context_length = 200000\nthinking_levels = [\"off\", \"low\", \"medium\", \"high\"]"
                ),
                "api_key_env_var names the variable that holds the key. Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs vibe: export KENARI_API_KEY=kn-...  Vibe also reads it from ~/.vibe/.env, but exporting keeps the key out of files.".into(),
                format!(
                    "Claude models also speak Messages: add a provider with api_style = \"anthropic\" and api_base = \"{messages}\" (no /v1: Vibe adds /v1/messages). api_style = \"openai-responses\" with the /v1 URL is the Responses API. Leave \"reasoning\" alone: that is Mistral's own thinking-block format."
                ),
                "Each model says what it can do: supports_images = true for a model that reads images, max_context_length for its window, and thinking_levels for the thinking levels it offers (Vibe knows off, low, medium, high and max). `kenari models` shows what each Kenari model supports.".into(),
                format!("Pick the model with active_model in config.toml, or VIBE_ACTIVE_MODEL=kenari/{model} vibe. The variable outranks config.toml, a project's .vibe/config.toml included, and it is read without regard to case."),
                "`kenari vibe` does this per session without editing config.toml: it gives Vibe a temporary home that links your own files and carries a generated config.toml with the live catalog pointed at a local router that holds your key (Vibe gets a stand-in credential made for that run, never the key), and starts Vibe with VIBE_ACTIVE_MODEL set to the chosen model (so a /model switch inside the session does not stick). The key reaches Vibe under a variable name made for that run, and kenari removes KENARI_API_KEY from Vibe's environment, so a reference to KENARI_API_KEY in your files resolves to nothing. A line in ~/.vibe/.env that refers to ${KENARI_API_KEY} or ${VIBE_ACTIVE_MODEL}, or a ~/.vibe/.env that kenari cannot read, stops the launch.".into(),
            ],
            links: vec![
                ("Mistral Vibe".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The names the shadow's `.env` loses and the plan sets or removes for the child: the
/// legacy key name, always (the child no longer has it, R81, so a reference to it in this
/// file resolves to nothing, and the line that defines it would only mislead), and
/// `VIBE_ACTIVE_MODEL` when a Kenari model is chosen (otherwise the person's own
/// selection stays theirs, as their exported variable does).
fn canonical_removals(model_chosen: bool) -> Vec<&'static str> {
    let mut names = vec![];
    if model_chosen {
        names.push(ACTIVE_MODEL_VAR);
    }
    names.extend(LEGACY_KEY_ENVS.iter().copied());
    names
}

/// One `Remove` per spelling: the canonical names, then every other spelling the file
/// uses (`spellings`, from detection), because the loaders that read the file ignore case
/// (R76). The edits name keys exactly.
fn dotenv_removals(model_chosen: bool, spellings: &Value) -> Vec<Edit> {
    let mut names: Vec<String> = canonical_removals(model_chosen)
        .into_iter()
        .map(str::to_string)
        .collect();
    let removed = names.clone();
    for spelling in spellings
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let wanted = removed.iter().any(|name| fold_eq(name, spelling));
        if wanted && !names.iter().any(|n| n == spelling) {
            names.push(spelling.to_string());
        }
    }
    names
        .into_iter()
        .map(|name| Edit::Remove {
            pointer: format!("/{}", pointer_token(&name)),
        })
        .collect()
}

/// Every name in `.env` that is, without regard to case, one kenari may remove from it.
/// Detection does not know whether a model will be chosen, so both names are looked for.
fn dotenv_spellings(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for key in kenari_edit::dotenv::keys(text) {
        let ours = std::iter::once(&ACTIVE_MODEL_VAR)
            .chain(LEGACY_KEY_ENVS.iter())
            .any(|n| fold_eq(n, &key));
        if ours && !found.contains(&key) {
            found.push(key);
        }
    }
    found
}

/// The exported variables that are `VIBE_ACTIVE_MODEL` in any case and not empty (Vibe's
/// environment layer ignores empty values), by exact name. The exact name itself is
/// included when set: the plan sets it too, which replaces it.
fn exported_spellings(shared: &SharedCx<'_>) -> Vec<String> {
    shared
        .env
        .iter()
        .filter(|(name, value)| fold_eq(name, ACTIVE_MODEL_VAR) && !value.is_empty())
        .map(|(name, _)| name.clone())
        .collect()
}

/// The project config file Vibe would read for the launch directory, when it sets
/// `active_model`: Vibe looks for `.vibe/config.toml` in the working directory and in each
/// parent, the first one found being the only one read, and stops at the directory that
/// holds its own home (`~`), whose `.vibe/config.toml` is the user's file. `null` when
/// there is none, or it does not select a model. Read through the probe, never echoed.
fn project_active_model(probe: &dyn Probe, vibe_home: &Path) -> Value {
    let Some(cwd) = probe.cwd() else {
        return Value::Null;
    };
    let stop = vibe_home.parent();
    let rel = Path::new(".vibe/config.toml");
    for dir in cwd.ancestors() {
        if Some(dir) == stop {
            break;
        }
        let found = if dir == cwd {
            probe.read_project_file(rel)
        } else {
            probe.read_to_string(&dir.join(rel))
        };
        let Some(text) = found else { continue };
        let selects = kenari_edit::parse(Format::Toml, &text)
            .ok()
            .is_some_and(|doc| doc["active_model"].as_str().is_some_and(|m| !m.is_empty()));
        return if selects {
            json!(dir.join(rel).display().to_string())
        } else {
            Value::Null
        };
    }
    Value::Null
}

/// Whether the user's `config.toml` holds `models` as a table of aliases (`[models.x]`).
fn models_table(probe: &dyn Probe, vibe_home: &Path) -> bool {
    probe
        .read_to_string(&vibe_home.join("config.toml"))
        .and_then(|text| kenari_edit::parse(Format::Toml, &text).ok())
        .is_some_and(|doc| doc["models"].is_object())
}

fn api_style(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai",
        Protocol::OpenAiResponses => "openai-responses",
        Protocol::AnthropicMessages => "anthropic",
    }
}

/// One `[[providers]]` entry. The credential is the variable's name, never its value, and the
/// URL is the router's (R90).
fn render_provider(protocol: Protocol, key_env: &str) -> Value {
    let mut provider = Map::new();
    provider.insert("name".into(), json!(provider_id(protocol)));
    provider.insert("api_base".into(), json!(router_url(protocol)));
    provider.insert("api_key_env_var".into(), json!(key_env));
    provider.insert("api_style".into(), json!(api_style(protocol)));
    provider.insert("backend".into(), json!("generic"));
    Value::Object(provider)
}

/// One `ModelSpec` as a Vibe `[[models]]` entry.
pub(crate) fn render_model(spec: &ModelSpec, protocol: Protocol) -> Value {
    let mut model = Map::new();
    model.insert("name".into(), json!(spec.id));
    model.insert("provider".into(), json!(provider_id(protocol)));
    model.insert("alias".into(), json!(alias(&spec.id)));
    if let Some(name) = inert_for(META.id).name(spec) {
        model.insert("display_name".into(), json!(name));
    }
    // Vibe defaults images off, so a gateway that published no modalities and one that
    // said "text only" read the same. Only a published list is written.
    if !spec.input.is_empty() {
        model.insert("supports_images".into(), json!(takes_images(spec)));
    }
    if let Some(context) = spec.context.filter(|c| *c > 0) {
        model.insert("max_context_length".into(), json!(context));
    }
    if let Some(levels) = thinking_levels(spec, protocol) {
        // The level a model lands on when Vibe is not told: `high` if offered, else the
        // last. The gateway's own default replaces that when Vibe can express it.
        if let Some(default) = spec
            .reasoning
            .default
            .as_ref()
            .and_then(|d| vibe_level(d.as_str(), protocol))
            .filter(|d| levels.contains(d))
        {
            model.insert("thinking".into(), json!(default));
        }
        model.insert("thinking_levels".into(), json!(levels));
    }
    Value::Object(model)
}

/// Vibe's level for a gateway effort over `protocol`, `None` when Vibe cannot send it.
///
/// Vibe sends its level name as the effort verbatim (`reasoning_effort` over Chat,
/// `output_config.effort` over Messages), with two exceptions on Responses, where it
/// sends `off` as `none` and `max` as `xhigh` (`_map_reasoning_effort`). So `max` is
/// the gateway's `max` on two protocols and its `xhigh` on the third, `minimal` and
/// (off Responses) `xhigh` have no Vibe level, and `none` is `off`.
fn vibe_level(effort: &str, protocol: Protocol) -> Option<&'static str> {
    let responses = protocol == Protocol::OpenAiResponses;
    match effort {
        "none" => Some("off"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "max" if !responses => Some("max"),
        "xhigh" if responses => Some("max"),
        _ => None,
    }
}

/// The `thinking_levels` list: the levels the model advertises that Vibe can send over
/// `protocol` (see [`vibe_level`]), plus `off` unless the gateway says reasoning cannot
/// be turned off. Vibe sends the level as the effort, and nothing for `off` over Chat
/// and Messages.
///
/// - not a reasoning model: `["off"]`, which is how Vibe says "no thinking control",
/// - nothing published: `None`, so Vibe's own five levels stay and the gateway clamps,
/// - a toggle with no levels: `["off", "high"]`,
/// - levels, none of which Vibe can send (only `minimal`, or `xhigh` off Responses):
///   `None`, because offering `off` alone would turn a reasoning model's thinking off.
fn thinking_levels(spec: &ModelSpec, protocol: Protocol) -> Option<Vec<&'static str>> {
    match reasons(spec)? {
        false => Some(vec!["off"]),
        true => {
            let published = efforts(spec).filter(|list| !list.is_empty());
            let Some(list) = published else {
                return (spec.reasoning.toggle == Some(true)).then(|| vec!["off", "high"]);
            };
            let mut levels = Vec::new();
            if can_turn_off(spec) != Some(false) {
                levels.push("off");
            }
            for level in ["low", "medium", "high", "max"] {
                if list
                    .iter()
                    .any(|e| vibe_level(e.as_str(), protocol) == Some(level))
                {
                    levels.push(level);
                }
            }
            (levels.iter().any(|l| *l != "off")).then_some(levels)
        }
    }
}

/// Start the chosen model at the pinned effort: Vibe's `thinking` field on its entry.
/// A level the model's `thinking_levels` lacks would be reset by Vibe, and one Vibe cannot
/// send on this route is never sent. A level typed on the command line that falls in
/// either case is refused (R80); one saved in the config is said and left out.
fn pin_effort(
    shared: &SharedCx<'_>,
    spec: &ModelSpec,
    protocol: Protocol,
    model: &mut Value,
) -> Result<Vec<kenari_plan::Notice>, PlanError> {
    let Some(effort) = &shared.choices.effort else {
        return Ok(Vec::new());
    };
    // A model that does not reason is sent no effort (the shared tri-state): the model's
    // limit, said and not refused.
    let used = effort_use(spec, effort.as_str());
    if !used.sent() {
        return Ok(used.notice().into_iter().collect());
    }
    let level = effort.as_str();
    let Some(wanted) = vibe_level(level, protocol) else {
        let sends = VIBE_LEVELS.join(", ");
        return Ok(vec![unexpressed_effort(
            shared,
            "Mistral Vibe",
            level,
            &format!("Vibe cannot send that thinking level to {} (it sends {sends})", spec.id),
            "Choose one of those, or leave --effort off",
            format!(
                "Vibe cannot send the thinking level \"{level}\" to {} (it sends {sends}), so the model starts at its own default",
                spec.id
            ),
        )?]);
    };
    let offered: Vec<&str> = model
        .get("thinking_levels")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_else(|| VIBE_LEVELS.to_vec());
    if !offered.contains(&wanted) {
        let list = offered.join(", ");
        return Ok(vec![unexpressed_effort(
            shared,
            "Mistral Vibe",
            level,
            &format!("{} offers {list} in Vibe, not \"{wanted}\"", spec.id),
            &format!("Choose one of {list}, or leave --effort off"),
            format!(
                "{} offers {list} in Vibe, not \"{wanted}\", so it starts at Vibe's default for it",
                spec.id
            ),
        )?]);
    }
    let mut said: Vec<kenari_plan::Notice> = used.notice().into_iter().collect();
    if wanted == "off" && protocol == Protocol::OpenAiChat {
        // R80, R86: a typed level fails inside `unexpressed_effort`. A saved one is said
        // and withheld: it returns here without writing `thinking`, so the entry keeps
        // what `render_model` gave it (the model's own default, or nothing).
        // Over Chat Completions Vibe leaves `reasoning_effort` out when thinking is off
        // (only its Responses adapter turns `off` into `none`), so a model that reasons
        // unless told otherwise still does (F7, N8).
        said.push(unexpressed_effort(
            shared,
            "Mistral Vibe",
            level,
            &format!(
                "over Chat Completions Vibe sends no reasoning setting when thinking is off, so {} would not be told to stop reasoning",
                spec.id
            ),
            "Use --effort low for the least thinking, or leave --effort off",
            format!(
                "Vibe sends no reasoning setting over Chat Completions when thinking is off, so {} may still reason by its own default; \"none\" cannot be expressed on this route",
                spec.id
            ),
        )?);
        return Ok(said);
    }
    model["thinking"] = json!(wanted);
    Ok(said)
}

#[cfg(test)]
mod tests;
