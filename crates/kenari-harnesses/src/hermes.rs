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
//! # Versions (M5-7)
//!
//! Hermes was first known by date (`2026.9.24`, what the smoke of `docs/smoke/hermes.md` saw
//! from a checkout). Its tagged releases now report semver: `hermes --version` of release
//! 0.21.6 prints `Hermes Agent v0.21.6 (2026.9.24) · upstream 818c13be`, a release number and
//! the date it was cut, and a checkout prints `vgit.<commit> (2026.9.24)`, the date only.
//! `detect` reads the first line of `--version` in either scheme and prefers the release
//! number. The two do not compare (`2026.9.24` is far above `0.21.6`), so the tested range
//! is in the release scheme and a report in the date scheme is outside it. The range rule
//! is the one of `docs/release.md`: the canary widens it to the next minor of the release
//! it passed (0.21.6, `docs/canary/2026-10-10.md`, so `>=0.21.6, <0.22.0`).
//!
//! # The `.env` (R64)
//!
//! Hermes also loads `<HERMES_HOME>/.env` after the process environment and lets it win
//! (`hermes_cli/env_loader.py`, `override=True`), and a linked `.env` would bring back a
//! stale `KENARI_API_KEY`, a provider or a model selector the plan had just set or
//! removed. The shadow therefore owns the `.env` too: the user's file with those four
//! variables removed (the plan sets the current key itself). Every other line is kept
//! byte for byte, whatever python-dotenv makes of it (R78). What Hermes saves in the
//! shadow's `.env` during the session (`hermes config set`) is written back to the real
//! file, and the four variables stay as the user had them unless the session wrote them
//! again (DESIGN.md §5.4 step 6).
//!
//! Hermes expands `${NAME}` in every value of that file with python-dotenv, against the
//! process environment and the assignments before it (R74). So a line that stays and
//! refers to a name the plan removes or sets would take the value kenari chose instead of
//! the one the person wrote: with `KENARI_API_KEY=old` removed, `OPENAI_API_KEY="${KENARI_API_KEY}"`
//! would hold the Kenari key. Such a line refuses the launch, naming the file, the line and
//! the two variables. Detection (Full) reads the `.env` through the probe and keeps names
//! and line numbers, never values. `${HERMES_HOME}` is not refused: the shadow home is not
//! a secret.
//!
//! # The credential
//!
//! A provider names its credential variable with `key_env`, so the config holds
//! `key_env: <NAME>` where `NAME` is this launch's own variable (`SharedCx::key_env`, R81),
//! which the plan sets to the launch's stand-in (`EnvValue::StandIn`, R90). The Kenari key is
//! not in the process: every provider's `api` is the router's address
//! (`{{kenari:router-url}}`, filled in by the executor once the router is up; Hermes's
//! discovery probes that the gateway answers 404 are passed through as received), and the
//! router alone holds the key and adds the `X-Kenari-Client` header, so the providers have
//! no `extra_headers`.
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

use kenari_core::endpoint::LEGACY_KEY_ENVS;
use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, LockConvention, Meta, OptionSchema, OptionSpec, PlanError, Probe, ShadowContent,
    ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{
    dotenv_facts, guard_passthrough, override_notice, program, refuse_dotenv_references,
    unexpressed_effort, Guard,
};
use crate::gwmodel::{
    base_url, detect_binary_reading, effort_use, guide_model, left_out_notice, reasons,
    required_model, router_url, select, vision, CHAT_FIRST,
};

/// The version in the first line of `hermes --version`, in either scheme (see the module
/// doc, "Versions"). The release number (`v0.21.6`) wins over the date beside it
/// (`(2026.9.24)`); a line with only a date gives the date; a line with neither gives no
/// version and the line itself as the raw text. Later lines (`Python: 3.14.8`) are not read:
/// a number there is not Hermes's.
fn banner_version(output: &str) -> (Option<Version>, Option<String>) {
    let first = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let found: Vec<Version> = first
        .split_whitespace()
        .filter_map(|token| {
            let token = token.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            let token = match token.strip_prefix(['v', 'V']) {
                Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest,
                _ => token,
            };
            Version::parse(token).ok()
        })
        .collect();
    // A calendar version starts with a year; a release number is far below one.
    let release = found.iter().find(|v| v.major < CALENDAR_FLOOR);
    match release.or(found.first()) {
        Some(version) => (Some(version.clone()), None),
        None => (
            None,
            Some(first.chars().take(200).collect()).filter(|raw: &String| !raw.is_empty()),
        ),
    }
}

/// The first major version read as a year, not as a release number.
const CALENDAR_FLOOR: u64 = 2000;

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
    unsupported_reason: None,
};

/// R61. Hermes 2026.9.24 (`hermes_cli/_parser.py`, `main.py`; argparse, abbreviations on):
/// `--profile`/`-p` is read before argparse and moves `HERMES_HOME` to another profile's
/// directory, away from the shadow home the plan sets; `--provider` selects another
/// provider than the one in the shadow `config.yaml`; `--ignore-user-config` and
/// `--safe-mode` drop that `config.yaml`, with the Kenari provider in it.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Hermes 2026.9.24 hermes_cli/_parser.py and main.py (argparse): --profile/-p, --provider, --ignore-user-config, --safe-mode",
    flags: &[
        "--profile",
        "-p",
        "--provider",
        "--ignore-user-config",
        "--safe-mode",
    ],
    abbreviations: true,
    ..Guard::none("")
};

/// Variables that choose a provider or model for the process, ahead of `config.yaml`.
const OVERRIDES: [&str; 3] = [
    "HERMES_INFERENCE_PROVIDER",
    "HERMES_INFERENCE_MODEL",
    "HERMES_MODEL",
];

/// The variables the plan removes from the shadow's `.env` (R64): the legacy key name
/// (the child no longer has it, R81, and a stale assignment would only mislead), and the
/// three that choose a provider or model ahead of `config.yaml` ([`OVERRIDES`]), which
/// are also unset in the process environment.
fn dotenv_dropped() -> Vec<&'static str> {
    LEGACY_KEY_ENVS
        .iter()
        .copied()
        .chain(OVERRIDES.iter().copied())
        .collect()
}

/// How long a native writer waits for `.env.lock` (`hermes_cli/auth.py::_file_lock`,
/// `timeout_seconds=15`): kenari waits as long for the same lock (R84).
const ENV_LOCK_WAIT_MS: u64 = 15_000;

/// The `agent.reasoning_effort` values Hermes reads: `VALID_REASONING_EFFORTS` of
/// `hermes_constants.py` and `none`, which `parse_reasoning_effort` turns into "off".
const HERMES_EFFORTS: [&str; 8] = [
    "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "none",
];

/// What Full detection leaves in `Detection::extra` (R74, R82): the `${NAME}` references
/// of the home's `.env` and of its `.op.env`, by variable name and line, as Hermes parses
/// them (NUL bytes removed). The assignments of a dropped name are not a fact to
/// refuse on: the plan's removal matches names as Hermes reads them (R89).
const DOTENV_FACTS: &str = "dotenv";
const OP_ENV_FACTS: &str = "op_env";

/// What Hermes's loader hands python-dotenv for a file kenari read: no byte order mark
/// and no NUL (`_sanitize_env_file_if_needed` removes them from the file before the load,
/// and `os.environ` refuses a NUL). A name or a reference split by a NUL is whole to it.
fn as_hermes_parses(text: &str) -> String {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace('\0', "")
}

/// How a `providers:` entry for one protocol looks.
struct Route {
    protocol: Protocol,
    id: &'static str,
    name: &'static str,
    transport: &'static str,
}

const ROUTES: [Route; 3] = [
    Route {
        protocol: Protocol::OpenAiChat,
        id: "kenari",
        name: "Kenari",
        transport: "chat_completions",
    },
    Route {
        protocol: Protocol::AnthropicMessages,
        id: "kenari-messages",
        name: "Kenari (Messages)",
        transport: "anthropic_messages",
    },
    Route {
        protocol: Protocol::OpenAiResponses,
        id: "kenari-responses",
        name: "Kenari (Responses)",
        transport: "codex_responses",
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

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let env = |name: &str| probe.env(name);
        let dir = hermes_home(&env, probe.home(), probe.os());
        let mut detection = detect_binary_reading(
            probe,
            "hermes",
            vec![dir.join("config.yaml"), dir.join(".env")],
            banner_version,
        );
        // R74, R82: a launch looks at every dotenv Hermes loads from its home that kenari
        // can see, for the lines that refer to a name the plan removes or sets, in the
        // text Hermes parses. Names and line numbers only. A file that is there and was
        // not read is remembered (`Detection::unread`) and refuses the launch.
        if depth == Depth::Full {
            let mut facts = Map::new();
            let path = dir.join(".env");
            if let Some(raw) = detection.read(probe, &path) {
                let parsed = as_hermes_parses(&raw);
                facts.insert(
                    DOTENV_FACTS.into(),
                    dotenv_facts(&path.display().to_string(), &parsed),
                );
            }
            // Loaded after `.env` with override=False, unless OP_SERVICE_ACCOUNT_TOKEN is
            // already in the environment, which only the process knows by then: always
            // checked. The shadow links it as it is.
            let path = dir.join(".op.env");
            if let Some(raw) = detection.read(probe, &path) {
                facts.insert(
                    OP_ENV_FACTS.into(),
                    dotenv_facts(&path.display().to_string(), &as_hermes_parses(&raw)),
                );
            }
            detection.extra = Value::Object(facts);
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

    /// Hermes reports two version schemes (see the module doc, "Versions"). The range is in
    /// the release scheme: the release the canary of 2026-10-10
    /// (`docs/canary/2026-10-10.md`) ran through every step, 0.21.6, up to the next minor
    /// (the rule of `docs/release.md`, item 8). A report in the old calendar scheme is on
    /// another scale and is never inside it.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.21.6, <0.22.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::ShadowHome, Strategy::Router]
    }

    /// Hermes has no use for a small model (its auxiliary models are chosen inside the
    /// app), so `small_model` is not accepted under `[harness.hermes]`.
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
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let main = required_model(shared, META.id, META.name)?;
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| CHAT_FIRST.to_vec(),
            &[("model", Some(&main.id))],
        )?;
        let main_route = route(
            selection
                .protocol_of(&main.id)
                .expect("select checked the chosen model"),
        );

        // Models grouped by the route they take, catalog order kept.
        let mut edits = Vec::new();
        for r in &ROUTES {
            let models: Vec<&ModelSpec> = selection
                .picked
                .iter()
                .filter(|(_, p)| *p == r.protocol)
                .map(|(m, _)| *m)
                .collect();
            if models.is_empty() {
                continue;
            }
            let default = (r.protocol == main_route.protocol).then_some(main.id.as_str());
            edits.push(Edit::Set {
                pointer: format!("/providers/{}", r.id),
                value: render_provider(r, &models, default, shared.key_env),
            });
        }
        edits.push(Edit::Set {
            pointer: "/model".into(),
            value: json!({ "provider": main_route.id, "default": main.id }),
        });
        let mut plan = LaunchPlan::new(program(cx.detection, "hermes"));
        plan.router = Some(cx.router_spec());
        if let Some(effort) = &shared.choices.effort {
            let level = effort.as_str();
            if !HERMES_EFFORTS.contains(&level) {
                // Hermes reads only these (`parse_reasoning_effort`) and runs at its own
                // level for anything else, without a word (R80).
                let list = HERMES_EFFORTS.join(", ");
                plan.notices.push(unexpressed_effort(
                    shared,
                    META.name,
                    level,
                    &format!("Hermes reads only {list} as reasoning_effort and ignores anything else"),
                    "Choose one of those, or leave --effort off",
                    format!(
                        "ignoring effort \"{level}\": Hermes reads only {list} as reasoning_effort, so it uses its own level"
                    ),
                )?);
            } else {
                let used = effort_use(main, level);
                if used.sent() {
                    edits.push(Edit::Merge {
                        pointer: "/agent".into(),
                        value: json!({ "reasoning_effort": level }),
                    });
                }
                plan.notices.extend(used.notice());
            }
        }
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));

        let env = |name: &str| shared.env(name).map(str::to_string);
        let real_home = hermes_home(&env, shared.home, shared.os);
        // R82: a dotenv that is there and was not read cannot be checked, and the
        // executor reads the `.env` later without the limit that stopped detection.
        cx.detection.refuse_if_unread(
            &[
                real_home.join(".env").as_path(),
                real_home.join(".op.env").as_path(),
            ],
            "lines that expand the variables this session sets",
        )?;
        // R89: a name that only exists once Hermes has removed the NULs is removed with
        // the plain one (the dotenv edit matches names the way Hermes reads them).
        // R74: the lines of `.env` that stay must not pick up a name the plan removes or
        // sets, and neither must `.op.env`, which nothing removes from. Hermes expands
        // `${NAME}` with python-dotenv, which reads the process environment (where the
        // plan has put the key), and compares names exactly except on Windows, where the
        // environment itself ignores case. This launch's key variable is watched as well:
        // no file can name it, so it is defence in depth (R81).
        let dropped = dotenv_dropped();
        let mut watched = dropped.clone();
        watched.push(shared.key_env);
        let fold = shared.os == Os::Windows;
        refuse_dotenv_references(&cx.detection.extra[DOTENV_FACTS], &dropped, &watched, fold)?;
        refuse_dotenv_references(&cx.detection.extra[OP_ENV_FACTS], &[], &watched, fold)?;
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home,
            files: vec![
                ShadowFile {
                    rel: PathBuf::from("config.yaml"),
                    content: ShadowContent::Merge {
                        format: Format::Yaml,
                        edits,
                    },
                },
                // R64: Hermes loads the home's `.env` over the process environment, so
                // the user's own file, linked into the shadow, would put a stale
                // `KENARI_API_KEY` (or a provider or model selector) back after kenari
                // set the current ones. The shadow's copy is the user's file without
                // those four variables, and every other line (their other keys) is kept.
                ShadowFile {
                    rel: PathBuf::from(".env"),
                    content: ShadowContent::Merge {
                        format: Format::DotEnv,
                        edits: dotenv_dropped()
                            .iter()
                            .map(|name| Edit::Remove {
                                pointer: format!("/{name}"),
                            })
                            .collect(),
                    },
                },
            ],
        });
        plan = plan
            .env(shared.key_env, EnvValue::StandIn)
            .env("HERMES_HOME", EnvValue::ShadowPath(ShadowId("home")))
            // R84: Hermes saves into `.env` under a flock on `.env.lock`
            // (`hermes_cli/config.py::_env_write_lock`); the write-back takes the same.
            .native_lock(
                ShadowId("home"),
                ".env",
                LockConvention::SiblingFlock {
                    wait_ms: ENV_LOCK_WAIT_MS,
                },
            );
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
        let base = base_url(cx.gateway, Protocol::OpenAiChat);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                "Create an API key under API Keys in the Kenari dashboard and export it where Hermes runs: export KENARI_API_KEY=kn-...".into(),
                format!(
                    "Add Kenari as a named provider in ~/.hermes/config.yaml and select it:\n\nproviders:\n  kenari:\n    name: Kenari\n    api: {base}\n    key_env: KENARI_API_KEY\n    transport: chat_completions\n    models:\n      {model}:\n        context_length: 200000\n        supports_vision: true\nmodel:\n  provider: kenari\n  default: {model}"
                ),
                "Hermes does not infer image support from Kenari's model list. Set supports_vision per model (as above), or images are described by its vision_analyze tool instead of seen by the model. Context length is also read from the list, but a value in config.yaml wins.".into(),
                "For a model that is only served over Messages, add a second entry with transport: anthropic_messages and api: the gateway root (no /v1: the Anthropic client adds it).".into(),
                format!(
                    "`kenari run hermes --model {model}` does this per session: it mirrors ~/.hermes into a temporary home, writes the provider and the models' limits into that copy of config.yaml, and sets a stand-in credential in a variable made for that run (not KENARI_API_KEY) for the process, with the provider pointed at a local router that holds your key (the key never enters Hermes). Your own config.yaml is not touched. (`kenari hermes ...` hands every word after `hermes` to Hermes, so the model is chosen with `kenari run` or in the config.)"
                ),
                "Hermes loads ~/.hermes/.env after the environment and lets it win, so a KENARI_API_KEY (or HERMES_INFERENCE_PROVIDER, HERMES_INFERENCE_MODEL, HERMES_MODEL) in that file beats the one you export. In a kenari session that file is a copy without those four variables; your other keys in it are kept exactly as written, and a variable Hermes saves into the copy is written back to your file. A line in it that refers to ${KENARI_API_KEY} (or to one of the other three) stops the launch, because it would pick up what kenari sets.".into(),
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

/// One `providers.<id>` entry: the router's endpoint, the credential's variable, the
/// transport, and the per-model metadata of `models`.
fn render_provider(
    route: &Route,
    models: &[&ModelSpec],
    default: Option<&str>,
    key_env: &str,
) -> Value {
    let mut entry = Map::new();
    entry.insert("name".into(), json!(route.name));
    entry.insert("api".into(), json!(router_url(route.protocol)));
    entry.insert("key_env".into(), json!(key_env));
    entry.insert("transport".into(), json!(route.transport));
    if let Some(id) = default {
        entry.insert("default_model".into(), json!(id));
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
    if let Some(v) = reasons(spec) {
        entry.insert("supports_reasoning".into(), json!(v));
    }
    if let Some(v) = spec.tool_call {
        entry.insert("supports_tools".into(), json!(v));
    }
    Value::Object(entry)
}

#[cfg(test)]
mod tests;
