//! The ownership manifest at `Paths::manifest_file()`: for every harness, what kenari
//! changed and what it needs to undo exactly that, and nothing else. DESIGN.md §5.6.
//!
//! The file is versioned JSON, written atomically (mode 0600: patch records hold the
//! values kenari wrote, which can include a key copy) and only while holding the
//! manifest lock, so two kenari processes cannot lose each other's records.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use kenari_edit::Applied;
use kenari_plan::Format;
use serde::{Deserialize, Serialize};

use crate::store::{self, FileLock, PRIVATE_FILE_MODE};

pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    #[serde(default)]
    pub harnesses: BTreeMap<String, HarnessRecord>,
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest {
            version: MANIFEST_VERSION,
            harnesses: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarnessRecord {
    /// Epoch seconds.
    pub installed_at: i64,
    pub updated_at: i64,
    /// In plan order. Undone in reverse.
    pub ops: Vec<OpRecord>,
    /// Plain-text key copies, for consent display, rotation and `logout`.
    #[serde(default)]
    pub secret_copies: Vec<SecretCopyRecord>,
}

impl HarnessRecord {
    /// Manual steps the user still has to do, for `status`.
    pub fn manual_steps(&self) -> Vec<&str> {
        self.ops
            .iter()
            .filter_map(|op| match op {
                OpRecord::Instruct { steps } => Some(steps.iter().map(String::as_str)),
                _ => None,
            })
            .flatten()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretCopyRecord {
    pub path: PathBuf,
    pub description: String,
}

/// `kenari_plan::Format` only derives `Serialize`, and the plan crate's API is not ours
/// to change, so the manifest keeps its own mirror.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FormatRecord {
    Json,
    Jsonc,
    Toml,
    Yaml,
    DotEnv,
}

impl From<Format> for FormatRecord {
    fn from(format: Format) -> Self {
        match format {
            Format::Json => FormatRecord::Json,
            Format::Jsonc => FormatRecord::Jsonc,
            Format::Toml => FormatRecord::Toml,
            Format::Yaml => FormatRecord::Yaml,
            Format::DotEnv => FormatRecord::DotEnv,
        }
    }
}

impl From<FormatRecord> for Format {
    fn from(format: FormatRecord) -> Self {
        match format {
            FormatRecord::Json => Format::Json,
            FormatRecord::Jsonc => Format::Jsonc,
            FormatRecord::Toml => Format::Toml,
            FormatRecord::Yaml => Format::Yaml,
            FormatRecord::DotEnv => Format::DotEnv,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum OpRecord {
    /// A file kenari wrote whole. Removal deletes it, but only if it still hashes to
    /// `sha256`: otherwise the user edited it and it is theirs now.
    OwnedFile {
        path: PathBuf,
        sha256: String,
        mode: Option<u32>,
    },
    /// Keys kenari set inside a shared file.
    Patch {
        path: PathBuf,
        format: FormatRecord,
        applied: Applied,
        /// Hash of the file before kenari touched it (`None`: it did not exist).
        pre_sha256: Option<String>,
        /// Hash of the file right after kenari wrote it. Equal to the current hash means
        /// no drift without parsing anything.
        post_sha256: String,
        /// kenari created the file, so it is deleted again when nothing else is in it.
        created: bool,
    },
    /// The harness's own CLI ran. `command` is the redacted display form.
    Run {
        command: String,
        undo: Option<UndoRecord>,
    },
    OpenUrl {
        url: String,
    },
    Instruct {
        steps: Vec<String>,
    },
}

/// The command that reverses a `Run`, resolved so it needs no plan to execute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRecord {
    pub program: ProgramRecord,
    pub args: Vec<String>,
    /// Argument positions that hold the key, hidden whenever the command is shown.
    #[serde(default)]
    pub redact: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum ProgramRecord {
    Path(PathBuf),
    Name(String),
}

impl OpRecord {
    /// The file this record owns or edits.
    pub fn path(&self) -> Option<&Path> {
        match self {
            OpRecord::OwnedFile { path, .. } | OpRecord::Patch { path, .. } => Some(path),
            _ => None,
        }
    }

    /// The same kind of op on the same target, for matching a fresh plan against what
    /// the previous install recorded.
    pub fn same_target(&self, other: &OpRecord) -> bool {
        match (self, other) {
            (OpRecord::OwnedFile { path: a, .. }, OpRecord::OwnedFile { path: b, .. }) => a == b,
            (OpRecord::Patch { path: a, .. }, OpRecord::Patch { path: b, .. }) => a == b,
            // A command is identified by what undoes it, or by its own text when nothing does.
            (OpRecord::Run { undo: Some(a), .. }, OpRecord::Run { undo: Some(b), .. }) => a == b,
            (
                OpRecord::Run {
                    command: a,
                    undo: None,
                },
                OpRecord::Run {
                    command: b,
                    undo: None,
                },
            ) => a == b,
            (OpRecord::OpenUrl { url: a }, OpRecord::OpenUrl { url: b }) => a == b,
            (OpRecord::Instruct { steps: a }, OpRecord::Instruct { steps: b }) => a == b,
            _ => false,
        }
    }
}

impl Manifest {
    /// Which harness owns `path` (as a whole file), if any.
    pub fn owner_of_file(&self, path: &Path) -> Option<&str> {
        self.harnesses.iter().find_map(|(id, record)| {
            record
                .ops
                .iter()
                .any(|op| matches!(op, OpRecord::OwnedFile { path: p, .. } if p == path))
                .then_some(id.as_str())
        })
    }

    /// Read without locking, for `status` and `doctor`. A missing file is an empty
    /// manifest. A corrupt or newer one is an error: silently starting over would
    /// orphan every file kenari owns.
    pub fn read(paths: &Paths) -> Result<Manifest> {
        let file = paths.manifest_file();
        let Some(raw) = store::read_optional_string(&file)? else {
            return Ok(Manifest::default());
        };
        let manifest: Manifest = serde_json::from_str(&raw).map_err(|e| Error::File {
            path: file.clone(),
            message: format!(
                "is not a valid kenari manifest ({e}). kenari will not guess what it owns: restore it from a backup or move it aside"
            ),
        })?;
        if manifest.version > MANIFEST_VERSION {
            return Err(Error::File {
                path: file,
                message: format!(
                    "was written by a newer kenari (manifest version {}, this build understands {MANIFEST_VERSION}). Upgrade kenari",
                    manifest.version
                ),
            });
        }
        Ok(manifest)
    }

    fn write(&self, paths: &Paths) -> Result<()> {
        store::ensure_dir(&paths.state, true)?;
        let mut json = serde_json::to_string_pretty(self)
            .map_err(|e| Error::msg(format!("cannot encode the manifest: {e}")))?;
        json.push('\n');
        store::write_atomic(&paths.manifest_file(), json.as_bytes(), PRIVATE_FILE_MODE)
    }
}

/// The manifest, read while holding its lock. Hold it for a whole install or remove:
/// the read-modify-write must not interleave with another kenari process, and the
/// per-file locks are always taken after this one, so lock order is fixed.
#[derive(Debug)]
pub struct LockedManifest {
    manifest: Manifest,
    _lock: FileLock,
}

impl LockedManifest {
    pub fn open(paths: &Paths, timeout: Duration) -> Result<LockedManifest> {
        let lock = store::lock(paths, &paths.manifest_file(), timeout)?;
        // Read after locking, or another process's write between the two is lost.
        let manifest = Manifest::read(paths)?;
        Ok(LockedManifest {
            manifest,
            _lock: lock,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn manifest_mut(&mut self) -> &mut Manifest {
        &mut self.manifest
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        self.manifest.write(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_paths;
    use kenari_edit::Change;
    use serde_json::json;

    fn sample() -> Manifest {
        let mut m = Manifest::default();
        m.harnesses.insert(
            "zed".into(),
            HarnessRecord {
                installed_at: 10,
                updated_at: 20,
                ops: vec![
                    OpRecord::OwnedFile {
                        path: "/h/.config/a.json".into(),
                        sha256: "ab".into(),
                        mode: Some(0o600),
                    },
                    OpRecord::Patch {
                        path: "/h/.config/zed/settings.json".into(),
                        format: FormatRecord::Jsonc,
                        applied: Applied {
                            changes: vec![Change {
                                pointer: "/x".into(),
                                previous: None,
                                previous_raw: None,
                                written: json!({"a": 1}),
                                removed: false,
                            }],
                        },
                        pre_sha256: None,
                        post_sha256: "cd".into(),
                        created: true,
                    },
                    OpRecord::Run {
                        command: "cline auth kenari -k ***".into(),
                        undo: Some(UndoRecord {
                            program: ProgramRecord::Name("cline".into()),
                            args: vec!["auth".into(), "remove".into()],
                            redact: vec![],
                        }),
                    },
                    OpRecord::OpenUrl {
                        url: "ccr://provider".into(),
                    },
                    OpRecord::Instruct {
                        steps: vec!["Paste the key".into()],
                    },
                ],
                secret_copies: vec![SecretCopyRecord {
                    path: "/h/.config/a.json".into(),
                    description: "key".into(),
                }],
            },
        );
        m
    }

    #[test]
    fn missing_manifest_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        assert_eq!(Manifest::read(&paths).unwrap(), Manifest::default());
    }

    #[test]
    fn every_record_kind_roundtrips_through_json() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let m = sample();
        m.write(&paths).unwrap();
        assert_eq!(Manifest::read(&paths).unwrap(), m);
    }

    #[test]
    fn corrupt_manifest_is_an_error_not_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        std::fs::create_dir_all(&paths.state).unwrap();
        std::fs::write(paths.manifest_file(), "{oops").unwrap();
        let err = Manifest::read(&paths).unwrap_err().to_string();
        assert!(err.contains("manifest.json"), "{err}");
        assert!(err.contains("will not guess"), "{err}");
        assert_eq!(
            std::fs::read_to_string(paths.manifest_file()).unwrap(),
            "{oops",
            "never overwritten"
        );
    }

    #[test]
    fn newer_manifest_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        std::fs::create_dir_all(&paths.state).unwrap();
        std::fs::write(paths.manifest_file(), r#"{"version":99,"harnesses":{}}"#).unwrap();
        assert!(Manifest::read(&paths)
            .unwrap_err()
            .to_string()
            .contains("newer kenari"));
    }

    #[cfg(unix)]
    #[test]
    fn manifest_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        sample().write(&paths).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&paths.manifest_file()), 0o600);
        assert_eq!(mode(&paths.state), 0o700);
    }

    #[test]
    fn locked_manifest_excludes_a_second_writer_until_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let mut first = LockedManifest::open(&paths, Duration::from_secs(1)).unwrap();
        let err = LockedManifest::open(&paths, Duration::from_millis(80)).unwrap_err();
        assert!(err.to_string().contains("another kenari process"), "{err}");
        first
            .manifest_mut()
            .harnesses
            .insert("a".into(), sample().harnesses.remove("zed").unwrap());
        first.save(&paths).unwrap();
        drop(first);
        let second = LockedManifest::open(&paths, Duration::from_millis(80)).unwrap();
        assert!(
            second.manifest().harnesses.contains_key("a"),
            "second reader sees the first writer's save"
        );
    }

    #[test]
    fn owner_of_file_finds_whole_file_ownership_only() {
        let m = sample();
        assert_eq!(m.owner_of_file(Path::new("/h/.config/a.json")), Some("zed"));
        assert_eq!(
            m.owner_of_file(Path::new("/h/.config/zed/settings.json")),
            None,
            "patched files are shared"
        );
        assert_eq!(m.owner_of_file(Path::new("/nope")), None);
    }

    #[test]
    fn manual_steps_are_listed_for_status() {
        assert_eq!(
            sample().harnesses["zed"].manual_steps(),
            vec!["Paste the key"]
        );
    }

    #[test]
    fn same_target_matches_by_path_undo_or_value() {
        let m = sample();
        let ops = &m.harnesses["zed"].ops;
        assert!(ops[0].same_target(&ops[0].clone()));
        assert!(!ops[0].same_target(&ops[1]));
        assert!(ops[2].same_target(&ops[2].clone()));
        let no_undo = OpRecord::Run {
            command: "x".into(),
            undo: None,
        };
        assert!(
            no_undo.same_target(&no_undo.clone()),
            "no undo: identified by its text"
        );
        assert!(!no_undo.same_target(&ops[2]));
    }
}
