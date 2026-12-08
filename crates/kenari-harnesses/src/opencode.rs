//! OpenCode. DESIGN.md §13: Env (the per-launch key variable, R81) plus Overlay `OPENCODE_CONFIG_CONTENT`.
//!
//! Everything this module and Kilo CLI do is in [`crate::ocfamily`]: the overlay, the model
//! renderer and the protocol choice. What is specific to OpenCode is here.
//!
//! Facts checked against the source of `anomalyco/opencode` 1.18.35 and against the real
//! 1.18.35 binary (docs/smoke/opencode.md):
//!
//! - `OPENCODE_CONFIG_CONTENT` loads after the global and project config
//!   (`packages/opencode/src/config/config.ts`), and while it is set OpenCode does not seed
//!   `~/.config/opencode/opencode.json`.
//! - `{env:VAR}` is substituted in the config text (`config/variable.ts`), and a provider's
//!   `env` list makes the key from that variable the provider's key (`provider.ts`).
//! - A provider's `api` and `npm`, and a model's `provider.{npm,api}`, decide each model's SDK
//!   and URL, but a non-empty `options.baseURL` beats every URL of them (`resolveSDK`). The
//!   overlay therefore sets it to `<gateway>/v1`, the one URL all three wires share, and sets
//!   every model's own `provider.{npm,api}` and `id` too (R60).
//! - `limit.context` and `limit.output` of 0 mean "unknown" (`session/overflow.ts`,
//!   `transform.ts maxOutputTokens`).
//! - `variant_cycle` is `ctrl+t`.

use semver::{Version, VersionReq};

use kenari_plan::{
    Depth, Detection, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta, OptionSchema,
    PlanError, Probe, SharedCx, Strategy, Tier,
};

use crate::common::Guard;
use crate::ocfamily::{self, Flavor};

pub struct OpenCode;

static META: Meta = Meta {
    id: "opencode",
    name: "OpenCode",
    aliases: &["opencode-ai"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://opencode.ai",
    provider_docs: "https://opencode.ai/docs/providers/#custom-provider",
    alternative: None,
    unsupported_reason: None,
};

/// R61. OpenCode 1.18.35 (`packages/opencode/src/cli/cmd/run.ts`, yargs): `--attach <url>`
/// (and the `attach` subcommand) hands the session to a server that is already running, with
/// its own configuration and environment, not the inline config and key the plan sets.
pub(crate) const GUARD: Guard = Guard {
    reviewed:
        "OpenCode 1.18.35 cli/cmd/run.ts and attach.ts (yargs): --attach and the attach subcommand",
    flags: &["--attach"],
    commands: &["attach"],
    camel_case: true,
    ..Guard::none("")
};

pub(crate) const FLAVOR: Flavor = Flavor {
    name: "OpenCode",
    config_env: "OPENCODE_CONFIG_CONTENT",
    binaries: &["opencode"],
    config_dir: "opencode",
    guard: &GUARD,
    config_files: &["opencode.json", "opencode.jsonc", "config.json"],
    project_names: &["opencode"],
    project_dirs: &[".opencode"],
    config_file_env: "OPENCODE_CONFIG",
    config_dir_env: "OPENCODE_CONFIG_DIR",
};

impl Harness for OpenCode {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        ocfamily::detect(&FLAVOR, probe, depth)
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// 1.18.35 is the release the module and its smoke (docs/smoke/opencode.md) ran against.
    /// The first canary on GitHub (run 38130750154, 2026-10-11, Linux and macOS) ran
    /// OpenCode 1.19.0 through every step, so the range reaches 1.20.0 (the rule of
    /// `docs/release.md`, item 8).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.18.35, <1.20.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::Overlay, Strategy::Router]
    }

    fn options(&self) -> OptionSchema {
        ocfamily::options()
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        ocfamily::launch(&FLAVOR, cx)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let _ = cx;
        Guide {
            steps: vec![
                "Sign in to Kenari: kenari login".into(),
                "Start OpenCode through kenari: kenari opencode. kenari points it at a local router and gives it a stand-in credential in a variable made for that run (not KENARI_API_KEY, so a config that names KENARI_API_KEY gets nothing). Your Kenari key never enters the process: the router attaches it and a temporary config (OPENCODE_CONFIG_CONTENT) with Kenari's live model list. Nothing is written to ~/.config/opencode, and your own config, MCP servers and themes still apply.".into(),
                "Choose the model with /models, or set model under [harness.opencode] in the kenari config. Claude models use the Messages API, the others Chat Completions. The list shows the models of the preset (agentic by default), not every model Kenari has: set preset = \"all\" under [harness.opencode] to see them all.".into(),
                "Reasoning levels are variants: cycle them with ctrl+t.".into(),
                "By hand, without kenari: export KENARI_API_KEY=<your key>, then run opencode and pick a Kenari model. OpenCode already knows Kenari from models.dev, but that list can lag the live one.".into(),
            ],
            links: vec![
                ("OpenCode providers".into(), "https://opencode.ai/docs/providers/".into()),
                ("Kenari integrations".into(), "https://kenari.id/en/docs/integrations".into()),
            ],
        }
    }
}

#[cfg(test)]
mod tests;
