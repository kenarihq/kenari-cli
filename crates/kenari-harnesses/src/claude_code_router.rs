//! Claude Code Router (CCR, `musistudio/claude-code-router`). DESIGN.md §13: DeepLink
//! `ccr://provider?manifest=...`, the key pasted into the app (docs/m4-spec.md D3).
//!
//! # Facts, checked against CCR 3.1.3
//!
//! Source read at `musistudio/claude-code-router` `057abaa` (2026-10-10; npm
//! `@musistudio/claude-code-router` 3.1.3, the same). CCR 3 is a desktop app plus a local
//! gateway, and the person's providers live in its own database, `~/.claude-code-router/
//! config.sqlite` (`%APPDATA%\claude-code-router` on Windows; `core/src/config/constants.ts`),
//! which kenari does not touch: CCR is a configurator of its own.
//!
//! - The app registers the `ccr://` scheme (`electron-builder.json`). `ccr://provider?...`
//!   opens an import dialog that previews the provider and saves nothing until the person
//!   confirms (`core/src/contracts/deep-link.ts`, `electron/src/main/deep-link.ts`).
//! - `manifest=<https URL>` makes CCR fetch the provider description itself
//!   (`core/src/providers/manifest-service.ts`): https only, no credentials in the URL, no
//!   `localhost`, `.local`, `.lan`, `.home`, `.internal` host, no private or reserved address, JSON
//!   content type, no content encoding, at most 128 KiB, three redirects. The document is
//!   `{"provider": {name, base_url, protocol, models, icon, source}}`; an `api_key` in it is
//!   deleted before use.
//! - The M0 server serves exactly that at `https://kenari.id/.well-known/ccr-provider.json`
//!   (DESIGN.md §12.3): fetched on 2026-10-10 it is `application/json`, uncompressed for
//!   `accept-encoding: identity`, name `Kenari`, `base_url` `https://kenari.id/v1`, 73 models, and
//!   CCR's own `parseProviderManifestPayload` and `providerIdentitySafetyIssue` accept it
//!   (docs/smoke/claude-code-router.md). The model list is the manifest's, live, so there is no
//!   catalog to render and `sync` has nothing to change.
//! - The link could carry `api_key=`, but a URL never carries the Kenari key (DESIGN.md §8), so
//!   the key is pasted into the provider in CCR's UI: the one placement, [`KeyPlacement::Paste`],
//!   with a child key made for CCR alone.
//!
//! # What the plan does
//!
//! One `OpenUrl` (opened when the machine has a browser or desktop, else printed) and the manual
//! steps: confirm the dialog, paste the key. Nothing is written; `remove` revokes the child key,
//! and the notice says to delete the provider in CCR, which kenari cannot do. A gateway CCR
//! could not fetch a manifest from (not https, or a local or private host) is refused with the
//! reason: the link would only fail inside the app.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind, Lifecycle, Meta,
    NoticeLevel, Op, PasteKey, PlanError, Probe, SharedCx, Strategy, Tier,
};
use semver::{Version, VersionReq};

use crate::common::notice;

pub struct ClaudeCodeRouter;

/// Where the gateway serves the document CCR imports from.
const MANIFEST_PATH: &str = "/.well-known/ccr-provider.json";

/// Where the person pastes the key.
const PASTE_INTO: &str = "Claude Code Router > Providers > Kenari > API key";

static META: Meta = Meta {
    id: "claude-code-router",
    name: "Claude Code Router",
    aliases: &["ccr"],
    kind: Kind::App,
    lifecycle: Lifecycle::Active,
    tier: Tier::Three,
    homepage: "https://github.com/musistudio/claude-code-router",
    provider_docs: "https://github.com/musistudio/claude-code-router/blob/main/docs/src/content/docs/en/configuration/provider-deeplink.md",
    alternative: None,
};

/// CCR's database: `~/.claude-code-router/config.sqlite`, `%APPDATA%\claude-code-router\` on
/// Windows.
pub(crate) fn database_file(os: Os, home: &Path, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    match os {
        Os::Windows => {
            let appdata = env("APPDATA")
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Roaming"));
            appdata.join("claude-code-router/config.sqlite")
        }
        Os::Linux | Os::MacOs => home.join(".claude-code-router/config.sqlite"),
    }
}

impl Harness for ClaudeCodeRouter {
    fn meta(&self) -> &'static Meta {
        &META
    }

    /// Installed when its database exists or the `ccr` program (the npm package) is on the
    /// PATH. There is no version to read: `ccr` has no `--version`, and the desktop app keeps
    /// none in a file.
    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let database = database_file(probe.os(), probe.home(), &|n| probe.env(n));
        let binary = probe.which("ccr");
        Detection {
            installed: binary.is_some() || probe.exists(&database),
            binary,
            config_paths: vec![database],
            ..Detection::default()
        }
    }

    /// 3.1.3 is the release whose source was read and whose parser accepted the link.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=3.1.0, <3.2.0").expect("a valid range"))
    }

    /// All three wires: CCR's provider takes a `protocol` of the manifest.
    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::DeepLink]
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Paste]
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        if cx.placement != KeyPlacement::Paste {
            return Err(PlanError::Invalid(format!(
                "{} cannot hold the key that way",
                META.name
            )));
        }
        let origin = cx.shared.gateway.origin();
        if let Err(why) = importable(&origin) {
            return Err(PlanError::Invalid(format!(
                "{} fetches the provider description itself, and cannot from {origin}: {why}. It imports from a public https gateway only; add the provider by hand in {}",
                META.name, "Claude Code Router > Providers",
            )));
        }
        let mut plan = InstallPlan::default();
        plan.ops.push(Op::OpenUrl { url: link(&origin) });
        plan.ops.push(Op::Instruct {
            steps: vec![
                "Confirm the Kenari provider in the import dialog of Claude Code Router".into(),
                format!("Paste the Kenari key into: {PASTE_INTO}"),
            ],
        });
        plan.paste = Some(PasteKey {
            into: PASTE_INTO.into(),
        });
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Claude Code Router keeps the provider in its own database, which kenari does not edit: it exists only once you confirm the dialog, and after `kenari remove claude-code-router` (which revokes the key) you delete the provider in Claude Code Router yourself",
        ));
        plan.notices.push(notice(
            NoticeLevel::Info,
            "the model list is the live manifest's, so `kenari sync` has nothing to change here; import the link again to refresh the list",
        ));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let link = link(&cx.gateway.origin());
        Guide {
            steps: vec![
                format!(
                    "Open this link (a browser or `xdg-open` hands it to Claude Code Router), or paste it into Claude Code Router's import field:\n\n{link}\n\nCCR fetches Kenari's provider description itself and shows what it will add before saving anything."
                ),
                "Create an API key under API Keys in the Kenari dashboard and paste it into the Kenari provider's API key field in Claude Code Router (a link never carries a key).".into(),
                "`kenari setup claude-code-router` does both: it opens the link, makes a key for Claude Code Router alone and shows it once for you to paste. `kenari remove claude-code-router` revokes that key; delete the provider in Claude Code Router yourself.".into(),
            ],
            links: vec![
                (
                    "Claude Code Router provider links".into(),
                    "https://github.com/musistudio/claude-code-router/blob/main/docs/src/content/docs/en/configuration/provider-deeplink.md".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// `ccr://provider?manifest=<the gateway's manifest, percent-encoded>`.
fn link(origin: &str) -> String {
    format!(
        "ccr://provider?manifest={}",
        percent_encode(&format!("{origin}{MANIFEST_PATH}"))
    )
}

/// Every byte but an unreserved character is escaped, so the manifest URL is one query value.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Whether CCR could fetch a manifest from `origin` (`manifest-service.ts`): https, and a host
/// that is not local, internal or a private or reserved address. A name that resolves to a
/// private address is CCR's check to make; only what the text shows is judged here.
fn importable(origin: &str) -> Result<(), String> {
    let Some(rest) = origin.strip_prefix("https://") else {
        return Err("it is not https".into());
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.starts_with('[') {
        return Err("it is an IPv6 address, not a public host name".into());
    }
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let local = host == "localhost"
        || [".localhost", ".home", ".lan", ".local", ".internal"]
            .iter()
            .any(|suffix| host.ends_with(suffix));
    if local {
        return Err("it is a local or internal host, not a public one".into());
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        if !is_public(ip) {
            return Err("it is a private or reserved address, not a public one".into());
        }
    }
    Ok(())
}

/// `isPublicIpv4` of `manifest-service.ts`.
fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
        || (a == 255 && b == 255 && c == 255 && d == 255))
}

#[cfg(test)]
mod tests;
