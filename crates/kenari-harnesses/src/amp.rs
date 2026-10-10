//! Amp, the coding agent of Amp (ampcode.com) (DESIGN.md §13, docs/m5-spec.md D1): the
//! **Manual** strategy. Amp's bring-your-own-key setting is **account-side**: a connection is
//! stored in the person's Amp account (or their workspace) and Amp's servers make the call, so
//! there is no local file for kenari to write and nothing a launch could set for one process.
//!
//! # What was checked (2026-10-10)
//!
//! <https://ampcode.com/docs/customize/model-routing> (last modified 2026-10-02) and the
//! installed CLI, `@ampcode/cli` `0.0.1791633643-g895a91` (released 2026-10-10, installed into a
//! scratch prefix and asked for `--help`; it was not logged in, so no connection was made):
//!
//! - **Where**: **Model Routing** in the person's personal settings
//!   (<https://ampcode.com/settings/model-routing>); its **Add** menu lists the connection
//!   types, and the model routers and gateways include "any OpenAI- or Anthropic-compatible
//!   endpoint through a **Custom URL** connection". Workspace admins have their own
//!   (`/workspace/model-routing`). An Amp account is needed.
//! - **A Custom URL connection** has a base URL, an API format and an API key. The formats are
//!   `chat-completions` (the default; Amp sends to `<base URL>/chat/completions`), `responses`
//!   (`<base URL>/responses`), `anthropic-messages` (`<base URL>/v1/messages`; a base URL
//!   already ending in `/v1` is not doubled) and `google-genai`. So for Kenari: base URL
//!   `https://kenari.id/v1` with `chat-completions` or `responses`, or `https://kenari.id` with
//!   `anthropic-messages`. The key is sent as `Authorization: Bearer <key>`.
//! - **Reachability**: "Custom HTTPS hosts work too, provided they are reachable from Amp", and
//!   the key is stored in the connection, in the Amp account.
//! - **Model mapping**: one pattern per line over Amp's canonical `provider/model` ids, and
//!   `provider/model -> providerModelID` sends another id to the provider (`*/*` includes all).
//!   Kenari's ids are not Amp's, so a mapping to Kenari ids is needed; the **Models** picker in
//!   the connection form lists Amp's ids. Amp keeps no per-model context or image metadata for
//!   a Custom URL.
//! - **Check Access** on the connection verifies it.
//! - **The CLI** can do the same: `amp config model-providers add-router custom-url --name
//!   <name> --api-format <format> --base-url <url> --model-mapping <patterns> --api-key-file
//!   <path|->` (the key from a file or `-` for stdin, never an argument); `list`, `test`,
//!   `check-access`, `edit-router`, `delete` follow. The CLI needs `amp login`. kenari prints
//!   this as the second way and never runs it: a connection is an account change, made by the
//!   person.
//!
//! # Where Amp is visible
//!
//! The `amp` program (`amp --version`: `0.0.<build>-g<hash>`, which reads as a semver
//! pre-release, so no tested range is claimed), and `~/.config/amp/settings.json(c)` (the CLI's
//! settings; Amp's schema has no provider keys, so kenari never touches it). A connection is in
//! the account, which kenari cannot see: `doctor` says so.
//!
//! # The key
//!
//! A child key made for Amp alone, shown once on a terminal after consent and pasted into the
//! connection's API key field. It is stored with the Amp account and Amp's servers send it to
//! Kenari: the notice says so, and that is the reason it is a key of its own.

use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::notice;
use crate::manual::{self, Where};
use crate::persist::preset_options;

pub struct Amp;

/// Where the person pastes the key.
const PASTE_INTO: &str = "ampcode.com > Settings > Model Routing > Add > Custom URL > API key";

static META: Meta = Meta {
    id: "amp",
    name: "Amp",
    aliases: &["ampcode"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::Three,
    homepage: "https://ampcode.com/",
    provider_docs: "https://ampcode.com/docs/customize/model-routing",
    alternative: None,
    unsupported_reason: None,
};

fn places(probe: &dyn Probe) -> Where {
    let config = manual::config_root(kenari_core::paths::Os::Linux, probe);
    Where {
        programs: &["amp"],
        version_from_program: true,
        mac_apps: &[],
        // `~/.config/amp` on every platform, `%USERPROFILE%\.config\amp` on Windows, as the
        // CLI settings page words it; `XDG_CONFIG_HOME` is honoured on Linux.
        dirs: vec![match probe.os() {
            kenari_core::paths::Os::Linux => config.join("amp"),
            _ => probe.home().join(".config/amp"),
        }],
    }
}

fn steps(shared: &SharedCx<'_>, key: &str) -> Vec<String> {
    let url = manual::v1(shared);
    let root = shared.gateway.origin();
    let ids = manual::model_ids(shared, Protocol::OpenAiChat);
    vec![
        "Sign in at ampcode.com (an Amp account is needed: the connection lives in your account, and Amp's servers call Kenari for you).".to_string(),
        "Open Model Routing in your personal settings (ampcode.com/settings/model-routing), choose Add, then Custom URL.".to_string(),
        format!("Set the API format and the base URL: chat-completions (the default) with {url}, or responses with {url}, or anthropic-messages with {root}. Amp adds the path itself and shows the exact request URL as you type."),
        format!("Paste {key} into the connection's API key field. Amp sends it as `Authorization: Bearer`."),
        format!("Map the Amp models you want to Kenari models in the model mapping, one line each as `provider/model -> kenari-id` (the Models picker in the form lists Amp's ids); kenari-id is {}. Save, then press Check Access.", manual::models_phrase(&ids)),
        format!("Or from a terminal, with the key on stdin and never on the command line: amp login, then amp config model-providers add-router custom-url --name Kenari --api-format chat-completions --base-url {url} --model-mapping \"provider/model -> kenari-id\" --api-key-file -"),
    ]
}

impl Harness for Amp {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        manual::detect(probe, &places(probe))
    }

    /// None: Amp's builds are `0.0.<epoch>-g<hash>`, semver pre-releases, which a range cannot
    /// match, and the account-side setting was read, not run.
    fn tested(&self) -> Option<VersionReq> {
        None
    }

    /// Chat Completions, Responses and Anthropic Messages: Amp's Custom URL formats.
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
        manual::require_public_gateway(
            META.name,
            "calls the endpoint from Amp's servers",
            &cx.shared,
        )?;
        let ids = manual::model_ids(&cx.shared, Protocol::OpenAiChat);
        let notices = vec![
            notice(
                NoticeLevel::Info,
                "an Amp connection is stored in your Amp account and Amp's servers send the key to Kenari, so the key leaves this machine for good. It is a key made for Amp alone: `kenari remove amp` revokes it, and the connection stays in your Amp account until you delete it in Model Routing",
            ),
            notice(
                NoticeLevel::Info,
                "Amp has its own catalog of model ids, so the mapping from Amp's models to Kenari's is yours to write; kenari cannot see or check it",
            ),
        ];
        manual::plan(
            META.name,
            cx.placement,
            steps(&cx.shared, "the Kenari key made for Amp"),
            PASTE_INTO,
            notices,
            &ids,
        )
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let mut list = steps(
            cx,
            "a Kenari key made for Amp alone (create one under API Keys in the Kenari dashboard)",
        );
        list.push("`kenari setup amp` makes that key for you and shows it once on a terminal; `kenari remove amp` revokes it. The connection is in your Amp account, so kenari cannot see it: `kenari doctor` cannot tell you whether this is set up.".to_string());
        Guide {
            steps: list,
            links: vec![
                (
                    "Amp: model routing".into(),
                    "https://ampcode.com/docs/customize/model-routing".into(),
                ),
                ("Amp: CLI".into(), "https://ampcode.com/docs/cli".into()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}
