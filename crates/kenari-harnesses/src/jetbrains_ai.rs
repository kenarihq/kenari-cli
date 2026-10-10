//! JetBrains AI Assistant, the plugin in IntelliJ IDEA, PyCharm, WebStorm and the other
//! JetBrains IDEs (DESIGN.md §13, docs/m5-spec.md D1): the **Manual** strategy. The plugin keeps
//! its providers in the IDE's own settings and secret storage and has no file, variable, link
//! or import to set them.
//!
//! # What was checked (2026-10-10)
//!
//! AI Assistant **2026.2**:
//!
//! - <https://www.jetbrains.com/help/ai-assistant/bring-your-own-key-byok.html> (dated 4 August
//!   2026): bring your own key, "without a JetBrains AI subscription". Open the AI Chat tool
//!   window, click **OpenAI-compatible, LM Studio, Ollama**, choose the AI provider in the
//!   **Provider** field, specify the **Base URL** of the provider's API endpoint, enter the
//!   **Key**, specify the **Model**, click **Continue**. The page applies "when no authentication
//!   method is configured in AI Assistant"; if one is, clear it in **Settings | Tools | AI
//!   Assistant | Providers & API keys** (revoke agent authorization, log out of JetBrains AI, or
//!   set Provider to None). More providers and the later changes are in the same settings page.
//! - <https://www.jetbrains.com/help/ai-assistant/settings-reference-providers-and-api-keys.html>
//!   (15 July 2026): for the OpenAI-compatible provider the settings are **Provider**, **API
//!   Key**, **URL**, **Tool calling** ("whether the model supports calling tools configured
//!   through the Model Context Protocol (MCP)") and a **Test Connection** button; the AI
//!   Completion section has **Base URL**, **Model**, **Model context**, **Max output tokens**
//!   and **Prompt schema**.
//!
//! # Where it is visible
//!
//! JetBrains IDEs keep their settings in `JetBrains/<Product><version>` under the per-user
//! config root (`~/.config` on Linux, `~/Library/Application Support`, `%APPDATA%`). A probe
//! cannot list a directory, so the module sees only the root `JetBrains` directory (an IDE has
//! run) and the launchers of the common IDEs on the PATH (`idea`, `pycharm`, ...). It cannot say
//! which product or which version of the plugin there is, and it never starts an IDE to ask.
//! The provider settings and the key sit in the IDE's XML settings and its password safe, where
//! kenari does not look: `doctor` says it cannot see inside.
//!
//! # The key
//!
//! A child key made for AI Assistant alone, shown once on a terminal after consent and pasted
//! into the **Key** field, which the IDE keeps in its password safe.

use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::notice;
use crate::manual::{self, Where};
use crate::persist::preset_options;

pub struct JetBrainsAi;

/// Where the person pastes the key.
const PASTE_INTO: &str =
    "Settings | Tools | AI Assistant | Providers & API keys > OpenAI-compatible > API Key";

static META: Meta = Meta {
    id: "jetbrains-ai",
    name: "JetBrains AI Assistant",
    aliases: &["jetbrains", "ai-assistant"],
    kind: Kind::Extension,
    lifecycle: Lifecycle::Active,
    tier: Tier::Three,
    homepage: "https://www.jetbrains.com/ai-assistant/",
    provider_docs: "https://www.jetbrains.com/help/ai-assistant/bring-your-own-key-byok.html",
    alternative: None,
    unsupported_reason: None,
};

fn places(probe: &dyn Probe) -> Where {
    Where {
        programs: &[
            "idea",
            "pycharm",
            "webstorm",
            "goland",
            "clion",
            "rustrover",
            "rider",
            "phpstorm",
            "rubymine",
            "datagrip",
        ],
        // An IDE takes seconds to start and opens a window: never asked for its version.
        version_from_program: false,
        mac_apps: &[],
        dirs: vec![manual::config_root(probe.os(), probe).join("JetBrains")],
    }
}

fn steps(shared: &SharedCx<'_>, key: &str) -> Vec<String> {
    let url = manual::v1(shared);
    let ids = manual::model_ids(shared, Protocol::OpenAiChat);
    vec![
        "If you already signed in to JetBrains AI, or chose another provider, clear that first in Settings | Tools | AI Assistant | Providers & API keys (log out of JetBrains AI, revoke agent authorization, or set Provider to None).".to_string(),
        "Open the AI Chat tool window and click OpenAI-compatible, LM Studio, Ollama (or work in Settings | Tools | AI Assistant | Providers & API keys). In the Provider field choose OpenAI-compatible.".to_string(),
        format!("Enter the Base URL of the endpoint (the URL field in the settings): {url}"),
        format!("Paste {key} into the Key field (API Key in the settings)."),
        format!("Enter the Model: {}. Click Continue.", manual::models_phrase(&ids)),
        "In Settings | Tools | AI Assistant | Providers & API keys turn on Tool calling for a model that supports tools, and press Test Connection.".to_string(),
    ]
}

impl Harness for JetBrainsAi {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        manual::detect(probe, &places(probe))
    }

    /// AI Assistant 2026.2, the release whose help pages were read. The IDE's own version
    /// number (`2026.2`) is the plugin's, but kenari cannot read it, so detection names none.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2026.2.0, <2026.3.0").expect("a valid range"))
    }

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
        let ids = manual::model_ids(&cx.shared, Protocol::OpenAiChat);
        let notices = vec![
            notice(
                NoticeLevel::Info,
                "these steps are for AI Assistant 2026.2 (JetBrains' help pages of July and August 2026). A JetBrains IDE keeps the provider and the key in its own settings, which kenari cannot see: `kenari remove jetbrains-ai` revokes the key but cannot clear the IDE's fields",
            ),
        ];
        manual::plan(
            META.name,
            cx.placement,
            steps(&cx.shared, "the Kenari key made for AI Assistant"),
            PASTE_INTO,
            notices,
            &ids,
        )
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut list = steps(cx, "a Kenari key made for AI Assistant alone (create one under API Keys in the Kenari dashboard)");
        list.push("`kenari setup jetbrains-ai` makes that key for you and shows it once on a terminal; `kenari remove jetbrains-ai` revokes it. The IDE keeps its settings in its own storage, so kenari cannot see them: `kenari doctor` cannot tell you whether this is set up.".to_string());
        Guide {
            steps: list,
            links: vec![
                (
                    "JetBrains AI Assistant: bring your own key".into(),
                    "https://www.jetbrains.com/help/ai-assistant/bring-your-own-key-byok.html".into(),
                ),
                (
                    "JetBrains AI Assistant: providers and API keys".into(),
                    "https://www.jetbrains.com/help/ai-assistant/settings-reference-providers-and-api-keys.html".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}
