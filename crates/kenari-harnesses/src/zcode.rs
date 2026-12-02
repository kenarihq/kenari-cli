//! ZCode, the desktop coding app by Z.ai (`zai-org/ZCode`) (DESIGN.md §13, docs/m5-spec.md
//! D1): the **Manual** strategy (`Kind::App`, Tier 3).
//!
//! # What was checked (2026-12-02)
//!
//! ZCode **v4.0.0** (`https://github.com/zai-org/ZCode`, tag `v4.0.0`, 2026-11-23):
//!
//! - **Distribution**: Official GitHub Releases ship desktop installers only
//!   (`ZCode-4.0.0-mac-arm64.dmg`, `ZCode-4.0.0-mac-x64.dmg`, `ZCode-4.0.0-win-arm64.exe`,
//!   `ZCode-4.0.0-win-x64.exe`). The internal `apps/zcode-cli` workspace package is
//!   `"private": true` and not published to npm or GitHub Releases; no official Linux release
//!   is published for v4.0.0.
//! - **Settings storage**: Older guides reference `~/.zcode/v2/config.json`, which v4.0.0
//!   replaced with `~/.zcode/v2/provider_config.json` (under `$ZCODE_DATA_BASE_DIR/.zcode/v2`,
//!   default `~/.zcode/v2`; `docs/model-provider-opencode-config.md:518-524`,
//!   `packages/services/src/paths.ts`).
//! - **Why Manual instead of PatchedFile**:
//!   1. `packages/provider/src/resolver.ts:292-301` requires every model in `personalModelIds`
//!      to pass `completeModelConfigDataSchema` with `enabled: true`. Custom model ids that do
//!      not match ZCode's built-in regex rules require entries in
//!      `config.modelConfigRules.manualProviderModelRules`, whose elements are keyed by the
//!      compound tuple `(providerId, modelId)` (`rule-data-schema.ts:73,147`), which
//!      `kenari-edit`'s single-key `Edit::Upsert` cannot address safely across providers.
//!   2. `NodePersonalProviderConfigRepository` (`personal-provider-config-repository.ts:122,141`)
//!      rewrites the entire file on read whenever `JSON.stringify(file.value)` differs in key
//!      order from `encodeProviderConfigFile(update)`, and its `.strict()` top-level schema
//!      requires `schemaVersion: 1`, `providerConfigRules`, and `modelConfigRules` together.
//!   3. `access.apiKey` in `provider_config.json` is stored in plain text with no `${ENV}`
//!      indirection.
//! - **UI path** (`packages/ui/src/i18n/locales/en-US.ts`): **Settings > Model settings >
//!   Add provider > Custom endpoint**, with **Name**, **API format** (`Chat completions`,
//!   `Responses`, or `Anthropic messages`), **Base URL**, **API Key**, and at least one model
//!   id. ZCode calls the endpoint directly from the user's machine (`model-execution.ts` uses
//!   `<gateway>/v1` for Chat completions, Responses, and Anthropic messages;
//!   `normalizeAnthropicBaseURL` appends `/v1` when absent).
//!
//! # Where it is visible
//!
//! `$ZCODE_DATA_BASE_DIR/.zcode/v2` (default `~/.zcode/v2`), `/Applications/ZCode.app` and
//! `~/Applications/ZCode.app` on macOS (reading `Contents/Info.plist` for the version), and
//! `%LOCALAPPDATA%\Programs\ZCode` on Windows.
//!
//! # The key
//!
//! A child key made for ZCode alone, shown once on a terminal after consent and pasted into
//! the **API Key** field in ZCode's custom endpoint form. `kenari remove zcode` revokes the
//! child key; deleting the provider in ZCode clears the saved entry from `provider_config.json`.

use std::path::PathBuf;

use kenari_core::paths::Os;
use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::notice;
use crate::gwmodel::expand_home;
use crate::manual::{self, Where};
use crate::persist::{env, preset_options};

pub struct ZCode;

/// Where the person pastes the key.
const PASTE_INTO: &str = "Settings > Model settings > Add provider > Custom endpoint > API Key";

static META: Meta = Meta {
    id: "zcode",
    name: "ZCode",
    aliases: &["z-code"],
    kind: Kind::App,
    lifecycle: Lifecycle::Active,
    tier: Tier::Three,
    homepage: "https://zcode.z.ai/",
    provider_docs: "https://github.com/zai-org/ZCode",
    alternative: None,
    unsupported_reason: None,
};

fn data_v2_dir(probe: &dyn Probe) -> PathBuf {
    let base = match env(probe, "ZCODE_DATA_BASE_DIR") {
        Some(dir) => expand_home(&dir, probe.home()),
        None => probe.home().to_path_buf(),
    };
    base.join(".zcode/v2")
}

fn places(probe: &dyn Probe) -> Where {
    let mut dirs = vec![data_v2_dir(probe)];
    if probe.os() == Os::Windows {
        let local = env(probe, "LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| probe.home().join("AppData/Local"));
        dirs.push(local.join("Programs/ZCode"));
    }
    Where {
        programs: &[],
        version_from_program: false,
        mac_apps: &["ZCode.app"],
        dirs,
    }
}

fn sample_model_ids(shared: &SharedCx<'_>) -> Vec<String> {
    let mut out = Vec::new();
    for protocol in [
        Protocol::OpenAiChat,
        Protocol::OpenAiResponses,
        Protocol::AnthropicMessages,
    ] {
        for id in manual::model_ids(shared, protocol) {
            if !out.contains(&id) {
                out.push(id);
                if out.len() >= manual::MODELS_SHOWN {
                    return out;
                }
            }
        }
    }
    out
}

fn steps(shared: &SharedCx<'_>, key: &str) -> Vec<String> {
    let url = manual::v1(shared);
    let ids = sample_model_ids(shared);
    vec![
        "Open ZCode and go to Settings > Model settings > Add provider > Custom endpoint.".to_string(),
        "Enter a Name (for example Kenari) and choose the API format: Chat completions, Responses, or Anthropic messages.".to_string(),
        format!("Set Base URL to {url} (ZCode accepts /v1 for Chat completions, Responses, and Anthropic messages)."),
        format!("Paste {key} into the API Key field."),
        format!("Add at least one model id, for example {}, and save the provider.", manual::models_phrase(&ids)),
    ]
}

impl Harness for ZCode {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        manual::detect(probe, &places(probe))
    }

    /// ZCode 4.0.0 (`zai-org/ZCode` tag `v4.0.0`), the release whose source and UI strings
    /// were read.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=4.0.0, <4.1.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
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
        let ids = sample_model_ids(&cx.shared);
        let notices = vec![notice(
            NoticeLevel::Info,
            "these steps are for ZCode 4.0.x (zai-org/ZCode v4.0.0). ZCode stores custom providers and per-model rules in ~/.zcode/v2/provider_config.json and rewrites that file on read, so kenari does not edit it in place: `kenari remove zcode` revokes the child key, and deleting the Kenari provider in ZCode clears the saved entry",
        )];
        manual::plan(
            META.name,
            cx.placement,
            steps(&cx.shared, "the Kenari key made for ZCode"),
            PASTE_INTO,
            notices,
            &ids,
        )
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut list = steps(
            cx,
            "a Kenari key made for ZCode alone (create one under API Keys in the Kenari dashboard)",
        );
        list.push("`kenari setup zcode` makes that key for you and shows it once on a terminal; `kenari remove zcode` revokes it. ZCode manages ~/.zcode/v2/provider_config.json itself, so `kenari doctor` cannot tell whether the provider is still configured inside the app.".to_string());
        Guide {
            steps: list,
            links: vec![
                ("ZCode homepage".into(), META.homepage.to_string()),
                ("ZCode repository".into(), META.provider_docs.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

#[cfg(test)]
mod tests;
