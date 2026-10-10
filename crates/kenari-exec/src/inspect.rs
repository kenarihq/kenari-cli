//! Looking at an installed target without changing it: `doctor` and `sync` ask whether
//! what kenari wrote is still there. DESIGN.md §5.6.

use std::path::PathBuf;

use kenari_core::paths::Paths;
use kenari_core::Result;

use crate::install;
use crate::manifest::{Manifest, OpRecord};
use crate::store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileHealth {
    Intact,
    Missing,
    /// An owned file whose bytes are not the ones kenari wrote.
    Edited,
    /// A patched file that changed, but only outside the keys kenari set.
    EditedOutside,
    /// A patched file whose kenari keys hold other values: the pointers.
    Drifted(Vec<String>),
    Unreadable(String),
}

#[derive(Debug, Clone)]
pub struct TargetFile {
    pub path: PathBuf,
    pub owned: bool,
    pub health: FileHealth,
}

#[derive(Debug, Clone)]
pub struct TargetCheck {
    pub harness: String,
    pub files: Vec<TargetFile>,
    pub manual_steps: Vec<String>,
    /// A `remove` started and did not finish.
    pub removing: bool,
    /// Recorded plain-text key copies that other users can read, with their mode (M4-31):
    /// an app that rewrites its own settings can widen it. Empty off Unix.
    pub open_copies: Vec<(PathBuf, u32)>,
}

impl TargetCheck {
    pub fn is_intact(&self) -> bool {
        !self.removing
            && self
                .files
                .iter()
                .all(|f| matches!(f.health, FileHealth::Intact | FileHealth::EditedOutside))
    }
}

/// What is left of `harness_id`'s setup, file by file, read-only. `None` when kenari has
/// no record of it.
pub fn check_target(paths: &Paths, harness_id: &str) -> Result<Option<TargetCheck>> {
    let manifest = Manifest::read(paths)?;
    let Some(record) = manifest.harnesses.get(harness_id) else {
        return Ok(None);
    };
    let mut files = Vec::new();
    for op in &record.ops {
        match op {
            OpRecord::OwnedFile { path, sha256, .. } => {
                let health = match store::read_optional(path) {
                    Ok(None) => FileHealth::Missing,
                    Ok(Some(bytes)) if store::hash_bytes(&bytes) == *sha256 => FileHealth::Intact,
                    Ok(Some(_)) => FileHealth::Edited,
                    Err(e) => FileHealth::Unreadable(e.to_string()),
                };
                files.push(TargetFile {
                    path: path.clone(),
                    owned: true,
                    health,
                });
            }
            OpRecord::Patch {
                path,
                format,
                applied,
                post_sha256,
                volatile,
                ..
            } => {
                let health = match store::read_optional_string(path) {
                    Ok(None) => FileHealth::Missing,
                    Ok(Some(text)) if store::hash_bytes(text.as_bytes()) == *post_sha256 => {
                        FileHealth::Intact
                    }
                    Ok(Some(text)) => {
                        match install::patch_drifts(
                            &manifest, harness_id, path, *format, &text, applied, volatile,
                        ) {
                            Ok(drifts) if drifts.is_empty() => FileHealth::EditedOutside,
                            Ok(drifts) => FileHealth::Drifted(drifts),
                            Err(e) => FileHealth::Unreadable(e.to_string()),
                        }
                    }
                    Err(e) => FileHealth::Unreadable(e.to_string()),
                };
                files.push(TargetFile {
                    path: path.clone(),
                    owned: false,
                    health,
                });
            }
            OpRecord::Run { .. } | OpRecord::OpenUrl { .. } | OpRecord::Instruct { .. } => {}
        }
    }
    Ok(Some(TargetCheck {
        harness: harness_id.to_string(),
        files,
        manual_steps: record
            .manual_steps()
            .into_iter()
            .map(str::to_string)
            .collect(),
        removing: record.removing,
        open_copies: readable_copies(record),
    }))
}

/// The declared key copies of `record` whose mode lets group or others read them.
#[cfg(unix)]
fn readable_copies(record: &crate::manifest::HarnessRecord) -> Vec<(PathBuf, u32)> {
    use std::os::unix::fs::PermissionsExt;
    record
        .secret_copies
        .iter()
        .filter(|c| c.kind == crate::manifest::SecretKind::File)
        .filter_map(|c| {
            let mode = std::fs::metadata(&c.path).ok()?.permissions().mode() & 0o777;
            (mode & 0o077 != 0).then(|| (c.path.clone(), mode))
        })
        .collect()
}

#[cfg(not(unix))]
fn readable_copies(_record: &crate::manifest::HarnessRecord) -> Vec<(PathBuf, u32)> {
    Vec::new()
}
