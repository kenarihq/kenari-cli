//! Applies an [`InstallPlan`]: `install`, `sync` and `remove`. DESIGN.md §5.6 and §8.
//!
//! Every change happens in three steps so nothing is half done:
//!
//! 1. **Prepare** (`prepare.rs`), with no side effects. Read each target, check
//!    ownership and drift, compute the exact bytes to write and the manifest record that
//!    undoes them. Any refusal (a file kenari does not own, a value the user changed, a
//!    key where it must not go) stops here, before anything is touched. `--dry-run` stops
//!    here too. So does a manifest that could not be saved.
//! 2. **Apply**, under the manifest lock and a lock per file. Each write takes a backup
//!    first. If an op fails, everything already done is put back, but only where the file
//!    still holds what kenari wrote: a version the user or the app saved in the meantime
//!    is left alone and reported (R12), and a file that was deleted meanwhile is not
//!    recreated (R23). A backup that such a report points to is kept, even when it holds
//!    the key, and tracked so `logout` still finds it.
//! 3. **Record**: the manifest is saved only after every op succeeded.
//!
//! `remove` is the other way round (R26): write-ahead. The harness record is marked
//! `removing` and saved before the first undo, and each completed undo is saved as it
//! happens, so a failure at any point (an undo that fails, a manifest that cannot be
//! saved at the end) leaves a record that says exactly what is left. Running `remove`
//! again resumes it, and an undo that was done but not yet saved is recognised as done:
//! a file that is already back to the user's values, whatever else was edited in it
//! since, and an undo command that the record says was started, which is never run a
//! second time (N4). A backup taken by an undo whose checkpoint then cannot be saved is
//! deleted rather than left unrecorded (G2). `install` and `sync` refuse a harness in
//! that state.
//!
//! Re-applying over an existing record (`sync`, or `install` run twice) first reverts
//! the old patch against the file and applies the new one on top, so the recorded
//! "previous values" stay the user's originals, not kenari's earlier output, and an
//! unchanged plan rewrites identical bytes (a no-op).
//!
//! The key is written only into files a plan declares as plain-text copies, which are
//! always mode 0600. It is never on a command line or in a link (R1, R22: not the
//! placeholder, the literal key or anything key-shaped) and never in the manifest (R2,
//! R20). Backups that hold a key-shaped string are tracked as secret copies, declared
//! or not, and purged by `kenari remove` and `kenari logout`; one that cannot be deleted
//! stays recorded (`pending_purge`) and is retried.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kenari_core::childkeys::KeyKind;
use kenari_core::fsx::{self, Mode};
use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use kenari_edit::{Applied, Drift, EditError};
use kenari_plan::{Edit, Format, InstallPlan, Notice};
use serde::Serialize;
use serde_json::Value;

use crate::manifest::{
    HarnessRecord, HeldKey, LockedManifest, Manifest, OpRecord, SecretCopyRecord, SecretKind,
    UndoRecord,
};
use crate::store::{self, file_err};

pub(crate) mod held;
mod prepare;
mod run;
mod secret;

pub use held::{store_name as held_key_name, Held, HeldStore};

use prepare::{
    prepare_step, prepare_steps, prepare_undo, secret_copies_for, secret_paths, validate_plan,
    Cleanup, FileStep, Prep, Step,
};
pub(crate) use run::Machine;
use run::{open_url, run_checked, show_undo};
pub use secret::KEY_MASK;
use secret::{holds_key, redact};

#[derive(Debug, Clone)]
pub struct InstallOpts {
    /// Compute and report everything, write nothing, run nothing.
    pub dry_run: bool,
    /// The user consented to plain-text key copies (DESIGN.md §8).
    pub allow_literal_key: bool,
    /// Overwrite or remove things the user changed after kenari wrote them. A backup
    /// is still taken.
    pub force: bool,
    /// Open `OpenUrl` ops in a browser. When false (or when there is no browser) the
    /// URL is only reported.
    pub open_browser: bool,
    pub lock_timeout: Duration,
    /// Whose key the plan writes, recorded with the harness (docs/m4-spec.md D1). `None`
    /// keeps what an earlier run recorded.
    pub key_kind: Option<KeyKind>,
    /// How the target holds it (`literal`, `paste`, `env:<VARIABLE>`), recorded the same way.
    pub placement: Option<String>,
    /// Where a key the person already had in a slot kenari replaces is kept (M4-13).
    pub held: HeldStore,
}

impl Default for InstallOpts {
    fn default() -> Self {
        InstallOpts {
            dry_run: false,
            allow_literal_key: false,
            force: false,
            open_browser: true,
            lock_timeout: Duration::from_secs(10),
            key_kind: None,
            placement: None,
            held: HeldStore::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Created,
    Updated,
    Unchanged,
    Removed,
    /// A harness command ran (or would run, in a dry run).
    Ran,
    /// An undo command ran.
    Undone,
    Opened,
    /// A link kenari could not open and only reports.
    Printed,
}

#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub action: Action,
    /// A path, or a redacted command or URL.
    pub target: String,
    /// Unified diff for file changes (key redacted), or command output.
    pub detail: Option<String>,
}

/// What an install, sync or remove did, or in a dry run would do.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub harness: String,
    pub dry_run: bool,
    pub changes: Vec<Change>,
    /// Manual steps to show the user, from `Instruct` ops.
    pub steps: Vec<String>,
    pub notices: Vec<Notice>,
    pub warnings: Vec<String>,
}

impl Report {
    fn new(harness: &str, dry_run: bool) -> Report {
        Report {
            harness: harness.to_string(),
            dry_run,
            changes: vec![],
            steps: vec![],
            notices: vec![],
            warnings: vec![],
        }
    }

    /// Whether anything on disk differs (or would differ) afterwards.
    pub fn changed(&self) -> bool {
        self.changes
            .iter()
            .any(|c| !matches!(c.action, Action::Unchanged | Action::Printed))
    }
}

// ---------------------------------------------------------------------------------
// Editing seam
// ---------------------------------------------------------------------------------

/// The four `kenari-edit` entry points the executor uses, behind a trait so a test can
/// inject a failure the real editor never produces. The tests that matter use
/// [`KenariEdit`].
pub(crate) trait Editor {
    fn apply(
        &self,
        format: Format,
        text: &str,
        edits: &[Edit],
    ) -> std::result::Result<(String, Applied), EditError>;
    fn revert(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
    ) -> std::result::Result<String, EditError>;
    /// `volatile`: pointers of keys the app rewrites in normal use, left out (M4-1).
    fn drifted(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
        volatile: &[String],
    ) -> std::result::Result<Vec<Drift>, EditError>;
    fn parse(&self, format: Format, text: &str) -> std::result::Result<Value, EditError>;
}

pub(crate) struct KenariEdit;

impl Editor for KenariEdit {
    fn apply(
        &self,
        format: Format,
        text: &str,
        edits: &[Edit],
    ) -> std::result::Result<(String, Applied), EditError> {
        kenari_edit::apply(format, text, edits)
    }
    fn revert(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
    ) -> std::result::Result<String, EditError> {
        kenari_edit::revert(format, text, applied)
    }
    fn drifted(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
        volatile: &[String],
    ) -> std::result::Result<Vec<Drift>, EditError> {
        kenari_edit::drifted_with(format, text, applied, volatile)
    }
    fn parse(&self, format: Format, text: &str) -> std::result::Result<Value, EditError> {
        kenari_edit::parse(format, text)
    }
}

/// An editor failure as a file error. Redacted: a parser message can quote the file.
fn edit_err(path: &Path, e: EditError) -> Error {
    file_err(
        path,
        format!(
            "{}. Fix the file by hand, then run kenari again",
            redact(&e.to_string(), "")
        ),
    )
}

// ---------------------------------------------------------------------------------
// Diffs
// ---------------------------------------------------------------------------------

fn unified_diff(path: &Path, before: Option<&[u8]>, after: &[u8], key: &str) -> String {
    let before_text = match before {
        None => Some(""),
        Some(bytes) => std::str::from_utf8(bytes).ok(),
    };
    let (Some(before_text), Ok(after_text)) = (before_text, std::str::from_utf8(after)) else {
        return "(binary content)".to_string();
    };
    let shown = path.display().to_string();
    let old_name = if before.is_none() {
        "/dev/null".to_string()
    } else {
        format!("a/{shown}")
    };
    let diff = similar::TextDiff::from_lines(before_text, after_text);
    let text = diff
        .unified_diff()
        .context_radius(3)
        .header(&old_name, &format!("b/{shown}"))
        .to_string();
    redact(&text, key)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------------
// The transaction
// ---------------------------------------------------------------------------------

/// What a transaction did that a rollback must undo, in order.
enum Done {
    /// A file was written. `after` is its hash: a rollback only touches the file while it
    /// still holds exactly that.
    File {
        path: PathBuf,
        before: Option<Vec<u8>>,
        before_mode: Option<u32>,
        after: String,
        /// Directories the write made to hold it, outermost first (M4-27): a rollback takes
        /// them away again while they are empty.
        made_dirs: Vec<PathBuf>,
    },
    /// A stale file was deleted.
    Deleted {
        path: PathBuf,
        before: Vec<u8>,
        before_mode: Option<u32>,
    },
    /// A stale patch was reverted in place.
    Rewrote {
        path: PathBuf,
        before: Vec<u8>,
        before_mode: Option<u32>,
        after: String,
    },
    Run {
        shown: String,
        undo: Option<UndoRecord>,
    },
    /// An undo command ran. It cannot be taken back.
    Undid { shown: String },
}

/// A backup that holds a key, and the file it was taken from.
struct KeyBackup {
    backup: PathBuf,
    of: PathBuf,
}

/// Everything a run changes, with the means to put it back. Holds the locks' worth of
/// context so each operation needs few arguments.
struct Tx<'a> {
    paths: &'a Paths,
    opts: &'a InstallOpts,
    machine: &'a Machine,
    key: &'a str,
    done: Vec<Done>,
    /// Backups taken during this run that hold a key-shaped string, whatever the plan
    /// declared (R2, R20).
    key_backups: Vec<KeyBackup>,
}

fn changed_meanwhile(path: &Path) -> Error {
    file_err(
        path,
        "changed while kenari was working on it. Nothing was lost; run kenari again",
    )
}

/// What a rollback left behind.
struct Rollback {
    /// What it could not put back, for the user.
    problems: Vec<String>,
    /// Backups that hold a key and still exist: they are the copy a failed restore
    /// points the user to, or they could not be deleted. They must be tracked (R20,
    /// R23).
    retained: Vec<PathBuf>,
}

impl<'a> Tx<'a> {
    fn new(paths: &'a Paths, opts: &'a InstallOpts, machine: &'a Machine, key: &'a str) -> Tx<'a> {
        Tx {
            paths,
            opts,
            machine,
            key,
            done: Vec::new(),
            key_backups: Vec::new(),
        }
    }

    /// Copy `path` (which holds `content`) into the backups. One that holds a key goes
    /// on the list `remove` and `logout` purge, whether or not the plan declared `path`
    /// a place for the key: a file the user already had a key in is no less secret.
    fn backup(&mut self, path: &Path, content: &[u8]) -> Result<()> {
        if let Some(copy) = store::backup(self.paths, path)? {
            if holds_key(content) {
                self.key_backups.push(KeyBackup {
                    backup: copy,
                    of: path.to_path_buf(),
                });
            }
        }
        Ok(())
    }

    /// Write one file under its lock, after re-checking that nobody changed it since it
    /// was prepared.
    fn write_file(&mut self, step: &FileStep) -> Result<()> {
        let _lock = store::lock(self.paths, &step.path, self.opts.lock_timeout)?;
        if store::read_optional(&step.path)? != step.before {
            return Err(changed_meanwhile(&step.path));
        }
        if let Some(before) = &step.before {
            self.backup(&step.path, before)?;
        }
        let made_dirs = store::missing_dirs(&step.path);
        let written = fsx::write_atomic(&step.path, &step.after, step.mode);
        if written.is_err() {
            // A write that fails half way may still have made the directories.
            store::remove_empty_dirs(&made_dirs);
        }
        written?;
        self.done.push(Done::File {
            path: step.path.clone(),
            before: step.before.clone(),
            before_mode: step.before_mode,
            after: store::hash_bytes(&step.after),
            made_dirs,
        });
        Ok(())
    }

    fn delete_file(&mut self, path: &Path, expected: &[u8]) -> Result<()> {
        let _lock = store::lock(self.paths, path, self.opts.lock_timeout)?;
        match store::read_optional(path)? {
            None => return Ok(()),
            Some(now) if now != expected => return Err(changed_meanwhile(path)),
            Some(_) => {}
        }
        let mode = store::existing_mode(path);
        self.backup(path, expected)?;
        store::remove_file(path)?;
        self.done.push(Done::Deleted {
            path: path.to_path_buf(),
            before: expected.to_vec(),
            before_mode: mode,
        });
        Ok(())
    }

    fn rewrite_file(
        &mut self,
        path: &Path,
        before: &[u8],
        after: &[u8],
        restore_mode: Option<(u32, u32)>,
    ) -> Result<()> {
        let _lock = store::lock(self.paths, path, self.opts.lock_timeout)?;
        if store::read_optional(path)?.as_deref() != Some(before) {
            return Err(changed_meanwhile(path));
        }
        let mode = store::existing_mode(path);
        self.backup(path, before)?;
        // The mode the file had before kenari made it private is given back, but only if
        // it still has the one kenari left: a mode the person set since is theirs.
        let write_mode = match restore_mode {
            Some((left, original)) if mode == Some(left) => Mode::Exact(original),
            _ => Mode::Keep { new: 0o644 },
        };
        fsx::write_atomic(path, after, write_mode)?;
        self.done.push(Done::Rewrote {
            path: path.to_path_buf(),
            before: before.to_vec(),
            before_mode: mode,
            after: store::hash_bytes(after),
        });
        Ok(())
    }

    fn apply_steps(&mut self, steps: &[Step], report: &mut Report) -> Result<()> {
        for step in steps {
            match step {
                Step::File(f) => {
                    let existed = f.before.is_some();
                    if f.before.as_deref() == Some(f.after.as_slice()) {
                        // Nothing to write, but a key copy that is too open is repaired.
                        if f.secret {
                            store::ensure_mode(&f.path, crate::store::PRIVATE_FILE_MODE)?;
                        }
                        report.changes.push(Change {
                            action: Action::Unchanged,
                            target: f.path.display().to_string(),
                            detail: None,
                        });
                        continue;
                    }
                    self.write_file(f)?;
                    report.changes.push(Change {
                        action: if existed {
                            Action::Updated
                        } else {
                            Action::Created
                        },
                        target: f.path.display().to_string(),
                        detail: Some(unified_diff(
                            &f.path,
                            f.before.as_deref(),
                            &f.after,
                            self.key,
                        )),
                    });
                }
                Step::Run(r) => {
                    let output =
                        run_checked(self.machine, &r.program, &r.args, &r.display, self.key)?;
                    self.done.push(Done::Run {
                        shown: r.display.clone(),
                        undo: r.undo.clone(),
                    });
                    report.changes.push(Change {
                        action: Action::Ran,
                        target: r.display.clone(),
                        detail: (!output.is_empty()).then_some(output),
                    });
                }
                Step::Open { .. } => {}
                Step::Instruct(steps) => report.steps.extend(steps.iter().cloned()),
            }
        }
        Ok(())
    }

    fn perform_cleanup(&mut self, cleanup: &Cleanup, report: &mut Report) -> Result<()> {
        match cleanup {
            Cleanup::Delete { path, before, dirs } => {
                self.delete_file(path, before)?;
                store::remove_empty_dirs(dirs);
                report.changes.push(Change {
                    action: Action::Removed,
                    target: path.display().to_string(),
                    detail: None,
                });
            }
            Cleanup::Rewrite {
                path,
                before,
                after,
                restore_mode,
            } => {
                if before != after {
                    self.rewrite_file(path, before, after, *restore_mode)?;
                }
                report.changes.push(Change {
                    action: Action::Updated,
                    target: path.display().to_string(),
                    detail: Some(unified_diff(path, Some(before), after, self.key)),
                });
            }
            Cleanup::Undo { command } => {
                let shown = show_undo(command);
                let output = run_checked(
                    self.machine,
                    &command.program,
                    &command.args,
                    &shown,
                    self.key,
                )?;
                self.done.push(Done::Undid {
                    shown: shown.clone(),
                });
                report.changes.push(Change {
                    action: Action::Undone,
                    target: shown,
                    detail: (!output.is_empty()).then_some(output),
                });
            }
            Cleanup::Keep { warning, .. } => report.warnings.push(warning.clone()),
            Cleanup::Forget { warning } => report.warnings.extend(warning.clone()),
        }
        Ok(())
    }

    /// Put back what was done, newest first, and give up the key-bearing backups taken
    /// along the way (what they hold is on disk again). A file that could not be put
    /// back keeps its backups: the error points the user to them (R23).
    fn rollback(&mut self) -> Rollback {
        let mut problems = Vec::new();
        let mut not_restored: HashSet<PathBuf> = HashSet::new();
        for item in std::mem::take(&mut self.done).into_iter().rev() {
            let (file, result) = match item {
                Done::File {
                    path,
                    before,
                    before_mode,
                    after,
                    made_dirs,
                } => {
                    let result =
                        self.restore(&path, Expect::Hash(after), before.as_deref(), before_mode);
                    // Only once the file is gone: a directory that still holds anything is
                    // somebody's now.
                    if result.is_ok() && before.is_none() {
                        store::remove_empty_dirs(&made_dirs);
                    }
                    (Some(path), result)
                }
                Done::Rewrote {
                    path,
                    before,
                    before_mode,
                    after,
                } => {
                    let result =
                        self.restore(&path, Expect::Hash(after), Some(&before), before_mode);
                    (Some(path), result)
                }
                Done::Deleted {
                    path,
                    before,
                    before_mode,
                } => {
                    let result = self.restore(&path, Expect::Absent, Some(&before), before_mode);
                    (Some(path), result)
                }
                Done::Run {
                    shown,
                    undo: Some(undo),
                } => (
                    None,
                    run_checked(
                        self.machine,
                        &undo.program,
                        &undo.args,
                        &show_undo(&undo),
                        self.key,
                    )
                    .map(|_| ())
                    .map_err(|e| format!("could not undo `{shown}`: {e}")),
                ),
                Done::Run { shown, undo: None } => (
                    None,
                    Err(format!("`{shown}` has no undo, so it stays in effect")),
                ),
                Done::Undid { shown } => (
                    None,
                    Err(format!(
                        "`{shown}` already ran and cannot be run again, so what it undid stays undone"
                    )),
                ),
            };
            if let Err(problem) = result {
                problems.push(problem);
                not_restored.extend(file);
            }
        }
        let mut retained = Vec::new();
        for kept in std::mem::take(&mut self.key_backups) {
            if not_restored.contains(&kept.of) {
                retained.push(kept.backup);
            } else if let Err(e) = store::remove_file(&kept.backup) {
                problems.push(purge_failure(&kept.backup, &e));
                retained.push(kept.backup);
            }
        }
        Rollback { problems, retained }
    }

    /// Put `path` back to `before`, but only if it still is what this run left: a file
    /// someone saved in the meantime is not ours to overwrite (R12).
    fn restore(
        &self,
        path: &Path,
        expect: Expect,
        before: Option<&[u8]>,
        before_mode: Option<u32>,
    ) -> std::result::Result<(), String> {
        let describe = |e: Error| format!("could not restore {} ({e})", path.display());
        let _lock = store::lock(self.paths, path, self.opts.lock_timeout).map_err(describe)?;
        let current = store::read_optional(path).map_err(describe)?;
        let diverged = match (&current, &expect) {
            (Some(now), Expect::Hash(hash)) => store::hash_bytes(now) != *hash,
            (Some(_), Expect::Absent) => true,
            // Deleted since kenari wrote it: putting the file back would undo the
            // deletion (R23). A file kenari created and nobody wants is already as it
            // was before.
            (None, Expect::Hash(_)) => before.is_some(),
            (None, Expect::Absent) => false,
        };
        if diverged {
            let what = if current.is_none() {
                "was deleted after kenari wrote it, so kenari did not put it back"
            } else {
                "was changed after kenari wrote it, so kenari left your version as it is"
            };
            return Err(format!(
                "{} {what}. The copy from before kenari touched it is in {}",
                path.display(),
                self.paths.backups_dir().display()
            ));
        }
        match before {
            Some(bytes) => fsx::write_atomic(
                path,
                bytes,
                before_mode.map_or(Mode::Keep { new: 0o644 }, Mode::Exact),
            ),
            None if current.is_some() => store::remove_file(path).map(|_| ()),
            None => Ok(()),
        }
        .map_err(describe)
    }
}

enum Expect {
    /// The file must still hash to this.
    Hash(String),
    /// The file must still be missing.
    Absent,
}

/// The line for a backup that holds the key and could not be deleted.
fn purge_failure(file: &Path, e: &Error) -> String {
    format!(
        "could not delete a backup that holds your key ({e}). Delete it by hand: {}",
        file.display()
    )
}

/// Delete `files`, which hold the key. Missing ones are already done. Returns the ones
/// that could not go, with why.
fn purge_files(files: &[PathBuf]) -> Vec<(PathBuf, Error)> {
    files
        .iter()
        .filter_map(|file| store::remove_file(file).err().map(|e| (file.clone(), e)))
        .collect()
}

fn backup_record(path: PathBuf, description: &str) -> SecretCopyRecord {
    SecretCopyRecord {
        path,
        description: description.to_string(),
        kind: SecretKind::Backup,
    }
}

/// Track `paths` as backups that hold the key and are still to be purged. They outlive
/// any harness record (R20).
fn add_pending_purge(manifest: &mut Manifest, paths: impl IntoIterator<Item = PathBuf>) {
    for path in paths {
        if !manifest.pending_purge.iter().any(|c| c.path == path) {
            manifest.pending_purge.push(backup_record(
                path,
                "a backup that holds your key and still has to be deleted",
            ));
        }
    }
}

/// Retry the backups an earlier run could not delete. Returns what is gone and what
/// still is not; the latter stay recorded.
fn retry_pending_purge(manifest: &mut Manifest) -> (Vec<PathBuf>, Vec<(PathBuf, Error)>) {
    let mut gone = Vec::new();
    let mut failed = Vec::new();
    for copy in std::mem::take(&mut manifest.pending_purge) {
        match store::remove_file(&copy.path) {
            Ok(_) => gone.push(copy.path),
            Err(e) => {
                failed.push((copy.path.clone(), e));
                manifest.pending_purge.push(copy);
            }
        }
    }
    (gone, failed)
}

fn finish_failure(error: Error, problems: Vec<String>, had_work: bool) -> Error {
    let mut text = error.to_string();
    if problems.is_empty() {
        if had_work {
            text.push_str("\nkenari put back everything it had already changed.");
        }
    } else {
        text.push_str("\nkenari put back what it could. These need your attention:");
        for p in problems {
            text.push_str(&format!("\n  - {p}"));
        }
    }
    Error::Message(text)
}

/// Describe a cleanup without performing it (dry run).
fn preview_cleanup(key: &str, cleanup: &Cleanup, report: &mut Report) {
    match cleanup {
        Cleanup::Delete { path, .. } => report.changes.push(Change {
            action: Action::Removed,
            target: path.display().to_string(),
            detail: None,
        }),
        Cleanup::Rewrite {
            path,
            before,
            after,
            ..
        } => report.changes.push(Change {
            action: if before == after {
                Action::Unchanged
            } else {
                Action::Updated
            },
            target: path.display().to_string(),
            detail: (before != after).then(|| unified_diff(path, Some(before), after, key)),
        }),
        Cleanup::Undo { command } => report.changes.push(Change {
            action: Action::Undone,
            target: show_undo(command),
            detail: None,
        }),
        Cleanup::Keep { warning, .. } => report.warnings.push(warning.clone()),
        Cleanup::Forget { warning } => report.warnings.extend(warning.clone()),
    }
}

// ---------------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------------

/// Apply `plan` for `harness_id`: first install or re-apply (idempotent). `key` is the
/// Kenari key, substituted only where the plan declares a plain-text copy.
pub fn install(
    harness_id: &str,
    plan: &InstallPlan,
    key: &str,
    paths: &Paths,
    opts: &InstallOpts,
) -> Result<Report> {
    let machine = Machine::process(paths);
    apply_plan(
        &KenariEdit,
        &machine,
        harness_id,
        plan,
        key,
        paths,
        opts,
        false,
    )
}

/// Re-apply a fresh plan over what `install` recorded: new values replace old ones,
/// ops the new plan no longer has are undone, and a changed key is rewritten. Errors
/// when the harness was never installed.
pub fn sync(
    harness_id: &str,
    plan: &InstallPlan,
    key: &str,
    paths: &Paths,
    opts: &InstallOpts,
) -> Result<Report> {
    let machine = Machine::process(paths);
    apply_plan(
        &KenariEdit,
        &machine,
        harness_id,
        plan,
        key,
        paths,
        opts,
        true,
    )
}

/// Undo what `install` did for `harness_id`, using only the manifest.
pub fn remove(harness_id: &str, paths: &Paths, opts: &InstallOpts) -> Result<Report> {
    let machine = Machine::process(paths);
    remove_with(&KenariEdit, &machine, harness_id, paths, opts)
}

/// What [`purge_key_backups`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Purged {
    /// Backups that held the key and are gone.
    pub removed: Vec<PathBuf>,
    /// Backups that could not be deleted, with why. They stay recorded.
    pub failed: Vec<(PathBuf, String)>,
}

/// Delete every backup kenari recorded as holding the key, for every harness and the
/// ones still pending from earlier runs, and drop the records. Run by `kenari logout`:
/// the files a harness reads the key from are the user's to clear (they are listed on
/// logout), but kenari's own copies of them are not.
pub fn purge_key_backups(paths: &Paths, opts: &InstallOpts) -> Result<Purged> {
    // Nothing recorded, nothing to lock: a logout on a machine that never ran a setup
    // must not create kenari's state directory.
    let manifest = Manifest::read(paths)?;
    let has_backups = !manifest.pending_purge.is_empty()
        || manifest.harnesses.values().any(|record| {
            record
                .secret_copies
                .iter()
                .any(|c| c.kind == SecretKind::Backup)
        });
    if !has_backups {
        return Ok(Purged::default());
    }
    let mut locked = LockedManifest::open(paths, opts.lock_timeout)?;
    let mut out = Purged::default();
    for record in locked.manifest_mut().harnesses.values_mut() {
        let mut kept = Vec::new();
        for copy in std::mem::take(&mut record.secret_copies) {
            if copy.kind != SecretKind::Backup {
                kept.push(copy);
                continue;
            }
            match store::remove_file(&copy.path) {
                Ok(_) => out.removed.push(copy.path),
                Err(e) => {
                    out.failed.push((copy.path.clone(), e.to_string()));
                    kept.push(copy);
                }
            }
        }
        record.secret_copies = kept;
    }
    let (gone, failed) = retry_pending_purge(locked.manifest_mut());
    out.removed.extend(gone);
    out.failed
        .extend(failed.into_iter().map(|(path, e)| (path, e.to_string())));
    if !out.removed.is_empty() {
        locked.save(paths)?;
    }
    Ok(out)
}

/// The values inside kenari's keys of a patched file that are not what kenari wrote, as
/// pointers. The key rotation of a `sync` is not drift, so this needs no key. For `inspect`.
pub(crate) fn patch_drifts(
    manifest: &Manifest,
    harness_id: &str,
    path: &Path,
    format: Format,
    text: &str,
    applied: &Applied,
    volatile: &[String],
) -> Result<Vec<String>> {
    let prep = Prep {
        harness: harness_id,
        key: "",
        manifest,
        editor: &KenariEdit,
        force: false,
        enforce_ownership: true,
        secret_paths: secret_paths(&[], manifest.harnesses.get(harness_id)),
        resuming: false,
        held: &Held::none(),
    };
    let scan = prepare::scan_drifts(&prep, format, text, applied, volatile, path)?;
    Ok(scan.drifts.into_iter().map(|d| d.pointer).collect())
}

/// Everything `install` would do, computed without side effects. Used by
/// `describe_install`, which has no manifest to check ownership against.
pub(crate) fn preview(
    editor: &dyn Editor,
    plan: &InstallPlan,
) -> Vec<std::result::Result<Report, Error>> {
    let manifest = Manifest::default();
    let copies: Vec<PathBuf> = plan.secret_copies.iter().map(|c| c.path.clone()).collect();
    let prep = Prep {
        harness: "",
        key: KEY_MASK,
        manifest: &manifest,
        editor,
        force: false,
        enforce_ownership: false,
        secret_paths: secret_paths(&copies, None),
        resuming: false,
        held: &Held::none(),
    };
    plan.ops
        .iter()
        .map(|op| {
            let step = prepare_step(&prep, op)?;
            let mut report = Report::new("", true);
            describe_step(&step, KEY_MASK, &mut report);
            Ok(report)
        })
        .collect()
}

fn describe_step(step: &Step, key: &str, report: &mut Report) {
    match step {
        Step::File(f) => {
            let unchanged = f.before.as_deref() == Some(f.after.as_slice());
            report.changes.push(Change {
                action: if unchanged {
                    Action::Unchanged
                } else if f.before.is_some() {
                    Action::Updated
                } else {
                    Action::Created
                },
                target: f.path.display().to_string(),
                detail: (!unchanged)
                    .then(|| unified_diff(&f.path, f.before.as_deref(), &f.after, key)),
            });
        }
        Step::Run(r) => report.changes.push(Change {
            action: Action::Ran,
            target: r.display.clone(),
            detail: None,
        }),
        Step::Open { shown, .. } => report.changes.push(Change {
            action: Action::Printed,
            target: shown.clone(),
            detail: None,
        }),
        Step::Instruct(steps) => report.steps.extend(steps.iter().cloned()),
    }
}

/// A transaction failed: put back what can be put back, and make sure the backups that
/// hold a key and had to stay (R23) are tracked, in the manifest as it was before the
/// run, so `remove` and `logout` still find them.
fn fail_and_roll_back(
    tx: &mut Tx<'_>,
    guard: &mut held::Guard<'_>,
    locked: &mut LockedManifest,
    before_run: &Manifest,
    paths: &Paths,
    error: Error,
    had_work: bool,
) -> Error {
    let Rollback {
        mut problems,
        retained,
    } = tx.rollback();
    let stuck = guard.roll_back();
    problems.extend(track_stuck_holds(
        locked, before_run, paths, &retained, stuck,
    ));
    finish_failure(error, problems, had_work)
}

/// A run failed and is being taken back. The backups that hold a key and had to stay (R23)
/// and the held keys the run put in the store and could not delete again (M4-36) are
/// recorded in the manifest as it was before the run, so `remove`, `logout`, the retries and
/// `doctor` still find them. Returns what to tell the person.
fn track_stuck_holds(
    locked: &mut LockedManifest,
    before_run: &Manifest,
    paths: &Paths,
    retained: &[PathBuf],
    stuck: Vec<(HeldKey, Error)>,
) -> Vec<String> {
    let mut problems = Vec::new();
    if retained.is_empty() && stuck.is_empty() {
        return problems;
    }
    *locked.manifest_mut() = before_run.clone();
    add_pending_purge(locked.manifest_mut(), retained.iter().cloned());
    note_pending_release(
        locked.manifest_mut(),
        stuck.iter().map(|(key, _)| key.clone()),
    );
    if let Err(e) = locked.save(paths) {
        if !retained.is_empty() {
            let list: Vec<String> = retained.iter().map(|p| p.display().to_string()).collect();
            problems.push(format!(
                "could not record the backups that hold your key ({e}). `kenari logout` will not find them, so delete them by hand when you no longer need them: {}",
                list.join(", ")
            ));
        }
        for (key, _) in &stuck {
            problems.push(format!(
                "could not record the copy of the key you had in {} ({e}). It is in the credential store as `{}`: delete it by hand when you no longer need it",
                key.path.display(),
                held::store_name(&key.id)
            ));
        }
    } else {
        for (key, why) in &stuck {
            problems.push(release_failed(key, why));
        }
    }
    problems
}

/// What to say about a held key whose copy could not be deleted.
fn release_failed(key: &HeldKey, why: &Error) -> String {
    format!(
        "could not delete the copy of the key you had in {} ({}) from the credential store: {why}. kenari keeps a note of it, tries again with the next command, and `kenari doctor` lists it",
        key.path.display(),
        key.prefix
    )
}

/// Held keys in `were` that no record in `manifest` refers to.
fn unreferenced(were: &[HeldKey], manifest: &Manifest) -> Vec<HeldKey> {
    were.iter()
        .filter(|key| {
            !manifest
                .harnesses
                .values()
                .any(|record| record.held.iter().any(|h| h.id == key.id))
        })
        .cloned()
        .collect()
}

/// Write down, in `manifest`, the held keys about to be deleted. A key already listed is not
/// listed twice.
fn note_pending_release(manifest: &mut Manifest, keys: impl IntoIterator<Item = HeldKey>) {
    for key in keys {
        if !manifest.held_pending_release.iter().any(|k| k.id == key.id) {
            manifest.held_pending_release.push(key);
        }
    }
}

/// Delete `keys`, which the manifest in `locked` lists as pending release: the ones that go
/// are taken off the list, the ones that do not stay on it and become warnings (M4-36).
fn finish_releases(
    held: &Held,
    locked: &mut LockedManifest,
    paths: &Paths,
    keys: &[HeldKey],
    warnings: &mut Vec<String>,
) {
    let mut any = false;
    for key in keys {
        match held.release(&key.id, key.store) {
            Ok(()) => {
                locked
                    .manifest_mut()
                    .held_pending_release
                    .retain(|k| k.id != key.id);
                any = true;
            }
            Err(e) => warnings.push(release_failed(key, &e)),
        }
    }
    if any {
        // If this cannot be saved the entry stays listed, and the retry finds nothing to
        // delete and takes it off.
        let _ = locked.save(paths);
    }
}

/// Retry the held keys that could not be deleted before (M4-36): a key no record refers to
/// any more is deleted; one a record refers to again is only taken off the list. Returns
/// the ones that are still there with the reason. A manifest from a newer kenari stops it
/// before anything is deleted (M4-39).
pub fn retry_held_releases(
    paths: &Paths,
    store: HeldStore,
    lock_timeout: Duration,
) -> Result<Vec<(HeldKey, Error)>> {
    if Manifest::read(paths)?.held_pending_release.is_empty() {
        return Ok(Vec::new());
    }
    let mut locked = LockedManifest::open(paths, lock_timeout)?;
    let held = Held::open(paths, store);
    let waiting = locked.manifest().held_pending_release.clone();
    let mut left = Vec::new();
    let mut changed = false;
    for key in waiting {
        let used = locked
            .manifest()
            .harnesses
            .values()
            .any(|record| record.held.iter().any(|h| h.id == key.id));
        let outcome = if used {
            Ok(())
        } else {
            held.release(&key.id, key.store)
        };
        match outcome {
            Ok(()) => {
                locked
                    .manifest_mut()
                    .held_pending_release
                    .retain(|k| k.id != key.id);
                changed = true;
            }
            Err(e) => left.push((key, e)),
        }
    }
    if changed {
        locked.save(paths)?;
    }
    Ok(left)
}

#[allow(clippy::too_many_arguments)]
fn apply_plan(
    editor: &dyn Editor,
    machine: &Machine,
    harness_id: &str,
    plan: &InstallPlan,
    key: &str,
    paths: &Paths,
    opts: &InstallOpts,
    require_installed: bool,
) -> Result<Report> {
    let mut report = Report::new(harness_id, opts.dry_run);
    report.warnings = validate_plan(plan, key, opts)?;
    report.notices = plan.notices.clone();

    // Dry runs only read, so they do not wait for other kenari processes.
    let mut locked = if opts.dry_run {
        None
    } else {
        Some(LockedManifest::open(paths, opts.lock_timeout)?)
    };
    let manifest = match &locked {
        Some(l) => l.manifest().clone(),
        None => Manifest::read(paths)?,
    };
    if require_installed && !manifest.harnesses.contains_key(harness_id) {
        return Err(Error::msg(format!(
            "{harness_id} has no setup recorded by kenari, so there is nothing to sync. Run: kenari setup --persist {harness_id}"
        )));
    }
    if manifest
        .harnesses
        .get(harness_id)
        .is_some_and(|record| record.removing)
    {
        return Err(Error::msg(format!(
            "an earlier `kenari remove {harness_id}` stopped before it finished, so {harness_id} is half removed. Run `kenari remove {harness_id}` again to finish it, then run this again"
        )));
    }
    let declared: Vec<PathBuf> = plan.secret_copies.iter().map(|c| c.path.clone()).collect();
    let previous = manifest.harnesses.get(harness_id);
    let secrets = secret_paths(&declared, previous);
    let held = Held::open(paths, opts.held);
    let prep = Prep {
        harness: harness_id,
        key,
        manifest: &manifest,
        editor,
        force: opts.force,
        enforce_ownership: true,
        secret_paths: secrets.clone(),
        resuming: false,
        held: &held,
    };
    let steps = prepare_steps(&prep, plan)?;
    let records: Vec<OpRecord> = steps.iter().map(Step::record).collect();

    // Ops the previous install made that this plan no longer makes.
    let stale: Vec<&OpRecord> = prep
        .previous()
        .map(|prev| {
            prev.ops
                .iter()
                .filter(|old| !records.iter().any(|new| old.same_target(new)))
                .collect()
        })
        .unwrap_or_default();
    let cleanups: Vec<(&OpRecord, Cleanup)> = stale
        .iter()
        .rev()
        .map(|old| prepare_undo(&prep, old, false).map(|c| (*old, c)))
        .collect::<Result<_>>()?;

    if opts.dry_run {
        for step in &steps {
            describe_step(step, key, &mut report);
        }
        for (_, cleanup) in &cleanups {
            preview_cleanup(key, cleanup, &mut report);
        }
        return Ok(report);
    }
    let locked = locked.as_mut().expect("a real run holds the manifest lock");

    // The keys the person already had in what this replaces go to the credential store
    // first, so no record ever refers to one that is not there. A run that fails lets go of
    // the ones it added (M4-13).
    let mut guard = held::Guard::new(&held);
    for step in &steps {
        if let Step::File(f) = step {
            for found in &f.held {
                if let Err(error) = guard.hold(found, &f.path) {
                    let stuck = guard.roll_back();
                    let problems = track_stuck_holds(locked, &manifest, paths, &[], stuck);
                    return Err(finish_failure(error, problems, false));
                }
            }
        }
    }

    let mut tx = Tx::new(paths, opts, machine, key);
    if let Err(error) = tx.apply_steps(&steps, &mut report) {
        let had_work = !tx.done.is_empty();
        return Err(fail_and_roll_back(
            &mut tx, &mut guard, locked, &manifest, paths, error, had_work,
        ));
    }

    // Stale cleanups that fail are warnings: the record is kept so a later `remove` or
    // `sync` retries. The ones that succeed are in the journal, so a manifest that then
    // fails to save puts them back too.
    let mut retained: Vec<OpRecord> = Vec::new();
    for (old, cleanup) in &cleanups {
        match tx.perform_cleanup(cleanup, &mut report) {
            Ok(()) => {
                if let Cleanup::Keep { record, .. } = cleanup {
                    retained.push(record.clone());
                }
            }
            Err(e) => {
                report.warnings.push(format!(
                    "could not undo an earlier change, it stays recorded: {e}"
                ));
                retained.push((*old).clone());
            }
        }
    }

    let now = now_secs();
    let installed_at = prep.previous().map_or(now, |p| p.installed_at);
    let declared_records: Vec<SecretCopyRecord> = plan
        .secret_copies
        .iter()
        .map(|c| SecretCopyRecord {
            path: c.path.clone(),
            description: c.description.clone(),
            kind: SecretKind::File,
        })
        .collect();
    let mut secret_copies = secret_copies_for(&declared_records, prep.previous(), &retained);
    // Backups that hold the key: the ones recorded before that are still there, and this
    // run's.
    if let Some(prev) = prep.previous() {
        secret_copies.extend(
            prev.secret_copies
                .iter()
                .filter(|c| c.kind == SecretKind::Backup && c.path.exists())
                .cloned(),
        );
    }
    secret_copies.extend(tx.key_backups.iter().map(|kept| {
        backup_record(
            kept.backup.clone(),
            "a backup taken while the file held your key",
        )
    }));
    let mut ops = records;
    ops.extend(retained);
    let held_keys = held_refs(&ops, &held);
    locked.manifest_mut().harnesses.insert(
        harness_id.to_string(),
        HarnessRecord {
            installed_at,
            updated_at: now,
            ops,
            secret_copies,
            removing: false,
            undo_started: false,
            key_kind: opts.key_kind.or(prep.previous().and_then(|p| p.key_kind)),
            placement: opts
                .placement
                .clone()
                .or(prep.previous().and_then(|p| p.placement.clone())),
            // The key now in the copies (M4-14); none when this plan writes none.
            key_fp: (!declared_records.is_empty() && !key.is_empty())
                .then(|| secret::key_fingerprint(key)),
            held: held_keys,
        },
    );
    // A key an earlier run held that no record refers to any more is let go, but it is
    // written down first, in the same save as the record that stopped referring to it, so
    // a delete that fails leaves it listed (M4-36).
    let to_release = prep
        .previous()
        .map(|previous| unreferenced(&previous.held, locked.manifest()))
        .unwrap_or_default();
    note_pending_release(locked.manifest_mut(), to_release.iter().cloned());
    if let Err(error) = locked.save(paths) {
        return Err(fail_and_roll_back(
            &mut tx, &mut guard, locked, &manifest, paths, error, true,
        ));
    }
    guard.keep();
    finish_releases(&held, locked, paths, &to_release, &mut report.warnings);

    // Browsers are not undoable, so links open last, once everything else is saved. An
    // unchanged link was already shown on an earlier run.
    for step in &steps {
        if let Step::Open { url, shown } = step {
            let seen = prep.previous().is_some_and(|p| {
                p.ops
                    .iter()
                    .any(|o| matches!(o, OpRecord::OpenUrl { url } if url == shown))
            });
            let action = if seen {
                Action::Unchanged
            } else if opts.open_browser && open_url(url) {
                Action::Opened
            } else {
                Action::Printed
            };
            report.changes.push(Change {
                action,
                target: shown.clone(),
                detail: None,
            });
        }
    }
    Ok(report)
}

/// The keys the person already had that `ops` refer to (M4-13), with the file each was in.
fn held_refs(ops: &[OpRecord], held: &Held) -> Vec<HeldKey> {
    let mut out: Vec<HeldKey> = Vec::new();
    for op in ops {
        let OpRecord::Patch { path, applied, .. } = op else {
            continue;
        };
        for id in held::ids_in(applied) {
            if out.iter().any(|h| h.id == id && h.path == *path) {
                continue;
            }
            let found = held.find(&id);
            let prefix = found
                .as_ref()
                .map(|(key, _)| kenari_core::childkeys::short_prefix(key))
                .unwrap_or_else(|| "kn-????\u{2026}".to_string());
            out.push(HeldKey {
                id,
                path: path.clone(),
                prefix,
                store: found.map(|(_, store)| store),
            });
        }
    }
    out
}

/// The record of the harness a `remove` is working through.
fn removal_record<'a>(locked: &'a mut LockedManifest, harness_id: &str) -> &'a mut HarnessRecord {
    locked
        .manifest_mut()
        .harnesses
        .get_mut(harness_id)
        .expect("the record is being removed by this run")
}

/// Save the manifest after an op of a `remove`. The key-bearing backups taken since the
/// last save are in no manifest on disk if this fails, so neither `remove` nor `logout`
/// could ever purge them: they are deleted now instead (G2), and the ones that cannot be
/// deleted are returned for the user. What the retry will find is a file that is already
/// reverted and no backup of it, which is what it should find.
fn save_tracking_backups(
    locked: &LockedManifest,
    paths: &Paths,
    tx: &Tx<'_>,
    saved: &mut usize,
) -> std::result::Result<(), (Error, Vec<String>)> {
    let result = locked.save(paths);
    let untracked = &tx.key_backups[*saved..];
    *saved = tx.key_backups.len();
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            let problems = untracked
                .iter()
                .filter_map(|kept| {
                    store::remove_file(&kept.backup)
                        .err()
                        .map(|e| purge_failure(&kept.backup, &e))
                })
                .collect();
            Err((error, problems))
        }
    }
}

fn add_problems(text: &mut String, problems: &[String]) {
    for problem in problems {
        text.push_str(&format!("\n  - {problem}"));
    }
}

/// Undo `harness_id`, write-ahead (R26). The record is saved as `removing` before the
/// first undo and shrinks as each undo completes, so whatever stops this (a failed undo,
/// a full disk, a killed process) leaves a record that says exactly what is left, and
/// running remove again resumes it.
fn remove_with(
    editor: &dyn Editor,
    machine: &Machine,
    harness_id: &str,
    paths: &Paths,
    opts: &InstallOpts,
) -> Result<Report> {
    let mut report = Report::new(harness_id, opts.dry_run);
    let mut locked = if opts.dry_run {
        None
    } else {
        Some(LockedManifest::open(paths, opts.lock_timeout)?)
    };
    // Backups an earlier run could not delete are tried again first (R20).
    if let Some(l) = locked.as_mut() {
        if !l.manifest().pending_purge.is_empty() {
            let (gone, failed) = retry_pending_purge(l.manifest_mut());
            report
                .warnings
                .extend(failed.iter().map(|(path, e)| purge_failure(path, e)));
            if !gone.is_empty() {
                l.save(paths)?;
            }
        }
    }
    let manifest = match &locked {
        Some(l) => l.manifest().clone(),
        None => Manifest::read(paths)?,
    };
    let Some(record) = manifest.harnesses.get(harness_id) else {
        report.warnings.push(format!(
            "kenari has no setup recorded for {harness_id}, so there is nothing to remove"
        ));
        return Ok(report);
    };
    let secrets = secret_paths(&[], Some(record));
    let held = Held::open(paths, opts.held);
    let prep = Prep {
        harness: harness_id,
        key: "",
        manifest: &manifest,
        editor,
        force: opts.force,
        enforce_ownership: true,
        secret_paths: secrets,
        resuming: record.removing,
        held: &held,
    };
    // Every drift check happens before the first change, so a stop leaves things as
    // they were. The undo command of the last op may have been started by a run that
    // stopped before it could record that it finished: a command is not idempotent, so
    // it is not run again (N4).
    let cleanups: Vec<Cleanup> = record
        .ops
        .iter()
        .rev()
        .enumerate()
        .map(|(i, op)| match op {
            OpRecord::Run {
                command,
                undo: Some(undo),
            } if i == 0 && record.undo_started => Ok(Cleanup::Forget {
                warning: Some(format!(
                    "an earlier `kenari remove {harness_id}` started the undo of `{command}` and stopped before it recorded that it finished, so kenari did not run it again. If it did not finish, run it yourself: {}",
                    show_undo(undo)
                )),
            }),
            _ => prepare_undo(&prep, op, true),
        })
        .collect::<Result<_>>()?;

    if opts.dry_run {
        for cleanup in &cleanups {
            preview_cleanup("", cleanup, &mut report);
        }
        return Ok(report);
    }
    let locked = locked.as_mut().expect("a real run holds the manifest lock");
    let finish = format!("run `kenari remove {harness_id}` again to finish");

    // Write ahead: from here on the record says the removal is under way. If this save
    // fails, nothing has been touched.
    if let Some(rec) = locked.manifest_mut().harnesses.get_mut(harness_id) {
        rec.removing = true;
    }
    locked.save(paths)?;

    let mut tx = Tx::new(paths, opts, machine, "");
    // Backups in the record in memory, and the ones the manifest on disk knows of.
    let mut recorded_backups = 0;
    let mut saved_backups = 0;
    for cleanup in &cleanups {
        if matches!(cleanup, Cleanup::Undo { .. }) {
            // Write ahead again: a command that ran and whose checkpoint then failed
            // must be known to have been started (N4). If this cannot be saved the
            // command does not run.
            removal_record(locked, harness_id).undo_started = true;
            if let Err(error) = locked.save(paths) {
                removal_record(locked, harness_id).undo_started = false;
                return Err(Error::Message(format!(
                    "{error}\nkenari did not run the undo command, because it could not save its progress first. {finish}"
                )));
            }
        }
        let outcome = tx.perform_cleanup(cleanup, &mut report);
        let rec = removal_record(locked, harness_id);
        // Keep telling where the key is, whatever happened.
        for kept in &tx.key_backups[recorded_backups..] {
            rec.secret_copies.push(backup_record(
                kept.backup.clone(),
                "a backup taken while the file held your key",
            ));
        }
        recorded_backups = tx.key_backups.len();
        // A command that failed did not happen: the next remove may run it.
        rec.undo_started = false;
        if let Err(error) = outcome {
            // The op that failed, and the ones before it, stay recorded.
            let mut text = format!(
                "{error}\nkenari stopped part way. What was already undone stays undone; {finish}"
            );
            if let Err((_, problems)) =
                save_tracking_backups(locked, paths, &tx, &mut saved_backups)
            {
                add_problems(&mut text, &problems);
            }
            return Err(Error::Message(text));
        }
        // Checkpoint: this undo is done, and the last op is the one it undid.
        rec.ops.pop();
        if let Err((error, problems)) =
            save_tracking_backups(locked, paths, &tx, &mut saved_backups)
        {
            let mut text =
                format!("{error}\nkenari undid that but could not save its progress. {finish}");
            add_problems(&mut text, &problems);
            return Err(Error::Message(text));
        }
    }

    // The setup is gone, and so are the copies of the key it left in kenari's backups.
    // One that cannot be deleted stays recorded, beyond the harness (R20).
    let backups: Vec<PathBuf> = locked.manifest().harnesses[harness_id]
        .secret_copies
        .iter()
        .filter(|c| c.kind == SecretKind::Backup)
        .map(|c| c.path.clone())
        .collect();
    let failed = purge_files(&backups);
    report
        .warnings
        .extend(failed.iter().map(|(path, e)| purge_failure(path, e)));
    let was_held = locked
        .manifest_mut()
        .harnesses
        .remove(harness_id)
        .map(|record| record.held)
        .unwrap_or_default();
    add_pending_purge(
        locked.manifest_mut(),
        failed.into_iter().map(|(path, _)| path),
    );
    // The keys the person had are back in their files; the copies kept for that go, unless
    // another setup still refers to one. Listed in the same save that drops the record, so
    // a delete that fails leaves the copy tracked (M4-36).
    let to_release = unreferenced(&was_held, locked.manifest());
    note_pending_release(locked.manifest_mut(), to_release.iter().cloned());
    if let Err(error) = locked.save(paths) {
        return Err(Error::Message(format!(
            "{error}\neverything {harness_id} had changed is undone, but kenari could not save that. {finish}"
        )));
    }
    finish_releases(&held, locked, paths, &to_release, &mut report.warnings);
    Ok(report)
}

#[cfg(test)]
pub(crate) mod tests;
