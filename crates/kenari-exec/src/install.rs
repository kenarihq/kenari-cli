//! Applies an [`InstallPlan`]: `install`, `sync` and `remove`. DESIGN.md §5.6 and §8.
//!
//! Every change happens in three steps so nothing is half done:
//!
//! 1. **Prepare**, with no side effects. Read each target, check ownership and drift,
//!    compute the exact bytes to write and the manifest record that undoes them. Any
//!    refusal (a file kenari does not own, a value the user changed, a missing key
//!    declaration) stops here, before anything is touched. `--dry-run` stops here too.
//! 2. **Apply**, under the manifest lock and a lock per file. Each write takes a
//!    backup first. If an op fails, everything already done is put back.
//! 3. **Record**: the manifest is saved only after every op succeeded.
//!
//! Re-applying over an existing record (`sync`, or `install` run twice) first reverts
//! the old patch against the file and applies the new one on top, so the recorded
//! "previous values" stay the user's originals, not kenari's earlier output, and an
//! unchanged plan rewrites identical bytes (a no-op).

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use kenari_edit::{Applied, Drift, EditError};
use kenari_plan::{Arg, Edit, Format, InstallPlan, Notice, Op, Program, KEY_PLACEHOLDER};
use serde::Serialize;
use serde_json::Value;

use crate::manifest::{
    HarnessRecord, LockedManifest, Manifest, OpRecord, ProgramRecord, SecretCopyRecord, UndoRecord,
};
use crate::store;

/// What shows in place of the key in every diff, command line and log.
pub const KEY_MASK: &str = "kn-********";

/// How long a harness's own CLI may run before kenari gives up on it.
const RUN_TIMEOUT: Duration = Duration::from_secs(120);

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
    /// Left alone on purpose.
    Skipped,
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
        self.changes.iter().any(|c| {
            !matches!(
                c.action,
                Action::Unchanged | Action::Skipped | Action::Printed
            )
        })
    }
}

// ---------------------------------------------------------------------------------
// Editing seam
// ---------------------------------------------------------------------------------

/// The four `kenari-edit` entry points the executor uses, behind a trait so the
/// executor's own tests do not depend on the format editors' internals.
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

fn edit_err(path: &Path, e: EditError) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: format!("{e}. Fix the file by hand, then run kenari again"),
    }
}

// ---------------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------------

/// Hide anything that looks like a Kenari key (`kn-` plus 8 or more key characters),
/// whether or not the caller knows which key it is. Values read back from the
/// manifest or from user files can hold a key from an earlier login.
pub(crate) fn mask_keys(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("kn-") {
        let boundary_ok = rest[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let tail = &rest[at + 3..];
        let len = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .count();
        out.push_str(&rest[..at]);
        if boundary_ok && len >= 8 {
            out.push_str(KEY_MASK);
            rest = &tail[len..];
        } else {
            out.push_str("kn-");
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

fn redact(text: &str, key: &str) -> String {
    let text = if key.is_empty() {
        text.to_string()
    } else {
        text.replace(key, KEY_MASK)
    };
    mask_keys(&text)
}

fn substitute(text: &str, key: &str) -> String {
    text.replace(KEY_PLACEHOLDER, key)
}

fn value_has_placeholder(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains(KEY_PLACEHOLDER),
        Value::Array(items) => items.iter().any(value_has_placeholder),
        Value::Object(map) => map.values().any(value_has_placeholder),
        _ => false,
    }
}

fn substitute_value(value: &Value, key: &str) -> Value {
    match value {
        Value::String(s) => Value::String(substitute(s, key)),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| substitute_value(v, key)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), substitute_value(v, key)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn edit_value(edit: &Edit) -> Option<&Value> {
    match edit {
        Edit::Set { value, .. } | Edit::Merge { value, .. } | Edit::Upsert { value, .. } => {
            Some(value)
        }
        Edit::Remove { .. } => None,
    }
}

fn substitute_edit(edit: &Edit, key: &str) -> Edit {
    match edit {
        Edit::Set { pointer, value } => Edit::Set {
            pointer: pointer.clone(),
            value: substitute_value(value, key),
        },
        Edit::Merge { pointer, value } => Edit::Merge {
            pointer: pointer.clone(),
            value: substitute_value(value, key),
        },
        Edit::Upsert {
            pointer,
            key: field,
            value,
        } => Edit::Upsert {
            pointer: pointer.clone(),
            key: field,
            value: substitute_value(value, key),
        },
        Edit::Remove { pointer } => Edit::Remove {
            pointer: pointer.clone(),
        },
    }
}

fn op_has_placeholder(op: &Op) -> bool {
    match op {
        Op::WriteOwnedFile { contents, .. } => contents.contains(KEY_PLACEHOLDER),
        Op::Patch { edits, .. } => edits
            .iter()
            .filter_map(edit_value)
            .any(value_has_placeholder),
        Op::Run { args, undo, .. } => {
            args.iter()
                .any(|a| matches!(a, Arg::Lit(s) if s.contains(KEY_PLACEHOLDER)))
                || undo.as_deref().is_some_and(op_has_placeholder)
        }
        Op::OpenUrl { url } => url.contains(KEY_PLACEHOLDER),
        Op::Instruct { steps } => steps.iter().any(|s| s.contains(KEY_PLACEHOLDER)),
    }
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

// ---------------------------------------------------------------------------------
// Prepared work
// ---------------------------------------------------------------------------------

struct FileStep {
    path: PathBuf,
    /// The bytes on disk when prepared, `None` when the file did not exist.
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    /// Mode for a file that does not exist yet.
    new_mode: u32,
    /// Mode the plan insists on, applied after the write.
    explicit_mode: Option<u32>,
    record: OpRecord,
}

struct RunStep {
    program: ProgramRecord,
    args: Vec<String>,
    display: String,
    undo: Option<UndoRecord>,
}

enum Step {
    File(FileStep),
    Run(RunStep),
    Open { url: String, shown: String },
    Instruct(Vec<String>),
}

impl Step {
    fn record(&self) -> OpRecord {
        match self {
            Step::File(f) => f.record.clone(),
            Step::Run(r) => OpRecord::Run {
                command: r.display.clone(),
                undo: r.undo.clone(),
            },
            Step::Open { shown, .. } => OpRecord::OpenUrl { url: shown.clone() },
            Step::Instruct(steps) => OpRecord::Instruct {
                steps: steps.clone(),
            },
        }
    }
}

/// Undoing one recorded op.
enum Cleanup {
    Delete {
        path: PathBuf,
        before: Vec<u8>,
    },
    Rewrite {
        path: PathBuf,
        before: Vec<u8>,
        after: Vec<u8>,
    },
    Undo {
        command: UndoRecord,
    },
    /// Left alone because the user changed it. The record stays in the manifest.
    Keep {
        record: OpRecord,
        warning: String,
    },
    /// Nothing to do on disk. The record goes.
    Forget {
        warning: Option<String>,
    },
}

struct Prep<'a> {
    harness: &'a str,
    key: &'a str,
    manifest: &'a Manifest,
    editor: &'a dyn Editor,
    force: bool,
    /// Plans that only get described do not know the manifest, so ownership is not
    /// enforced there: the real install enforces it.
    enforce_ownership: bool,
    secret_paths: HashSet<PathBuf>,
}

impl Prep<'_> {
    fn previous(&self) -> Option<&HarnessRecord> {
        self.manifest.harnesses.get(self.harness)
    }

    fn previous_op_for(&self, path: &Path, patch: bool) -> Option<&OpRecord> {
        self.previous()?.ops.iter().find(|op| match op {
            OpRecord::Patch { path: p, .. } => patch && p == path,
            OpRecord::OwnedFile { path: p, .. } => !patch && p == path,
            _ => false,
        })
    }
}

fn unsafe_arg(program: &str) -> Error {
    Error::msg(format!(
        "the plan for {program} passes a temp or shadow path to a persistent command, which only exists while a launch runs. This is a bug in the harness module"
    ))
}

fn validate_plan(plan: &InstallPlan, key: &str, opts: &InstallOpts) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let declared: HashSet<&Path> = plan
        .secret_copies
        .iter()
        .map(|c| c.path.as_path())
        .collect();
    let any_declared = !plan.secret_copies.is_empty();
    let mut needs_key = false;
    for op in &plan.ops {
        let path = match op {
            Op::WriteOwnedFile { path, .. } | Op::Patch { path, .. } => Some(path),
            _ => None,
        };
        if let Some(path) = path {
            if !path.is_absolute() {
                return Err(Error::File {
                    path: path.clone(),
                    message: "is not an absolute path. This is a bug in the harness module".into(),
                });
            }
            if !seen.insert(path.clone()) {
                return Err(Error::File {
                    path: path.clone(),
                    message: "appears in two ops of one plan. Combine them into one op. This is a bug in the harness module"
                        .into(),
                });
            }
        }
        if let Op::Run { args, undo, .. } = op {
            if args.iter().any(|a| !matches!(a, Arg::Lit(_))) {
                return Err(unsafe_arg("a command"));
            }
            match undo.as_deref() {
                None => {}
                Some(Op::Run { args, .. }) if args.iter().all(|a| matches!(a, Arg::Lit(_))) => {}
                Some(_) => return Err(Error::msg(
                    "a command's undo must be another command. This is a bug in the harness module",
                )),
            }
        }
        if op_has_placeholder(op) {
            needs_key = true;
            let covered = match op {
                Op::WriteOwnedFile { path, .. } | Op::Patch { path, .. } => declared.contains(path.as_path()),
                Op::Run { .. } | Op::OpenUrl { .. } => any_declared,
                Op::Instruct { .. } => {
                    return Err(Error::msg(
                        "a manual step contains the key placeholder. kenari never prints the key. This is a bug in the harness module",
                    ))
                }
            };
            if !covered {
                let place = path
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "a command".into());
                return Err(Error::msg(format!(
                    "the plan would write the Kenari key into {place} without declaring a plain-text copy there, so kenari refuses. This is a bug in the harness module"
                )));
            }
        }
    }
    let mut warnings = Vec::new();
    if needs_key && key.is_empty() {
        return Err(Error::LoginRequired);
    }
    if any_declared {
        let places: Vec<String> = plan
            .secret_copies
            .iter()
            .map(|c| c.path.display().to_string())
            .collect();
        if opts.dry_run {
            warnings.push(format!(
                "this would store your key in plain text at {}",
                places.join(", ")
            ));
        } else if !opts.allow_literal_key {
            return Err(Error::msg(format!(
                "this setup stores your key in plain text at {}. Nothing was changed. Run it again and accept the plain-text copy (kenari setup asks first)",
                places.join(", ")
            )));
        }
    }
    Ok(warnings)
}

fn prepare_steps(prep: &Prep<'_>, plan: &InstallPlan) -> Result<Vec<Step>> {
    plan.ops.iter().map(|op| prepare_step(prep, op)).collect()
}

fn prepare_step(prep: &Prep<'_>, op: &Op) -> Result<Step> {
    match op {
        Op::WriteOwnedFile {
            path,
            contents,
            mode,
        } => prepare_owned(prep, path, contents, *mode),
        Op::Patch {
            path,
            format,
            edits,
            create_if_missing,
        } => prepare_patch(prep, path, *format, edits, *create_if_missing),
        Op::Run {
            program,
            args,
            redact,
            undo,
        } => Ok(Step::Run(prepare_run(
            prep,
            program,
            args,
            redact,
            undo.as_deref(),
        ))),
        Op::OpenUrl { url } => {
            if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(Error::msg(format!(
                    "{url:?} is not a valid link. This is a bug in the harness module"
                )));
            }
            Ok(Step::Open {
                url: substitute(url, prep.key),
                shown: redact(&substitute(url, KEY_MASK), prep.key),
            })
        }
        Op::Instruct { steps } => Ok(Step::Instruct(steps.clone())),
    }
}

fn prepare_owned(prep: &Prep<'_>, path: &Path, contents: &str, mode: Option<u32>) -> Result<Step> {
    let after = substitute(contents, prep.key).into_bytes();
    let before = store::read_optional(path)?;
    if let Some(current) = &before {
        // A file that already holds exactly what we would write is not a conflict.
        let identical = *current == after;
        if prep.enforce_ownership && !identical {
            match prep.manifest.owner_of_file(path) {
                None => {
                    return Err(Error::File {
                        path: path.to_path_buf(),
                        message: "already exists and kenari did not create it, so kenari will not overwrite it. Move it aside or delete it, then run kenari again".into(),
                    })
                }
                Some(owner) if owner != prep.harness => {
                    return Err(Error::File {
                        path: path.to_path_buf(),
                        message: format!("belongs to the {owner} setup. Run `kenari remove {owner}` first, then run kenari again"),
                    })
                }
                Some(_) => {
                    if let Some(OpRecord::OwnedFile { sha256, .. }) = prep.previous_op_for(path, false) {
                        if *sha256 != store::hash_bytes(current) && !prep.force {
                            return Err(Error::File {
                                path: path.to_path_buf(),
                                message: "was edited after kenari wrote it. kenari will not overwrite your edits. Run again with --force to replace it (a backup is kept), or move it aside".into(),
                            });
                        }
                    }
                }
            }
        }
    }
    let new_mode = mode.unwrap_or(if prep.secret_paths.contains(path) {
        store::PRIVATE_FILE_MODE
    } else {
        0o644
    });
    let record = OpRecord::OwnedFile {
        path: path.to_path_buf(),
        sha256: store::hash_bytes(&after),
        mode,
    };
    Ok(Step::File(FileStep {
        path: path.to_path_buf(),
        before,
        after,
        new_mode,
        explicit_mode: mode,
        record,
    }))
}

fn prepare_patch(
    prep: &Prep<'_>,
    path: &Path,
    format: Format,
    edits: &[Edit],
    create_if_missing: bool,
) -> Result<Step> {
    let current_bytes = store::read_optional(path)?;
    let current = store::read_optional_string(path)?;
    if prep.enforce_ownership {
        if let Some(owner) = prep.manifest.owner_of_file(path) {
            return Err(Error::File {
                path: path.to_path_buf(),
                message: format!("is a file kenari owns outright (the {owner} setup), not one to patch. This is a bug in the harness module"),
            });
        }
    }
    // Where the edits start from: the user's original file, rebuilt from our old record
    // when this is a re-apply.
    let (base, created, pre_sha256) = match (prep.previous_op_for(path, true), &current) {
        (
            Some(OpRecord::Patch {
                applied,
                created,
                pre_sha256,
                format: recorded,
                ..
            }),
            Some(text),
        ) => {
            let recorded: Format = (*recorded).into();
            let drifts = prep
                .editor
                .drifted(recorded, text, applied)
                .map_err(|e| edit_err(path, e))?;
            if !drifts.is_empty() && !prep.force {
                return Err(drift_error(path, applied, &drifts));
            }
            let base = prep
                .editor
                .revert(recorded, text, applied)
                .map_err(|e| edit_err(path, e))?;
            (base, *created, pre_sha256.clone())
        }
        // The file we patched is gone: start over as if new.
        (Some(_), None) | (None, None) => {
            if !create_if_missing {
                return Err(Error::File {
                    path: path.to_path_buf(),
                    message: "does not exist, and kenari does not create it for this harness. Start the app once so it writes its settings, then run kenari again".into(),
                });
            }
            (String::new(), true, None)
        }
        (None, Some(text)) => (
            text.clone(),
            false,
            Some(store::hash_bytes(text.as_bytes())),
        ),
        (Some(_), Some(_)) => unreachable!("a patch record is always an OpRecord::Patch"),
    };
    let edits: Vec<Edit> = edits.iter().map(|e| substitute_edit(e, prep.key)).collect();
    let (after, applied) = prep
        .editor
        .apply(format, &base, &edits)
        .map_err(|e| edit_err(path, e))?;
    let post_sha256 = store::hash_bytes(after.as_bytes());
    let mode = if prep.secret_paths.contains(path) {
        store::PRIVATE_FILE_MODE
    } else {
        0o644
    };
    let record = OpRecord::Patch {
        path: path.to_path_buf(),
        format: format.into(),
        applied,
        pre_sha256,
        post_sha256,
        created,
    };
    Ok(Step::File(FileStep {
        path: path.to_path_buf(),
        before: current_bytes,
        after: after.into_bytes(),
        new_mode: mode,
        explicit_mode: None,
        record,
    }))
}

fn literal_args(args: &[Arg], substitute_key: &str) -> Vec<String> {
    args.iter()
        .map(|a| match a {
            Arg::Lit(s) => substitute(s, substitute_key),
            _ => String::new(),
        })
        .collect()
}

fn program_record(program: &Program) -> ProgramRecord {
    match program {
        Program::Path(p) => ProgramRecord::Path(p.clone()),
        Program::Name(n) => ProgramRecord::Name((*n).to_string()),
    }
}

fn program_name(program: &ProgramRecord) -> String {
    match program {
        ProgramRecord::Path(p) => p.display().to_string(),
        ProgramRecord::Name(n) => n.clone(),
    }
}

/// The command as shown to people: arguments that hold the key become `***`, whether
/// the plan listed them in `redact` or they carry the placeholder.
fn display_command(program: &ProgramRecord, raw_args: &[Arg], redact_idx: &[usize]) -> String {
    let mut parts = vec![program_name(program)];
    for (i, arg) in raw_args.iter().enumerate() {
        let Arg::Lit(s) = arg else { continue };
        let hide = redact_idx.contains(&i) || s.contains(KEY_PLACEHOLDER);
        parts.push(if hide { "***".to_string() } else { s.clone() });
    }
    mask_keys(&parts.join(" "))
}

fn prepare_run(
    prep: &Prep<'_>,
    program: &Program,
    args: &[Arg],
    redact_idx: &[usize],
    undo: Option<&Op>,
) -> RunStep {
    let program = program_record(program);
    let undo = undo.and_then(|op| match op {
        Op::Run {
            program,
            args,
            redact,
            ..
        } => Some(UndoRecord {
            program: program_record(program),
            args: literal_args(args, KEY_MASK),
            redact: redact.clone(),
        }),
        _ => None,
    });
    RunStep {
        display: display_command(&program, args, redact_idx),
        args: literal_args(args, prep.key),
        program,
        undo,
    }
}

fn drift_error(path: &Path, applied: &Applied, drifts: &[Drift]) -> Error {
    let show = |v: &Option<Value>| match v {
        Some(v) => mask_keys(&v.to_string()),
        None => "(not set)".to_string(),
    };
    let mut text = format!(
        "{} has values you changed after kenari wrote them, so kenari stopped and changed nothing:\n",
        path.display()
    );
    for drift in drifts {
        let previous = applied
            .changes
            .iter()
            .find(|c| c.pointer == drift.pointer)
            .and_then(|c| c.previous.clone());
        text.push_str(&format!(
            "  {}\n    before kenari: {}\n    kenari wrote:  {}\n    now:           {}\n",
            drift.pointer,
            show(&previous),
            show(&Some(drift.written.clone())),
            show(&drift.current),
        ));
    }
    text.push_str("Put your changes elsewhere, or run again with --force to overwrite them (a backup is kept).");
    Error::Message(text)
}

/// Work out how to undo `record`. `strict`: drift is an error unless forced (remove, and
/// re-applying the same file). Otherwise the item is kept and reported (stale ops
/// dropped by a new plan).
fn prepare_undo(prep: &Prep<'_>, record: &OpRecord, strict: bool) -> Result<Cleanup> {
    match record {
        OpRecord::OwnedFile { path, sha256, .. } => {
            let Some(current) = store::read_optional(path)? else {
                return Ok(Cleanup::Forget { warning: Some(format!("{} was already gone", path.display())) });
            };
            if store::hash_bytes(&current) == *sha256 || prep.force {
                return Ok(Cleanup::Delete { path: path.clone(), before: current });
            }
            let message = format!(
                "{} was edited after kenari wrote it, so kenari will not delete it",
                path.display()
            );
            if strict {
                Err(Error::Message(format!(
                    "{message}. Delete it yourself, or run again with --force to delete it anyway (a backup is kept)."
                )))
            } else {
                Ok(Cleanup::Keep { record: record.clone(), warning: format!("{message}; it is yours now") })
            }
        }
        OpRecord::Patch { path, format, applied, post_sha256, created, .. } => {
            let Some(current) = store::read_optional_string(path)? else {
                return Ok(Cleanup::Forget { warning: Some(format!("{} was already gone", path.display())) });
            };
            let format: Format = (*format).into();
            if store::hash_bytes(current.as_bytes()) != *post_sha256 {
                let drifts = prep.editor.drifted(format, &current, applied).map_err(|e| edit_err(path, e))?;
                if !drifts.is_empty() && !prep.force {
                    return if strict {
                        Err(drift_error(path, applied, &drifts))
                    } else {
                        Ok(Cleanup::Keep {
                            record: record.clone(),
                            warning: format!("{} has values you changed after kenari wrote them, so kenari left it alone", path.display()),
                        })
                    };
                }
            }
            let reverted = prep.editor.revert(format, &current, applied).map_err(|e| edit_err(path, e))?;
            let nothing_left = match prep.editor.parse(format, &reverted) {
                Ok(Value::Null) => true,
                Ok(Value::Object(map)) => map.is_empty(),
                _ => false,
            };
            if *created && nothing_left {
                Ok(Cleanup::Delete { path: path.clone(), before: current.into_bytes() })
            } else {
                Ok(Cleanup::Rewrite { path: path.clone(), before: current.into_bytes(), after: reverted.into_bytes() })
            }
        }
        OpRecord::Run { command, undo } => Ok(match undo {
            Some(undo) => Cleanup::Undo { command: undo.clone() },
            None => Cleanup::Forget {
                warning: Some(format!("`{command}` has no undo. If it changed the harness's own settings, reverse it there")),
            },
        }),
        OpRecord::OpenUrl { .. } | OpRecord::Instruct { .. } => Ok(Cleanup::Forget { warning: None }),
    }
}

// ---------------------------------------------------------------------------------
// Running things
// ---------------------------------------------------------------------------------

#[derive(Debug)]
struct Ran {
    code: Option<i32>,
    output: String,
}

fn run_command(
    program: &ProgramRecord,
    args: &[String],
    key: &str,
    timeout: Duration,
) -> Result<Ran> {
    let name = program_name(program);
    let mut child = Command::new(&name)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::msg(format!("{name} was not found. Install it and make sure it is on your PATH, then run kenari again"))
            } else {
                Error::msg(format!("cannot start {name}: {e}"))
            }
        })?;
    // Drain both pipes on threads: a chatty tool would block on a full pipe otherwise.
    fn drain<R: Read + Send + 'static>(reader: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = reader {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    }
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::msg(format!(
                    "{name} did not finish within {} seconds and was stopped",
                    timeout.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(Error::msg(format!("lost track of {name}: {e}"))),
        }
    };
    let mut output = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
    if !stderr.trim().is_empty() {
        output.push_str(&stderr);
    }
    Ok(Ran {
        code: status.code(),
        output: redact(output.trim(), key),
    })
}

fn run_checked(program: &ProgramRecord, args: &[String], shown: &str, key: &str) -> Result<String> {
    let ran = run_command(program, args, key, RUN_TIMEOUT)?;
    if ran.code == Some(0) {
        return Ok(ran.output);
    }
    let code = ran
        .code
        .map_or("a signal".to_string(), |c| format!("exit code {c}"));
    let tail: Vec<&str> = ran.output.lines().rev().take(8).collect();
    let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
    Err(Error::msg(format!(
        "`{shown}` failed ({code}).{}",
        if tail.is_empty() {
            String::new()
        } else {
            format!("\n{tail}")
        }
    )))
}

fn show_undo(undo: &UndoRecord) -> String {
    let mut parts = vec![program_name(&undo.program)];
    for (i, a) in undo.args.iter().enumerate() {
        parts.push(if undo.redact.contains(&i) {
            "***".into()
        } else {
            a.clone()
        });
    }
    mask_keys(&parts.join(" "))
}

fn open_url(url: &str) -> bool {
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        // rundll32 avoids cmd.exe, which would treat `&` in the URL as a command separator.
        ("rundll32", vec!["url.dll,FileProtocolHandler", url])
    } else {
        // No display, no browser: report the link instead of failing noisily.
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        ("xdg-open", vec![url])
    };
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------------
// Applying
// ---------------------------------------------------------------------------------

/// What `apply_steps` did that `rollback` must undo.
enum Done {
    File {
        path: PathBuf,
        before: Option<Vec<u8>>,
    },
    Run {
        shown: String,
        undo: Option<UndoRecord>,
    },
}

/// Write one file under its lock, after re-checking that nobody changed it since it was
/// prepared.
fn write_file(paths: &Paths, opts: &InstallOpts, step: &FileStep) -> Result<()> {
    let _lock = store::lock(paths, &step.path, opts.lock_timeout)?;
    if store::read_optional(&step.path)? != step.before {
        return Err(Error::File {
            path: step.path.clone(),
            message: "changed while kenari was working on it. Nothing was lost; run kenari again"
                .into(),
        });
    }
    store::backup(paths, &step.path)?;
    store::write_atomic(&step.path, &step.after, step.new_mode)?;
    if let Some(mode) = step.explicit_mode {
        store::set_mode(&step.path, mode)?;
    }
    Ok(())
}

fn delete_file(paths: &Paths, opts: &InstallOpts, path: &Path, expected: &[u8]) -> Result<()> {
    let _lock = store::lock(paths, path, opts.lock_timeout)?;
    match store::read_optional(path)? {
        None => return Ok(()),
        Some(now) if now != expected => {
            return Err(Error::File {
                path: path.to_path_buf(),
                message:
                    "changed while kenari was working on it. Nothing was lost; run kenari again"
                        .into(),
            })
        }
        Some(_) => {}
    }
    store::backup(paths, path)?;
    store::remove_file(path)?;
    Ok(())
}

fn rewrite_file(
    paths: &Paths,
    opts: &InstallOpts,
    path: &Path,
    before: &[u8],
    after: &[u8],
) -> Result<()> {
    let _lock = store::lock(paths, path, opts.lock_timeout)?;
    if store::read_optional(path)?.as_deref() != Some(before) {
        return Err(Error::File {
            path: path.to_path_buf(),
            message: "changed while kenari was working on it. Nothing was lost; run kenari again"
                .into(),
        });
    }
    store::backup(paths, path)?;
    store::write_atomic(path, after, 0o644)
}

fn apply_steps(
    paths: &Paths,
    opts: &InstallOpts,
    key: &str,
    steps: &[Step],
    report: &mut Report,
    done: &mut Vec<Done>,
) -> Result<()> {
    for step in steps {
        match step {
            Step::File(f) => {
                let existed = f.before.is_some();
                if f.before.as_deref() == Some(f.after.as_slice()) {
                    report.changes.push(Change {
                        action: Action::Unchanged,
                        target: f.path.display().to_string(),
                        detail: None,
                    });
                    continue;
                }
                write_file(paths, opts, f)?;
                done.push(Done::File {
                    path: f.path.clone(),
                    before: f.before.clone(),
                });
                report.changes.push(Change {
                    action: if existed {
                        Action::Updated
                    } else {
                        Action::Created
                    },
                    target: f.path.display().to_string(),
                    detail: Some(unified_diff(&f.path, f.before.as_deref(), &f.after, key)),
                });
            }
            Step::Run(r) => {
                let output = run_checked(&r.program, &r.args, &r.display, key)?;
                done.push(Done::Run {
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

/// Put back what `done` changed, newest first. Returns the problems it could not fix.
fn rollback(paths: &Paths, opts: &InstallOpts, key: &str, done: Vec<Done>) -> Vec<String> {
    let mut problems = Vec::new();
    for item in done.into_iter().rev() {
        match item {
            Done::File { path, before } => {
                let result =
                    store::lock(paths, &path, opts.lock_timeout).and_then(|_lock| match &before {
                        Some(bytes) => store::write_atomic(&path, bytes, 0o644),
                        None => store::remove_file(&path).map(|_| ()),
                    });
                if let Err(e) = result {
                    problems.push(format!(
                        "could not restore {} ({e}); look in {}",
                        path.display(),
                        paths.backups_dir().display()
                    ));
                }
            }
            Done::Run {
                shown,
                undo: Some(undo),
            } => {
                if let Err(e) = run_checked(&undo.program, &undo.args, &show_undo(&undo), key) {
                    problems.push(format!("could not undo `{shown}`: {e}"));
                }
            }
            Done::Run { shown, undo: None } => {
                problems.push(format!("`{shown}` has no undo, so it stays in effect"))
            }
        }
    }
    problems
}

fn finish_failure(error: Error, problems: Vec<String>, rolled_back: bool) -> Error {
    let mut text = error.to_string();
    if rolled_back {
        text.push_str("\nkenari put back everything it had already changed.");
    }
    for p in problems {
        text.push_str(&format!("\nand {p}"));
    }
    Error::Message(text)
}

fn perform_cleanup(
    paths: &Paths,
    opts: &InstallOpts,
    key: &str,
    cleanup: &Cleanup,
    report: &mut Report,
) -> Result<()> {
    match cleanup {
        Cleanup::Delete { path, before } => {
            delete_file(paths, opts, path, before)?;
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
                rewrite_file(paths, opts, path, before, after)?;
            }
            report.changes.push(Change {
                action: Action::Updated,
                target: path.display().to_string(),
                detail: Some(unified_diff(path, Some(before), after, key)),
            });
        }
        Cleanup::Undo { command } => {
            let shown = show_undo(command);
            let output = run_checked(&command.program, &command.args, &shown, key)?;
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
    apply_plan(&KenariEdit, harness_id, plan, key, paths, opts, false)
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
    apply_plan(&KenariEdit, harness_id, plan, key, paths, opts, true)
}

/// Undo what `install` did for `harness_id`, using only the manifest.
pub fn remove(harness_id: &str, paths: &Paths, opts: &InstallOpts) -> Result<Report> {
    remove_with(&KenariEdit, harness_id, paths, opts)
}

/// Everything `install` would do, computed without side effects. Used by
/// `describe_install`, which has no manifest to check ownership against.
pub(crate) fn preview(
    editor: &dyn Editor,
    plan: &InstallPlan,
) -> Vec<std::result::Result<Report, Error>> {
    let manifest = Manifest::default();
    let prep = Prep {
        harness: "",
        key: KEY_MASK,
        manifest: &manifest,
        editor,
        force: false,
        enforce_ownership: false,
        secret_paths: plan.secret_copies.iter().map(|c| c.path.clone()).collect(),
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

fn apply_plan(
    editor: &dyn Editor,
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
    let prep = Prep {
        harness: harness_id,
        key,
        manifest: &manifest,
        editor,
        force: opts.force,
        enforce_ownership: true,
        secret_paths: plan.secret_copies.iter().map(|c| c.path.clone()).collect(),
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

    let mut done = Vec::new();
    if let Err(error) = apply_steps(paths, opts, key, &steps, &mut report, &mut done) {
        let had_work = !done.is_empty();
        let problems = rollback(paths, opts, key, done);
        return Err(finish_failure(error, problems, had_work));
    }

    // Stale cleanups cannot be rolled back, so their failures are warnings: the record
    // is kept so a later `remove` or `sync` retries.
    let mut retained: Vec<OpRecord> = Vec::new();
    for (old, cleanup) in &cleanups {
        match perform_cleanup(paths, opts, key, cleanup, &mut report) {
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
    let mut ops = records;
    ops.extend(retained);
    let record = HarnessRecord {
        installed_at,
        updated_at: now,
        ops,
        secret_copies: plan
            .secret_copies
            .iter()
            .map(|c| SecretCopyRecord {
                path: c.path.clone(),
                description: c.description.clone(),
            })
            .collect(),
    };
    locked
        .manifest_mut()
        .harnesses
        .insert(harness_id.to_string(), record);
    if let Err(error) = locked.save(paths) {
        let problems = rollback(paths, opts, key, done);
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
    let prep = Prep {
        harness: harness_id,
        key: "",
        manifest: &manifest,
        editor,
        force: opts.force,
        enforce_ownership: true,
        secret_paths: HashSet::new(),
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
    for (index, (_, cleanup)) in cleanups.iter().enumerate() {
        if let Err(error) = perform_cleanup(paths, opts, "", cleanup, &mut report) {
            // Keep the ops not yet undone (this one included) so a retry finishes the job.
            let remaining: Vec<OpRecord> = cleanups[index..]
                .iter()
                .rev()
                .map(|(op, _)| (*op).clone())
                .collect();
            if let Some(rec) = locked.manifest_mut().harnesses.get_mut(harness_id) {
                rec.ops = remaining;
            }
            let _ = locked.save(paths);
            return Err(Error::Message(format!(
                "{error}\nkenari stopped part way. What was already undone stays undone; run `kenari remove {harness_id}` again to finish"
            )));
        }
    }
    locked.manifest_mut().harnesses.remove(harness_id);
    locked.save(paths)?;
    Ok(report)
}

#[cfg(test)]
pub(crate) mod tests;
