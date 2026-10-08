//! Kilo CLI. DESIGN.md §13: Env (the per-launch key variable, R81) plus Overlay `KILO_CONFIG_CONTENT`.
//!
//! The Kilo CLI (`@kilocode/cli`, `kilo`) is a fork of OpenCode, so the plan is OpenCode's
//! with Kilo's names, see [`crate::ocfamily`]. The VS Code and JetBrains extensions read the
//! same files, but they are persistent targets (M4) and are not this module.
//!
//! Facts checked against `Kilo-Org/kilocode` (`packages/opencode`, 7.8.8) and the real 7.8.3
//! binary (docs/smoke/kilo.md):
//!
//! - `KILO_CONFIG_CONTENT` is the inline config, loaded after global and project config
//!   (`kilocode/config/sources.ts`), and Kilo strips it from the environment of its tools.
//! - Provider resolution (`api`, `npm`, `options.baseURL`, `whitelist`, per-model
//!   `provider`) is OpenCode's, line for line.
//! - Global config is `~/.config/kilo/kilo.jsonc`, credentials `~/.local/share/kilo/auth.json`;
//!   kenari writes neither.

use semver::{Version, VersionReq};

use kenari_plan::{
    Depth, Detection, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta, OptionSchema,
    PlanError, Probe, SharedCx, Strategy, Tier,
};

use crate::common::Guard;
use crate::ocfamily::{self, Flavor};

pub struct Kilo;

static META: Meta = Meta {
    id: "kilo",
    name: "Kilo CLI",
    aliases: &["kilocode"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://kilo.ai",
    provider_docs: "https://kilo.ai/docs/ai-providers/openai-compatible",
    alternative: None,
};

/// R61. Kilo 7.8.3 (`packages/opencode/src/cli/cmd/run.ts`, yargs): `--attach <url>`
/// (and the `attach` subcommand) hands the session to a server that is already running, with
/// its own configuration and environment, not the inline config and key the plan sets.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Kilo 7.8.3 cli/cmd/run.ts and attach.ts (yargs): --attach and the attach subcommand",
    flags: &["--attach"],
    commands: &["attach"],
    camel_case: true,
    ..Guard::none("")
};

pub(crate) const FLAVOR: Flavor = Flavor {
    name: "Kilo",
    config_env: "KILO_CONFIG_CONTENT",
    binaries: &["kilo", "kilocode"],
    config_dir: "kilo",
    guard: &GUARD,
    // The order Kilo loads them in is config.json, kilo.json(c), opencode.json(c); a person's old
    // OpenCode files in its directory apply too.
    config_files: &[
        "kilo.jsonc",
        "kilo.json",
        "opencode.jsonc",
        "opencode.json",
        "config.json",
    ],
    // Kilo reads its own names and OpenCode's (`ConfigPaths.projectFiles` is run for both
    // in 7.8.3), from `.kilocode` and `.kilo`.
    project_names: &["kilo", "opencode"],
    project_dirs: &[".kilocode", ".kilo", ".opencode"],
    config_file_env: "KILO_CONFIG",
    config_dir_env: "KILO_CONFIG_DIR",
};

impl Harness for Kilo {
    fn meta(&self) -> &'static Meta {
        &META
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

    /// 7.8.3 is the release the module and its smoke (docs/smoke/kilo.md) ran against.
    /// Initial range, widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=7.8.3, <7.9.0").expect("a valid range"))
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
                "Start Kilo through kenari: kenari kilo. kenari points it at a local router and gives it a stand-in credential in a variable made for that run (not KENARI_API_KEY, so a config that names KENARI_API_KEY gets nothing). Your Kenari key never enters the process: the router attaches it and a temporary config (KILO_CONFIG_CONTENT) with Kenari's live model list. Nothing is written to ~/.config/kilo or ~/.local/share/kilo, and your own config still applies.".into(),
                "Choose the model with /models, or set model under [harness.kilo] in the kenari config. Claude models use the Messages API, the others Chat Completions. The list shows the models of the preset (agentic by default), not every model Kenari has: set preset = \"all\" under [harness.kilo] to see them all.".into(),
                "Reasoning levels are variants: cycle them with ctrl+t.".into(),
                "The Kilo extensions for VS Code and JetBrains share Kilo's config files but are not started by kenari. To use Kenari there, add the provider to ~/.config/kilo/kilo.jsonc (Settings > Providers > Custom provider), with the key in KENARI_API_KEY.".into(),
            ],
            links: vec![
                ("Kilo custom models".into(), "https://kilo.ai/docs/ai-providers/openai-compatible".into()),
                ("Kenari integrations".into(), "https://kenari.id/en/docs/integrations".into()),
            ],
        }
    }
}

#[cfg(test)]
mod tests;
