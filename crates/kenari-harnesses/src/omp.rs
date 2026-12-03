//! oh-my-pi (`@oh-my-pi/pi-coding-agent`, binary `omp`, repo `can1357/oh-my-pi`).
//! DESIGN.md §13: ShadowHome over `PI_CODING_AGENT_DIR` with `models.yml`, `config.yml`
//! (or `config.yaml`) and `.env` merged, plus `--config` Overlay, Flags (`--provider`,
//! `--model`, `--thinking`) and the router (R90).
//!
//! oh-my-pi is a fork of Pi with several load-bearing custom-provider, config, and
//! environment rules (verified against `omp` 19.4.1 source and binary):
//!
//! - **Agent directory (`packages/utils/src/dirs.ts`, `env.ts`):** `omp` reads
//!   `PI_CODING_AGENT_DIR` (never `OMP_CODING_AGENT_DIR`) and `PI_CONFIG_DIR` (default
//!   `.omp`, never `OMP_CONFIG_DIR`) from the process environment. When an active named
//!   profile is set (`OMP_PROFILE`, falling back to `PI_PROFILE` when `OMP_PROFILE` is
//!   unset; `"default"` or empty selects the default profile), `PI_CODING_AGENT_DIR` is
//!   ignored and the agent directory is `~/<configDir>/profiles/<name>/agent`. After
//!   loading dotenv files, `refreshDirsFromEnv()` also honors a dotenv-supplied
//!   `PI_CODING_AGENT_DIR` (or `OMP_CODING_AGENT_DIR`, mirrored to `PI_*` inside
//!   `parseEnvFile`). On Linux/macOS with XDG-migrated homes (`omp config init-xdg`),
//!   data files (`agent.db`, `models.db`, `sessions/`) live under `$XDG_DATA_HOME/omp`
//!   (or `$XDG_DATA_HOME/omp/profiles/<name>`) when using the default agent dir.
//! - **Custom providers (`models.yml`):** Live in `<agentDir>/models.yml`.
//!   `providers.kenari.apiKey` is resolved by `resolveConfigValue` (`$envExact`): it takes
//!   a **bare** environment variable name with no leading `$` (`SharedCx::key_env`, R81),
//!   holding the launch's stand-in (`EnvValue::StandIn`, R90). No secret is written to disk
//!   or passed on argv. Every `baseUrl` points at the local router (`{{kenari:router-url}}`),
//!   which attaches the Kenari key and `X-Kenari-Client`.
//! - **`auth: apiKey`:** Required on the provider so `resolveCustomModelIsOAuth` does not
//!   force OAuth request shaping (`isOAuth: true`) on `anthropic-messages` models (which
//!   cloaks requests as `claude-cli`, adds OAuth beta headers, and prepends a Claude Code
//!   billing header).
//! - **SQLite credential precedence (`agent.db`):** `models.yml`'s `providers.kenari.apiKey`
//!   registers a config override (`authStorage.setConfig`) that outranks stored credentials
//!   in `agent.db`, so `agent.db` stays symlinked in the shadow directory with no SQLite
//!   copy or lock conflict.
//! - **Dotenv isolation (`packages/utils/src/env.ts`, `scripts/compile-binary.ts`):**
//!   Compiled release binaries set `autoloadDotenv: false` (disabling Bun's built-in
//!   dotenv autoloader), while npm/bun installs also run Bun's autoloader on `<cwd>/.env`,
//!   `<cwd>/.env.local`, and `<cwd>/.env.<mode>` / `<cwd>/.env.<mode>.local` (`NODE_ENV` /
//!   `BUN_ENV`, defaulting to `development`). In both installs, `env.ts` eagerly parses
//!   `<cwd>/.env`, `<agentDir>/.env`, `<configRoot>/.env`, and `~/.env` using
//!   `node:util.parseEnv`, mirrors `OMP_*` to `PI_*` within each file, and fills any
//!   variable that is unset or empty in `Bun.env`. To keep removed overrides and
//!   `KENARI_API_KEY` from coming back:
//!   - `OMP_PROFILE=default` (non-empty) is set in the child environment, blocking dotenv
//!     profile activation and overriding any inherited `PI_PROFILE`.
//!   - `<agentDir>/.env` is owned in the shadow (`Format::DotEnv` merge), stripping
//!     `KENARI_API_KEY` and every override variable in both `OMP_*` and `PI_*` spellings,
//!     with R74 reference checks, R82 fail-closed unread refusal, and fail-closed refusal
//!     on unparsed or backtick-quoted statements naming guarded variables.
//!   - `<cwd>/.env`, `<cwd>/.env.local`, Bun's mode-specific `.env.<mode>` /
//!     `.env.<mode>.local` files, `<configRoot>/.env`, and `~/.env` are always checked at
//!     Full detection (even when `PI_CODING_AGENT_DIR` coincides with `<configRoot>` or `~`),
//!     failing closed if unreadable (R82) or if they assign or contain unparsed/backtick
//!     statements naming `KENARI_API_KEY` or a guarded override variable.
//! - **Config overlay (`--config`), `--no-extensions`, and auth broker:** A kenari-owned
//!   YAML overlay passed via `--config` outranks both global `config.yml` and project
//!   `.omp/config.yml` (`config/settings.ts`). It pins every built-in chat and judge role in
//!   `modelRoles` to `kenari/<model>` (when a model is chosen) and tombstones the four
//!   non-chat built-in roles (`image`, `web`, `speech`, `dictation`) plus every custom role
//!   discovered in global/project config files to `null` (or sets `modelRoles: null` when no
//!   model is chosen), disables `retry.modelFallback` and clears `retry.fallbackChains` (via
//!   a `null` tombstone), turns off `advisor.enabled`, turns off `launch.enabled` /
//!   `launch.persist` (stopping the `launch` tool from persisting the shell environment,
//!   including the stand-in, into `~/.omp/run/daemon/daemon.db`), clears `extensions` and
//!   `enabledModels`, and pins `images.questionRouting` to `active`. Passing
//!   `--no-extensions` on argv sets `disableExtensionDiscovery: true` / `"explicit-only"`
//!   (`main.ts:1682, 1772`, `session-discovery.ts:30-42`, `loader.ts:815-858`, `sdk.ts:6843,
//!   6885-6890`), blocking ambient extensions, hooks, installed plugins, custom commands,
//!   and custom tools.
//!   Because `resolveAuthBrokerConfig` (`session/auth-broker-config.ts`, `auth-broker/discover.ts`)
//!   reads `auth.broker.url` and `auth.broker.token` only from `OMP_AUTH_BROKER_*` env vars
//!   and the persisted global `config.yml` / `config.yaml` (never from `--config` overlays
//!   and never `PI_AUTH_BROKER_*`), kenari reads the global main config at Full detection
//!   and owns it in the shadow ONLY when an `auth.broker` setting (nested or dotted) is
//!   actually present, with no YAML write-back and a warning that in-session edits to that
//!   file are not kept while the broker is stripped. Otherwise `config.yml` stays symlinked.
//!   (Note: `ignoreLocalModelConfig` is only set in `omp auth-gateway` server mode, not
//!   client broker mode; client broker mode connects to the remote broker and fails startup
//!   when unreachable or missing a token.)
//! - **Effort and Chat compat (`packages/catalog/src/compat/resolve.ts`, `openai-shared.ts`):**
//!   On Chat Completions, lineage rules give `qwen*` ids `thinkingFormat: "qwen"`
//!   (`enable_thinking` without `reasoning_effort`) and remap `kimi-k3*` levels through a
//!   host-independent `reasoning-effort-map`. Every Chat model therefore pins
//!   `compat.thinkingFormat: "openai"`, an identity `compat.reasoningEffortMap`, and (when
//!   `thinking` is emitted) an identity `thinking.effortMap`. On Anthropic Messages,
//!   `thinking.mode: "anthropic-adaptive"` is only emitted for models that advertise `xhigh`
//!   or `max` (matching `pi.rs`). `omp` 19.4.1 maps `--thinking off` to `minimal` or `low`
//!   on the wire instead of turning reasoning off, and clamps out-of-ladder levels
//!   client-side against `thinking.efforts`, so both `none` and levels outside a model's
//!   published ladder are refused when explicit and warned/omitted when saved (R80).
//! - **Loopback classification (`packages/catalog/src/compat/resolve.ts:392-394, 610-635`):**
//!   Because `PROXY_OPENAI_COMPAT_PROVIDERS` is hardcoded to `{ litellm, bifrost }`, omp
//!   treats the local router URL (`http://127.0.0.1:<port>/v1`) as a local OpenAI-compat
//!   backend (`toolSchemaFlavor: "grammar"` on non-Kimi Chat models, `clampOutputToModelMax:
//!   true`, `replayReasoningContent: true`). `models-config-schema-bundle.ts` does not expose
//!   those three fields in `OpenAICompatFields`, so they cannot be overridden from `models.yml`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
    ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, TempId, Tier,
};

use crate::common::{
    dotenv_facts, guard_passthrough, notice, override_notice, parse_jsonc, parse_version, program,
    refuse_dotenv_references, tidy_env, unexpressed_effort, Guard,
};
use crate::gwmodel::{
    base_url, detect_binary_reading, effort_use, efforts, expand_home, guide_model, has_effort,
    inert_for, left_out_notice, no_model_notice, pretty, published, reasons, router_url, select,
    takes_images, tool_notice, EffortUse, Picked, CHAT_FIRST, PROVIDER,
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
/// `profile-bootstrap.ts`, `config/model-resolver.ts`, and `cli-commands.ts`):
/// - `--provider`, `--model`, and `--api-key` override `--provider kenari --model <id>` or
///   `models.yml`'s `apiKey` (in `omp` 19.4.1, a passthrough `--model openai/gpt-5` falls
///   back to `allModels` across providers even when `--provider kenari` is set).
/// - `--cwd` shifts the project directory outside the `cwd` inspected during detection.
/// - `--profile` and `--alias` bypass `PI_CODING_AGENT_DIR` at bootstrap.
/// - `--config` layers extra `config.yml` files (which could override kenari's overlay);
///   `--preset`, `--smol`, `--slow`, `--plan`, `--prewalk-into`, `--plan-yolo-into`,
///   `--advisor`, and `--models` switch role/advisor/start models away from Kenari.
/// - `-c`/`--continue`, `-r`/`--resume`, `--restore`, `--session`, `--fork`,
///   `--from-claude`, and `--from-codex` restore or import a session's saved provider or
///   subagent transcripts, or re-scope to another project directory.
/// - `-e`/`--extension`, `--hook`, `--trusted-extension`, and `--plugin-dir` load code
///   that can register or override providers at runtime.
/// - Every registered top-level subcommand (and alias) except `launch` and `acp` is
///   refused, including when hoisted from behind leading flags (`cli-commands.ts:418-501`).
pub(crate) const GUARD: Guard = Guard {
    reviewed: "oh-my-pi 19.4.1 cli/flag-tables.ts, profile-bootstrap.ts, model-resolver.ts & cli-commands.ts: provider, model, api-key, cwd, profile/alias, config/preset, role/advisor/models, session restore, extensions/plugin-dir, and non-launch subcommands",
    flags: &[
        "--provider",
        "--model",
        "--api-key",
        "--cwd",
        "--profile",
        "--alias",
        "--config",
        "--preset",
        "--smol",
        "--slow",
        "--plan",
        "--prewalk-into",
        "--plan-yolo-into",
        "--advisor",
        "--models",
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
        "--plugin-dir",
    ],
    commands: &[
        "auth",
        "login",
        "auth-broker",
        "auth-gateway",
        "config",
        "plugin",
        "plugins",
        "update",
        "setup",
        "agents",
        "anonymize",
        "bench",
        "browser-relay",
        "cleanse",
        "collab",
        "commit",
        "completions",
        "__complete",
        "compress",
        "debug",
        "dry-balance",
        "find",
        "gc",
        "grep",
        "gallery",
        "git",
        "grievances",
        "images",
        "img",
        "if-bench",
        "install",
        "join",
        "models",
        "mv",
        "predict",
        "ps",
        "say",
        "clip",
        "play",
        "share",
        "session",
        "shell",
        "zsh",
        "bash",
        "sh",
        "read",
        "render",
        "skill",
        "skills",
        "ssh",
        "stats",
        "stream",
        "usage",
        "tiny-models",
        "token",
        "toks",
        "ttsr",
        "worktree",
        "wt",
        "search",
        "q",
        "web-search",
    ],
    ..Guard::none("")
};

/// The agent directory variable `omp` reads from process env when no named profile is active.
const HOME_VAR: &str = "PI_CODING_AGENT_DIR";

/// Env vars stripped from the child process environment (with a warning when inherited).
/// `OMP_PROFILE` is set to `"default"` instead of merely removed so dotenv cannot populate it;
/// `PI_AUTH_BROKER_*`, `OMP_CONFIG_FILES`, `OMP_*_MODEL`, and `OMP_CODING_AGENT_DIR` are not
/// read from `process.env` by omp 19.4.1 (only `OMP_*` -> `PI_*` inside `.env` files), but
/// stripping them defensively keeps child tools and future releases clean.
const OVERRIDE_VARS: [&str; 17] = [
    "OMP_PROFILE",
    "PI_PROFILE",
    "OMP_CODING_AGENT_DIR",
    "OMP_AUTH_BROKER_URL",
    "OMP_AUTH_BROKER_TOKEN",
    "OMP_AUTH_BROKER_ACCOUNT_POOL_FILE",
    "PI_AUTH_BROKER_URL",
    "PI_AUTH_BROKER_TOKEN",
    "PI_AUTH_BROKER_ACCOUNT_POOL_FILE",
    "OMP_CONFIG_FILES",
    "PI_CONFIG_FILES",
    "OMP_SMOL_MODEL",
    "PI_SMOL_MODEL",
    "OMP_SLOW_MODEL",
    "PI_SLOW_MODEL",
    "OMP_PLAN_MODEL",
    "PI_PLAN_MODEL",
];

/// Variables removed from the shadow's owned `<agentDir>/.env` (both `OMP_*` and `PI_*`
/// spellings plus `KENARI_API_KEY`).
const DOTENV_STRIP_VARS: [&str; 21] = [
    "KENARI_API_KEY",
    "OMP_PROFILE",
    "PI_PROFILE",
    "OMP_CODING_AGENT_DIR",
    "PI_CODING_AGENT_DIR",
    "OMP_CONFIG_DIR",
    "PI_CONFIG_DIR",
    "OMP_AUTH_BROKER_URL",
    "PI_AUTH_BROKER_URL",
    "OMP_AUTH_BROKER_TOKEN",
    "PI_AUTH_BROKER_TOKEN",
    "OMP_AUTH_BROKER_ACCOUNT_POOL_FILE",
    "PI_AUTH_BROKER_ACCOUNT_POOL_FILE",
    "OMP_CONFIG_FILES",
    "PI_CONFIG_FILES",
    "OMP_SMOL_MODEL",
    "PI_SMOL_MODEL",
    "OMP_SLOW_MODEL",
    "PI_SLOW_MODEL",
    "OMP_PLAN_MODEL",
    "PI_PLAN_MODEL",
];

/// Variables refused in the external dotenv layers omp loads outside the shadow
/// (`<cwd>/.env`, `<cwd>/.env.local`, `<configRoot>/.env`, `~/.env`). `PI_CODING_AGENT_DIR`
/// is allowed there because kenari sets it to the shadow path (non-empty, so omp cannot
/// overwrite it) and resolves the real agent dir from it at detection.
const EXTERNAL_DOTENV_REFUSE_VARS: [&str; 20] = [
    "KENARI_API_KEY",
    "OMP_PROFILE",
    "PI_PROFILE",
    "OMP_CODING_AGENT_DIR",
    "OMP_CONFIG_DIR",
    "PI_CONFIG_DIR",
    "OMP_AUTH_BROKER_URL",
    "PI_AUTH_BROKER_URL",
    "OMP_AUTH_BROKER_TOKEN",
    "PI_AUTH_BROKER_TOKEN",
    "OMP_AUTH_BROKER_ACCOUNT_POOL_FILE",
    "PI_AUTH_BROKER_ACCOUNT_POOL_FILE",
    "OMP_CONFIG_FILES",
    "PI_CONFIG_FILES",
    "OMP_SMOL_MODEL",
    "PI_SMOL_MODEL",
    "OMP_SLOW_MODEL",
    "PI_SLOW_MODEL",
    "OMP_PLAN_MODEL",
    "PI_PLAN_MODEL",
];

/// Built-in chat and judge model roles (`packages/coding-agent/src/config/model-roles.ts`)
/// pinned to `kenari/<model>` in the `--config` overlay whenever a Kenari model is chosen.
const PINNED_ROLES: [&str; 12] = [
    "default", "smol", "slow", "vision", "plan", "commit", "tiny", "memory", "task", "advisor",
    "widget", "judge",
];

/// Non-chat built-in kind roles (`packages/coding-agent/src/config/model-roles.ts:133-155`)
/// tombstoned to `null` in the `--config` overlay so lower layers cannot route them outside Kenari.
const NON_CHAT_BUILTIN_ROLES: [&str; 4] = ["image", "web", "speech", "dictation"];

/// Exact effort levels `omp` 19.4.1 forwards verbatim on Chat Completions and Responses.
const OMP_EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// Exact effort levels `omp` 19.4.1 forwards verbatim on Anthropic Messages (`anthropic-adaptive`).
const ANTHROPIC_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Keys in `Detection::extra`.
const FACT_AGENT_DIR: &str = "agent_dir";
const FACT_MAIN_CONFIG: &str = "main_config";
const FACT_AUTH_BROKER_POINTERS: &str = "auth_broker_pointers";
const FACT_CONFIG_PATHS: &str = "config_paths";
const FACT_CONFIG_UNPARSED_ERROR: &str = "config_unparsed_error";
const FACT_EXTRA_MODEL_ROLES: &str = "extra_model_roles";
const FACT_AGENT_DOTENV: &str = "agent_dotenv";
const FACT_AGENT_DOTENV_UNPARSED: &str = "agent_dotenv_unparsed";
const FACT_EXTERNAL_DOTENV_PATHS: &str = "external_dotenv_paths";
const FACT_EXTERNAL_DOTENV_HITS: &str = "external_dotenv_hits";

/// Launch-global flags from `packages/coding-agent/src/cli/flag-tables.ts` used to locate
/// hoisted subcommands the exact way `cli-commands.ts:418-501` does.
const STRING_VALUE_FLAGS: &[&str] = &[
    "--cwd",
    "--fork",
    "--provider",
    "--model",
    "--smol",
    "--slow",
    "--plan",
    "--preset",
    "--prewalk-into",
    "--plan-yolo-into",
    "--api-key",
    "--system-prompt",
    "--system-prompt-template",
    "--append-system-prompt",
    "--provider-session-id",
    "--prompt-cache-key",
    "--session-dir",
    "--export",
    "--config",
    "--add-dir",
    "--hook",
    "--extension",
    "-e",
    "--trusted-extension",
    "--plugin-dir",
    "--mode",
    "--goal",
    "--max-time",
    "--warn-cost",
    "--max-cost",
    "--service-tier",
    "--spinner-interval",
    "--max-fps",
    "--motion",
    "--prepaint",
    "--models",
    "--tools",
    "--thinking",
    "--skills",
    "--approval-mode",
];

const OPTIONAL_VALUE_FLAGS: &[&str] = &["--resume", "-r", "--session", "--restore"];

const EXTENSION_SHADOWABLE_STRING_FLAGS: &[&str] = &["--plan"];

const VALUELESS_LONG_FLAGS: &[&str] = &[
    "--help",
    "--version",
    "--allow-home",
    "--continue",
    "--from-claude",
    "--from-codex",
    "--no-session",
    "--no-tools",
    "--no-lsp",
    "--no-pty",
    "--no-judge",
    "--no-spotlight",
    "--offline",
    "--hide-thinking",
    "--advisor",
    "--wait-async",
    "--external-thinking",
    "--prewalk",
    "--no-prewalk",
    "--plan-yolo",
    "--print",
    "--print-thoughts",
    "--no-extensions",
    "--no-skills",
    "--no-rules",
    "--no-context-files",
    "--no-title",
    "--no-ui",
    "--auto-approve",
    "--yolo",
];

fn is_omp_help_or_version(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("--help" | "-h" | "--version" | "-v" | "help")
    )
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Normalize a profile name the way `packages/utils/src/dirs.ts:normalizeProfileName` does.
/// Empty, whitespace, `"default"`, or syntactically invalid names resolve to `None`
/// (the default profile).
fn normalize_profile_name(raw: Option<&str>) -> Option<&str> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed == "default" || trimmed == "." || trimmed == ".." {
        return None;
    }
    if trimmed.len() > 64 || trimmed.ends_with('.') {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return None;
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return None;
    }
    Some(trimmed)
}

/// Resolve the active profile from `OMP_PROFILE` / `PI_PROFILE` (`dirs.ts:resolveProfileEnv`).
/// An explicitly present (even empty) `OMP_PROFILE` takes precedence over `PI_PROFILE`.
fn active_profile<'a>(omp: Option<&'a str>, pi: Option<&'a str>) -> Option<&'a str> {
    let selected = if omp.is_some() { omp } else { pi };
    normalize_profile_name(selected)
}

/// Base config root (`~/<PI_CONFIG_DIR>` or `~/.omp`). `omp` never reads `OMP_CONFIG_DIR`
/// from the process environment (`packages/utils/src/dirs.ts:getConfigDirName`).
fn base_config_root(home: &Path, pi_cfg: Option<&str>) -> PathBuf {
    let config_dir = non_empty(pi_cfg).unwrap_or(".omp");
    home.join(config_dir)
}

fn profile_config_root(home: &Path, pi_cfg: Option<&str>, profile: Option<&str>) -> PathBuf {
    let base = base_config_root(home, pi_cfg);
    match profile {
        Some(name) => base.join("profiles").join(name),
        None => base,
    }
}

/// Resolve the agent directory from process environment the way `packages/utils/src/dirs.ts`
/// does: active named profile beats `PI_CODING_AGENT_DIR`, and `OMP_CODING_AGENT_DIR` /
/// `OMP_CONFIG_DIR` are ignored in process env.
fn resolve_agent_dir_from_env(
    home: &Path,
    omp_profile: Option<&str>,
    pi_profile: Option<&str>,
    pi_agent: Option<&str>,
    pi_cfg: Option<&str>,
) -> (PathBuf, bool, Option<String>) {
    let profile = active_profile(omp_profile, pi_profile);
    let config_root = profile_config_root(home, pi_cfg, profile);
    let default_agent = config_root.join("agent");
    if let Some(name) = profile {
        return (default_agent, true, Some(name.to_string()));
    }
    if let Some(dir) = non_empty(pi_agent) {
        let expanded = expand_home(dir, home);
        // `dirs.ts:resolvePreProfileAgentDir`: ignore a `PI_CODING_AGENT_DIR` inherited from
        // a bypassed `PI_PROFILE`.
        let bypassed_pi = normalize_profile_name(pi_profile)
            .map(|p| profile_config_root(home, pi_cfg, Some(p)).join("agent"));
        if bypassed_pi.as_deref() != Some(expanded.as_path()) {
            let is_default = expanded == default_agent;
            return (expanded, is_default, None);
        }
    }
    (default_agent, true, None)
}

/// XDG data dir for `agent.db` on Linux/macOS when `omp config init-xdg` migrated the home.
/// `packages/utils/src/dirs.ts:406-424` (`DirResolver`) requires `XDG_DATA_HOME` to be set
/// and non-empty in `process.env` (it does NOT fall back to `~/.local/share` when unset).
fn xdg_data_dir(probe: &dyn Probe, is_default: bool, profile: Option<&str>) -> Option<PathBuf> {
    if !is_default || !matches!(probe.os(), Os::Linux | Os::MacOs) {
        return None;
    }
    let xdg = probe.env("XDG_DATA_HOME")?;
    let xdg = non_empty(Some(&xdg))?;
    let app_root = Path::new(xdg).join("omp");
    let candidate = match profile {
        Some(name) => app_root.join("profiles").join(name),
        None => app_root,
    };
    probe.exists(&candidate).then_some(candidate)
}

/// Project-directory dotenv filenames loaded by `omp`'s `env.ts` and Bun's startup dotenv
/// autoloader (on npm/bun installs, where `autoloadDotenv: false` is not compiled in).
fn project_dotenv_names(probe: &dyn Probe) -> Vec<String> {
    let mut names: Vec<String> = [
        ".env",
        ".env.local",
        ".env.development",
        ".env.development.local",
        ".env.production",
        ".env.production.local",
        ".env.test",
        ".env.test.local",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for var in ["BUN_ENV", "NODE_ENV"] {
        let Some(raw) = probe.env(var) else {
            continue;
        };
        let Some(mode) = non_empty(Some(&raw)) else {
            continue;
        };
        if mode == "."
            || mode == ".."
            || mode.contains('/')
            || mode.contains('\\')
            || mode.contains('\0')
            || mode.contains("..")
        {
            continue;
        }
        for candidate in [format!(".env.{mode}"), format!(".env.{mode}.local")] {
            if !names.contains(&candidate) {
                names.push(candidate);
            }
        }
    }
    names
}

/// Extract a dotenv-supplied `PI_CODING_AGENT_DIR` (or `OMP_CODING_AGENT_DIR`, which
/// `env.ts:parseEnvFile` mirrors over `PI_CODING_AGENT_DIR` within the same file).
fn dotenv_agent_dir(text: &str) -> Option<String> {
    let mut pi_val: Option<String> = None;
    let mut omp_val: Option<String> = None;
    for stmt in kenari_edit::dotenv::assignments(text) {
        let (Some(key), Some(val)) = (stmt.key, stmt.value) else {
            continue;
        };
        let trimmed = val.trim();
        if trimmed.is_empty() {
            continue;
        }
        if key == HOME_VAR {
            pi_val = Some(trimmed.to_string());
        } else if key == "OMP_CODING_AGENT_DIR" {
            omp_val = Some(trimmed.to_string());
        }
    }
    omp_val.or(pi_val)
}

/// Guarded variable names appearing in statements that `kenari_edit::dotenv` (python-dotenv)
/// fails to parse (`unparsed()`), in backtick-quoted assignments (which `node:util.parseEnv`
/// and Bun accept across lines, unlike python-dotenv), or on non-comment lines whose guarded
/// assignment was not yielded on that line by `kenari_edit::dotenv::assignments()` (e.g. when
/// a preceding quoted value ending in `\` or `\\"` swallows following lines in python-dotenv
/// while `node:util.parseEnv` and Bun still load them). Refusing fail-closed prevents parser
/// mismatches from bypassing dotenv stripping or external dotenv refusal.
fn dotenv_unparsed_or_backtick_hits(text: &str, guarded: &[&str]) -> Vec<String> {
    let mut found = BTreeSet::new();
    for raw in kenari_edit::dotenv::unparsed(text) {
        let clean: String = raw.chars().filter(|c| *c != '\0').collect();
        for token in clean.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if !token.is_empty() && guarded.contains(&token) {
                found.insert(token.to_string());
            }
        }
    }
    let parsed: Vec<(usize, String)> = kenari_edit::dotenv::assignments(text)
        .into_iter()
        .filter_map(|stmt| {
            let key = stmt.key?;
            let clean: String = key.chars().filter(|c| *c != '\0').collect();
            Some((stmt.line, clean))
        })
        .collect();
    for (idx, line) in text.lines().enumerate() {
        let line = if idx == 0 {
            line.strip_prefix('\u{feff}').unwrap_or(line)
        } else {
            line
        };
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed
            .strip_prefix("export")
            .filter(|rest| rest.starts_with([' ', '\t']))
            .map(|rest| rest.trim_start_matches([' ', '\t']))
            .unwrap_or(trimmed);
        let Some((lhs, rhs)) = body.split_once('=') else {
            continue;
        };
        let key_clean: String = lhs
            .trim_matches(|c: char| c == ' ' || c == '\t' || c == '\'' || c == '"')
            .chars()
            .filter(|c| *c != '\0')
            .collect();
        if !guarded.contains(&key_clean.as_str()) {
            continue;
        }
        let val_start = rhs.trim_start_matches([' ', '\t']);
        let rhs_non_empty = !rhs.trim().is_empty();
        let line_no = idx + 1;
        let parsed_on_line = parsed.iter().any(|(l, k)| *l == line_no && k == &key_clean);
        if val_start.starts_with('`') || (rhs_non_empty && !parsed_on_line) {
            found.insert(key_clean);
        }
    }
    found.into_iter().collect()
}

/// Names from `EXTERNAL_DOTENV_REFUSE_VARS` assigned a non-empty value in `text`, or named
/// in an unparsed/backtick-quoted statement.
fn external_dotenv_hits(text: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for stmt in kenari_edit::dotenv::assignments(text) {
        let (Some(key), Some(val)) = (stmt.key, stmt.value) else {
            continue;
        };
        if val.trim().is_empty() {
            continue;
        }
        let clean: String = key.chars().filter(|c| *c != '\0').collect();
        if EXTERNAL_DOTENV_REFUSE_VARS.contains(&clean.as_str()) {
            found.insert(clean);
        }
    }
    for name in dotenv_unparsed_or_backtick_hits(text, &EXTERNAL_DOTENV_REFUSE_VARS) {
        found.insert(name);
    }
    found.into_iter().collect()
}

fn escape_json_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn has_broker_value(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Object(map) => map.values().any(has_broker_value),
        _ => true,
    }
}

/// JSON pointers for every `auth.broker` setting (nested or dotted) present in global
/// `config.yml`/`config.yaml`. Empty when no broker is configured (leaving the file symlinked).
fn auth_broker_pointers(doc: &Value) -> Vec<String> {
    let mut pointers = BTreeSet::new();
    let Some(map) = doc.as_object() else {
        return Vec::new();
    };
    for (key, val) in map {
        if !has_broker_value(val) {
            continue;
        }
        if key == "auth.broker" || key.starts_with("auth.broker.") {
            pointers.insert(format!("/{}", escape_json_pointer(key)));
        } else if key == "auth" {
            if let Some(auth_map) = val.as_object() {
                for (sub_key, sub_val) in auth_map {
                    if !has_broker_value(sub_val) {
                        continue;
                    }
                    if sub_key == "broker" || sub_key.starts_with("broker.") {
                        pointers.insert(format!("/auth/{}", escape_json_pointer(sub_key)));
                    }
                }
            }
        }
    }
    pointers.into_iter().collect()
}

/// Collect custom (non-built-in) `modelRoles` keys from a parsed global or project config
/// so the `--config` overlay can tombstone every one to `null` against `#deepMerge`.
fn collect_extra_model_roles(doc: &Value, out: &mut BTreeSet<String>) {
    let Some(map) = doc.as_object() else {
        return;
    };
    let mut record = |role: &str| {
        if !role.is_empty()
            && !PINNED_ROLES.contains(&role)
            && !NON_CHAT_BUILTIN_ROLES.contains(&role)
        {
            out.insert(role.to_string());
        }
    };
    for section in ["modelRoles", "models"] {
        if let Some(roles) = map.get(section).and_then(Value::as_object) {
            for (role, val) in roles {
                if !val.is_null() {
                    record(role);
                }
            }
        }
    }
    for (key, val) in map {
        if val.is_null() {
            continue;
        }
        for prefix in ["modelRoles.", "models."] {
            if let Some(role) = key.strip_prefix(prefix) {
                if !role.contains('.') {
                    record(role);
                }
            }
        }
    }
}

/// Whether raw config text mentions `needle` on a non-comment line. Used only when a config
/// file fails to parse, so files with unrelated YAML extensions (e.g. non-string keys) stay
/// symlinked while files that may configure `broker` or `modelRoles` fail closed.
fn raw_mentions_setting(raw: &str, needle: &str) -> bool {
    raw.lines().any(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with('#') && trimmed.contains(needle)
    })
}

fn real_agent_dir(shared: &SharedCx<'_>, detection: &Detection) -> PathBuf {
    if let Some(dir) = detection.extra[FACT_AGENT_DIR].as_str() {
        return PathBuf::from(dir);
    }
    let (dir, _, _) = resolve_agent_dir_from_env(
        shared.home,
        shared.env("OMP_PROFILE"),
        shared.env("PI_PROFILE"),
        shared.env(HOME_VAR),
        shared.env("PI_CONFIG_DIR"),
    );
    dir
}

fn parse_omp_version(output: &str) -> (Option<Version>, Option<String>) {
    let normalized = output.replace('/', " ");
    parse_version(&normalized)
}

/// Mirror `packages/coding-agent/src/cli/flag-tables.ts:flagConsumesValue`.
fn flag_consumes_value(flag: &str, next: Option<&str>) -> bool {
    let Some(next) = next else {
        return false;
    };
    if flag.starts_with("--") && flag.contains('=') {
        return false;
    }
    let value_like = !next.starts_with('-');
    if EXTENSION_SHADOWABLE_STRING_FLAGS.contains(&flag) {
        return value_like;
    }
    if STRING_VALUE_FLAGS.contains(&flag) {
        return true;
    }
    if OPTIONAL_VALUE_FLAGS.contains(&flag) {
        return value_like && !next.is_empty();
    }
    // Unknown bare long option: may be an extension string flag, consumes a value-like next.
    value_like
        && flag.starts_with("--")
        && !flag.contains('=')
        && !VALUELESS_LONG_FLAGS.contains(&flag)
}

/// Find the subcommand omp would dispatch, including one hoisted from behind leading flags
/// (`packages/coding-agent/src/cli-commands.ts:418-501`).
fn leading_subcommand(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            return None;
        }
        if !arg.starts_with('-') {
            if arg.starts_with('@') {
                return None;
            }
            if arg == "launch" || arg == "acp" || GUARD.commands.contains(&arg) {
                return Some(arg);
            }
            return None;
        }
        let next = args.get(i + 1).map(String::as_str);
        if flag_consumes_value(arg, next) {
            i += 1;
        }
        i += 1;
    }
    None
}

fn guard_subcommands(args: &[String]) -> Result<(), PlanError> {
    if is_omp_help_or_version(args) {
        return Ok(());
    }
    if let Some(cmd) = leading_subcommand(args) {
        if cmd != "launch" && cmd != "acp" {
            return Err(PlanError::Invalid(format!(
                "unsafe {} routing override: {cmd}. kenari points {} at the gateway with its own key for this session, and this subcommand does not run a Kenari session",
                META.name, META.name
            )));
        }
    }
    Ok(())
}

impl Harness for Omp {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let omp_profile = probe.env("OMP_PROFILE");
        let pi_profile = probe.env("PI_PROFILE");
        let pi_agent = probe.env(HOME_VAR);
        let pi_cfg = probe.env("PI_CONFIG_DIR");
        let (initial_agent_dir, mut is_default, profile) = resolve_agent_dir_from_env(
            probe.home(),
            omp_profile.as_deref(),
            pi_profile.as_deref(),
            pi_agent.as_deref(),
            pi_cfg.as_deref(),
        );
        let base_root = base_config_root(probe.home(), pi_cfg.as_deref());
        let profile_root = profile_config_root(probe.home(), pi_cfg.as_deref(), profile.as_deref());

        let mut agent_dir = initial_agent_dir.clone();
        let mut detection = detect_binary_reading(probe, "omp", Vec::new(), parse_omp_version);

        let mut main_config_name = "config.yml";
        if depth == Depth::Full && detection.installed {
            let mut ext_paths: Vec<PathBuf> = Vec::new();
            let mut ext_hits: Vec<Value> = Vec::new();
            let mut dotenv_texts: Vec<(&str, Option<String>)> = Vec::new();

            // Project dotenv files: `env.ts` always loads `<cwd>/.env`, and on npm/bun
            // installs Bun's startup autoloader also loads `.env.local` and mode-specific
            // `.env.<NODE_ENV>` / `.env.<NODE_ENV>.local` (defaulting to `development`).
            if let Some(cwd) = probe.cwd() {
                for rel in project_dotenv_names(probe) {
                    let full = cwd.join(&rel);
                    let text = detection.read_project(probe, Path::new(&rel));
                    ext_paths.push(full.clone());
                    if let Some(raw) = text.as_deref() {
                        let hits = external_dotenv_hits(raw);
                        if !hits.is_empty() {
                            ext_hits.push(json!({
                                "path": full.display().to_string(),
                                "vars": hits,
                            }));
                        }
                    }
                    if rel == ".env" {
                        dotenv_texts.push(("cwd", text));
                    }
                }
            }

            // Agent `.env` (owned and filtered in the shadow).
            let initial_agent_env = initial_agent_dir.join(".env");
            let agent_dotenv = detection.read(probe, &initial_agent_env);
            dotenv_texts.push(("agent", agent_dotenv.clone()));

            // Config root `.env` (`~/.omp/.env` or `~/<PI_CONFIG_DIR>/.env`, plus active
            // profile root `.env` when different) and `~/.env`. Always inspect them even
            // if `PI_CODING_AGENT_DIR` coincides with `<configRoot>` or `~`, because kenari
            // only redirects `PI_CODING_AGENT_DIR` (not `HOME` or `PI_CONFIG_DIR`) so `omp`
            // still loads the real files on disk.
            for path in [
                base_root.join(".env"),
                profile_root.join(".env"),
                probe.home().join(".env"),
            ] {
                if ext_paths.contains(&path) {
                    continue;
                }
                let text = detection.read(probe, &path);
                ext_paths.push(path.clone());
                if let Some(raw) = text.as_deref() {
                    let hits = external_dotenv_hits(raw);
                    if !hits.is_empty() {
                        ext_hits.push(json!({
                            "path": path.display().to_string(),
                            "vars": hits,
                        }));
                    }
                }
                dotenv_texts.push(("other", text));
            }

            // `env.ts:refreshDirsFromEnv`: when no named profile is active and
            // `PI_CODING_AGENT_DIR` was unset in process env, a dotenv-supplied
            // `PI_CODING_AGENT_DIR` (or `OMP_CODING_AGENT_DIR`) relocates the agent dir.
            if profile.is_none() && non_empty(pi_agent.as_deref()).is_none() {
                for (_, maybe_text) in &dotenv_texts {
                    if let Some(dir) = maybe_text.as_deref().and_then(dotenv_agent_dir) {
                        let expanded = expand_home(&dir, probe.home());
                        is_default = expanded == profile_root.join("agent");
                        agent_dir = expanded;
                        break;
                    }
                }
            }

            // If dotenv relocated the agent dir, also read the final agent dir's `.env` for R74/R82.
            let final_agent_env = agent_dir.join(".env");
            let final_agent_dotenv = if final_agent_env == initial_agent_env {
                agent_dotenv
            } else {
                detection.read(probe, &final_agent_env)
            };
            let agent_dotenv_unparsed = final_agent_dotenv
                .as_deref()
                .map(|text| dotenv_unparsed_or_backtick_hits(text, &DOTENV_STRIP_VARS))
                .unwrap_or_default();

            if !probe.exists(&agent_dir.join("config.yml"))
                && probe.exists(&agent_dir.join("config.yaml"))
            {
                main_config_name = "config.yaml";
            }

            // Read global and project config files at Full detection so we:
            // 1) shadow-own `config.yml`/`config.yaml` ONLY when `auth.broker` is present, and
            // 2) tombstone every custom (non-built-in) `modelRoles` key in the `--config` overlay.
            let mut config_paths: Vec<PathBuf> = Vec::new();
            let mut broker_pointers: Vec<String> = Vec::new();
            let mut extra_roles: BTreeSet<String> = BTreeSet::new();
            let mut config_unparsed_error: Option<String> = None;

            let main_config_path = agent_dir.join(main_config_name);
            config_paths.push(main_config_path.clone());
            if let Some(raw) = detection.read(probe, &main_config_path) {
                if !raw.trim().is_empty() {
                    match kenari_edit::parse(Format::Yaml, &raw) {
                        Ok(doc) => {
                            broker_pointers = auth_broker_pointers(&doc);
                            collect_extra_model_roles(&doc, &mut extra_roles);
                        }
                        Err(_) => {
                            if raw_mentions_setting(&raw, "broker")
                                || raw_mentions_setting(&raw, "modelRoles")
                                || raw_mentions_setting(&raw, "models")
                            {
                                config_unparsed_error = Some(format!(
                                    "{} could not be parsed as YAML to check auth.broker and modelRoles settings. Fix or remove those entries, then run the command again. kenari does not modify it",
                                    main_config_path.display()
                                ));
                            }
                        }
                    }
                }
            }

            let global_settings_json = agent_dir.join("settings.json");
            config_paths.push(global_settings_json.clone());
            if let Some(raw) = detection.read(probe, &global_settings_json) {
                if !raw.trim().is_empty() {
                    match parse_jsonc(&raw) {
                        Some(doc) => collect_extra_model_roles(&doc, &mut extra_roles),
                        None if config_unparsed_error.is_none()
                            && (raw_mentions_setting(&raw, "modelRoles")
                                || raw_mentions_setting(&raw, "models")) =>
                        {
                            config_unparsed_error = Some(format!(
                                "{} could not be parsed to check custom modelRoles settings. Fix or remove those entries, then run the command again. kenari does not modify it",
                                global_settings_json.display()
                            ));
                        }
                        None => {}
                    }
                }
            }

            if let Some(cwd) = probe.cwd() {
                let cfg_dir = non_empty(pi_cfg.as_deref()).unwrap_or(".omp");
                for rel_name in ["config.yml", "config.yaml", "settings.json"] {
                    let rel = PathBuf::from(cfg_dir).join(rel_name);
                    let full = cwd.join(&rel);
                    config_paths.push(full.clone());
                    if let Some(raw) = detection.read_project(probe, &rel) {
                        if raw.trim().is_empty() {
                            continue;
                        }
                        let parsed = if rel_name == "settings.json" {
                            parse_jsonc(&raw)
                        } else {
                            kenari_edit::parse(Format::Yaml, &raw).ok()
                        };
                        match parsed {
                            Some(doc) => collect_extra_model_roles(&doc, &mut extra_roles),
                            None if config_unparsed_error.is_none()
                                && (raw_mentions_setting(&raw, "modelRoles")
                                    || raw_mentions_setting(&raw, "models")) =>
                            {
                                config_unparsed_error = Some(format!(
                                    "{} could not be parsed to check custom modelRoles settings. Fix or remove those entries, then run the command again. kenari does not modify it",
                                    full.display()
                                ));
                            }
                            None => {}
                        }
                    }
                }
            }

            detection.extra = json!({
                FACT_AGENT_DIR: agent_dir.display().to_string(),
                FACT_MAIN_CONFIG: main_config_name,
                FACT_AUTH_BROKER_POINTERS: broker_pointers,
                FACT_CONFIG_PATHS: config_paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>(),
                FACT_CONFIG_UNPARSED_ERROR: config_unparsed_error,
                FACT_EXTRA_MODEL_ROLES: extra_roles.into_iter().collect::<Vec<_>>(),
                FACT_AGENT_DOTENV: final_agent_dotenv.as_deref().map_or(Value::Null, |text| {
                    dotenv_facts(&final_agent_env.display().to_string(), text)
                }),
                FACT_AGENT_DOTENV_UNPARSED: agent_dotenv_unparsed,
                FACT_EXTERNAL_DOTENV_PATHS: ext_paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>(),
                FACT_EXTERNAL_DOTENV_HITS: ext_hits,
            });
        }

        let db_dir = xdg_data_dir(probe, is_default, profile.as_deref())
            .unwrap_or_else(|| agent_dir.clone());
        detection.config_paths = vec![
            agent_dir.join("models.yml"),
            agent_dir.join(main_config_name),
            db_dir.join("agent.db"),
        ];
        detection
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
            Strategy::Overlay,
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
        guard_subcommands(cx.args)?;

        let real_dir = real_agent_dir(shared, cx.detection);
        check_dotenvs(shared, cx.detection, &real_dir)?;
        check_configs(cx.detection)?;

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
            if let Some(val) = shared.env(var).filter(|v| !v.is_empty()) {
                // `OMP_PROFILE=default` is already the default profile kenari sets.
                if !(var == "OMP_PROFILE" && val.trim() == "default") {
                    ignored.push(var.to_string());
                }
            }
            plan.env_remove.push(var.to_string());
        }

        plan = plan
            // `models.yml` names `shared.key_env` as a bare env var (`$envExact`),
            // and the executor supplies the per-launch stand-in.
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")))
            // Non-empty `"default"` prevents `env.ts` / Bun dotenv autoloader from
            // populating `OMP_PROFILE` and overrides any `PI_PROFILE` (`dirs.ts:670`).
            .env_lit("OMP_PROFILE", "default");
        tidy_env(&mut plan);
        plan.notices.extend(override_notice(&ignored, "your shell"));

        let main_config = cx.detection.extra[FACT_MAIN_CONFIG]
            .as_str()
            .unwrap_or("config.yml");
        let dotenv_edits = DOTENV_STRIP_VARS
            .iter()
            .map(|name| Edit::Remove {
                pointer: format!("/{name}"),
            })
            .collect();

        let broker_pointers: Vec<String> = cx.detection.extra[FACT_AUTH_BROKER_POINTERS]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();

        let mut shadow_files = vec![
            ShadowFile {
                rel: "models.yml".into(),
                content: ShadowContent::Merge {
                    format: Format::Yaml,
                    edits: vec![Edit::Set {
                        pointer: format!("/providers/{PROVIDER}"),
                        value: provider,
                    }],
                },
            },
            ShadowFile {
                rel: ".env".into(),
                content: ShadowContent::Merge {
                    format: Format::DotEnv,
                    edits: dotenv_edits,
                },
            },
        ];
        if !broker_pointers.is_empty() {
            // `resolveAuthBrokerConfig` reads `auth.broker.*` only from the global main config
            // file, never from `--config` overlays. Own it only when `auth.broker` is present,
            // and never merge YAML back (shadow.rs skips write-back on plain YAML merges).
            let edits = broker_pointers
                .into_iter()
                .map(|pointer| Edit::Remove { pointer })
                .collect();
            shadow_files.push(ShadowFile {
                rel: main_config.into(),
                content: ShadowContent::Merge {
                    format: Format::Yaml,
                    edits,
                },
            });
            plan.notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "{main_config} sets auth.broker, so this session uses a temporary copy with auth.broker stripped; in-session edits to {main_config} are not kept while auth.broker is stripped."
                ),
            ));
        }

        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_dir,
            files: shadow_files,
        });

        if !is_omp_help_or_version(cx.args) {
            let chosen = shared.chosen_model();
            let extra_roles: Vec<&str> = cx.detection.extra[FACT_EXTRA_MODEL_ROLES]
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let overlay = render_config_overlay(chosen.map(|m| m.id.as_str()), &extra_roles);
            plan = plan.temp(TempId("config"), "omp-config.yml", pretty(&overlay), 0);
            plan.args.push(Arg::Lit("--config".into()));
            plan.args.push(Arg::TempPath(TempId("config")));
            // Disables auto-discovered extensions, hooks, installed plugins, custom commands,
            // and custom tools (`main.ts:1682, 1772`, `session-discovery.ts:30-42`, `loader.ts:815-858`).
            plan.args.push(Arg::Lit("--no-extensions".into()));

            match chosen {
                Some(model) => {
                    plan = plan.args(["--provider", PROVIDER, "--model", &model.id]);
                    plan.notices.extend(tool_notice(META.name, model));
                    let chosen_protocol = selection
                        .picked
                        .iter()
                        .find(|(spec, _)| spec.id == model.id)
                        .map(|(_, protocol)| *protocol)
                        .unwrap_or(Protocol::OpenAiChat);
                    if let Some(effort) = &shared.choices.effort {
                        match omp_level(effort.as_str(), model, chosen_protocol) {
                            Some(level) => match effort_use(model, effort.as_str()) {
                                EffortUse::Send => {
                                    plan = plan.args(["--thinking", level]);
                                }
                                EffortUse::Unsupported(n) => {
                                    plan.notices.push(n);
                                }
                                EffortUse::Adjusted(_) => {
                                    let offered = efforts(model)
                                        .unwrap_or_default()
                                        .iter()
                                        .map(|e| e.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    plan.notices.push(unexpressed_effort(
                                        shared,
                                        META.name,
                                        effort.as_str(),
                                        &format!(
                                            "{} only advertises {offered}, and oh-my-pi clamps out-of-ladder levels client-side",
                                            model.id
                                        ),
                                        "Choose one of those, or leave --effort off",
                                        format!(
                                            "{} does not advertise \"{}\" (only {offered}), and oh-my-pi would clamp it client-side, so it starts at its own default",
                                            model.id,
                                            effort.as_str()
                                        ),
                                    )?);
                                }
                            },
                            None => {
                                let allowed = allowed_efforts(model, chosen_protocol).join(", ");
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
                    "Claude models also speak Messages. For those, set api: anthropic-messages and baseUrl: {messages} (no /v1: oh-my-pi's Anthropic client adds /v1/messages), and add thinking: {{ mode: anthropic-adaptive, efforts: [low, medium, high, xhigh, max] }} when the model advertises xhigh or max."
                ),
                "Create an API key under API Keys in the Kenari dashboard and export it in the shell that runs oh-my-pi: export KENARI_API_KEY=kn-...  Putting the bare variable name KENARI_API_KEY in models.yml keeps the key off disk.".into(),
                format!("Start oh-my-pi with: omp --provider kenari --model {model}. A reply to a short prompt confirms the connection."),
                "`kenari omp` does all of this per session without editing ~/.omp/agent/models.yml: it gives oh-my-pi a temporary agent directory that symlinks your real files, merges a generated models.yml from the live catalog with auth: apiKey, filters .env (and uses a temporary copy of config.yml only when auth.broker is configured), passes --no-extensions and a --config overlay that pins roles to Kenari and clears custom roles, advisor, fallback chains, extensions and the launch daemon tool, and points every route at a local router holding your key while oh-my-pi receives only a per-launch stand-in. Session resume flags (-c, -r, --resume, --restore, --session, --fork) are refused because resumed transcripts can revive prior providers, subagents, or project scopes.".into(),
            ],
            links: vec![
                ("oh-my-pi repository".into(), META.provider_docs.to_string()),
                ("oh-my-pi homepage".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

fn check_dotenvs(
    shared: &SharedCx<'_>,
    detection: &Detection,
    real_dir: &Path,
) -> Result<(), PlanError> {
    let agent_env = real_dir.join(".env");
    let mut check_paths: Vec<PathBuf> = vec![agent_env.clone()];
    if let Some(list) = detection.extra[FACT_EXTERNAL_DOTENV_PATHS].as_array() {
        for item in list {
            if let Some(p) = item.as_str() {
                check_paths.push(PathBuf::from(p));
            }
        }
    }
    let refs: Vec<&Path> = check_paths.iter().map(PathBuf::as_path).collect();
    detection.refuse_if_unread(&refs, "Kenari keys or oh-my-pi routing overrides")?;

    // R74 on the shadow's owned `<agentDir>/.env`.
    let mut watched: Vec<&str> = DOTENV_STRIP_VARS.to_vec();
    watched.push(shared.key_env);
    refuse_dotenv_references(
        &detection.extra[FACT_AGENT_DOTENV],
        &DOTENV_STRIP_VARS,
        &watched,
        false,
    )?;

    // Fail closed if `<agentDir>/.env` has unparsed or backtick-quoted statements naming
    // guarded variables (which `node:util.parseEnv` / Bun may still load).
    if let Some(bad) = detection.extra[FACT_AGENT_DOTENV_UNPARSED].as_array() {
        let vars: Vec<&str> = bad.iter().filter_map(Value::as_str).collect();
        if !vars.is_empty() {
            return Err(PlanError::Invalid(format!(
                "{} has unparsed, swallowed, or backtick-quoted entries naming {}, which oh-my-pi may still load via node:util.parseEnv even after kenari filters the file. Rewrite or remove those lines, then run the command again. kenari does not modify it",
                agent_env.display(),
                vars.join(", ")
            )));
        }
    }

    // Refuse external dotenv files (`<cwd>/.env*`, `<configRoot>/.env`, `~/.env`) when they
    // carry `KENARI_API_KEY` or a guarded override variable (including unparsed/backtick forms).
    if let Some(hits) = detection.extra[FACT_EXTERNAL_DOTENV_HITS].as_array() {
        if let Some(first) = hits.first() {
            let path = first["path"].as_str().unwrap_or("a .env file");
            let vars: Vec<&str> = first["vars"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !vars.is_empty() {
                return Err(PlanError::Invalid(format!(
                    "{path} defines {}, which oh-my-pi loads into its environment after kenari scrubs the shell. Remove or comment out those entries, then run the command again. kenari does not modify it",
                    vars.join(", ")
                )));
            }
        }
    }
    Ok(())
}

fn check_configs(detection: &Detection) -> Result<(), PlanError> {
    let mut check_paths: Vec<PathBuf> = Vec::new();
    if let Some(list) = detection.extra[FACT_CONFIG_PATHS].as_array() {
        for item in list {
            if let Some(p) = item.as_str() {
                check_paths.push(PathBuf::from(p));
            }
        }
    }
    let refs: Vec<&Path> = check_paths.iter().map(PathBuf::as_path).collect();
    detection.refuse_if_unread(&refs, "auth.broker or modelRoles settings")?;
    if let Some(msg) = detection.extra[FACT_CONFIG_UNPARSED_ERROR].as_str() {
        return Err(PlanError::Invalid(msg.to_string()));
    }
    if let Some(roles) = detection.extra[FACT_EXTRA_MODEL_ROLES].as_array() {
        for role in roles.iter().filter_map(Value::as_str) {
            if role.contains("{{kenari:") {
                return Err(PlanError::Invalid(
                    "an oh-my-pi config file defines a modelRoles entry containing reserved {{kenari:...}} placeholder text. Rename or remove that entry, then run the command again. kenari does not modify it".into(),
                ));
            }
        }
    }
    Ok(())
}

fn render_config_overlay(chosen_model: Option<&str>, extra_roles: &[&str]) -> Value {
    let mut map = Map::new();
    map.insert("advisor".into(), json!({ "enabled": false }));
    map.insert(
        "launch".into(),
        json!({ "enabled": false, "persist": false }),
    );
    map.insert(
        "retry".into(),
        json!({
            "modelFallback": false,
            "fallbackChains": Value::Null,
        }),
    );
    map.insert("extensions".into(), json!([]));
    map.insert("enabledModels".into(), json!([]));
    map.insert("images".into(), json!({ "questionRouting": "active" }));
    match chosen_model {
        Some(id) => {
            let qualified = format!("{PROVIDER}/{id}");
            let mut roles = Map::new();
            for role in PINNED_ROLES {
                roles.insert(role.into(), json!(qualified));
            }
            for role in NON_CHAT_BUILTIN_ROLES {
                roles.insert(role.into(), Value::Null);
            }
            for &role in extra_roles {
                if !roles.contains_key(role) {
                    roles.insert(role.into(), Value::Null);
                }
            }
            map.insert("modelRoles".into(), Value::Object(roles));
        }
        None => {
            map.insert("modelRoles".into(), Value::Null);
        }
    }
    Value::Object(map)
}

fn is_anthropic_adaptive(spec: &ModelSpec) -> bool {
    has_effort(spec, "xhigh") || has_effort(spec, "max")
}

fn allowed_efforts(spec: &ModelSpec, protocol: Protocol) -> &'static [&'static str] {
    match protocol {
        Protocol::AnthropicMessages if is_anthropic_adaptive(spec) => &ANTHROPIC_EFFORTS,
        Protocol::AnthropicMessages => &["minimal", "low", "medium", "high"],
        Protocol::OpenAiChat | Protocol::OpenAiResponses => &OMP_EFFORTS,
    }
}

/// Exact oh-my-pi `--thinking` level for a gateway effort on `protocol`. `none` is excluded
/// because `omp` 19.4.1 maps `--thinking off` to `minimal` or `low` on the wire instead of
/// turning reasoning off; `minimal` is excluded on adaptive Anthropic Messages.
fn omp_level(effort: &str, spec: &ModelSpec, protocol: Protocol) -> Option<&'static str> {
    allowed_efforts(spec, protocol)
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

fn identity_effort_map(levels: &[&str]) -> Value {
    let mut map = Map::new();
    for &lvl in levels {
        map.insert(lvl.into(), json!(lvl));
    }
    Value::Object(map)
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
    if protocol == Protocol::AnthropicMessages && !is_anthropic_adaptive(spec) {
        return None;
    }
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
    let mut cfg = Map::new();
    cfg.insert("mode".into(), json!(mode));
    cfg.insert("efforts".into(), json!(levels));
    if protocol == Protocol::OpenAiChat {
        // Pin an identity effortMap so lineage cascade rules (e.g. kimi-k3's
        // reasoning-effort-map) cannot remap levels in `fillExplicitThinking`.
        cfg.insert("effortMap".into(), identity_effort_map(&levels));
    }
    Some(Value::Object(cfg))
}

fn compat(protocol: Protocol) -> Option<Value> {
    match protocol {
        Protocol::OpenAiChat => Some(json!({
            "supportsDeveloperRole": false,
            "supportsStore": false,
            "thinkingFormat": "openai",
            "reasoningEffortMap": identity_effort_map(&OMP_EFFORTS),
        })),
        Protocol::OpenAiResponses => Some(json!({"supportsDeveloperRole": false})),
        Protocol::AnthropicMessages => None,
    }
}

#[cfg(test)]
mod tests;
