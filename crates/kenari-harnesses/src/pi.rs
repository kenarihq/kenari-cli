//! Pi (`@earendil-works/pi-coding-agent`, binary `pi`). DESIGN.md §13: ShadowHome over
//! `PI_CODING_AGENT_DIR` with `models.json` merged, plus Flags (`--provider`, `--model`,
//! `--thinking`).
//!
//! Pi has no inline-config variable and no built-in Kenari provider, and it reads model
//! capabilities from `models.json` only: an entry that does not say `"input":
//! ["text","image"]` is never sent an image. So the plan gives Pi a shadow of its agent
//! directory (every real entry linked, so `auth.json`, sessions, skills and the user's
//! own `models.json` providers stay visible) whose `models.json` is the user's file with
//! one provider, `kenari`, set. Nothing secret is written: the provider says
//! `"apiKey": "$NAME"`, where `NAME` is this launch's own variable (`SharedCx::key_env`,
//! R81), which holds the launch's stand-in (R90), and the child gets no `KENARI_API_KEY`.
//! The Kenari key is not in the process at all: every `baseUrl` is the router's address
//! (`{{kenari:router-url}}`, filled in by the executor once the router is up), and the router
//! attaches the key. The router also adds `X-Kenari-Client`, so the provider has no
//! `headers`.
//!
//! `auth.json` is owned too (R64, R71), and still matters after R90: Pi resolves a stored
//! credential for a provider before the `apiKey` of `models.json`, so a `kenari` entry
//! saved by an earlier `/login` (or a key since rotated) would beat the session's variable.
//! Pi would then send that old key to the router, which is not the launch's stand-in and
//! answers 401, and the session would fail. The shadow's copy lacks `/kenari` and keeps
//! every other login. It also gives each session its own
//! credential file and lock, where a link would have shared the real file under a lock
//! named after the shadow path, which two sessions do not share.
//!
//! The renderer ([`render_model`]) maps one `ModelSpec` to Pi's model schema:
//!
//! | `ModelSpec` | Pi `models.json` model |
//! |---|---|
//! | `id`, `name` | `id`, `name` |
//! | chosen protocol | `api` (`openai-completions` is the provider default), `baseUrl` |
//! | `context`, `max_output` | `contextWindow`, `maxTokens` (omitted when unknown: Pi uses 128000 and 16384) |
//! | `input` has `Image` | `input: ["text","image"]`, else `["text"]` (Pi has no pdf or file input; Kenari reads attached documents itself) |
//! | reasoning, efforts, toggle | `reasoning`, `thinkingLevelMap` (see [`thinking_level_map`]) |
//! | provider-specific needs | `compat` |
//!
//! `price` is not mapped: Kenari prices are rupiah, Pi's `cost` is dollars, and a wrong
//! number in Pi's cost display is worse than none. `tool_call` has no Pi field.
//!
//! Protocol per model comes from [`pick_protocol`]: Chat Completions normally, Messages
//! (base URL without `/v1`, Pi's Anthropic SDK appends `/v1/messages`) for Anthropic-owned
//! models that publish it, Responses for models that only publish that.

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, LockConvention, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind,
    PlanError, Probe, ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{guard_passthrough, notice, program, unexpressed_effort, Guard};
use crate::gwmodel::{
    base_url, can_turn_off, detect_binary, effort_use, efforts, guide_model, has_effort, inert_for,
    left_out_notice, no_model_notice, probe_home, real_home, reasons, router_url, select,
    takes_images, tool_notice, Picked, CHAT_FIRST, PROVIDER,
};

/// Pi treats a lock on `auth.json` nobody has touched for this long as dead (the async
/// writers' `stale`; the sync ones use 10 s, and judging by the longer never breaks a live
/// one).
const AUTH_LOCK_STALE_MS: u64 = 30_000;

/// How long a write-back waits for Pi's lock on `auth.json` before the session's file goes
/// to recovery.
const AUTH_LOCK_WAIT_MS: u64 = 10_000;

pub struct Pi;

static META: Meta = Meta {
    id: "pi",
    name: "Pi",
    aliases: &[],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://pi.dev",
    provider_docs:
        "https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/models.md",
    alternative: None,
    unsupported_reason: None,
};

/// R61. Pi 1.0.4 (`pi --help`): `--provider` picks the provider `--model` is looked up in
/// (the plan passes `--provider kenari`; a later one would win) and `--api-key` is the key
/// of that provider, beating the environment variable the generated `models.json` names.
/// `--model` is left alone: a person who names another model gets it.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Pi 1.0.4 `pi --help`: --provider and --api-key",
    flags: &["--provider", "--api-key"],
    ..Guard::none("")
};

/// The agent directory variable, and where it defaults to under the home directory.
const HOME_VAR: &str = "PI_CODING_AGENT_DIR";
const HOME_DEFAULT: &str = ".pi/agent";

/// Pi's thinking levels in the order its picker shows them (`getSupportedThinkingLevels`).
const PI_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

impl Harness for Pi {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model"]
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        detect_binary(
            probe,
            "pi",
            vec![
                home.join("models.json"),
                home.join("settings.json"),
                home.join("auth.json"),
            ],
        )
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// The release the smoke in `docs/smoke/pi.md` ran against. The canary of 2026-10-10
    /// (`docs/canary/2026-10-10.md`) ran Pi 1.1.0 through every step, so the range reaches
    /// 1.2.0 (the rule of `docs/release.md`, item 8).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.0.4, <1.2.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[
            Strategy::Env,
            Strategy::Flags,
            Strategy::ShadowHome,
            Strategy::Router,
        ]
    }

    fn options(&self) -> OptionSchema {
        // No `small_model`: Pi has no background-task model to give it to.
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "Kenari model Pi starts on (--provider kenari --model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models Pi lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "thinking level Pi starts at (--thinking)",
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
        let provider = render_provider(shared, &selection.picked);

        let mut plan = LaunchPlan::new(program(cx.detection, "pi"));
        plan.router = Some(cx.router_spec());
        plan = plan
            // The only place the stand-in is named: `apiKey` in models.json says `$NAME` for
            // this launch's variable, and the executor fills the variable in.
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home(shared, HOME_VAR, HOME_DEFAULT),
            files: vec![
                ShadowFile {
                    rel: "models.json".into(),
                    content: ShadowContent::Merge {
                        // Pi strips comments from models.json, so a user file may have them.
                        format: Format::Jsonc,
                        edits: vec![Edit::Set {
                            pointer: format!("/providers/{PROVIDER}"),
                            value: provider,
                        }],
                    },
                },
                ShadowFile {
                    rel: "auth.json".into(),
                    content: ShadowContent::Merge {
                        format: Format::Json,
                        edits: vec![Edit::Remove {
                            pointer: format!("/{PROVIDER}"),
                        }],
                    },
                },
            ],
        });

        // R75: Pi writes `auth.json` under `proper-lockfile`, and the shadow's copy gives
        // every session a lock of its own, so kenari's write-back takes the real file's
        // lock itself (Pi 1.0 `auth-storage`: `lockfile.lock(authPath, { realpath: false,
        // stale: 30_000 })` for async writers, `lockSync` with the library's 10 s for sync).
        // The wait is bounded: a refresh in another terminal can hold it across a network
        // call, but kenari does not hold the end of a session up for longer than this.
        plan = plan.native_lock(
            ShadowId("home"),
            "auth.json",
            LockConvention::ProperLockfile {
                stale_ms: AUTH_LOCK_STALE_MS,
                wait_ms: AUTH_LOCK_WAIT_MS,
            },
        );

        match shared.chosen_model() {
            Some(model) => {
                if let Some((_, level)) = thinking_suffix(&model.id) {
                    return Err(PlanError::Invalid(format!(
                        "Pi would read the model id `{}` as a model at thinking level \"{level}\" (it splits --model at the last colon), so it never starts on it. Choose another model; kenari models lists them",
                        model.id
                    )));
                }
                plan = plan.args(["--provider", PROVIDER, "--model", &model.id]);
                plan.notices.extend(tool_notice("Pi", model));
                if let Some(effort) = &shared.choices.effort {
                    match pi_level(effort.as_str()) {
                        Some(level) => {
                            let used = effort_use(model, effort.as_str());
                            if used.sent() {
                                plan = plan.args(["--thinking", level]);
                            }
                            plan.notices.extend(used.notice());
                        }
                        None => plan.notices.push(unexpressed_effort(
                            shared,
                            "Pi",
                            effort.as_str(),
                            &format!("Pi has no such thinking level (it knows {})", PI_LEVELS.join(", ")),
                            "Choose one of those, or leave --effort off",
                            format!(
                                "Pi has no thinking level \"{}\" (it knows {}), so it starts at its own default",
                                effort.as_str(),
                                PI_LEVELS.join(", ")
                            ),
                        )?),
                    }
                }
            }
            None => {
                plan.notices
                    .push(no_model_notice("Pi", "kenari pi --model <id>"));
                if shared.choices.effort.is_some() {
                    plan.notices.push(notice(
                        NoticeLevel::Warning,
                        "the effort setting applies to a chosen Kenari model, and none is chosen, so Pi starts at its own thinking level",
                    ));
                }
            }
        }
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        // After ours, so a person's own `--model` or `--thinking` still wins (Pi reads
        // flags in order).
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
                    "Pi reads custom providers from models.json in its agent directory (~/.pi/agent, or $PI_CODING_AGENT_DIR). Add a provider named kenari:\n\n{{\n  \"providers\": {{\n    \"kenari\": {{\n      \"name\": \"Kenari\",\n      \"baseUrl\": \"{chat}\",\n      \"api\": \"openai-completions\",\n      \"apiKey\": \"$KENARI_API_KEY\",\n      \"models\": [\n        {{ \"id\": \"{model}\", \"input\": [\"text\", \"image\"], \"contextWindow\": 200000 }}\n      ]\n    }}\n  }}\n}}"
                ),
                "List every model you want under models: Pi does not discover them from the gateway. Pi sends images only to a model that says \"input\": [\"text\", \"image\"], and assumes a 128000 token window and 16384 output tokens unless contextWindow and maxTokens are given. `kenari models` shows what each model supports.".into(),
                format!(
                    "Claude models also speak Messages. For those, give the model \"api\": \"anthropic-messages\" and \"baseUrl\": \"{messages}\" (no /v1: Pi's Anthropic client adds /v1/messages), and \"compat\": {{ \"forceAdaptiveThinking\": true }} when it offers the xhigh or max thinking level."
                ),
                "Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs Pi: export KENARI_API_KEY=kn-...  The \"$KENARI_API_KEY\" in models.json is read from the environment, so the key is never written to disk.".into(),
                format!("Start Pi with: pi --provider kenari --model {model}. /model lists the others, and a reply to a short prompt means the connection works."),
                "Pi uses a credential saved with /login for a provider before the apiKey in models.json. If you once saved a login named kenari and have since changed your key, the old one still wins: use /logout and pick kenari, or delete the \"kenari\" entry from auth.json in the agent directory.".into(),
                "`kenari pi` does all of this per session without editing models.json: it gives Pi a temporary agent directory that links your own files, carries a generated models.json, listing the live catalog with each model's capabilities, and hides a stored kenari login from Pi for the session. The models point at a local router that holds your key; Pi gets a stand-in credential made for that run and never the key itself.".into(),
            ],
            links: vec![
                (
                    "Pi custom models".into(),
                    META.provider_docs.to_string(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The model and the thinking level Pi reads out of `--model <id>`: it splits at the last
/// colon when what follows is one of its levels (`parseModelPattern`), whatever the
/// provider's own ids say. Lowercase only, as Pi compares.
fn thinking_suffix(id: &str) -> Option<(&str, &'static str)> {
    let (model, suffix) = id.rsplit_once(':')?;
    PI_LEVELS
        .iter()
        .copied()
        .find(|level| *level == suffix)
        .map(|level| (model, level))
}

/// Pi's level name for a gateway effort: the same word, except that the gateway's
/// `none` is Pi's `off`. `None` for a word Pi has no level for.
fn pi_level(effort: &str) -> Option<&'static str> {
    let effort = if effort == "none" { "off" } else { effort };
    PI_LEVELS.iter().copied().find(|level| *level == effort)
}

/// The `kenari` provider of `models.json`: Chat Completions at `/v1` by default, with
/// models that need another protocol saying so themselves.
fn render_provider(shared: &SharedCx<'_>, models: &[Picked<'_>]) -> Value {
    let mut provider = Map::new();
    provider.insert("name".into(), json!("Kenari"));
    provider.insert("baseUrl".into(), json!(default_base()));
    provider.insert("api".into(), json!(api_name(Protocol::OpenAiChat)));
    provider.insert("apiKey".into(), json!(format!("${}", shared.key_env)));
    provider.insert(
        "models".into(),
        Value::Array(
            models
                .iter()
                .map(|(spec, protocol)| render_model(spec, *protocol))
                .collect(),
        ),
    );
    Value::Object(provider)
}

/// The provider's own base URL: the router, Chat Completions style (R90).
fn default_base() -> String {
    router_url(Protocol::OpenAiChat)
}

fn api_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai-completions",
        Protocol::OpenAiResponses => "openai-responses",
        Protocol::AnthropicMessages => "anthropic-messages",
    }
}

/// One `ModelSpec` as a Pi `models.json` model. `protocol` is the one the module chose;
/// `api` and `baseUrl` are written only when they differ from the provider's.
pub(crate) fn render_model(spec: &ModelSpec, protocol: Protocol) -> Value {
    let mut model = Map::new();
    model.insert("id".into(), json!(spec.id));
    if let Some(name) = inert_for(META.id).name(spec) {
        model.insert("name".into(), json!(name));
    }
    if protocol != Protocol::OpenAiChat {
        model.insert("api".into(), json!(api_name(protocol)));
    }
    let base = router_url(protocol);
    if base != default_base() {
        model.insert("baseUrl".into(), json!(base));
    }

    // Unknown stays absent so Pi's own defaults apply; only a published "no" is written.
    if let Some(reasoning) = reasons(spec) {
        model.insert("reasoning".into(), json!(reasoning));
    }
    if reasons(spec) == Some(true) {
        if let Some(map) = thinking_level_map(spec) {
            model.insert("thinkingLevelMap".into(), Value::Object(map));
        }
    }
    let input: &[&str] = if takes_images(spec) {
        &["text", "image"]
    } else {
        &["text"]
    };
    model.insert("input".into(), json!(input));
    if let Some(context) = spec.context {
        model.insert("contextWindow".into(), json!(context));
    }
    if let Some(output) = spec.max_output {
        model.insert("maxTokens".into(), json!(output));
    }
    if let Some(compat) = compat(spec, protocol) {
        model.insert("compat".into(), compat);
    }
    Value::Object(model)
}

/// Pi's `thinkingLevelMap`: pi level to the value the provider takes, `null` for a
/// level the model does not have. Pi offers `minimal`, `low`, `medium` and `high` unless
/// told otherwise, and `xhigh` and `max` only when they are mapped, so:
///
/// - a level the model does not advertise becomes `null` (Pi then clamps to a neighbour
///   in its picker instead of sending a level the gateway has to adjust),
/// - `xhigh` and `max` the model advertises are mapped to themselves, which is what
///   makes Pi offer them,
/// - `off` becomes `null` when the gateway says reasoning cannot be switched off,
///   because Pi would otherwise offer "off" and send a request the model cannot honour,
/// - `off` becomes `"none"` when `none` is among the levels: over Chat Completions Pi
///   sends a reasoning-off value only when `off` maps to a string (R71), and without it
///   a model that reasons by default keeps reasoning under `--thinking off`.
///
/// Nothing when the gateway published no levels: Pi's defaults apply and the gateway
/// clamps what a model cannot do.
fn thinking_level_map(spec: &ModelSpec) -> Option<Map<String, Value>> {
    let list = efforts(spec).filter(|list| !list.is_empty())?;
    let mut map = Map::new();
    if has_effort(spec, "none") {
        map.insert("off".into(), json!("none"));
    } else if can_turn_off(spec) == Some(false) {
        map.insert("off".into(), Value::Null);
    }
    for level in ["minimal", "low", "medium", "high"] {
        if !has_effort(spec, level) {
            map.insert(level.into(), Value::Null);
        }
    }
    for level in ["xhigh", "max"] {
        if list.iter().any(|e| e.as_str() == level) {
            map.insert(level.into(), json!(level));
        }
    }
    (!map.is_empty()).then_some(map)
}

/// Compatibility switches Pi cannot detect for a gateway it does not know.
///
/// Pi treats an unknown host as OpenAI itself: it sends the system prompt as a
/// `developer` message and a `store` flag. Kenari fronts many vendors, so both are off
/// and the system prompt goes as `system`. Anthropic's adaptive thinking is on for
/// models that advertise `xhigh` or `max` (levels only adaptive-thinking Claude models
/// have), because Pi's default for a model it does not know is the budgeted form older
/// models take, and it has no name-based table of its own for custom providers.
fn compat(spec: &ModelSpec, protocol: Protocol) -> Option<Value> {
    match protocol {
        Protocol::OpenAiChat => {
            Some(json!({"supportsDeveloperRole": false, "supportsStore": false}))
        }
        Protocol::OpenAiResponses => Some(json!({"supportsDeveloperRole": false})),
        Protocol::AnthropicMessages => {
            let adaptive = has_effort(spec, "xhigh") || has_effort(spec, "max");
            adaptive.then(|| json!({"forceAdaptiveThinking": true}))
        }
    }
}

#[cfg(test)]
mod tests;
