//! oh-my-pi (`@oh-my-pi/pi-coding-agent`, binary `omp`, repo `can1357/oh-my-pi`).
//! DESIGN.md §13: ShadowHome over `PI_CODING_AGENT_DIR` with `models.yml` merged, plus
//! Flags (`--provider`, `--model`, `--thinking`) and the router (R90).
//!
//! oh-my-pi is a fork of Pi that changed four load-bearing pieces of custom-provider
//! handling (verified against `omp` 19.4.1 source and binary):
//!
//! - Custom providers live in `models.yml` inside the agent directory (`~/.omp/agent`,
//!   overridden by `PI_CODING_AGENT_DIR` or `OMP_CODING_AGENT_DIR`; the config root name
//!   defaults to `.omp` and may be moved with `PI_CONFIG_DIR` or `OMP_CONFIG_DIR`).
//! - `providers.<name>.apiKey` is resolved by `resolveConfigValue` (`$envExact`): it takes
//!   a **bare** environment variable name with no leading `$` (`SharedCx::key_env`, R81),
//!   holding the launch's stand-in (`EnvValue::StandIn`, R90). No secret is written to disk
//!   or passed on argv. Every `baseUrl` points at the local router (`{{kenari:router-url}}`),
//!   which attaches the Kenari key and `X-Kenari-Client`.
//! - `auth: apiKey` must be set on the provider: without it, `resolveCustomModelIsOAuth`
//!   forces OAuth request shaping (`isOAuth: true`) on `anthropic-messages` models, which
//!   cloaks requests as `claude-cli`, adds OAuth beta headers, and prepends a Claude Code
//!   billing header to the system prompt. (The `-e` / `pi.registerProvider` extension path
//!   hardcodes `providerAuth = undefined` in `model-registry.ts`, so it cannot turn off that
//!   cloaking and also conflicts with `--no-tools` and `--trusted-extension`.)
//! - Stored credentials live in SQLite (`agent.db`), not `auth.json`. `models.yml`'s
//!   `providers.<name>.apiKey` registers a config override (`authStorage.setConfig`) that
//!   outranks stored credentials in `agent.db` (verified against `omp` 19.4.1 with a decoy
//!   `kenari` row in `agent.db`), so `agent.db` stays symlinked in the shadow directory with
//!   no SQLite copy or lock conflict.
//!
//! # Environment isolation
//!
//! `packages/utils/src/dirs.ts` ignores `PI_CODING_AGENT_DIR` whenever a named profile is
//! active (`OMP_PROFILE` or `PI_PROFILE`), and `packages/utils/src/env.ts` mirrors every
//! `OMP_*` variable onto its `PI_*` counterpart (so `OMP_CODING_AGENT_DIR` overwrites
//! `PI_CODING_AGENT_DIR`). Auth-broker / gateway mode (`OMP_AUTH_BROKER_URL`) causes
//! `model-registry.ts` to ignore local `models.yml` entirely, and `PI_CONFIG_FILES` /
//! `PI_{SMOL,SLOW,PLAN}_MODEL` can layer config or reroute role models. All of those (and
//! their `OMP_*` aliases) are unset in the child environment with a warning when inherited.
//!
//! # Effort
//!
//! `omp` 19.4.1 forwards `minimal`, `low`, `medium`, `high`, `xhigh`, and `max` verbatim on
//! the wire (`reasoning_effort` on Chat Completions, `reasoning.effort` on Responses, and
//! `output_config.effort` on Anthropic Messages for `low` through `max`). `--thinking off`
//! is **not** exact: `omp` translates it to `reasoning_effort: "minimal"` on Chat,
//! `reasoning.effort: "minimal"` on Responses, and `output_config.effort: "low"` on
//! Messages. Kenari's `none` effort is therefore not mapped: explicit `--effort none` is
//! refused, and a saved `none` warns and is omitted (R80).

use std::path::PathBuf;

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
    ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{
    guard_passthrough, notice, override_notice, parse_version, program, tidy_env,
    unexpressed_effort, Guard,
};
use crate::gwmodel::{
    base_url, detect_binary_reading, effort_use, efforts, expand_home, guide_model, inert_for,
    left_out_notice, no_model_notice, published, reasons, router_url, select, takes_images,
    tool_notice, Picked, CHAT_FIRST, PROVIDER,
};

pub struct Omp;

static META: Meta = Meta {
    id: "omp",
    name: "oh-my-pi",
    aliases: &["oh-my-pi"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://omp.sh",
    provider_docs: "https://github.com/can1357/oh-my-pi",
    alternative: None,
    unsupported_reason: None,
};

/// R61. oh-my-pi 19.4.1 (`packages/coding-agent/src/cli/flag-tables.ts`,
/// `profile-bootstrap.ts`, and `cli-commands.ts`):
/// - `--provider` and `--api-key` override `--provider kenari` or `models.yml`'s `apiKey`.
/// - `--profile` and `--alias` bypass `PI_CODING_AGENT_DIR` at bootstrap.
/// - `--config` layers extra `config.yml` files (which can disable providers or enable
///   auth-broker mode); `--preset`, `--smol`, `--slow`, `--plan`, `--prewalk-into`, and
///   `--plan-yolo-into` switch role models away from Kenari.
/// - `-c`/`--continue`, `-r`/`--resume`, `--restore`, `--session`, `--fork`,
///   `--from-claude`, and `--from-codex` restore or import a session's saved provider.
/// - `-e`/`--extension`, `--hook`, and `--trusted-extension` load code that can register
///   or override providers at runtime.
/// - Admin subcommands (`auth`, `login`, `auth-broker`, `auth-gateway`, `config`, `plugin`,
///   `update`, `setup`) manage credentials or packages rather than running a Kenari session.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "oh-my-pi 19.4.1 cli/flag-tables.ts, profile-bootstrap.ts & cli-commands.ts: provider, api-key, profile/alias, config/preset, role models, session restore, extensions, and admin subcommands",
    flags: &[
        "--provider",
        "--api-key",
        "--profile",
        "--alias",
        "--config",
        "--preset",
        "--smol",
        "--slow",
        "--plan",
        "--prewalk-into",
        "--plan-yolo-into",
        "-c",
        "--continue",
        "-r",
        "--resume",
        "--restore",
        "--session",
        "--fork",
        "--from-claude",
        "--from-codex",
        "-e",
        "--extension",
        "--hook",
        "--trusted-extension",
    ],
    commands: &[
        "auth",
        "login",
        "auth-broker",
        "auth-gateway",
        "config",
        "plugin",
        "update",
        "setup",
    ],
    ..Guard::none("")
};

/// The agent directory variable `omp` reads when no profile is active.
const HOME_VAR: &str = "PI_CODING_AGENT_DIR";

/// Inherited variables that can bypass `PI_CODING_AGENT_DIR`, disable local `models.yml`,
/// layer extra config files, or override role models (both `OMP_*` and `PI_*` aliases,
/// because `packages/utils/src/env.ts` mirrors `OMP_*` onto `PI_*`).
const OVERRIDE_VARS: [&str; 15] = [
    "OMP_PROFILE",
    "PI_PROFILE",
    "OMP_CODING_AGENT_DIR",
    "OMP_AUTH_BROKER_URL",
    "OMP_AUTH_BROKER_TOKEN",
    "PI_AUTH_BROKER_URL",
    "PI_AUTH_BROKER_TOKEN",
    "OMP_CONFIG_FILES",
    "PI_CONFIG_FILES",
    "OMP_SMOL_MODEL",
    "PI_SMOL_MODEL",
    "OMP_SLOW_MODEL",
    "PI_SLOW_MODEL",
    "OMP_PLAN_MODEL",
    "PI_PLAN_MODEL",
];

/// Exact effort levels `omp` 19.4.1 forwards verbatim on Chat Completions and Responses.
const OMP_EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// Exact effort levels `omp` 19.4.1 forwards verbatim on Anthropic Messages (`anthropic-adaptive`).
const ANTHROPIC_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Suffix tokens `omp`'s model selector splits off `--model <id>:<suffix>` (`thinking/levels.ts`).
const SUFFIX_SELECTORS: [&str; 9] = [
    "inherit", "off", "minimal", "low", "medium", "high", "xhigh", "max", "auto",
];

fn is_omp_help_or_version(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("--help" | "-h" | "--version" | "-v")
    )
}

fn non_empty<'a>(value: Option<&'a str>) -> Option<&'a str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

fn resolve_agent_dir(
    home: &std::path::Path,
    omp_agent: Option<&str>,
    pi_agent: Option<&str>,
    omp_cfg: Option<&str>,
    pi_cfg: Option<&str>,
) -> PathBuf {
    if let Some(dir) = non_empty(omp_agent).or_else(|| non_empty(pi_agent)) {
        return expand_home(dir, home);
    }
    let config_dir = non_empty(omp_cfg)
        .or_else(|| non_empty(pi_cfg))
        .unwrap_or(".omp");
    home.join(config_dir).join("agent")
}

fn probe_agent_dir(probe: &dyn Probe) -> PathBuf {
    let omp_agent = probe.env("OMP_CODING_AGENT_DIR");
    let pi_agent = probe.env(HOME_VAR);
    let omp_cfg = probe.env("OMP_CONFIG_DIR");
    let pi_cfg = probe.env("PI_CONFIG_DIR");
    resolve_agent_dir(
        probe.home(),
        omp_agent.as_deref(),
        pi_agent.as_deref(),
        omp_cfg.as_deref(),
        pi_cfg.as_deref(),
    )
}

fn real_agent_dir(shared: &SharedCx<'_>) -> PathBuf {
    resolve_agent_dir(
        shared.home,
        shared.env("OMP_CODING_AGENT_DIR"),
        shared.env(HOME_VAR),
        shared.env("OMP_CONFIG_DIR"),
        shared.env("PI_CONFIG_DIR"),
    )
}

fn parse_omp_version(output: &str) -> (Option<Version>, Option<String>) {
    let normalized = output.replace('/', " ");
    parse_version(&normalized)
}

impl Harness for Omp {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let home = probe_agent_dir(probe);
        detect_binary_reading(
            probe,
            "omp",
            vec![
                home.join("models.yml"),
                home.join("config.yml"),
                home.join("agent.db"),
            ],
            parse_omp_version,
        )
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
            Protocol::OpenAiResponses,
        ]
    }

    /// Verified by the canary in `docs/smoke/omp.md` against `omp` 19.4.1.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=19.4.1, <19.5.0").expect("a valid range"))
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
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "Kenari model oh-my-pi starts on (--provider kenari --model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models oh-my-pi lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "thinking level oh-my-pi starts at (--thinking: minimal, low, medium, high, xhigh, max)",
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

        let mut plan = LaunchPlan::new(program(cx.detection, "omp"));
        plan.router = Some(cx.router_spec());

        let mut ignored = Vec::new();
        for var in OVERRIDE_VARS {
            if shared.env(var).is_some_and(|v| !v.is_empty()) {
                ignored.push(var.to_string());
            }
            plan.env_remove.push(var.to_string());
        }

        plan = plan
            // `models.yml` names `shared.key_env` as a bare env var (`$envExact`),
            // and the executor supplies the per-launch stand-in.
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));
        tidy_env(&mut plan);
        plan.notices.extend(override_notice(&ignored, "your shell"));

        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_agent_dir(shared),
            files: vec![ShadowFile {
                rel: "models.yml".into(),
                content: ShadowContent::Merge {
                    format: Format::Yaml,
                    edits: vec![Edit::Set {
                        pointer: format!("/providers/{PROVIDER}"),
                        value: provider,
                    }],
                },
            }],
        });

        if !is_omp_help_or_version(cx.args) {
            match shared.chosen_model() {
                Some(model) => {
                    if let Some((_, level)) = thinking_suffix(&model.id) {
                        return Err(PlanError::Invalid(format!(
                            "oh-my-pi would read the model id `{}` as a model at thinking level \"{level}\" (it splits --model at the last colon), so it never starts on it. Choose another model; kenari models lists them",
                            model.id
                        )));
                    }
                    plan = plan.args(["--provider", PROVIDER, "--model", &model.id]);
                    plan.notices.extend(tool_notice(META.name, model));
                    let chosen_protocol = selection
                        .picked
                        .iter()
                        .find(|(spec, _)| spec.id == model.id)
                        .map(|(_, protocol)| *protocol)
                        .unwrap_or(Protocol::OpenAiChat);
                    if let Some(effort) = &shared.choices.effort {
                        match omp_level(effort.as_str(), chosen_protocol) {
                            Some(level) => {
                                let used = effort_use(model, effort.as_str());
                                if used.sent() {
                                    plan = plan.args(["--thinking", level]);
                                }
                                plan.notices.extend(used.notice());
                            }
                            None => {
                                let allowed = allowed_efforts(chosen_protocol).join(", ");
                                plan.notices.push(unexpressed_effort(
                                    shared,
                                    META.name,
                                    effort.as_str(),
                                    &format!(
                                        "oh-my-pi only sends exact effort for {allowed} on this route (`--thinking off` sends minimal or low instead of turning reasoning off)"
                                    ),
                                    "Choose one of those, or leave --effort off",
                                    format!(
                                        "oh-my-pi cannot send exact effort \"{}\" on this route (it only sends exact effort for {allowed}), so it starts at its own default",
                                        effort.as_str()
                                    ),
                                )?);
                            }
                        }
                    }
                }
                None => {
                    plan.notices
                        .push(no_model_notice(META.name, "kenari omp --model <id>"));
                    if shared.choices.effort.is_some() {
                        plan.notices.push(notice(
                            NoticeLevel::Warning,
                            "the effort setting applies to a chosen Kenari model, and none is chosen, so oh-my-pi starts at its own thinking level",
                        ));
                    }
                }
            }
        }
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = base_url(cx.gateway, Protocol::OpenAiChat);
        let messages = base_url(cx.gateway, Protocol::AnthropicMessages);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                format!(
                    "oh-my-pi reads custom providers from models.yml in its agent directory (~/.omp/agent, or $PI_CODING_AGENT_DIR). Add a provider named kenari (note: apiKey is a bare environment variable name with no leading $, and auth: apiKey keeps Anthropic models out of OAuth cloaking):\n\nproviders:\n  kenari:\n    baseUrl: {chat}\n    api: openai-completions\n    apiKey: KENARI_API_KEY\n    auth: apiKey\n    models:\n      - id: {model}\n        input: [text, image]\n        contextWindow: 200000"
                ),
                "List every model you want under models: oh-my-pi does not discover them from the gateway. Include input: [text, image] for vision models and contextWindow / maxTokens when known; `kenari models` shows what each model supports.".into(),
                format!(
                    "Claude models also speak Messages. For those, set api: anthropic-messages and baseUrl: {messages} (no /v1: oh-my-pi's Anthropic client adds /v1/messages) along with thinking: {{ mode: anthropic-adaptive, efforts: [low, medium, high, xhigh, max] }}."
                ),
                "Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs oh-my-pi: export KENARI_API_KEY=kn-...  Putting the bare variable name KENARI_API_KEY in models.yml keeps the key off disk.".into(),
                format!("Start oh-my-pi with: omp --provider kenari --model {model}. A reply to a short prompt confirms the connection."),
                "`kenari omp` does all of this per session without editing ~/.omp/agent/models.yml: it gives oh-my-pi a temporary agent directory that symlinks your real files, merges a generated models.yml from the live catalog with auth: apiKey, clears profile and auth-broker overrides, and points every route at a local router holding your key while oh-my-pi receives only a per-launch stand-in.".into(),
            ],
            links: vec![
                ("oh-my-pi repository".into(), META.provider_docs.to_string()),
                ("oh-my-pi homepage".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The model and thinking selector oh-my-pi splits out of `--model <id>:<suffix>`
/// (`packages/coding-agent/src/thinking/levels.ts`: exact names and unambiguous 2+ char
/// prefixes).
fn thinking_suffix(id: &str) -> Option<(&str, &'static str)> {
    let (model, suffix) = id.rsplit_once(':')?;
    if let Some(exact) = SUFFIX_SELECTORS.iter().copied().find(|s| *s == suffix) {
        return Some((model, exact));
    }
    if suffix.len() >= 2 {
        let mut matches = SUFFIX_SELECTORS
            .iter()
            .copied()
            .filter(|s| s.starts_with(suffix));
        if let (Some(first), None) = (matches.next(), matches.next()) {
            return Some((model, first));
        }
    }
    None
}

fn allowed_efforts(protocol: Protocol) -> &'static [&'static str] {
    match protocol {
        Protocol::AnthropicMessages => &ANTHROPIC_EFFORTS,
        Protocol::OpenAiChat | Protocol::OpenAiResponses => &OMP_EFFORTS,
    }
}

/// Exact oh-my-pi `--thinking` level for a gateway effort on `protocol`. `none` is excluded
/// because `omp` 19.4.1 maps `--thinking off` to `minimal` or `low` on the wire instead of
/// turning reasoning off; `minimal` is excluded on Anthropic Messages (`anthropic-adaptive`).
fn omp_level(effort: &str, protocol: Protocol) -> Option<&'static str> {
    allowed_efforts(protocol)
        .iter()
        .copied()
        .find(|level| *level == effort)
}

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

fn render_provider(shared: &SharedCx<'_>, models: &[Picked<'_>]) -> Value {
    let mut provider = Map::new();
    provider.insert("baseUrl".into(), json!(default_base()));
    provider.insert("api".into(), json!(api_name(Protocol::OpenAiChat)));
    provider.insert("apiKey".into(), json!(shared.key_env));
    provider.insert("auth".into(), json!("apiKey"));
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
    if let Some(reasoning) = reasons(spec) {
        model.insert("reasoning".into(), json!(reasoning));
    }
    if reasons(spec) == Some(true) {
        if let Some(thinking) = thinking_config(spec, protocol) {
            model.insert("thinking".into(), thinking);
        }
    }
    let input: &[&str] = if takes_images(spec) {
        &["text", "image"]
    } else {
        &["text"]
    };
    model.insert("input".into(), json!(input));
    if let Some(context) = published(spec.context) {
        model.insert("contextWindow".into(), json!(context));
    }
    if let Some(output) = published(spec.max_output) {
        model.insert("maxTokens".into(), json!(output));
    }
    if let Some(compat) = compat(protocol) {
        model.insert("compat".into(), compat);
    }
    Value::Object(model)
}

fn thinking_config(spec: &ModelSpec, protocol: Protocol) -> Option<Value> {
    let allowed: &[&str] = match protocol {
        Protocol::AnthropicMessages => &ANTHROPIC_EFFORTS,
        Protocol::OpenAiChat | Protocol::OpenAiResponses => &OMP_EFFORTS,
    };
    let mode = match protocol {
        Protocol::AnthropicMessages => "anthropic-adaptive",
        Protocol::OpenAiChat | Protocol::OpenAiResponses => "effort",
    };
    let levels: Vec<&str> = match efforts(spec) {
        Some(list) => allowed
            .iter()
            .copied()
            .filter(|lvl| list.iter().any(|e| e.as_str() == *lvl))
            .collect(),
        None => allowed.to_vec(),
    };
    if levels.is_empty() {
        return None;
    }
    Some(json!({
        "mode": mode,
        "efforts": levels,
    }))
}

fn compat(protocol: Protocol) -> Option<Value> {
    match protocol {
        Protocol::OpenAiChat => {
            Some(json!({"supportsDeveloperRole": false, "supportsStore": false}))
        }
        Protocol::OpenAiResponses => Some(json!({"supportsDeveloperRole": false})),
        Protocol::AnthropicMessages => None,
    }
}

#[cfg(test)]
mod tests;
