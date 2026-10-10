//! Cursor, the editor (DESIGN.md §13, docs/m5-spec.md D1): the **Manual** strategy. Cursor keeps
//! its model settings in its own storage and offers no file, variable, link or import to set
//! them, so kenari prints the steps and makes the key.
//!
//! # What was checked (2026-10-10)
//!
//! - <https://cursor.com/docs/settings/api-keys> ("Bring your own API key"): **Cursor Settings >
//!   Models**, a text field per provider (OpenAI, Anthropic, Google, Azure, AWS Bedrock), then
//!   **Save**; "Custom API keys only work with chat models. Tab completion continues using
//!   Cursor's built-in models"; the key "is sent to our backend with every request because all
//!   requests are routed through Cursor's servers", so Cursor must be able to reach the
//!   endpoint; Zero Data Retention does not apply. That page does **not** describe the base URL
//!   override, so the steps for it come from Cursor's own forum, where staff explain it: thread
//!   169438 (Cursor 3.17.19, 2026-08-25) names the toggle "Use OpenAI API Key", the override
//!   "Override Base URL" and the model list "custom model ids", and says the key and the
//!   override "only apply while that toggle is on". The label in the app may read "Override
//!   OpenAI Base URL". The plan says so in a notice instead of passing the labels off as
//!   documented.
//! - Staff, 2025-12-28 (forum thread 147497): custom API keys "only work with standard chat
//!   models. Agent mode requires specialized models and features that are fully supported only
//!   for official providers." Agent mode with a base URL override sent requests without a
//!   `model` on 3.3.12, reported fixed 2026-07-08 (thread 160070). So the guide recommends Ask
//!   and Plan and warns about Agent.
//! - Anthropic custom base URLs are not supported (forum request 104376), so only the
//!   OpenAI-compatible slot is used, over Chat Completions.
//!
//! # Where Cursor is visible
//!
//! The `cursor` shell command (`cursor --version`: version on the first line), the macOS
//! bundle `Cursor.app`, and the data directory `Cursor/User` under the per-user config root
//! (`~/.config` on Linux, `~/Library/Application Support`, `%APPDATA%`). Its settings live in
//! `User/globalStorage/state.vscdb`, a SQLite database with no public contract that is also
//! synced through the account: kenari does not read or write it and `doctor` says it cannot see
//! inside.
//!
//! # The key
//!
//! A child key made for Cursor alone, shown once on a terminal after consent and pasted into
//! the OpenAI API key field. Cursor sends it to its own servers on every request, which is why
//! it is a key of its own that `kenari remove cursor` revokes.

use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::notice;
use crate::manual::{self, Where};
use crate::persist::preset_options;

pub struct Cursor;

/// Where the person pastes the key.
const PASTE_INTO: &str = "Cursor Settings > Models > OpenAI API Key";

static META: Meta = Meta {
    id: "cursor",
    name: "Cursor",
    aliases: &["cursor-ide"],
    kind: Kind::App,
    lifecycle: Lifecycle::Active,
    tier: Tier::Three,
    homepage: "https://cursor.com/",
    provider_docs: "https://cursor.com/docs/settings/api-keys",
    alternative: None,
    unsupported_reason: None,
};

fn places(probe: &dyn Probe) -> Where {
    Where {
        programs: &["cursor"],
        version_from_program: true,
        mac_apps: &["Cursor.app"],
        dirs: vec![manual::config_root(probe.os(), probe).join("Cursor/User")],
    }
}

/// The steps, shared by the plan and the guide. `key` words where the key comes from.
fn steps(shared: &SharedCx<'_>, key: &str) -> Vec<String> {
    let url = manual::v1(shared);
    let ids = manual::model_ids(shared, Protocol::OpenAiChat);
    vec![
        "Open Cursor Settings > Models and find the API keys section.".to_string(),
        format!("Turn on OpenAI API Key (\"Use OpenAI API Key\" in some builds) and paste {key} into its field. Paste it and turn the toggle on as two separate steps: the override only applies while the toggle is on."),
        format!("Turn on Override OpenAI Base URL (\"Override Base URL\" in some builds) and enter: {url}"),
        format!("Choose + Add Custom Model, enter {}, and turn on the toggle next to it.", manual::models_phrase(&ids)),
        "Use that model in Ask or Plan chats. Agent mode is not reliable with a custom endpoint (Cursor: \"fully supported only for official providers\"), and Tab, Auto and Cursor's own models never use your key.".to_string(),
    ]
}

impl Harness for Cursor {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        manual::detect(probe, &places(probe))
    }

    /// Cursor 3.17.x is the line the forum threads and the docs describe.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=3.17.0, <3.18.0").expect("a valid range"))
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
        manual::require_public_gateway(
            META.name,
            "sends every request from its own servers",
            &cx.shared,
        )?;
        let ids = manual::model_ids(&cx.shared, Protocol::OpenAiChat);
        let notices = vec![
            notice(
                NoticeLevel::Info,
                "Cursor's own page on API keys (cursor.com/docs/settings/api-keys) does not describe the base URL override. These steps follow the settings of Cursor 3.17 and what Cursor's staff say on its forum, so a label may differ in your build",
            ),
            notice(
                NoticeLevel::Info,
                "Cursor sends the key to its own servers with every request. It is a key made for Cursor alone: `kenari remove cursor` revokes it, and Cursor's settings keep their own copy until you clear the field",
            ),
        ];
        manual::plan(
            META.name,
            cx.placement,
            steps(&cx.shared, "the Kenari key made for Cursor"),
            PASTE_INTO,
            notices,
            &ids,
        )
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut list = steps(cx, "a Kenari key made for Cursor alone (create one under API Keys in the Kenari dashboard)");
        list.push("`kenari setup cursor` makes that key for you and shows it once on a terminal; `kenari remove cursor` revokes it. Cursor keeps its settings in its own storage, so kenari cannot see them: `kenari doctor` cannot tell you whether this is set up.".to_string());
        Guide {
            steps: list,
            links: vec![
                (
                    "Cursor: bring your own API key".into(),
                    "https://cursor.com/docs/settings/api-keys".into(),
                ),
                (
                    "Cursor forum: override base URL (3.17.19)".into(),
                    "https://forum.cursor.com/t/pro-override-base-url-custom-models-fail-in-agent-bad-model-name-free-named-models-gate-3-17-19/169438".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}
