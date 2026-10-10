//! Warp, the terminal (DESIGN.md §13, docs/m5-spec.md D1): the **Manual** strategy. Warp takes
//! an OpenAI Chat Completions endpoint, but only through its Settings.
//!
//! # What was checked (2026-10-10)
//!
//! <https://docs.warp.dev/agents/inference/custom-inference-endpoint/> (last updated 9 Oct
//! 2026), "Custom inference endpoint":
//!
//! - **Settings**: "open **Settings** and search for `inference endpoint`", add the endpoint URL
//!   ("the base URL that exposes `/v1/chat/completions`", and the page's own example is
//!   `https://*.ngrok-free.app/v1`), the credentials ("typically an API key"), and the model
//!   identifiers, then save; the models appear in the model picker.
//! - **Chat Completions only**: "any endpoint that implements the OpenAI Chat Completions API
//!   (`POST /v1/chat/completions`)".
//! - **A public URL**: "Your endpoint must be reachable at a public URL." The agent harness runs
//!   on Warp's backend, which calls the endpoint with the person's key "in-flight" and discards
//!   it; `localhost`, private and internal addresses are rejected.
//! - **The key** is stored "only on your device (in your OS keychain or equivalent secure
//!   storage)". Free and all eligible paid plans for individuals and organizations of ten or
//!   fewer; larger ones need Business or Enterprise.
//! - **Not applied** to Cloud Agents, to Auto routing models and to custom routers; some AI
//!   features (Codebase Context, Active AI recommendations) stay on Warp's own credits.
//!
//! `settings.toml` (<https://docs.warp.dev/terminal/settings/>) has a `custom_endpoints` object
//! for the non-secret half (URL, models, schema); the reference says "edit it through the UI
//! rather than by hand", so kenari does not write it, and the credentials are in the keychain
//! where nothing outside Warp can put them.
//!
//! # Where Warp is visible
//!
//! `settings.toml` (macOS `~/.warp/`, Linux `${XDG_CONFIG_HOME:-~/.config}/warp-terminal/`,
//! Windows `%LOCALAPPDATA%\warp\Warp\config\`, per
//! <https://docs.warp.dev/terminal/settings/file-locations/>), the `warp-terminal` program on
//! Linux, the bundle `Warp.app` on macOS. Warp's versions are dated builds
//! (`v0.2026.06.09...`), not semver, so no tested range is claimed and the raw text is shown.
//!
//! # The key
//!
//! A child key made for Warp alone, shown once on a terminal after consent and pasted into the
//! endpoint's API key field. It passes through Warp's servers on every request.

use std::path::PathBuf;

use kenari_core::paths::Os;
use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::notice;
use crate::manual::{self, Where};
use crate::persist::{dir_var, preset_options, DirVar};

pub struct Warp;

/// Where the person pastes the key.
const PASTE_INTO: &str = "Warp Settings (search \"inference endpoint\") > API key";

static META: Meta = Meta {
    id: "warp",
    name: "Warp",
    aliases: &["warp-terminal"],
    kind: Kind::App,
    lifecycle: Lifecycle::Active,
    tier: Tier::Three,
    homepage: "https://www.warp.dev/",
    provider_docs: "https://docs.warp.dev/agents/inference/custom-inference-endpoint/",
    alternative: None,
    unsupported_reason: None,
};

/// `settings.toml`, as Warp's file-locations page words it (Stable channel).
fn settings_file(probe: &dyn Probe) -> PathBuf {
    let home = probe.home();
    match probe.os() {
        Os::MacOs => home.join(".warp/settings.toml"),
        Os::Windows => match probe.env("LOCALAPPDATA").filter(|v| !v.trim().is_empty()) {
            Some(local) => PathBuf::from(local).join("warp/Warp/config/settings.toml"),
            None => home.join("AppData/Local/warp/Warp/config/settings.toml"),
        },
        Os::Linux => {
            let root = match dir_var(Os::Linux, &|n| probe.env(n), "XDG_CONFIG_HOME") {
                DirVar::Absolute(path) => path,
                DirVar::Unset | DirVar::Relative(_) => home.join(".config"),
            };
            root.join("warp-terminal/settings.toml")
        }
    }
}

fn places(probe: &dyn Probe) -> Where {
    Where {
        programs: &["warp-terminal"],
        version_from_program: false,
        mac_apps: &["Warp.app"],
        dirs: vec![settings_file(probe)],
    }
}

fn steps(shared: &SharedCx<'_>, key: &str) -> Vec<String> {
    let url = manual::v1(shared);
    let ids = manual::model_ids(shared, Protocol::OpenAiChat);
    vec![
        "In Warp, open Settings and search for `inference endpoint`.".to_string(),
        format!("Add the endpoint URL (the base URL that exposes /v1/chat/completions): {url}"),
        format!("Paste {key} as the endpoint's API key."),
        format!("Enter the model identifier: {}.", manual::models_phrase(&ids)),
        "Save. The model then appears in the model picker: choose it there. Warp's Auto models and Cloud Agents never use your endpoint.".to_string(),
    ]
}

impl Harness for Warp {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        manual::detect(probe, &places(probe))
    }

    /// None: Warp's builds are dated (`v0.2026.06.09...`), and the docs were read, not the app
    /// run.
    fn tested(&self) -> Option<VersionReq> {
        None
    }

    /// Chat Completions only.
    fn protocols(&self) -> &'static [Protocol] {
        &[Protocol::OpenAiChat]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Manual]
    }

    fn options(&self) -> kenari_plan::OptionSchema {
        preset_options()
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Paste]
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        manual::require_public_gateway(
            META.name,
            "calls the endpoint from Warp's servers",
            &cx.shared,
        )?;
        let ids = manual::model_ids(&cx.shared, Protocol::OpenAiChat);
        let notices = vec![
            notice(
                NoticeLevel::Info,
                "Warp's agent runs on Warp's servers, which call Kenari with your key for each request and keep nothing; the key itself is stored in your system keychain. It is a key made for Warp alone: `kenari remove warp` revokes it, and Warp keeps its own copy until you clear the field",
            ),
            notice(
                NoticeLevel::Info,
                "custom endpoints are free of Warp credits on Free and eligible paid plans (Business and Enterprise need a plan that allows them); Warp bills nothing for the inference, Kenari does",
            ),
        ];
        manual::plan(
            META.name,
            cx.placement,
            steps(&cx.shared, "the Kenari key made for Warp"),
            PASTE_INTO,
            notices,
            &ids,
        )
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut list = steps(
            cx,
            "a Kenari key made for Warp alone (create one under API Keys in the Kenari dashboard)",
        );
        list.push("`kenari setup warp` makes that key for you and shows it once on a terminal; `kenari remove warp` revokes it. Warp keeps the endpoint in its own settings and the key in your keychain, so kenari cannot see them: `kenari doctor` cannot tell you whether this is set up.".to_string());
        Guide {
            steps: list,
            links: vec![
                (
                    "Warp: custom inference endpoint".into(),
                    "https://docs.warp.dev/agents/inference/custom-inference-endpoint/".into(),
                ),
                (
                    "Warp: file and folder locations".into(),
                    "https://docs.warp.dev/terminal/settings/file-locations/".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}
