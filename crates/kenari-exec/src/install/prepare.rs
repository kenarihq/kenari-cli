//! The first of an install's three steps: look at the machine, decide, and change
//! nothing. Every refusal (a file kenari does not own, a value the user changed, a key
//! where it must not go) happens here, before the first write.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kenari_core::fsx::Mode;
use kenari_core::{Error, Result};
use kenari_edit::{Applied, Drift};
use kenari_plan::{Arg, Edit, Format, InstallPlan, Op, Program, KEY_PLACEHOLDER};
use serde_json::Value;

use super::held::{self, Found};
use super::run::program_name;
use super::secret::{
    holds_key, key_fingerprint, key_from_identity, key_from_pointers, op_has_placeholder,
    placeholderize, redact, restorable, rotation, same_up_to_key, substitute, substitute_edit,
    KEY_MASK,
};
use super::{edit_err, Editor, Held, InstallOpts};
use crate::manifest::{
    HarnessRecord, Manifest, OpRecord, ProgramRecord, SecretCopyRecord, SecretKind, UndoRecord,
};
use crate::store::{self, file_err, PRIVATE_FILE_MODE};

/// The mode of a file kenari creates in someone else's directory and did not ask to
/// be private.
const NEW_FILE_MODE: u32 = 0o644;

pub(super) struct FileStep {
    pub path: PathBuf,
    /// The bytes on disk when prepared, `None` when the file did not exist.
    pub before: Option<Vec<u8>>,
    /// Its mode then, so a rollback puts that back too.
    pub before_mode: Option<u32>,
    pub after: Vec<u8>,
    /// How it is written: exactly 0600 for a place the key goes (even into an existing
    /// 0644 file), the plan's own mode when it names one, otherwise the file keeps what
    /// it has.
    pub mode: Mode,
    /// A declared plain-text key copy: its mode is repaired even when its content is
    /// already right.
    pub secret: bool,
    pub record: OpRecord,
    /// Keys the person already had in the values this write replaces, to be put in the
    /// credential store before the record that refers to them is saved (M4-13).
    pub held: Vec<Found>,
}

pub(super) struct RunStep {
    pub program: ProgramRecord,
    pub args: Vec<String>,
    pub display: String,
    pub undo: Option<UndoRecord>,
}

pub(super) enum Step {
    File(FileStep),
    Run(RunStep),
    Open { url: String, shown: String },
    Instruct(Vec<String>),
}

impl Step {
    pub fn record(&self) -> OpRecord {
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
pub(super) enum Cleanup {
    Delete {
        path: PathBuf,
        before: Vec<u8>,
        /// Directories kenari made for it, to take away when empty.
        dirs: Vec<PathBuf>,
    },
    Rewrite {
        path: PathBuf,
        before: Vec<u8>,
        after: Vec<u8>,
        /// `(mode kenari left, mode to give back)`: applied only while the file still has
        /// the first.
        restore_mode: Option<(u32, u32)>,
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

pub(super) struct Prep<'a> {
    pub harness: &'a str,
    pub key: &'a str,
    pub manifest: &'a Manifest,
    pub editor: &'a dyn Editor,
    pub force: bool,
    /// Plans that only get described do not know the manifest, so ownership is not
    /// enforced there: the real install enforces it.
    pub enforce_ownership: bool,
    /// Places the key goes: what the plan declares, and what the previous install of
    /// this harness declared (a file it still owns may hold the key).
    pub secret_paths: HashSet<PathBuf>,
    /// A `remove` that stopped half way is being finished (R26): an undo that already
    /// happened is not drift.
    pub resuming: bool,
    /// The keys held for restore (M4-13).
    pub held: &'a Held,
}

impl Prep<'_> {
    pub fn previous(&self) -> Option<&HarnessRecord> {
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

/// The directories this write may take away again on `remove`: the ones it creates, and the
/// ones another setup of kenari's created above it, so whichever setup is removed last
/// leaves nothing behind. Outermost first.
fn dirs_to_claim(manifest: &Manifest, path: &Path) -> Vec<PathBuf> {
    let mut dirs = store::missing_dirs(path);
    let others: HashSet<&PathBuf> = manifest
        .harnesses
        .values()
        .flat_map(|record| record.ops.iter())
        .flat_map(|op| match op {
            OpRecord::OwnedFile { dirs, .. } | OpRecord::Patch { dirs, .. } => dirs.iter(),
            _ => [].iter(),
        })
        .collect();
    let mut shared: Vec<PathBuf> = path
        .ancestors()
        .skip(1)
        .filter(|a| others.contains(&a.to_path_buf()) && !dirs.contains(&a.to_path_buf()))
        .map(Path::to_path_buf)
        .collect();
    shared.reverse();
    shared.append(&mut dirs);
    shared
}

/// The places the key goes: every declared copy of this plan and every file copy the
/// previous install recorded.
pub(super) fn secret_paths(
    plan_copies: &[PathBuf],
    previous: Option<&HarnessRecord>,
) -> HashSet<PathBuf> {
    let mut set: HashSet<PathBuf> = plan_copies.iter().cloned().collect();
    if let Some(record) = previous {
        set.extend(
            record
                .secret_copies
                .iter()
                .filter(|c| c.kind == SecretKind::File)
                .map(|c| c.path.clone()),
        );
    }
    set
}

fn unsafe_arg(program: &str) -> Error {
    Error::msg(format!(
        "the plan for {program} passes a temp or shadow path to a persistent command, which only exists while a launch runs. This is a bug in the harness module"
    ))
}

fn key_on_a_command_line(what: &str) -> Error {
    Error::msg(format!(
        "the plan puts the Kenari key on {what}, where any program on this machine can read it (`ps`, browser history), so kenari refuses. A harness whose own CLI only takes the key as a flag must have the key written into its private file instead. This is a bug in the harness module"
    ))
}

/// Whether `text` carries the key: the exact key (it need not look like one), or
/// anything key-shaped (`kn-` plus 8 or more key characters).
fn text_carries_key(text: &str, key: &str) -> bool {
    holds_key(text.as_bytes()) || (!key.is_empty() && key != KEY_MASK && text.contains(key))
}

/// Whether a command or link of `op` would carry the key: the placeholder that becomes
/// it, the literal key, or any key-shaped string, in an argument, an undo or a URL.
fn op_carries_key(op: &Op, key: &str) -> bool {
    let carries = |text: &str| text.contains(KEY_PLACEHOLDER) || text_carries_key(text, key);
    match op {
        Op::Run { args, undo, .. } => {
            args.iter().any(|a| matches!(a, Arg::Lit(s) if carries(s)))
                || undo.as_deref().is_some_and(|u| op_carries_key(u, key))
        }
        Op::OpenUrl { url } => carries(url),
        _ => false,
    }
}

/// R1 and R22: the key is never part of a command line or a link, whether the plan
/// spells it as the placeholder, as the literal key, or as any key-shaped string.
/// Checked wherever a plan is looked at, so a preview says what an install would refuse.
pub(super) fn reject_key_in_command(op: &Op, key: &str) -> Result<()> {
    if !op_carries_key(op, key) {
        return Ok(());
    }
    match op {
        Op::Run { .. } => Err(key_on_a_command_line("a command line")),
        Op::OpenUrl { .. } => Err(key_on_a_command_line("a link")),
        _ => Ok(()),
    }
}

pub(super) fn validate_plan(
    plan: &InstallPlan,
    key: &str,
    opts: &InstallOpts,
) -> Result<Vec<String>> {
    if plan.delivery_is_ambiguous() {
        return Err(Error::msg(
            "the plan declares more than one way to hold the key (a plain-text copy, a paste step, a variable). A target holds the key one way. This is a bug in the harness module",
        ));
    }
    let mut seen = HashSet::new();
    let declared: HashSet<&Path> = plan
        .secret_copies
        .iter()
        .map(|c| c.path.as_path())
        .collect();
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
        if let Op::WriteOwnedFile {
            path,
            mode: Some(mode),
            ..
        } = op
        {
            if declared.contains(path.as_path()) && mode & 0o077 != 0 {
                return Err(Error::File {
                    path: path.clone(),
                    message: format!(
                        "is a plain-text key copy but the plan asks for mode {mode:o}, which other users could read. This is a bug in the harness module"
                    ),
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
        reject_key_in_command(op, key)?;
        if op_has_placeholder(op) {
            match op {
                Op::Run { .. } | Op::OpenUrl { .. } => unreachable!("refused above"),
                Op::Instruct { .. } => {
                    return Err(Error::msg(
                        "a manual step contains the key placeholder. kenari never prints the key. This is a bug in the harness module",
                    ))
                }
                Op::WriteOwnedFile { path, .. } | Op::Patch { path, .. } => {
                    needs_key = true;
                    if !declared.contains(path.as_path()) {
                        return Err(Error::msg(format!(
                            "the plan would write the Kenari key into {} without declaring a plain-text copy there, so kenari refuses. This is a bug in the harness module",
                            path.display()
                        )));
                    }
                }
            }
        }
    }
    let mut warnings = Vec::new();
    if needs_key && key.is_empty() {
        return Err(Error::LoginRequired);
    }
    if !plan.secret_copies.is_empty() {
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

pub(super) fn prepare_steps(prep: &Prep<'_>, plan: &InstallPlan) -> Result<Vec<Step>> {
    plan.ops.iter().map(|op| prepare_step(prep, op)).collect()
}

pub(super) fn prepare_step(prep: &Prep<'_>, op: &Op) -> Result<Step> {
    reject_key_in_command(op, prep.key)?;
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
            volatile,
        } => prepare_patch(prep, path, *format, edits, volatile, *create_if_missing),
        Op::Run {
            program,
            args,
            redact,
            undo,
        } => Ok(Step::Run(prepare_run(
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
                url: url.clone(),
                shown: redact(url, prep.key),
            })
        }
        Op::Instruct { steps } => Ok(Step::Instruct(steps.clone())),
    }
}

fn write_mode(prep: &Prep<'_>, path: &Path, explicit: Option<u32>) -> Mode {
    if prep.secret_paths.contains(path) {
        Mode::Exact(PRIVATE_FILE_MODE)
    } else if let Some(mode) = explicit {
        Mode::Exact(mode)
    } else {
        Mode::Keep { new: NEW_FILE_MODE }
    }
}

fn prepare_owned(prep: &Prep<'_>, path: &Path, contents: &str, mode: Option<u32>) -> Result<Step> {
    let after = substitute(contents, prep.key).into_bytes();
    let before = store::read_optional(path)?;
    // Ownership first, whatever is on disk: a file that already holds exactly what we
    // would write is no more ours for that (Fable exec 8, Astra exec 8). Equal bytes
    // only mean there is nothing to write once ownership is settled.
    if prep.enforce_ownership {
        match prep.manifest.owner_of_file(path) {
            Some(owner) if owner != prep.harness => {
                return Err(file_err(
                    path,
                    format!("belongs to the {owner} setup. Run `kenari remove {owner}` first, then run kenari again"),
                ))
            }
            None if before.is_some() => {
                return Err(file_err(
                    path,
                    "already exists and kenari did not create it, so kenari will not overwrite it. Move it aside or delete it, then run kenari again",
                ))
            }
            _ => {}
        }
        if let (Some(current), Some(OpRecord::OwnedFile { sha256, .. })) =
            (&before, prep.previous_op_for(path, false))
        {
            if *sha256 != store::hash_bytes(current) && *current != after && !prep.force {
                return Err(file_err(
                    path,
                    "was edited after kenari wrote it. kenari will not overwrite your edits. Run again with --force to replace it (a backup is kept), or move it aside",
                ));
            }
        }
    }
    // Directories kenari made on an earlier install stay its to remove.
    let dirs = match prep.previous_op_for(path, false) {
        Some(OpRecord::OwnedFile { dirs, .. }) => dirs.clone(),
        _ => dirs_to_claim(prep.manifest, path),
    };
    let record = OpRecord::OwnedFile {
        path: path.to_path_buf(),
        sha256: store::hash_bytes(&after),
        mode,
        dirs,
    };
    Ok(Step::File(FileStep {
        path: path.to_path_buf(),
        before_mode: before.as_ref().and_then(|_| store::existing_mode(path)),
        before,
        after,
        mode: write_mode(prep, path, mode),
        secret: prep.secret_paths.contains(path),
        record,
        held: Vec::new(),
    }))
}

fn prepare_patch(
    prep: &Prep<'_>,
    path: &Path,
    format: Format,
    edits: &[Edit],
    volatile: &[String],
    create_if_missing: bool,
) -> Result<Step> {
    check_volatile(path, volatile)?;
    let current_bytes = store::read_optional(path)?;
    let current = store::read_optional_string(path)?;
    if prep.enforce_ownership {
        if let Some(owner) = prep.manifest.owner_of_file(path) {
            return Err(file_err(
                path,
                format!("is a file kenari owns outright (the {owner} setup), not one to patch. This is a bug in the harness module"),
            ));
        }
    }
    // Where the edits start from: the user's original file, rebuilt from our old record
    // when this is a re-apply.
    let (previous_mode, previous_dirs) = match prep.previous_op_for(path, true) {
        Some(OpRecord::Patch { pre_mode, dirs, .. }) => (Some(*pre_mode), Some(dirs.clone())),
        _ => (None, None),
    };
    let (base, created, pre_sha256) = match (prep.previous_op_for(path, true), &current) {
        (
            Some(OpRecord::Patch {
                applied,
                created,
                pre_sha256,
                format: recorded,
                volatile: recorded_volatile,
                ..
            }),
            Some(text),
        ) => {
            let scan = scan_drifts(prep, *recorded, text, applied, recorded_volatile, path)?;
            if !scan.drifts.is_empty() && !prep.force {
                return Err(drift_error(path, applied, &scan.drifts));
            }
            let usable = scan.restorable.ok_or_else(|| key_needed(path))?;
            let base = prep
                .editor
                .revert(*recorded, text, &usable)
                .map_err(|e| edit_err(path, e))?;
            (base, *created, pre_sha256.clone())
        }
        // The file we patched is gone: start over as if new.
        (Some(_), None) | (None, None) => {
            if !create_if_missing {
                return Err(file_err(
                    path,
                    "does not exist, and kenari does not create it for this harness. Start the app once so it writes its settings, then run kenari again",
                ));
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
    check_volatile_leaves(prep, path, format, &edits, &after, volatile)?;
    let post_sha256 = store::hash_bytes(after.as_bytes());
    let before_mode = current_bytes
        .as_ref()
        .and_then(|_| store::existing_mode(path));
    let mode = write_mode(prep, path, None);
    let post_mode = match mode {
        Mode::Exact(m) => Some(m),
        Mode::Keep { new } => Some(before_mode.unwrap_or(new)),
        Mode::Private => Some(PRIVATE_FILE_MODE),
    };
    // R2: what is recorded never holds the key. M4-13: nor one the person already had.
    let (recorded, held) = held::hold(&placeholderize(&applied, prep.key));
    let record = OpRecord::Patch {
        path: path.to_path_buf(),
        format,
        applied: recorded,
        volatile: volatile.to_vec(),
        pre_sha256,
        post_sha256,
        created,
        // The first install's modes are the person's; a re-apply keeps them.
        pre_mode: previous_mode.unwrap_or(before_mode),
        post_mode,
        dirs: previous_dirs.unwrap_or_else(|| dirs_to_claim(prep.manifest, path)),
    };
    Ok(Step::File(FileStep {
        path: path.to_path_buf(),
        before_mode,
        before: current_bytes,
        after: after.into_bytes(),
        mode,
        secret: prep.secret_paths.contains(path),
        record,
        held,
    }))
}

/// A volatile pointer is a key inside the file: an empty one would name the whole document
/// and hide every drift, and one that does not parse could never match anything.
fn check_volatile(path: &Path, volatile: &[String]) -> Result<()> {
    for pointer in volatile {
        let valid = !pointer.is_empty() && kenari_edit::pointer::parse(pointer).is_ok();
        if !valid {
            return Err(file_err(
                path,
                format!("lists {pointer:?} as a key the app rewrites, which is not a key of the file. This is a bug in the harness module"),
            ));
        }
    }
    Ok(())
}

/// M4-33, M4-42: a volatile pointer addresses a scalar in the value kenari writes. One that
/// names an object or an array hides every edit inside it, so marking a whole entry "because
/// the app rewrites it" would turn drift detection off for it. One that names nothing kenari
/// writes (a typo, or a scalar the person had there) would hide a change that is theirs.
/// "What kenari writes" is what the plan's own edits make of an empty file.
fn check_volatile_leaves(
    prep: &Prep<'_>,
    path: &Path,
    format: Format,
    edits: &[Edit],
    written: &str,
    volatile: &[String],
) -> Result<()> {
    if volatile.is_empty() {
        return Ok(());
    }
    let doc = prep
        .editor
        .parse(format, written)
        .map_err(|e| edit_err(path, e))?;
    // The edits alone, on nothing. If they cannot be made on an empty file the file itself
    // is looked at, which still catches an object and a pointer that is not there.
    let mine = prep
        .editor
        .apply(format, "", edits)
        .ok()
        .and_then(|(text, _)| prep.editor.parse(format, &text).ok());
    let looked_at = mine.as_ref().unwrap_or(&doc);
    for pointer in volatile {
        match looked_at.pointer(pointer) {
            Some(Value::Object(_) | Value::Array(_)) => {
                return Err(file_err(
                    path,
                    format!("lists {pointer:?} as a key the app rewrites, but it is an object or a list, which would hide every change inside it from the drift check; a volatile pointer must address a scalar kenari writes. This is a bug in the harness module"),
                ));
            }
            None => {
                return Err(file_err(
                    path,
                    format!("lists {pointer:?} as a key the app rewrites, but kenari writes nothing there; a volatile pointer must address a scalar kenari writes. This is a bug in the harness module"),
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// What looking at a patched file against its record found.
pub(super) struct Scan {
    /// What the user changed after kenari wrote it. A value that differs only where the
    /// record has the key placeholder was not changed by the user: the key was rotated
    /// since (R21).
    pub drifts: Vec<Drift>,
    /// The record as a revert needs it, with the key back in the user's own values
    /// (R20). `None` when they hold the key and there is none to put back.
    pub restorable: Option<Applied>,
}

/// Compare `text` with what kenari recorded. The key a revert puts back is the one the
/// file holds where kenari put it (found there, so it is also the key the user's own
/// values held when kenari installed, G4), and only when the file shows none, the current
/// one when kenari has it. A file where the key is nowhere to be seen (an upserted
/// element identified by it) is searched by that identity (G3).
pub(super) fn scan_drifts(
    prep: &Prep<'_>,
    format: Format,
    text: &str,
    applied: &Applied,
    volatile: &[String],
    path: &Path,
) -> Result<Scan> {
    let drifted = |applied: &Applied| {
        prep.editor
            .drifted(format, text, applied, volatile)
            .map_err(|e| edit_err(path, e))
    };
    // M4-14: a key in kenari's slot is a rotation only when it is the one kenari wrote
    // before. Any other is the person's own, and a change to it is drift. A record without
    // the fingerprint (an older one) takes any key for a rotation, as it always did.
    let known = prep.previous().and_then(|p| p.key_fp.as_deref());
    let ours = |key: &str| known.is_none_or(|fp| key_fingerprint(key) == fp);
    let is_rotation = |d: &Drift| match rotation(d) {
        None => false,
        Some(None) => true,
        Some(Some(key)) => ours(&key),
    };
    let mut found = drifted(applied)?;
    let from_file = found
        .iter()
        .find_map(|d| rotation(d).flatten())
        .or_else(|| {
            let doc = prep.editor.parse(format, text).ok()?;
            key_from_identity(applied, &doc).or_else(|| key_from_pointers(applied, &doc))
        })
        .filter(|key| ours(key));
    // A sync under a new key must not put the new key into what the user had: their
    // value held the key that was current when kenari installed.
    let key = from_file
        .as_deref()
        .or(Some(prep.key).filter(|k| !k.is_empty()));
    // The user's own keys come back from the credential store; one that is not there stops a
    // revert, because a placeholder must never be written into their file.
    let restorable = restorable(applied, key)
        .and_then(|usable| held::hydrate(&usable, &|id| prep.held.get(id)).ok());
    // An element's identity may itself be the key: look it up under the real one.
    if let Some(usable) = restorable.as_ref().filter(|u| *u != applied) {
        found = drifted(usable)?;
    }
    found.retain(|d| !is_rotation(d));
    // Drifts were found under the real key, and are named and matched against the record
    // under the placeholder (R48), so a key in a member name is never shown either.
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        for drift in &mut found {
            drift.pointer = drift.pointer.replace(key, KEY_PLACEHOLDER);
        }
    }
    Ok(Scan {
        drifts: found,
        restorable,
    })
}

/// R51: a member the record names by the key was not found with the name and value
/// kenari wrote, so kenari does not guess which one is its own.
fn member_unproven(path: &Path, applied: &Applied) -> Option<Error> {
    let pointer = applied
        .changes
        .iter()
        .map(|c| c.pointer.as_str())
        .find(|p| p.contains(KEY_PLACEHOLDER))?;
    Some(file_err(
        path,
        format!(
            "no longer has the member kenari wrote at {}, as kenari wrote it, so kenari will not guess which member is its own. Remove or fix that member by hand, then run kenari again",
            pointer.replace(KEY_PLACEHOLDER, KEY_MASK)
        ),
    ))
}

fn key_needed(path: &Path) -> Error {
    file_err(
        path,
        "held the Kenari key in a value you had before kenari, and kenari no longer has that key to put back. Restore the value by hand from the copy of the file in kenari's backups folder, then run kenari again",
    )
}

fn literal_args(args: &[Arg]) -> Vec<String> {
    args.iter()
        .map(|a| match a {
            Arg::Lit(s) => s.clone(),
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

/// The command as shown to people: arguments the plan marked sensitive become `***`, and
/// anything key-shaped is hidden.
fn display_command(program: &ProgramRecord, raw_args: &[Arg], redact_idx: &[usize]) -> String {
    let mut parts = vec![program_name(program)];
    for (i, arg) in raw_args.iter().enumerate() {
        let Arg::Lit(s) = arg else { continue };
        parts.push(if redact_idx.contains(&i) {
            "***".to_string()
        } else {
            s.clone()
        });
    }
    redact(&parts.join(" "), "")
}

fn prepare_run(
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
            args: literal_args(args),
            redact: redact.clone(),
        }),
        _ => None,
    });
    RunStep {
        display: display_command(&program, args, redact_idx),
        args: literal_args(args),
        program,
        undo,
    }
}

/// How a changed key is named when it is shown: a JSON pointer, or for an upserted array
/// element `<array>[<key>=<id>]`, the same spelling `kenari_edit::Drift` uses.
fn change_name(change: &kenari_edit::Change) -> String {
    match &change.element {
        None => change.pointer.clone(),
        Some(el) => format!("{}[{}={}]", change.pointer, el.key, el.id),
    }
}

pub(super) fn drift_error(path: &Path, applied: &Applied, drifts: &[Drift]) -> Error {
    let show = |v: &Option<Value>| match v {
        // The record holds a placeholder where the key was: show it as the mask.
        Some(v) => redact(
            &held::masked(&v.to_string().replace(KEY_PLACEHOLDER, KEY_MASK)),
            "",
        ),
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
            .find(|c| change_name(c) == drift.pointer)
            .and_then(|c| c.previous.clone());
        text.push_str(&format!(
            "  {}\n    before kenari: {}\n    kenari wrote:  {}\n    now:           {}\n",
            drift.pointer.replace(KEY_PLACEHOLDER, KEY_MASK),
            show(&previous),
            show(&Some(drift.written.clone())),
            show(&drift.current),
        ));
        if rotation(drift).flatten().is_some() {
            text.push_str(
                "    the key there is not the one kenari made for this setup, so it is yours: kenari does not replace or delete it\n",
            );
        }
    }
    text.push_str("Put your changes elsewhere, or run again with --force to overwrite them (a backup is kept).");
    Error::Message(text)
}

/// Whether a revert of `applied` already happened in the file `drifts` were taken from
/// (R26, N4): every key kenari set is back to what the user had there, or is absent
/// where the user had nothing. It is the sign of a `remove` that reverted this file and
/// stopped before it could say so, and does not depend on the rest of the file, which
/// the user may have edited in between. A key with some other value is the user's edit.
fn already_reverted(applied: &Applied, drifts: &[Drift]) -> bool {
    let reverted =
        |c: &kenari_edit::Change| match drifts.iter().find(|d| d.pointer == change_name(c)) {
            Some(drift) => match (&c.previous, &drift.current) {
                (None, None) => true,
                (Some(before), Some(now)) => same_up_to_key(before, now),
                _ => false,
            },
            // No drift: the file still holds what kenari wrote, so only a change that wrote
            // what was there already is reverted.
            None => c.previous.as_ref() == Some(&c.written),
        };
    !drifts.is_empty()
        && applied
            .changes
            .iter()
            // A parent kenari made is not a value of its own: it goes with its last child.
            .filter(|c| !c.created_parent)
            .all(reverted)
}

/// Work out how to undo `record`. `strict`: drift is an error unless forced (remove, and
/// re-applying the same file). Otherwise the item is kept and reported (stale ops
/// dropped by a new plan).
pub(super) fn prepare_undo(prep: &Prep<'_>, record: &OpRecord, strict: bool) -> Result<Cleanup> {
    match record {
        OpRecord::OwnedFile { path, sha256, dirs, .. } => {
            let Some(current) = store::read_optional(path)? else {
                return Ok(Cleanup::Forget { warning: Some(format!("{} was already gone", path.display())) });
            };
            if store::hash_bytes(&current) == *sha256 || prep.force {
                return Ok(Cleanup::Delete { path: path.clone(), before: current, dirs: dirs.clone() });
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
        OpRecord::Patch { path, format, applied, volatile, pre_sha256, post_sha256, created, pre_mode, post_mode, dirs } => {
            let Some(current) = store::read_optional_string(path)? else {
                return Ok(Cleanup::Forget { warning: Some(format!("{} was already gone", path.display())) });
            };
            // A remove that stopped after this undo and before saving that it was done.
            if prep.resuming && pre_sha256.as_deref() == Some(store::hash_bytes(current.as_bytes()).as_str()) {
                return Ok(Cleanup::Forget { warning: None });
            }
            let scan = scan_drifts(prep, *format, &current, applied, volatile, path)?;
            // The same, when the file was edited since (a key kenari does not own): what
            // is left of kenari's keys is the user's own values, or nothing.
            let hydrated = held::hydrate(applied, &|id| prep.held.get(id)).ok();
            if prep.resuming && already_reverted(hydrated.as_ref().unwrap_or(applied), &scan.drifts) {
                return Ok(Cleanup::Forget { warning: None });
            }
            if store::hash_bytes(current.as_bytes()) != *post_sha256 && !scan.drifts.is_empty() && !prep.force {
                return if strict {
                    Err(drift_error(path, applied, &scan.drifts))
                } else {
                    Ok(Cleanup::Keep {
                        record: record.clone(),
                        warning: format!("{} has values you changed after kenari wrote them, so kenari left it alone", path.display()),
                    })
                };
            }
            let Some(usable) = scan.restorable else {
                return if strict {
                    Err(member_unproven(path, applied).unwrap_or_else(|| key_needed(path)))
                } else {
                    Ok(Cleanup::Keep {
                        record: record.clone(),
                        warning: format!("{} holds a value that needs your key to be put back, so kenari left it alone", path.display()),
                    })
                };
            };
            let reverted = prep.editor.revert(*format, &current, &usable).map_err(|e| edit_err(path, e))?;
            let nothing_left = match prep.editor.parse(*format, &reverted) {
                Ok(Value::Null) => true,
                Ok(Value::Object(map)) => map.is_empty(),
                _ => false,
            };
            if *created && nothing_left {
                Ok(Cleanup::Delete { path: path.clone(), before: current.into_bytes(), dirs: dirs.clone() })
            } else {
                let restore_mode = match (pre_mode, post_mode) {
                    (Some(pre), Some(post)) if pre != post => Some((*post, *pre)),
                    _ => None,
                };
                Ok(Cleanup::Rewrite { path: path.clone(), before: current.into_bytes(), after: reverted.into_bytes(), restore_mode })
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

/// The copies a record keeps for the ops it still has: the new plan's declarations, and
/// those of the previous record whose file a retained op still owns or edits (Astra exec
/// 12). A declaration goes only once the place it names has been cleared.
pub(super) fn secret_copies_for(
    plan_copies: &[SecretCopyRecord],
    previous: Option<&HarnessRecord>,
    retained: &[OpRecord],
) -> Vec<SecretCopyRecord> {
    let mut out: Vec<SecretCopyRecord> = plan_copies.to_vec();
    let Some(previous) = previous else { return out };
    let held = |path: &Path| {
        retained.iter().any(|op| match op {
            OpRecord::OwnedFile { path: p, .. } | OpRecord::Patch { path: p, .. } => p == path,
            _ => false,
        })
    };
    for copy in &previous.secret_copies {
        if copy.kind == SecretKind::File
            && held(&copy.path)
            && !out
                .iter()
                .any(|c| c.kind == SecretKind::File && c.path == copy.path)
        {
            out.push(copy.clone());
        }
    }
    out
}
