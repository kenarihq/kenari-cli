//! Kimi Code CLI (`@moonshot-ai/kimi-code`, binary `kimi`). DESIGN.md §13: ShadowHome
//! over `KIMI_CODE_HOME` with `config.toml` merged. (This is the TypeScript successor of
//! the archived Python `kimi-cli`; its config moved from `~/.kimi` to `~/.kimi-code`.)
//!
//! Kimi reads provider credentials only from the config file or from a variable a
//! provider names in `api_key_env`; a bare `export KIMI_API_KEY` does nothing. So the
//! plan gives Kimi a shadow of its data directory (every real entry linked, so OAuth
//! logins, sessions and `tui.toml` stay visible) whose `config.toml` is the user's file
//! with the Kenari providers and model aliases set, and gives the child the launch's
//! stand-in (R90) under this launch's own variable (`SharedCx::key_env`, R81), which the
//! providers name in `api_key_env` (re-read on every request). Every provider's `base_url` is
//! the router's address (`{{kenari:router-url}}`, filled in by the executor once the router is
//! up), and the router, which alone holds the Kenari key, attaches it and the
//! `X-Kenari-Client` attribution header (so the providers carry no `custom_headers`). The key
//! is never in the process or on disk, and the child has no `KENARI_API_KEY`, so an
//! `api_key_env` of that name in a provider the person wrote resolves to nothing.
//!
//! Inherited state (R64, R71). Kimi's environment overlay makes a model of its own out of
//! `KIMI_MODEL_NAME` and its family and replaces `default_model` with it, so that family is
//! removed from the child (with a notice) whenever a Kenari model is chosen. `[thinking]
//! enabled = false` in the person's file wins over any effort, so a usable effort also
//! writes `enabled = true`. The other files Kimi links from its data directory (`tui.toml`,
//! credentials, sessions) carry nothing that routes a request: the per-model and
//! per-provider tables the plan writes replace whole tables, so a stale `api_key` or
//! `oauth` in a `kenari*` table goes with the table (audited against 2.1.1).
//!
//! The renderer ([`render_model`]) maps one `ModelSpec` to a Kimi `[models."<alias>"]`
//! table, following the rules Kimi's own models.dev importer uses
//! (`kosong/src/catalog.ts`), so a model looks the same here as after
//! `kimi provider catalog add`:
//!
//! | `ModelSpec` | Kimi model |
//! |---|---|
//! | `id` | `model`, with alias `kenari/<id>` and provider by protocol |
//! | `context` | `max_context_size` (required by Kimi: 131072 when the gateway says nothing, Kimi's own default for registry imports) |
//! | `max_output` | `max_output_size` (Kimi reads it for Anthropic Messages only) |
//! | `name` | `display_name` |
//! | `Image`, `Video`, `Audio` input | capabilities `image_in`, `video_in`, `audio_in` (Kimi has no pdf or file capability) |
//! | reasoning | `thinking`, or `always_thinking` when levels exist, the gateway says there is no toggle and `none` is not one of them |
//! | `tool_call` | `tool_use`, unless the gateway says `false` |
//! | efforts | `support_efforts` (without `none`), `off_effort = "none"` when `none` is one, `default_effort` from `reasoning_default` |
//!
//! Protocol per model comes from [`pick_protocol`], one provider each: `kenari` (type
//! `openai`, Chat Completions, base URL with `/v1`), `kenari-responses` (`openai_responses`,
//! same base) and `kenari-anthropic` (`anthropic`, base URL without `/v1`: Kimi's
//! Anthropic client adds `/v1/messages`). Only the providers a model uses are written.
//!
//! The Env route in the matrix (`KIMI_MODEL_*`) defines one model, cannot say
//! `openai_responses`, and carries no capabilities for the rest of the catalog, so it is
//! left to the guide.

use kenari_core::{Modality, ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe, ShadowContent,
    ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{guard_passthrough, override_notice, program, unexpressed_effort, Guard};
use crate::gwmodel::{
    alias, base_url, can_turn_off, detect_binary, effort_use, efforts, guide_model, has_effort,
    inert_for, left_out_notice, no_model_notice, pointer_token, probe_home, provider_id, real_home,
    reasons, router_url, select, takes_images, tool_notice, CHAT_FIRST,
};

pub struct Kimi;

static META: Meta = Meta {
    id: "kimi",
    name: "Kimi Code",
    aliases: &["kimi-code"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/MoonshotAI/kimi-code",
    provider_docs: "https://moonshotai.github.io/kimi-code/en/configuration/providers.html",
    alternative: None,
    unsupported_reason: None,
};

/// R61. Kimi Code 2.1.1 (`apps/kimi-code/src/cli/commands.ts`, commander): no option of the
/// root command names an endpoint, a key, a provider or a config file (`-m` picks among the
/// aliases the config defines, which is the person's own choice). The `provider` and `login`
/// subcommands write configuration, which the shadow home keeps from the real one.
pub(crate) const GUARD: Guard = Guard::none(
    "Kimi Code 2.1.1 cli/commands.ts: no root option sets an endpoint, key, provider or config file",
);

const HOME_VAR: &str = "KIMI_CODE_HOME";
const HOME_DEFAULT: &str = ".kimi-code";

/// Where the registry document lives, for the guide. Kimi imports every provider and
/// model in it with `kimi provider add`.
const REGISTRY_URL: &str = "https://kenari.id/.well-known/models.dev.json";

/// Kimi requires a context size on every model. When the gateway publishes none this is
/// what Kimi's own registry importer writes (`CUSTOM_REGISTRY_DEFAULT_MAX_CONTEXT`):
/// below typical real windows, so Kimi compacts before the upstream rejects.
const FALLBACK_CONTEXT: u64 = 131_072;

/// The levels Kimi documents for `[thinking] effort`.
const KIMI_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The family of variables Kimi's environment overlay reads to define a model of its own
/// (`kimiModelEnvOverlay`): with `KIMI_MODEL_NAME` set, Kimi adds that model and makes it
/// the default, replacing `default_model` from the file (R71).
const MODEL_ENV_PREFIX: &str = "KIMI_MODEL_";

impl Harness for Kimi {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        detect_binary(
            probe,
            "kimi",
            vec![home.join("config.toml"), home.join("tui.toml")],
        )
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// The release the smoke in `docs/smoke/kimi.md` ran against, bounded below the next
    /// minor: an initial range, widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2.1.1, <2.2.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::ShadowHome, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        // No `small_model`: Kimi's subagent pool is not a small-model slot.
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "Kenari model Kimi Code starts on (default_model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models Kimi Code lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "thinking effort ([thinking] effort); none turns thinking off",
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

        let mut edits = Vec::new();
        let mut plan_notices = Vec::new();
        if let Some(model) = shared.chosen_model() {
            edits.push(Edit::Set {
                pointer: "/default_model".into(),
                value: json!(alias(&model.id)),
            });
            plan_notices.extend(tool_notice("Kimi Code", model));
        } else {
            plan_notices.push(no_model_notice("Kimi Code", "kenari kimi --model <id>"));
        }

        // Providers first, one per protocol in use, then the models.
        let chosen = &selection.picked;
        for protocol in CHAT_FIRST {
            if chosen.iter().any(|(_, p)| *p == protocol) {
                edits.push(Edit::Set {
                    pointer: format!("/providers/{}", provider_id(protocol)),
                    value: render_provider(protocol, shared.key_env),
                });
            }
        }
        for (spec, protocol) in chosen {
            edits.push(Edit::Set {
                pointer: format!("/models/{}", pointer_token(&alias(&spec.id))),
                value: render_model(spec, *protocol),
            });
        }

        if let Some(effort) = &shared.choices.effort {
            let level = effort.as_str();
            if level == "none" {
                edits.push(Edit::Set {
                    pointer: "/thinking/enabled".into(),
                    value: json!(false),
                });
            } else if !KIMI_EFFORTS.contains(&level) {
                // Withheld, not written: Kimi takes only its documented levels, and a
                // value outside them is left to the model's own default (R71).
                plan_notices.push(unexpressed_effort(
                    shared,
                    "Kimi Code",
                    level,
                    &format!("Kimi Code takes {} for the thinking effort", KIMI_EFFORTS.join(", ")),
                    "Choose one of those (or none to turn thinking off), or leave --effort off",
                    format!(
                        "Kimi Code takes {} for the thinking effort, not \"{level}\", so it uses each model's default",
                        KIMI_EFFORTS.join(", ")
                    ),
                )?);
            } else {
                // A model that does not reason is sent no effort (the shared tri-state).
                let used = shared.chosen_model().map(|model| effort_use(model, level));
                if used.as_ref().is_none_or(|u| u.sent()) {
                    // `enabled = false` in the person's file wins over any effort: Kimi
                    // resolves disabled thinking to `off` before it looks at `effort`.
                    edits.push(Edit::Set {
                        pointer: "/thinking/enabled".into(),
                        value: json!(true),
                    });
                    edits.push(Edit::Set {
                        pointer: "/thinking/effort".into(),
                        value: json!(level),
                    });
                }
                plan_notices.extend(used.and_then(|u| u.notice()));
            }
        }

        let mut plan = LaunchPlan::new(program(cx.detection, "kimi"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));
        // A model the person's own environment defines would replace the one chosen here
        // (R71), so the family goes from the child, with a notice, as long as a Kenari
        // model is chosen. With none chosen their own default stays theirs.
        if shared.chosen_model().is_some() {
            let set: Vec<String> = shared
                .env
                .iter()
                .filter(|(name, value)| name.starts_with(MODEL_ENV_PREFIX) && !value.is_empty())
                .map(|(name, _)| name.clone())
                .collect();
            plan.env_remove.extend(set.iter().cloned());
            plan_notices.extend(override_notice(&set, "your environment"));
        }
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home(shared, HOME_VAR, HOME_DEFAULT),
            files: vec![ShadowFile {
                rel: "config.toml".into(),
                content: ShadowContent::Merge {
                    format: Format::Toml,
                    edits,
                },
            }],
        });
        plan.notices.extend(plan_notices);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        // A person's own `-m` still wins over `default_model`.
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
                    "Kimi Code reads providers and models from ~/.kimi-code/config.toml (or $KIMI_CODE_HOME/config.toml). Add Kenari:\n\ndefault_model = \"kenari/{model}\"\n\n[providers.kenari]\ntype = \"openai\"\nbase_url = \"{chat}\"\napi_key_env = \"KENARI_API_KEY\"\n\n[models.\"kenari/{model}\"]\nprovider = \"kenari\"\nmodel = \"{model}\"\nmax_context_size = 200000\ncapabilities = [\"image_in\", \"tool_use\"]"
                ),
                "api_key_env names the variable that holds the key, and Kimi re-reads it on every request. Kimi does not read KIMI_API_KEY or OPENAI_API_KEY from the shell on its own, so keep the key out of config.toml: export KENARI_API_KEY=kn-... in the shell that runs kimi, with the key from API Keys in the Kenari dashboard.".into(),
                format!(
                    "Claude models also speak Messages: add a provider with type = \"anthropic\" and base_url = \"{messages}\" (no /v1: Kimi adds /v1/messages), and give those models max_output_size. Use type = \"openai_responses\" with the /v1 URL for the Responses API."
                ),
                "Each model needs max_context_size and says what it can do in capabilities: image_in, thinking (always_thinking when it cannot be turned off), tool_use. support_efforts lists the thinking levels it accepts, and off_effort = \"none\" the value that turns thinking off. `kenari models` shows what each Kenari model supports.".into(),
                format!(
                    "Faster, for one model and without editing the file: KIMI_MODEL_NAME={model} KIMI_MODEL_API_KEY=$KENARI_API_KEY KIMI_MODEL_PROVIDER_TYPE=openai KIMI_MODEL_BASE_URL={chat} KIMI_MODEL_MAX_CONTEXT_SIZE=200000 KIMI_MODEL_CAPABILITIES=image_in,thinking kimi"
                ),
                format!(
                    "Or import every Kenari model at once from the registry: kimi provider add {REGISTRY_URL}. That writes a [providers.kenari] table with api_key = \"\" and a kenari/<id> alias for each model. The registry names KENARI_API_KEY, but Kimi never binds it automatically, so replace api_key = \"\" with api_key_env = \"KENARI_API_KEY\" yourself, then pick a model with -m or /model."
                ),
                "`kenari kimi` does this per session without editing config.toml: it gives Kimi a temporary data directory that links your own files and carries a generated config.toml with the live catalog, pointed at a local router that holds your key: Kimi gets a stand-in credential made for that run and never the key itself.".into(),
            ],
            links: vec![
                ("Kimi Code providers".into(), META.provider_docs.to_string()),
                (
                    "Kenari registry".into(),
                    REGISTRY_URL.to_string(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

fn provider_type(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai",
        Protocol::OpenAiResponses => "openai_responses",
        Protocol::AnthropicMessages => "anthropic",
    }
}

/// One `[providers.<id>]` table. The credential is the variable's name, never its value, and
/// the URL is the router's (R90).
fn render_provider(protocol: Protocol, key_env: &str) -> Value {
    let mut table = Map::new();
    table.insert("type".into(), json!(provider_type(protocol)));
    table.insert("base_url".into(), json!(router_url(protocol)));
    table.insert("api_key_env".into(), json!(key_env));
    Value::Object(table)
}

/// One `ModelSpec` as a Kimi `[models."<alias>"]` table.
/// `adaptive_thinking` is left out on purpose: Kimi infers it from the Claude family and
/// version in the model id (`anthropic-profile.ts`), which it keeps current, and a value
/// written here would outvote that.
pub(crate) fn render_model(spec: &ModelSpec, protocol: Protocol) -> Value {
    let mut model = Map::new();
    model.insert("provider".into(), json!(provider_id(protocol)));
    model.insert("model".into(), json!(spec.id));
    model.insert(
        "max_context_size".into(),
        json!(spec.context.filter(|c| *c > 0).unwrap_or(FALLBACK_CONTEXT)),
    );
    if let Some(output) = spec.max_output.filter(|o| *o > 0) {
        model.insert("max_output_size".into(), json!(output));
    }
    if let Some(name) = inert_for(META.id).name(spec) {
        model.insert("display_name".into(), json!(name));
    }
    let capabilities = capabilities(spec);
    if !capabilities.is_empty() {
        model.insert("capabilities".into(), json!(capabilities));
    }
    if let Some(list) = efforts(spec) {
        let levels: Vec<&str> = list
            .iter()
            .map(|e| e.as_str())
            .filter(|e| *e != "none")
            .collect();
        if !levels.is_empty() {
            model.insert("support_efforts".into(), json!(levels));
            if let Some(default) = spec
                .reasoning
                .default
                .as_ref()
                .filter(|d| levels.contains(&d.as_str()))
            {
                model.insert("default_effort".into(), json!(default.as_str()));
            }
        }
        if has_effort(spec, "none") {
            model.insert("off_effort".into(), json!("none"));
        }
    }
    Value::Object(model)
}

/// Capability tags, in the order Kimi's importer writes them. Silence from the gateway
/// adds nothing, except for tools: a model that does not say it cannot call them is
/// assumed to (Kimi's importer does the same, and the agentic preset requires it).
fn capabilities(spec: &ModelSpec) -> Vec<&'static str> {
    let mut caps = Vec::new();
    if takes_images(spec) {
        caps.push("image_in");
    }
    if spec.accepts(Modality::Video) {
        caps.push("video_in");
    }
    if spec.accepts(Modality::Audio) {
        caps.push("audio_in");
    }
    if reasons(spec) == Some(true) {
        caps.push(if can_turn_off(spec) == Some(false) {
            "always_thinking"
        } else {
            "thinking"
        });
    }
    if spec.tool_call != Some(false) {
        caps.push("tool_use");
    }
    caps
}

#[cfg(test)]
mod tests;
