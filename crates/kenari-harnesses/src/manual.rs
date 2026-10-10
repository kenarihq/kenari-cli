//! What the tier-3 manual modules share (docs/m5-spec.md D1): Cursor, JetBrains AI Assistant,
//! Warp and Amp. Pure functions over plan data and a probe, no I/O of their own.
//!
//! A manual module has the `Manual` strategy only: kenari writes nothing for it, because the
//! tool keeps its provider settings in its own storage or, for Amp, in the person's account.
//! What kenari adds to the printed steps is the key. The key is a **child key** made for the
//! tool alone, shown once on a terminal after the person agrees (M4-8), recorded like every
//! other child so `kenari remove <id>` revokes it and `kenari doctor` can find it, and never
//! the login key. The module's plan is therefore the steps plus a [`PasteKey`] and no file
//! operation; the platform does the rest, exactly as for a DeepLink target (Claude Code Router).

use std::path::PathBuf;

use kenari_core::endpoint::{Protocol, UrlStyle};
use kenari_core::paths::Os;
use kenari_plan::{
    Detection, InstallPlan, KeyPlacement, Notice, NoticeLevel, Op, PasteKey, PlanError, Probe,
    SharedCx, SMALL_OUTPUT,
};

use crate::common::{notice, parse_version};
use crate::persist::{dir_var, env, refuse_placement, DirVar};

/// How many model ids a step lists. The person adds the ones they want; `kenari models` has
/// the rest.
pub(crate) const MODELS_SHOWN: usize = 5;

/// Whether `id` can be shown in a step as it is: the characters a model id has, and nothing
/// that could end a line, open a quote or expand in a shell. Catalog text is data (the registry
/// test `catalog_text_reaches_a_manual_step_only_as_a_plain_model_id`).
pub(crate) fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'))
}

/// Up to [`MODELS_SHOWN`] ids of the chat models the selected preset holds that speak
/// `protocol`, in catalog order.
pub(crate) fn model_ids(shared: &SharedCx<'_>, protocol: Protocol) -> Vec<String> {
    shared
        .models()
        .into_iter()
        .filter(|m| m.is_chat() && m.protocols.contains(&protocol) && is_plain_id(&m.id))
        .take(MODELS_SHOWN)
        .map(|m| m.id.clone())
        .collect()
}

/// `a, b and c`, or a sentence saying the catalog has none.
pub(crate) fn models_phrase(ids: &[String]) -> String {
    match ids {
        [] => "a Kenari model id (the catalog lists none right now; `kenari models` shows what Kenari serves)".to_string(),
        _ => format!(
            "the id of a Kenari model, for example {} (`kenari models` lists them all)",
            crate::common::join_english(ids)
        ),
    }
}

/// The base URL of the OpenAI-style wires: `https://kenari.id/v1`.
pub(crate) fn v1(shared: &SharedCx<'_>) -> String {
    shared.gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1)
}

/// The warning when the catalog gives the tool no model it can use.
pub(crate) fn empty_notice(app: &str) -> Notice {
    notice(
        NoticeLevel::Warning,
        format!(
            "the Kenari catalog has no chat model {app} can use right now, so the steps name no model id. Run `kenari models`, then enter an id from it"
        ),
    )
}

/// The plan of a manual module: the steps, the place the key is pasted, the notices. Writes
/// nothing. The placement is always [`KeyPlacement::Paste`]; any other is refused.
pub(crate) fn plan(
    app: &str,
    placement: KeyPlacement,
    steps: Vec<String>,
    into: &str,
    mut notices: Vec<Notice>,
    ids: &[String],
) -> Result<InstallPlan, PlanError> {
    if placement != KeyPlacement::Paste {
        return Err(refuse_placement(app));
    }
    if ids.is_empty() {
        notices.push(empty_notice(app));
    }
    let mut plan = InstallPlan::default();
    plan.ops.push(Op::Instruct { steps });
    plan.paste = Some(PasteKey { into: into.into() });
    plan.notices = notices;
    Ok(plan)
}

/// A tool that calls Kenari from the vendor's servers (Cursor, Warp, Amp) needs a gateway
/// those servers can reach: https and a public host. Refused otherwise, with the reason, since
/// the settings would be saved and then fail on the first request.
pub(crate) fn require_public_gateway(
    app: &str,
    why: &str,
    shared: &SharedCx<'_>,
) -> Result<(), PlanError> {
    let origin = shared.gateway.origin();
    crate::claude_code_router::importable(&origin).map_err(|reason| {
        PlanError::Invalid(format!(
            "{app} {why}, and cannot reach {origin}: {reason}. It works with a public https gateway only"
        ))
    })
}

/// Where a tool is visible on a machine. Every field is optional evidence of an install.
pub(crate) struct Where {
    /// Programs on the PATH that mean the tool is installed.
    pub programs: &'static [&'static str],
    /// Run `<program> --version` and read the version from it.
    pub version_from_program: bool,
    /// macOS application bundle names (`Cursor.app`) in `/Applications` and `~/Applications`.
    pub mac_apps: &'static [&'static str],
    /// The tool's data or config directories (the first is reported as its config path).
    pub dirs: Vec<PathBuf>,
}

/// Detection by evidence: a program on the PATH, an application bundle, a directory the tool
/// creates the first time it runs. The version comes from `--version` or the bundle's
/// `Info.plist` when there is one. Nothing is run but `--version`, and only when asked.
pub(crate) fn detect(probe: &dyn Probe, at: &Where) -> Detection {
    let mut detection = Detection {
        config_paths: at.dirs.clone(),
        ..Detection::default()
    };
    if let Some(binary) = at.programs.iter().find_map(|name| probe.which(name)) {
        if at.version_from_program {
            if let Some(output) = probe.output(&binary, &["--version"], SMALL_OUTPUT) {
                (detection.version, detection.version_raw) = parse_version(&output.text);
            }
        }
        detection.installed = true;
        detection.binary = Some(binary);
    }
    if probe.os() == Os::MacOs {
        for dir in [
            PathBuf::from("/Applications"),
            probe.home().join("Applications"),
        ] {
            for app in at.mac_apps {
                let plist = dir.join(app).join("Contents/Info.plist");
                if let Some(text) = probe.read_to_string(&plist) {
                    detection.installed = true;
                    if detection.version.is_none() {
                        detection.version = crate::claude_code_router::plist_version(&text);
                    }
                } else if probe.exists(&plist) {
                    detection.installed = true;
                }
            }
        }
    }
    if at.dirs.iter().any(|d| probe.exists(d)) {
        detection.installed = true;
    }
    detection
}

/// The per-user config root of an Electron or VS Code style app on each platform:
/// `$XDG_CONFIG_HOME` (else `~/.config`) on Linux, `~/Library/Application Support` on macOS,
/// `%APPDATA%` on Windows. Relative `XDG_CONFIG_HOME` values are ignored (M4-22).
pub(crate) fn config_root(os: Os, probe: &dyn Probe) -> PathBuf {
    let home = probe.home();
    match os {
        Os::Windows => env(probe, "APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming")),
        Os::MacOs => home.join("Library/Application Support"),
        Os::Linux => match dir_var(os, &|name| probe.env(name), "XDG_CONFIG_HOME") {
            DirVar::Absolute(path) => path,
            DirVar::Unset | DirVar::Relative(_) => home.join(".config"),
        },
    }
}
