use std::path::{Path, PathBuf};

use semver::{Version, VersionReq};
use serde::Serialize;

use crate::{
    FileState, InstallCx, InstallPlan, LaunchCx, LaunchPlan, OptionSchema, Probe, UnreadReason,
};

/// What kind of thing the harness is. Decides which strategies make sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A terminal program kenari can launch.
    Cli,
    /// An editor extension (VS Code, JetBrains). Nothing to wrap.
    Extension,
    /// A standalone editor or desktop app (Zed, Cursor, Warp).
    App,
    /// A long-running daemon (OpenClaw).
    Daemon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lifecycle {
    Active,
    /// Still works, slow or no releases (Aider).
    Maintenance,
    /// Repo archived or product frozen (Continue). Kept working, never extended.
    Archived,
    /// Shut down. Listed only so `kenari harnesses` can say so and suggest an alternative.
    Dead,
}

/// DESIGN.md §13. Tier 1: launch plus full canary. Tier 2: persistent plus
/// file-level canary. Tier 3: guided only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    One,
    Two,
    Three,
    Unsupported,
}

/// The delivery taxonomy, in preference order. DESIGN.md §5. The executor picks the
/// highest-ranked strategy that is allowed for the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    Env,
    Flags,
    Overlay,
    ShadowHome,
    Router,
    OwnedFile,
    ToolCommand,
    PatchedFile,
    DeepLink,
    Manual,
}

impl Strategy {
    /// Strategies 1–5 live only for one process.
    pub fn is_launch(self) -> bool {
        self <= Strategy::Router
    }

    /// Strategies 6–9 change something that stays: an owned file, the harness's own
    /// command, a patched file, a link the app opens. `Manual` changes nothing.
    pub fn is_persistent(self) -> bool {
        matches!(
            self,
            Strategy::OwnedFile
                | Strategy::ToolCommand
                | Strategy::PatchedFile
                | Strategy::DeepLink
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Meta {
    /// Lowercase, `[a-z0-9-]`, never equal to a kenari subcommand (enforced by a test
    /// in the CLI crate). This is what users type: `kenari <id>`.
    pub id: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub kind: Kind,
    pub lifecycle: Lifecycle,
    pub tier: Tier,
    pub homepage: &'static str,
    /// The upstream page that documents custom providers, for `doctor` and the guide.
    pub provider_docs: &'static str,
    /// For `Dead`, `Archived` and `Unsupported`: what to use instead, as a noun phrase that
    /// reads after "use" (`kenari harnesses` prints "use <alternative> instead").
    pub alternative: Option<&'static str>,
    /// For `Tier::Unsupported` only: why kenari cannot route this tool, in one clause that
    /// reads after "cannot be used with kenari:". `Some` exactly for the unsupported entries
    /// (a registry test holds it), which have no strategy and are never launched, installed
    /// or given a key (docs/m5-spec.md D1).
    pub unsupported_reason: Option<&'static str>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Detection {
    pub installed: bool,
    pub binary: Option<PathBuf>,
    pub version: Option<Version>,
    /// Raw `--version` output when it could not be parsed as semver.
    pub version_raw: Option<String>,
    /// Config files the harness reads, existing or not, for `doctor` and `status`.
    pub config_paths: Vec<PathBuf>,
    /// Harness-specific facts gathered through the probe at detection time, for
    /// `launch` to use without doing I/O: for example Codex's native model catalog
    /// (`codex debug models`) and login method (`codex login status`), or which
    /// credential Grok Build is logged in with. Opaque to everything but the harness
    /// module that wrote it. `Null` when there is nothing.
    ///
    /// Never serialized: it can be large (Codex's whole native catalog, with its base
    /// instructions) and `kenari harnesses --json` and `kenari status --json` print a
    /// `Detection`.
    #[serde(skip)]
    pub extra: serde_json::Value,
    /// Files detection looked at that exist and were not read (R82), recorded by
    /// [`Detection::read`] and [`Detection::read_project`]. A check over a file's
    /// contents that finds no file also finds nothing wrong; it must not find nothing
    /// wrong in a file it could not read. See [`Detection::refuse_if_unread`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<UnreadFile>,
}

/// A file that exists and that detection did not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadFile {
    pub path: PathBuf,
    pub reason: UnreadReason,
}

impl Detection {
    /// Read `path` through the probe and remember it when it exists but could not be read.
    /// `None` for an absent file and for an unread one alike; the difference is in
    /// [`Detection::unread_file`].
    pub fn read(&mut self, probe: &dyn Probe, path: &Path) -> Option<String> {
        let state = probe.read_file(path);
        self.record(path, state)
    }

    /// [`Detection::read`] for a file of the project the harness will run in.
    pub fn read_project(&mut self, probe: &dyn Probe, rel: &Path) -> Option<String> {
        let state = probe.read_project_file_state(rel);
        let path = probe
            .cwd()
            .map(|cwd| cwd.join(rel))
            .unwrap_or_else(|| rel.to_path_buf());
        self.record(&path, state)
    }

    fn record(&mut self, path: &Path, state: FileState) -> Option<String> {
        match state {
            FileState::Text(text) => Some(text),
            FileState::Absent => None,
            FileState::Unread(reason) => {
                if !self.unread.iter().any(|u| u.path == path) {
                    self.unread.push(UnreadFile {
                        path: path.to_path_buf(),
                        reason,
                    });
                }
                None
            }
        }
    }

    /// The record for `path` when it exists and was not read.
    pub fn unread_file(&self, path: &Path) -> Option<&UnreadFile> {
        self.unread.iter().find(|u| u.path == path)
    }

    /// Fail closed (R82): an error naming the first of `paths` that exists and was not
    /// read, for a check (`what`) that could not be made on it. The error carries the
    /// path and the reason and never the file's text.
    pub fn refuse_if_unread(&self, paths: &[&Path], what: &str) -> Result<(), PlanError> {
        for path in paths {
            if let Some(file) = self.unread_file(path) {
                return Err(PlanError::Invalid(format!(
                    "{} exists but could not be read ({}), so kenari cannot check it for {what}. Make it readable, or move it away, then run the command again",
                    file.path.display(),
                    file.reason
                )));
            }
        }
        Ok(())
    }
}

/// The text shown for the Manual strategy, and in `doctor` for every harness.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Guide {
    pub steps: Vec<String>,
    pub links: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("{harness} cannot be launched by kenari: {reason}")]
    LaunchUnsupported {
        harness: &'static str,
        reason: String,
    },
    #[error("{harness} has no persistent setup: {reason}")]
    InstallUnsupported {
        harness: &'static str,
        reason: String,
    },
    /// A model or option the user asked for does not fit this harness.
    #[error("{0}")]
    Invalid(String),
    /// The harness cannot start without a Kenari model and none was chosen. The only
    /// error that makes `kenari <harness>` ask for one on a terminal; every other failure
    /// is reported as it is (R67).
    #[error("{name} needs a Kenari model. Pass --model <id> (kenari models lists them), or set model under [harness.{id}] or [defaults] in the kenari config")]
    NeedsModel {
        id: &'static str,
        name: &'static str,
    },
    /// The installed version is outside the supported range.
    #[error("{harness} {found} is not supported (needs {required}). {hint}")]
    Version {
        harness: &'static str,
        found: Version,
        required: VersionReq,
        hint: String,
    },
}

/// How much `Harness::detect` is asked to find out. Each probe command costs a process
/// spawn (Codex's catalog is several of them), so the commands that only list or
/// configure harnesses ask for less than a launch does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// The binary and its version. Enough for `status`, `harnesses` and the
    /// `configure` picker. `Detection::extra` stays `Null`.
    Quick,
    /// Everything, including `Detection::extra`. What `launch` needs.
    Full,
}

/// One supported coding tool. See DESIGN.md §6.3 and `crates/kenari-harnesses` for
/// implementations. Every method is pure: no filesystem, no network, no processes.
/// Anything a harness needs to know about the machine comes through [`Probe`]
/// (detection) or the context (everything else).
pub trait Harness: Sync {
    fn meta(&self) -> &'static Meta;

    /// Read-only detection through the probe the executor provides. `Depth::Quick`
    /// finds the binary and version only; `Depth::Full` also fills `Detection::extra`.
    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection;

    /// The versions this module was tested against, with an upper bound: the initial
    /// range, widened by the canary (DESIGN.md §10). Outside the range: launch warns
    /// and continues, persistent edits refuse below the minimum. `None` means no
    /// version has been verified yet, and launch says so.
    fn tested(&self) -> Option<VersionReq>;

    /// The wire protocols this harness speaks to Kenari, most preferred first. Which one a
    /// model gets is decided per model from `ModelSpec::protocols`; this is the set the
    /// module can render, and what `docs/harnesses.md` lists.
    fn protocols(&self) -> &'static [kenari_core::Protocol];

    /// Supported strategies for the detected version, in preference order.
    fn strategies(&self, version: Option<&Version>) -> &'static [Strategy];

    /// Per-harness options for `kenari configure <id>` and `[harness.<id>]` in config.
    fn options(&self) -> OptionSchema {
        OptionSchema::default_models()
    }

    /// Check a `[harness.<id>]` table against [`Harness::options`]: unknown keys are
    /// errors that name `harness.<id>.<key>` and list the accepted ones. The CLI calls
    /// this before any plan is built (R43).
    fn validate_options(
        &self,
        table: &std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<(), PlanError> {
        crate::options::check_options(
            &self.options(),
            table,
            &format!("harness.{}", self.meta().id),
        )
    }

    /// Where this target can hold the Kenari key, the module's most preferred first
    /// (docs/m4-spec.md D2). Empty for a target that needs none. The CLI picks the first
    /// one it may use: `Literal` needs the person's consent for this target, `Paste` needs
    /// a terminal to show the key on, `Env` needs nothing but a shell to export from.
    fn key_placements(&self) -> &'static [crate::KeyPlacement] {
        &[]
    }

    /// Whether `kenari <id>` can start it: some launch strategy is declared.
    fn can_launch(&self) -> bool {
        self.strategies(None).iter().any(|s| s.is_launch())
    }

    /// Whether `kenari setup --persist <id>` has something to write: some persistent
    /// strategy is declared.
    fn can_persist(&self) -> bool {
        self.strategies(None).iter().any(|s| s.is_persistent())
    }

    /// The CLI flags this harness accepts to pick a model at launch (e.g. `&["--model", "-m"]`).
    /// Empty when the harness takes no model flag or refuses one on passthrough.
    fn model_flags(&self) -> &'static [&'static str] {
        &[]
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let _ = cx;
        Err(PlanError::LaunchUnsupported {
            harness: self.meta().id,
            reason: "it has no launch-time configuration".into(),
        })
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        let _ = cx;
        Err(PlanError::InstallUnsupported {
            harness: self.meta().id,
            reason: "it has no persistent configuration kenari can write".into(),
        })
    }

    /// The manual steps. Always available, also for harnesses with automated support.
    fn guide(&self, cx: &crate::SharedCx<'_>) -> Guide;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_and_persistent_strategies_do_not_overlap_and_manual_is_neither() {
        use Strategy::*;
        for s in [Env, Flags, Overlay, ShadowHome, Router] {
            assert!(s.is_launch() && !s.is_persistent(), "{s:?}");
        }
        for s in [OwnedFile, ToolCommand, PatchedFile, DeepLink] {
            assert!(!s.is_launch() && s.is_persistent(), "{s:?}");
        }
        assert!(!Manual.is_launch() && !Manual.is_persistent());
    }
}
