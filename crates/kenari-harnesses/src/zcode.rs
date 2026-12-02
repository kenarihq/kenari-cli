//! ZCode, the coding app by Z.ai (`zai-org/ZCode`) (DESIGN.md §13, docs/m5-spec.md
//! D1): the **Manual** strategy (`Kind::App`, Tier 3).
//!
//! # What was checked (2026-12-02)
//!
//! ZCode **v4.0.0** (`https://github.com/zai-org/ZCode`, tag `v4.0.0`, 2026-11-23):
//!
//! - **Distribution**: Official GitHub Releases ship desktop installers only
//!   (`ZCode-4.0.0-mac-arm64.dmg`, `ZCode-4.0.0-mac-x64.dmg`, `ZCode-4.0.0-mac-x64.zip`,
//!   `ZCode-4.0.0-win-arm64.exe`, `ZCode-4.0.0-win-x64.exe`). The repository also includes
//!   a CLI edition (`pnpm build:zcode`, which generates `install.sh` to install into
//!   `~/.zcode/runtime` and `~/.local/bin/zcode`, reading `ZCODE_PERSONAL_PROVIDER_CONFIG_FILE`),
//!   but the README uses a placeholder `https://downloads.example.com/zcode/` base URL and no
//!   official CLI edition or Linux release is distributed yet.
//! - **Settings storage**: Older guides reference `~/.zcode/v2/config.json`, which v4.0.0
//!   replaced with `~/.zcode/v2/provider_config.json` (under `$ZCODE_DATA_BASE_DIR/.zcode/v2`,
//!   default `~/.zcode/v2`; `docs/model-provider-opencode-config.md:3-11`,
//!   `packages/services/src/paths.ts`).
//! - **Why Manual instead of PatchedFile**:
//!   1. `packages/provider/src/resolver.ts:292-301` requires every model in `personalModelIds`
//!      to pass `completeModelConfigDataSchema` with `enabled: true`. Custom model ids that do
//!      not match ZCode's built-in regex rules require entries in
//!      `config.modelConfigRules.manualProviderModelRules`, whose elements are keyed by the
//!      compound tuple `(providerId, modelId)`
//!      (`packages/provider/src/config/rule-data-schema.ts:51-84`), which `kenari-edit`'s
//!      single-key `Edit::Upsert` cannot address safely across providers.
//!   2. `NodePersonalProviderConfigRepository` (`personal-provider-config-repository.ts:122,141`)
//!      rewrites the entire file on read whenever `JSON.stringify(file.value)` differs in key
//!      order from `encodeProviderConfigFile(update)`, and its `.strict()` top-level schema
//!      requires `schemaVersion: 1`, `providerConfigRules`, and `modelConfigRules` together.
//!   3. `access.apiKey` in `provider_config.json` is stored in plain text with no `${ENV}`
//!      indirection.
//! - **UI path** (`packages/ui/src/i18n/locales/en-US.ts`): **Settings > Model settings >
//!   Add provider > Custom endpoint**, with **Name**, **API format** (`Chat completions`,
//!   `Responses`, or `Anthropic messages`), **Base URL**, **API key**, and at least one model
//!   id. In the Add model dialog
//!   (`packages/ui/src/settings/model-provider-section/ProviderModelMetadata.ts:136-141`), any
//!   model id that does not match ZCode's built-in smart configuration requires a positive
//!   integer **Context window** before saving. ZCode calls the endpoint directly from the
//!   user's machine (`model-execution.ts` uses `<gateway>/v1` for Chat completions,
//!   Responses, and Anthropic messages; `normalizeAnthropicBaseURL` appends `/v1` when absent).
//!
//! # Where it is visible
//!
//! The `zcode` CLI binary on PATH (for self-built CLI installs), `$ZCODE_DATA_BASE_DIR/.zcode/v2`
//! (default `~/.zcode/v2`), `/Applications/ZCode.app` and `~/Applications/ZCode.app` on macOS
//! (reading `Contents/Info.plist` for the version), and `%LOCALAPPDATA%\Programs\ZCode` on
//! Windows.
//!
//! # The key
//!
//! A child key made for ZCode alone, shown once on a terminal after consent and pasted into
//! the **API key** field in ZCode's custom endpoint form (ZCode stores it in plain text in
//! `~/.zcode/v2/provider_config.json`). `kenari remove zcode` revokes the child key; deleting
//! the provider in ZCode clears the saved entry from `provider_config.json`.

use std::path::PathBuf;

use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol};
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::{join_english, notice};
use crate::gwmodel::{expand_home, published};
use crate::manual::{self, is_plain_id, Where, MODELS_SHOWN};
use crate::persist::{env, preset_options};

pub struct ZCode;

/// Where the person pastes the key.
const PASTE_INTO: &str = "Settings > Model settings > Add provider > Custom endpoint > API key";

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
        programs: &["zcode"],
        version_from_program: false,
        mac_apps: &["ZCode.app"],
        dirs,
    }
}

fn supports_zcode(model: &ModelSpec) -> bool {
    model.is_chat()
        && is_plain_id(&model.id)
        && model.protocols.iter().any(|p| {
            matches!(
                p,
                Protocol::OpenAiChat | Protocol::OpenAiResponses | Protocol::AnthropicMessages
            )
        })
}

fn sample_models<'a>(shared: &'a SharedCx<'_>) -> Vec<&'a ModelSpec> {
    let mut out: Vec<&'a ModelSpec> = Vec::new();
    if let Some(chosen) = shared.chosen_model() {
        if supports_zcode(chosen) {
            out.push(chosen);
        }
    }
    for model in shared.models() {
        if !supports_zcode(model) || out.iter().any(|m| m.id == model.id) {
            continue;
        }
        out.push(model);
        if out.len() >= MODELS_SHOWN {
            return out;
        }
    }
    out
}

fn models_with_context_phrase(models: &[&ModelSpec]) -> String {
    if models.is_empty() {
        return "a Kenari model id and its Context window from `kenari models`".to_string();
    }
    let items: Vec<String> = models
        .iter()
        .map(|m| match published(m.context) {
            Some(ctx) => format!("{} (Context window: {ctx})", m.id),
            None => m.id.clone(),
        })
        .collect();
    format!(
        "the id of a Kenari model, for example {} (`kenari models` lists them all with their context windows)",
        join_english(&items)
    )
}

fn steps(shared: &SharedCx<'_>, key: &str) -> Vec<String> {
    let url = manual::v1(shared);
    let models = sample_models(shared);
    vec![
        "Open ZCode and go to Settings > Model settings > Add provider > Custom endpoint.".to_string(),
        "Enter a Name (for example Kenari) and choose the API format for the models you plan to use under this provider: Chat completions for most Kenari models, Anthropic messages for Claude models, or Responses for OpenAI Responses models.".to_string(),
        format!("Set Base URL to {url} (ZCode accepts /v1 for Chat completions, Responses, and Anthropic messages)."),
        format!("Paste {key} into the API key field (ZCode stores this key in plain text in ~/.zcode/v2/provider_config.json)."),
        format!("Add at least one model: {}. For ids ZCode does not recognize automatically, enter the Context window as a positive integer in the Add model form, then save the provider.", models_with_context_phrase(&models)),
    ]
}

impl Harness for ZCode {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        manual::detect(probe, &places(probe))
    }

    /// Not verified against a running ZCode app (source-read against v4.0.0 only).
    fn tested(&self) -> Option<VersionReq> {
        None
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
        let ids: Vec<String> = sample_models(&cx.shared)
            .into_iter()
            .map(|m| m.id.clone())
            .collect();
        let notices = vec![notice(
            NoticeLevel::Info,
            "these steps are written from the ZCode v4.0.0 source (zai-org/ZCode v4.0.0, not verified in a running desktop app). ZCode stores custom providers and plain-text API keys in ~/.zcode/v2/provider_config.json and rewrites that file on read, so kenari does not edit it in place: `kenari remove zcode` revokes the child key, and deleting the Kenari provider in ZCode clears the saved entry",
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
        list.push("`kenari setup zcode` makes that key for you and shows it once on a terminal; `kenari remove zcode` revokes it. ZCode stores keys in plain text in ~/.zcode/v2/provider_config.json and manages that file itself, so `kenari doctor` cannot tell whether the provider is still configured inside the app.".to_string());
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
