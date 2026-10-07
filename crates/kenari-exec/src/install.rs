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
//!    is left alone and reported (R12).
//! 3. **Record**: the manifest is saved only after every op succeeded.
//!
//! Re-applying over an existing record (`sync`, or `install` run twice) first reverts
//! the old patch against the file and applies the new one on top, so the recorded
//! "previous values" stay the user's originals, not kenari's earlier output, and an
//! unchanged plan rewrites identical bytes (a no-op).
//!
//! The key is written only into files a plan declares as plain-text copies, which are
//! always mode 0600. It is never on a command line or in a link (R1) and never in the
//! manifest (R2), and backups that hold it are tracked as secret copies and purged by
//! `kenari remove` and `kenari logout`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kenari_core::fsx::{self, Mode};
use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use kenari_edit::{Applied, Drift, EditError};
use kenari_plan::{Edit, Format, InstallPlan, Notice};
use serde::Serialize;
use serde_json::Value;

use crate::manifest::{
    HarnessRecord, LockedManifest, Manifest, OpRecord, SecretCopyRecord, SecretKind, UndoRecord,
};
use crate::store::{self, file_err};

mod prepare;
mod run;
mod secret;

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
}

impl Default for InstallOpts {
    fn default() -> Self {
        InstallOpts {
            dry_run: false,
            allow_literal_key: false,
            force: false,
            open_browser: true,
            lock_timeout: Duration::from_secs(10),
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
    fn drifted(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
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
    ) -> std::result::Result<Vec<Drift>, EditError> {
        kenari_edit::drifted(format, text, applied)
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

/// Everything a run changes, with the means to put it back. Holds the locks' worth of
/// context so each operation needs few arguments.
struct Tx<'a> {
    paths: &'a Paths,
    opts: &'a InstallOpts,
    machine: &'a Machine,
    key: &'a str,
    /// Where the key may be: a backup of one of these that holds it is a secret copy.
    secret_paths: &'a HashSet<PathBuf>,
    done: Vec<Done>,
    /// Backups taken during this run that hold the key (R2).
    key_backups: Vec<PathBuf>,
}

fn changed_meanwhile(path: &Path) -> Error {
    file_err(
        path,
        "changed while kenari was working on it. Nothing was lost; run kenari again",
    )
}

impl<'a> Tx<'a> {
    fn new(
        paths: &'a Paths,
        opts: &'a InstallOpts,
        machine: &'a Machine,
        key: &'a str,
        secret_paths: &'a HashSet<PathBuf>,
    ) -> Tx<'a> {
        Tx {
            paths,
            opts,
            machine,
            key,
            secret_paths,
            done: Vec::new(),
            key_backups: Vec::new(),
        }
    }

    /// Copy `path` (which holds `content`) into the backups. One that holds the key goes
    /// on the list `remove` and `logout` purge.
    fn backup(&mut self, path: &Path, content: &[u8]) -> Result<()> {
        if let Some(copy) = store::backup(self.paths, path)? {
            if self.secret_paths.contains(path) && holds_key(content) {
                self.key_backups.push(copy);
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
        fsx::write_atomic(&step.path, &step.after, step.mode)?;
        self.done.push(Done::File {
            path: step.path.clone(),
            before: step.before.clone(),
            before_mode: step.before_mode,
            after: store::hash_bytes(&step.after),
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

    fn rewrite_file(&mut self, path: &Path, before: &[u8], after: &[u8]) -> Result<()> {
        let _lock = store::lock(self.paths, path, self.opts.lock_timeout)?;
        if store::read_optional(path)?.as_deref() != Some(before) {
            return Err(changed_meanwhile(path));
        }
        let mode = store::existing_mode(path);
        self.backup(path, before)?;
        fsx::write_atomic(path, after, Mode::Keep { new: 0o644 })?;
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
            Cleanup::Delete { path, before } => {
                self.delete_file(path, before)?;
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
            } => {
                if before != after {
                    self.rewrite_file(path, before, after)?;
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
    /// along the way (what they hold is on disk again). Returns what it could not fix.
    fn rollback(&mut self) -> Vec<String> {
        let mut problems = Vec::new();
        for item in std::mem::take(&mut self.done).into_iter().rev() {
            let result = match item {
                Done::File {
                    path,
                    before,
                    before_mode,
                    after,
                } => self.restore(&path, Expect::Hash(after), before.as_deref(), before_mode),
                Done::Rewrote {
                    path,
                    before,
                    before_mode,
                    after,
                } => self.restore(&path, Expect::Hash(after), Some(&before), before_mode),
                Done::Deleted {
                    path,
                    before,
                    before_mode,
                } => self.restore(&path, Expect::Absent, Some(&before), before_mode),
                Done::Run {
                    shown,
                    undo: Some(undo),
                } => run_checked(
                    self.machine,
                    &undo.program,
                    &undo.args,
                    &show_undo(&undo),
                    self.key,
                )
                .map(|_| ())
                .map_err(|e| format!("could not undo `{shown}`: {e}")),
                Done::Run { shown, undo: None } => {
                    Err(format!("`{shown}` has no undo, so it stays in effect"))
                }
                Done::Undid { shown } => Err(format!(
                    "`{shown}` already ran and cannot be run again, so what it undid stays undone"
                )),
            };
            if let Err(problem) = result {
                problems.push(problem);
            }
        }
        problems.extend(self.discard_key_backups());
        problems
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
            (None, _) => false,
        };
        if diverged {
            return Err(format!(
                "{} was changed after kenari wrote it, so kenari left your version as it is. The copy from before kenari touched it is in {}",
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

    /// Delete the backups of this run that hold the key. Returns what failed.
    fn discard_key_backups(&mut self) -> Vec<String> {
        purge_files(std::mem::take(&mut self.key_backups))
    }
}

enum Expect {
    /// The file must still hash to this.
    Hash(String),
    /// The file must still be missing.
    Absent,
}

/// Delete `files`, which hold the key. Missing ones are already done; the rest that
/// could not go are returned as lines for the user.
fn purge_files(files: Vec<PathBuf>) -> Vec<String> {
    files
        .into_iter()
        .filter_map(|file| match store::remove_file(&file) {
            Ok(_) => None,
            Err(e) => Some(format!(
                "could not delete a backup that holds your key ({e}). Delete it by hand: {}",
                file.display()
            )),
        })
        .collect()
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

/// Delete every backup kenari recorded as holding the key, for every harness, and drop
/// the records. Run by `kenari logout`: the files a harness reads the key from are the
/// user's to clear (they are listed on logout), but kenari's own copies of them are not.
pub fn purge_key_backups(paths: &Paths, opts: &InstallOpts) -> Result<Purged> {
    // Nothing recorded, nothing to lock: a logout on a machine that never ran a setup
    // must not create kenari's state directory.
    let has_backups = Manifest::read(paths)?.harnesses.values().any(|record| {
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
    if !out.removed.is_empty() {
        locked.save(paths)?;
    }
    Ok(out)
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
    let declared: Vec<PathBuf> = plan.secret_copies.iter().map(|c| c.path.clone()).collect();
    let previous = manifest.harnesses.get(harness_id);
    let secrets = secret_paths(&declared, previous);
    let prep = Prep {
        harness: harness_id,
        key,
        manifest: &manifest,
        editor,
        force: opts.force,
        enforce_ownership: true,
        secret_paths: secrets.clone(),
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

    let mut tx = Tx::new(paths, opts, machine, key, &secrets);
    if let Err(error) = tx.apply_steps(&steps, &mut report) {
        let had_work = !tx.done.is_empty();
        let problems = tx.rollback();
        return Err(finish_failure(error, problems, had_work));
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
    secret_copies.extend(tx.key_backups.iter().map(|path| SecretCopyRecord {
        path: path.clone(),
        description: "a backup taken while the file held your key".to_string(),
        kind: SecretKind::Backup,
    }));
    let mut ops = records;
    ops.extend(retained);
    locked.manifest_mut().harnesses.insert(
        harness_id.to_string(),
        HarnessRecord {
            installed_at,
            updated_at: now,
            ops,
            secret_copies,
        },
    );
    if let Err(error) = locked.save(paths) {
        let problems = tx.rollback();
        return Err(finish_failure(error, problems, true));
    }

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
    let prep = Prep {
        harness: harness_id,
        key: "",
        manifest: &manifest,
        editor,
        force: opts.force,
        enforce_ownership: true,
        secret_paths: secrets.clone(),
    };
    // Every drift check happens before the first change, so a stop leaves things as
    // they were.
    let cleanups: Vec<(&OpRecord, Cleanup)> = record
        .ops
        .iter()
        .rev()
        .map(|op| prepare_undo(&prep, op, true).map(|c| (op, c)))
        .collect::<Result<_>>()?;

    if opts.dry_run {
        for (_, cleanup) in &cleanups {
            preview_cleanup("", cleanup, &mut report);
        }
        return Ok(report);
    }
    let locked = locked.as_mut().expect("a real run holds the manifest lock");
    let mut tx = Tx::new(paths, opts, machine, "", &secrets);
    for (index, (_, cleanup)) in cleanups.iter().enumerate() {
        if let Err(error) = tx.perform_cleanup(cleanup, &mut report) {
            // Keep the ops not yet undone (this one included) so a retry finishes the
            // job, and keep telling where the key is.
            let remaining: Vec<OpRecord> = cleanups[index..]
                .iter()
                .rev()
                .map(|(op, _)| (*op).clone())
                .collect();
            if let Some(rec) = locked.manifest_mut().harnesses.get_mut(harness_id) {
                rec.ops = remaining;
                rec.secret_copies
                    .extend(tx.key_backups.iter().map(|path| SecretCopyRecord {
                        path: path.clone(),
                        description: "a backup taken while the file held your key".to_string(),
                        kind: SecretKind::Backup,
                    }));
            }
            let _ = locked.save(paths);
            return Err(Error::Message(format!(
                "{error}\nkenari stopped part way. What was already undone stays undone; run `kenari remove {harness_id}` again to finish"
            )));
        }
    }
    // The setup is gone, and so are the copies of the key it left in kenari's backups.
    let mut backups: Vec<PathBuf> = record
        .secret_copies
        .iter()
        .filter(|c| c.kind == SecretKind::Backup)
        .map(|c| c.path.clone())
        .collect();
    backups.append(&mut tx.key_backups);
    report.warnings.extend(purge_files(backups));
    locked.manifest_mut().harnesses.remove(harness_id);
    locked.save(paths)?;
    Ok(report)
}

#[cfg(test)]
pub(crate) mod tests;
