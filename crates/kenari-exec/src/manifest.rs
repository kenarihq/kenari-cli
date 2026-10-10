//! The ownership manifest at `Paths::manifest_file()`: for every harness, what kenari
//! changed and what it needs to undo exactly that, and nothing else. DESIGN.md §5.6.
//!
//! The file is versioned JSON, written atomically through `fsx` (mode 0600) and only
//! while holding the manifest lock, so two kenari processes cannot lose each other's
//! records.
//!
//! The key is never in it (review decisions R2 and R20). The current key is replaced by
//! [`kenari_plan::KEY_PLACEHOLDER`] everywhere: in the values kenari wrote, in the
//! user's own previous values and raw text, and in element ids. Drift and revert put
//! the key (or, when it was rotated since, the key found in the file) back in at
//! compare time. The user's other previous values are kept as they were, because that
//! is what makes a revert exact; the file is private (0600 in 0700).
//!
//! Two records outlive an install. `pending_purge` lists key-bearing backups that
//! could not be deleted yet; it belongs to no harness, so removing a harness does not
//! forget them, and `remove` and `logout` retry them. `removing` marks a harness whose
//! `remove` has started (R26): it is saved before the first undo and `ops` shrinks as
//! each undo is done, so a stopped remove resumes where it stopped.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_core::childkeys::{ChildRecord, KeyKind, PendingRevoke};
use kenari_core::fsx::{self, Mode};
use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use kenari_edit::Applied;
use kenari_plan::Format;
use serde::{Deserialize, Serialize};

use crate::store::{self, file_err, FileLock};

/// 2: the registry of per-tool children, the pending revokes, the kind and placement of the
/// key a target holds and the volatile keys (M4). A build that understands only 1 refuses
/// to read it, instead of saving it back without them.
pub const MANIFEST_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    #[serde(default)]
    pub harnesses: BTreeMap<String, HarnessRecord>,
    /// Backups that hold the key and could not be deleted yet (a locked file, a symlink
    /// put in their place), or that a rollback kept on purpose because the file they
    /// were taken from was changed meanwhile. They outlive the harness record that took
    /// them: `remove` and `logout` retry them until they are gone (R20).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_purge: Vec<SecretCopyRecord>,
    /// The per-tool child key minted for each harness (docs/m4-spec.md D1), by harness id:
    /// the server's id and a shortened prefix, never the key (that is in the credential
    /// store). One child per (harness, host).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub children: BTreeMap<String, ChildRecord>,
    /// Children a `remove` could not revoke. Retried by every later command that has a
    /// connection; `doctor` lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_revoke: Vec<PendingRevoke>,
    /// Held keys (M4-13) that no record refers to any more and whose copy in the credential
    /// store could not be deleted. They are written here before the delete is tried, so a
    /// copy of the person's key is never in the store without a record of it: retried by
    /// later commands, listed by `doctor` (M4-36).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_pending_release: Vec<HeldKey>,
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest {
            version: MANIFEST_VERSION,
            harnesses: BTreeMap::new(),
            pending_purge: Vec::new(),
            children: BTreeMap::new(),
            pending_revoke: Vec::new(),
            held_pending_release: Vec::new(),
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
    /// A `remove` started and did not finish (R26). It is saved before the first undo,
    /// and `ops` then shrinks as each undo completes, so a re-run resumes where it
    /// stopped. `install` and `sync` refuse a harness in this state.
    #[serde(default, skip_serializing_if = "is_false")]
    pub removing: bool,
    /// While `removing`: the undo command of the last op in `ops` was started and not
    /// yet recorded as finished. A command is not idempotent (it may remove one entry
    /// from a list), so a re-run that finds this set does not run it again and says so
    /// (N4). Saved before the command runs, cleared when the op is popped or the command
    /// failed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub undo_started: bool,
    /// Whose key the target holds: a per-tool child or, after `--use-login-key`, the login
    /// key itself (which `doctor` keeps flagging). `None`: the target holds no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_kind: Option<KeyKind>,
    /// How the target holds it: `literal`, `paste` or `env:<VARIABLE>`. What `sync` renders
    /// again, so a target does not change how it holds the key behind the person's back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    /// The fingerprint (12 hex characters of the SHA-256) of the key kenari last wrote into
    /// the plain-text copies, never the key (M4-14). It tells a rotation, where the file
    /// holds the key kenari wrote before, from a key the person pasted into kenari's slot,
    /// which is theirs: drift. `None` when no copy was written, or the record is older.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fp: Option<String>,
    /// The person's own Kenari keys this setup replaced, kept in the credential store and
    /// referred to from the record by id (M4-13). `remove` puts them back and lets go.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<HeldKey>,
}

/// A key the person had where kenari wrote its own. The key is in the credential store
/// under `held-<id>`; this is what `doctor` and `logout` can say about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldKey {
    /// The first 12 hex characters of the SHA-256 of the key.
    pub id: String,
    /// The file it was in.
    pub path: PathBuf,
    /// `kn-abcd…`: enough to tell it from another, too short to be a key.
    pub prefix: String,
    /// The store that holds the copy, so an unreachable keychain is not taken for a
    /// deleted one (M4-40). `None` in a record made before that was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<kenari_core::childkeys::ChildStore>,
}

fn is_false(b: &bool) -> bool {
    !*b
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

/// What a place holding the key is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretKind {
    /// A file the harness reads the key from, declared by the plan.
    #[default]
    File,
    /// A backup kenari took of such a file while it held the key. `kenari remove` and
    /// `kenari logout` delete these.
    Backup,
}

impl SecretKind {
    fn is_file(&self) -> bool {
        *self == SecretKind::File
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretCopyRecord {
    pub path: PathBuf,
    pub description: String,
    #[serde(default, skip_serializing_if = "SecretKind::is_file")]
    pub kind: SecretKind,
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
        /// Directories kenari made to hold it, outermost first. `remove` takes the empty
        /// ones away, so HOME is as it was.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dirs: Vec<PathBuf>,
    },
    /// Keys kenari set inside a shared file.
    Patch {
        path: PathBuf,
        format: Format,
        applied: Applied,
        /// Keys of `applied` the app rewrites in normal use (the plan's `volatile`): a
        /// change to one is not drift (M4-1).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        volatile: Vec<String>,
        /// Hash of the file before kenari touched it (`None`: it did not exist).
        pre_sha256: Option<String>,
        /// Hash of the file right after kenari wrote it. Equal to the current hash means
        /// no drift without parsing anything.
        post_sha256: String,
        /// kenari created the file, so it is deleted again when nothing else is in it.
        created: bool,
        /// The file's mode before kenari first wrote it, and the mode it wrote (a key
        /// copy is private). `remove` gives the first back while the file still has the
        /// second: a mode the person changed since is theirs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_mode: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        post_mode: Option<u32>,
        /// As for an owned file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dirs: Vec<PathBuf>,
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
    /// manifest. A corrupt one is an error: silently starting over would orphan every file
    /// kenari owns. A newer one is returned as it is and cannot be written ([`Manifest::ensure_writable`]).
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
        Ok(manifest)
    }

    /// Whether this build may change the manifest. One written by a newer kenari is
    /// read-only to it: saving would drop whatever the newer build added.
    pub fn ensure_writable(&self, paths: &Paths) -> Result<()> {
        if self.version > MANIFEST_VERSION {
            return Err(Error::File {
                path: paths.manifest_file(),
                message: format!(
                    "was written by a newer kenari (manifest version {}, this build understands {MANIFEST_VERSION}), so this build only reads it and will not change it. Update kenari: kenari update",
                    self.version
                ),
            });
        }
        Ok(())
    }

    /// Whether a save would be refused, found out before anything is changed: a
    /// transaction that fails at its last step leaves the machine half done. The same
    /// two refusals `fsx::write_atomic` makes.
    fn check_destination(paths: &Paths) -> Result<()> {
        let file = paths.manifest_file();
        match std::fs::symlink_metadata(&file) {
            Ok(meta) if meta.file_type().is_symlink() => Err(file_err(
                &file,
                "is a symlink, so kenari cannot save its record of what it changed. Replace it with a regular file (or delete it if it is empty), then run the command again",
            )),
            Ok(meta) if meta.is_dir() => Err(file_err(
                &file,
                "is a directory, so kenari cannot save its record of what it changed. Move it away, then run the command again",
            )),
            Ok(_) => fsx::ensure_private_dir(&paths.state),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fsx::ensure_private_dir(&paths.state)
            }
            Err(e) => Err(store::io_err(&file, "inspect it", &e)),
        }
    }

    fn write(&self, paths: &Paths) -> Result<()> {
        #[cfg(test)]
        if fault::should_fail(self) {
            return Err(Error::msg("injected manifest save failure"));
        }
        let mut json = serde_json::to_string_pretty(self)
            .map_err(|e| Error::msg(format!("cannot encode the manifest: {e}")))?;
        json.push('\n');
        fsx::write_atomic(&paths.manifest_file(), json.as_bytes(), Mode::Private)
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
        // Before the first change, not at the last one.
        Manifest::check_destination(paths)?;
        // Read after locking, or another process's write between the two is lost.
        let mut manifest = Manifest::read(paths)?;
        manifest.ensure_writable(paths)?;
        // Whatever it was, what this build saves is read as this version from now on.
        manifest.version = MANIFEST_VERSION;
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

/// A test-only way to make a save fail, for the failures a real disk produces only at
/// bad moments: a full disk after the files were already changed (N4).
#[cfg(test)]
pub(crate) mod fault {
    use super::Manifest;
    use std::cell::RefCell;

    type Rule = Box<dyn Fn(&Manifest) -> bool>;

    thread_local! {
        static RULE: RefCell<Option<Rule>> = const { RefCell::new(None) };
    }

    /// Fail every save of a manifest for which `rule` is true, on this thread.
    pub(crate) fn fail_saves_where(rule: impl Fn(&Manifest) -> bool + 'static) {
        RULE.with(|r| *r.borrow_mut() = Some(Box::new(rule)));
    }

    pub(crate) fn clear() {
        RULE.with(|r| *r.borrow_mut() = None);
    }

    pub(super) fn should_fail(manifest: &Manifest) -> bool {
        RULE.with(|r| r.borrow().as_ref().is_some_and(|rule| rule(manifest)))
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
                        dirs: vec![],
                    },
                    OpRecord::Patch {
                        path: "/h/.config/zed/settings.json".into(),
                        format: Format::Jsonc,
                        applied: Applied {
                            changes: vec![Change {
                                pointer: "/x".into(),
                                previous: None,
                                previous_raw: None,
                                written: json!({"a": 1}),
                                created_parent: false,
                                element: None,
                                parent_raw: None,
                            }],
                        },
                        volatile: vec!["/x/a".into()],
                        pre_sha256: None,
                        post_sha256: "cd".into(),
                        created: true,
                        pre_mode: Some(0o644),
                        post_mode: Some(0o600),
                        dirs: vec!["/h/.config/zed".into()],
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
                secret_copies: vec![
                    SecretCopyRecord {
                        path: "/h/.config/a.json".into(),
                        description: "key".into(),
                        kind: SecretKind::File,
                    },
                    SecretCopyRecord {
                        path: "/s/backups/a.json-1234abcd/0000000000000001.bak".into(),
                        description: "backup of a.json".into(),
                        kind: SecretKind::Backup,
                    },
                ],
                removing: false,
                undo_started: false,
                key_kind: None,
                placement: None,
                key_fp: None,
                held: vec![],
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

    // M4-28: a manifest newer than this build is read-only to it. Reading is safe (every
    // field this build knows is still there); writing would drop what a newer build added.
    #[test]
    fn a_manifest_newer_than_this_build_can_be_read_but_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        std::fs::create_dir_all(&paths.state).unwrap();
        let text = r#"{"version":99,"harnesses":{},"from_the_future":true}"#;
        std::fs::write(paths.manifest_file(), text).unwrap();
        let manifest = Manifest::read(&paths).unwrap();
        assert_eq!(manifest.version, 99);
        let refused = |e: kenari_core::Error| {
            let e = e.to_string();
            assert!(e.contains("newer kenari"), "{e}");
            assert!(e.contains("Update kenari"), "{e}");
        };
        refused(manifest.ensure_writable(&paths).unwrap_err());
        refused(LockedManifest::open(&paths, Duration::from_secs(1)).unwrap_err());
        assert_eq!(
            std::fs::read_to_string(paths.manifest_file()).unwrap(),
            text,
            "never rewritten"
        );
    }

    #[test]
    fn the_version_is_bumped_for_the_records_an_older_kenari_would_drop() {
        assert_eq!(MANIFEST_VERSION, 2);
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        Manifest::default().write(&paths).unwrap();
        let on_disk = std::fs::read_to_string(paths.manifest_file()).unwrap();
        assert!(on_disk.contains("\"version\": 2"), "{on_disk}");
        // An M3 build understands version 1 only, so it refuses this one instead of
        // saving it back without the children and pending revokes.
        std::fs::write(paths.manifest_file(), r#"{"version":1,"harnesses":{}}"#).unwrap();
        assert_eq!(Manifest::read(&paths).unwrap().version, 1);
        let locked = LockedManifest::open(&paths, Duration::from_secs(1)).unwrap();
        locked.save(&paths).unwrap();
        drop(locked);
        assert_eq!(
            Manifest::read(&paths).unwrap().version,
            2,
            "what this build saves is marked as this build's"
        );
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

    #[test]
    fn a_record_without_a_kind_is_a_plain_file_copy() {
        let old: SecretCopyRecord =
            serde_json::from_str(r#"{"path":"/a","description":"d"}"#).unwrap();
        assert_eq!(old.kind, SecretKind::File);
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("kind"), "files stay as they were: {text}");
        let backup = SecretCopyRecord {
            kind: SecretKind::Backup,
            ..old
        };
        assert!(serde_json::to_string(&backup)
            .unwrap()
            .contains(r#""kind":"backup""#));
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_that_cannot_be_saved_stops_the_run_before_it_starts() {
        // Astra exec 10: a manifest that is a symlink reads fine and refuses to save, so
        // the refusal used to come after the changes. Now it comes from `open`.
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        std::fs::create_dir_all(&paths.state).unwrap();
        let real = dir.path().join("real.json");
        std::fs::write(&real, r#"{"version":1,"harnesses":{}}"#).unwrap();
        std::os::unix::fs::symlink(&real, paths.manifest_file()).unwrap();
        let err = LockedManifest::open(&paths, Duration::from_millis(200)).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("symlink") && text.contains("run the command again"),
            "{text}"
        );

        std::fs::remove_file(paths.manifest_file()).unwrap();
        std::fs::create_dir(paths.manifest_file()).unwrap();
        let err = LockedManifest::open(&paths, Duration::from_millis(200)).unwrap_err();
        assert!(err.to_string().contains("directory"), "{err}");
    }
}
