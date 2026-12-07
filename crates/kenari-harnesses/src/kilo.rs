//! Kilo CLI and the Kilo Code extensions. DESIGN.md §13: Env (the per-launch key variable, R81)
//! plus Overlay `KILO_CONFIG_CONTENT` for a launch, and PatchedFile `kilo.jsonc` plus the key in
//! `auth.json` for the persistent setup (M4, [`persist`]).
//!
//! The Kilo CLI (`@kilocode/cli`, `kilo`) is a fork of OpenCode, so the launch plan is OpenCode's
//! with Kilo's names, see [`crate::ocfamily`]. The VS Code and JetBrains extensions read the
//! same files as the CLI, so one persistent setup serves all three; a machine with only an
//! extension has `kilo` detected without a binary, and `kenari kilo` then says there is no CLI.
//!
//! Facts checked against `Kilo-Org/kilocode` (`packages/opencode`, 7.8.8) and the real 7.8.3
//! binary (docs/smoke/kilo.md):
//!
//! - `KILO_CONFIG_CONTENT` is the inline config, loaded after global and project config
//!   (`kilocode/config/sources.ts`), and Kilo strips it from the environment of its tools.
//! - Provider resolution (`api`, `npm`, `options.baseURL`, `whitelist`, per-model
//!   `provider`) is OpenCode's, line for line.
//! - Global config is `~/.config/kilo/kilo.jsonc`, credentials `~/.local/share/kilo/auth.json`.
//!   A launch writes neither. The persistent setup ([`persist`], `kenari setup --persist kilo`)
//!   merges a `kenari` provider into the first and, with the person's agreement, stores the
//!   child key in the second (or, when the config already had a `provider.kenari.options.apiKey`,
//!   in that option, which Kilo prefers to `auth.json`); `persist` says which key wins and why the
//!   provider's `env` list is emptied.

use semver::{Version, VersionReq};

use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, LaunchCx,
    LaunchPlan, Lifecycle, Meta, OptionSchema, PlanError, Probe, SharedCx, Strategy, Tier,
};

use crate::common::Guard;
use crate::ocfamily::{self, Flavor};

pub struct Kilo;

static META: Meta = Meta {
    id: "kilo",
    name: "Kilo",
    aliases: &["kilocode"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://kilo.ai",
    provider_docs: "https://kilo.ai/docs/ai-providers/openai-compatible",
    alternative: None,
    unsupported_reason: None,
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

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let mut detection = ocfamily::detect(&FLAVOR, probe, depth);
        persist::extend_detection(&mut detection, probe);
        detection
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
        &[
            Strategy::Env,
            Strategy::Overlay,
            Strategy::Router,
            Strategy::PatchedFile,
        ]
    }

    /// A literal copy in `auth.json` (the file Kilo's own login writes), or a paste into
    /// Kilo's provider settings.
    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Literal, KeyPlacement::Paste]
    }

    fn options(&self) -> OptionSchema {
        ocfamily::options()
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        if cx.detection.extra.get(persist::IDE_ONLY) == Some(&serde_json::Value::Bool(true)) {
            return Err(PlanError::LaunchUnsupported {
                harness: META.id,
                reason: "the Kilo CLI is not on the PATH (only the Kilo Code extension or its files were found), so there is nothing to start. Install it with `npm install -g @kilocode/cli`, or use `kenari setup kilo` to configure the extension".into(),
            });
        }
        ocfamily::launch(&FLAVOR, cx)
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        persist::install(cx)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let _ = cx;
        Guide {
            steps: vec![
                "Sign in to Kenari: kenari login".into(),
                "Start Kilo through kenari: kenari kilo. kenari points it at a local router and gives it a stand-in credential in a variable made for that run (not KENARI_API_KEY, so a config that names KENARI_API_KEY gets nothing). Your Kenari key never enters the process: the router attaches it and a temporary config (KILO_CONFIG_CONTENT) with Kenari's live model list. Nothing is written to ~/.config/kilo or ~/.local/share/kilo, and your own config still applies.".into(),
                "Choose the model with /models, or set model under [harness.kilo] in the kenari config. Claude models use the Messages API, the others Chat Completions. The list shows the models of the preset (agentic by default), not every model Kenari has: set preset = \"all\" under [harness.kilo] to see them all.".into(),
                "Reasoning levels are variants: cycle them with ctrl+t.".into(),
                "The Kilo extensions for VS Code and JetBrains share Kilo's config files but are not started by kenari. `kenari setup --persist kilo` configures them, and the CLI, in place: it merges a `kenari` provider with Kenari's live model list into ~/.config/kilo/kilo.jsonc and stores a key made for Kilo alone in ~/.local/share/kilo/auth.json (plain text, mode 0600, after you agree; or it shows you the key to paste with `kilo providers login -p kenari`). `kenari sync kilo` refreshes the model list and `kenari remove kilo` takes both files back and revokes the key. By hand: add the provider to ~/.config/kilo/kilo.jsonc (Settings > Providers > Custom provider) and the key under \"kenari\" in auth.json.".into(),
            ],
            links: vec![
                ("Kilo custom models".into(), "https://kilo.ai/docs/ai-providers/openai-compatible".into()),
                ("Kenari integrations".into(), "https://kenari.id/en/docs/integrations".into()),
            ],
        }
    }
}

mod persist;
#[cfg(test)]
mod persist_tests;
#[cfg(test)]
mod tests;
