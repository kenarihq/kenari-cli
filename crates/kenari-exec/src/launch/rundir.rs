//! The per-process run directory and the sweep of dead ones.
//!
//! `<runtime>/<pid>-<hex>` (mode 0700) holds everything one launch creates. Beside it,
//! `<pid>-<hex>.lock` is an advisory lock the launch holds for as long as the directory
//! lives. That is how the sweep tells a live launch from a dead one on every OS: a pid
//! alone can be reused, and cannot be probed on Windows without `unsafe`.
//!
//! The lock is taken before the directory exists, so a directory the sweep can see has
//! always been locked from its first moment (R11). A sweep that finds the lock free
//! keeps holding it through the deletion, so nothing can start using the directory
//! half way through. The lock sits beside the directory rather than in it: the decision
//! was to build under a temporary name, lock, then rename into place, but Windows
//! refuses to rename a directory that has an open file in it, and a lock beside the
//! directory gives the same guarantee without the rename.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fs4::FileExt;
use kenari_core::fsx;
use kenari_core::Result;

use crate::store::{file_err, io_err};

use super::random_hex;

const LOCK_SUFFIX: &str = ".lock";

/// Marks a directory that must outlive its launch. The sweep skips such a directory,
/// because its lock file is gone with the launch even when the rename that should have
/// hidden it from the sweep failed. Two spellings (R24, A10):
///
/// - `<pid>-<hex>.keep` beside the directory: the launch's own lock file, renamed. A
///   rename needs no new inode and no data block, so it still works on a disk that has
///   run out of both, which is when a directory has to be kept.
/// - `.kenari-keep` inside the directory, made with `create_new`: it never follows or
///   truncates a link that something else put at that name (G1). Whatever entry is
///   there counts, a dangling link included.
pub(super) const KEEP_MARKER: &str = ".kenari-keep";
const KEEP_SUFFIX: &str = ".keep";

/// A lock file with no directory beside it is only cleaned up once it is this old: a
/// launch that has made the lock and not yet the directory is alive.
const ORPHAN_LOCK_AGE: Duration = Duration::from_secs(60);

/// A runtime dir without a lock file (made by an older kenari, or a launch that died
/// before it could take the lock) is only swept on Windows after this long, where a pid
/// cannot be probed.
#[cfg(windows)]
const ORPHAN_AGE: Duration = Duration::from_secs(60 * 60);

/// A new directory only the owner can enter. The parent must exist and the path must
/// not: the create is exclusive, so nobody else's directory is ever reused.
pub(super) fn new_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    fs::DirBuilder::new().create(path)
}

/// The per-process directory. Holds the advisory lock for as long as it lives.
pub(super) struct RunDir {
    path: PathBuf,
    lock_path: PathBuf,
    lock: Option<fs::File>,
    /// Set by [`RunDir::keep`]: the directory outlives this value.
    kept: bool,
}

fn sibling_of(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_default();
    name.push(suffix);
    dir.with_file_name(name)
}

fn lock_path_of(dir: &Path) -> PathBuf {
    sibling_of(dir, LOCK_SUFFIX)
}

fn keep_path_of(dir: &Path) -> PathBuf {
    sibling_of(dir, KEEP_SUFFIX)
}

/// Whether anything is at `path`, a link (dangling or not) included. An error other
/// than "not there" counts as there: when unsure, keep.
fn entry_exists(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

/// Whether `dir` has been marked as one to keep, in either spelling.
fn is_marked_kept(dir: &Path) -> bool {
    entry_exists(&dir.join(KEEP_MARKER)) || entry_exists(&keep_path_of(dir))
}

impl RunDir {
    pub fn create(root: &Path) -> Result<RunDir> {
        RunDir::create_with_id(root, &format!("{}-{}", std::process::id(), random_hex(8)?))
    }

    /// `create` with a chosen `<pid>-<hex>` name: a run that looks like another
    /// process's.
    pub(super) fn create_with_id(root: &Path, id: &str) -> Result<RunDir> {
        fsx::ensure_private_dir(root)?;
        let path = root.join(id);
        let lock_path = lock_path_of(&path);
        // Lock first, directory second.
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| io_err(&lock_path, "create the run lock", &e))?;
        let run = RunDir {
            path,
            lock_path,
            lock: None,
            kept: false,
        };
        if let Err(e) = FileExt::try_lock(&lock) {
            let _ = fs::remove_file(&run.lock_path);
            return Err(file_err(
                &run.lock_path,
                format!("cannot be locked ({e}). Check that this filesystem supports file locks"),
            ));
        }
        // From here `Drop` cleans up, lock file included.
        let mut run = run;
        run.lock = Some(lock);
        new_private_dir(&run.path)
            .map_err(|e| io_err(&run.path, "create the run directory", &e))?;
        Ok(run)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `<pid>-<hex>`, which also names this launch's recovery directory.
    pub fn id(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Stop this directory from being deleted, now or by a later sweep, and say where it
    /// is. Used when it holds the only copy of something.
    ///
    /// Protection comes first (R24, A10): `kept` is set and the directory is marked
    /// while the lock is still held, so a sweep that gets the lock afterwards finds the
    /// mark. Only then is the rename tried. When the rename fails the directory stays
    /// under its own name and the error carries that path, and whether anything marks
    /// it.
    pub fn keep(mut self) -> std::result::Result<PathBuf, KeepFailed> {
        self.kept = true;
        let marked = self.mark_kept();
        let mut name = std::ffi::OsString::from("kept-");
        name.push(self.path.file_name().unwrap_or_default());
        let kept = self.path.with_file_name(name);
        match fs::rename(&self.path, &kept) {
            Ok(()) => {
                // The new name is outside every sweep's reach; the mark is not needed.
                let _ = fs::remove_file(keep_path_of(&self.path));
                self.path = kept.clone();
                Ok(kept)
            }
            Err(e) => Err(KeepFailed {
                path: self.path.clone(),
                error: io_err(&self.path, "keep the run directory", &e),
                marked,
            }),
        }
    }

    /// Mark the directory as one to keep. Returns whether a mark is there.
    fn mark_kept(&self) -> bool {
        // The lock file is renamed into the mark: no new inode, no data.
        #[cfg(test)]
        let lock_rename_allowed = !fault::fails(fault::LOCK_RENAME);
        #[cfg(not(test))]
        let lock_rename_allowed = true;
        if lock_rename_allowed && fs::rename(&self.lock_path, keep_path_of(&self.path)).is_ok() {
            return true;
        }
        #[cfg(test)]
        if fault::fails(fault::MARKER_FILE) {
            return false;
        }
        let marker = self.path.join(KEEP_MARKER);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
        {
            Ok(mut file) => {
                use io::Write;
                let _ = file.write_all(b"kenari keeps this directory\n");
                true
            }
            // Something is at that name already, maybe a link to a file that is not ours:
            // it is left as it is and counts as the mark.
            Err(e) => e.kind() == io::ErrorKind::AlreadyExists,
        }
    }
}

/// [`RunDir::keep`] could not rename the directory. It was not deleted.
#[derive(Debug)]
pub(super) struct KeepFailed {
    /// Where the directory still is.
    pub path: PathBuf,
    pub error: kenari_core::Error,
    /// Whether a mark makes every later sweep leave it alone. False only when nothing
    /// could be written at all: the user has to move it.
    pub marked: bool,
}

/// Delete a directory tree the session may have made read-only. A program can leave
/// directories without the owner's write bit (Mistral Vibe's plugin store is mode 0500,
/// canary run 38130750154), and nobody can delete a file in a directory they cannot write,
/// so a plain `remove_dir_all` stops there and the temporary home would stay in the
/// runtime directory, for every later sweep to fail on too. So: try the plain delete, and
/// only when it fails give the owner access below `path` and try once more.
pub(super) fn remove_tree(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            make_removable(path);
            fs::remove_dir_all(path)
        }
    }
}

/// Give the owner access to every directory below `path`, `path` included (read, write
/// and search; on Windows, clear the read-only attribute, which also blocks a delete).
/// Links are not followed: only what is a real directory (or, on Windows, file) in this
/// tree is changed. Errors are ignored; the delete that follows reports what is left.
#[cfg_attr(windows, allow(clippy::permissions_set_readonly_false))]
pub(super) fn make_removable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    #[cfg(unix)]
    if meta.is_dir() {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
    }
    #[cfg(windows)]
    if meta.permissions().readonly() {
        let mut perms = meta.permissions();
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
    if meta.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                make_removable(&entry.path());
            }
        }
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        // The directory first, with the lock still held so no sweep starts on it. A
        // kept directory stays, under a name no sweep looks at.
        if !self.kept {
            let _ = remove_tree(&self.path);
        }
        // Windows refuses to delete a file that is still open.
        self.lock = None;
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// Remove run directories whose launch is gone. Returns what was removed. Only names
/// `<pid>-<hex>` are considered, so anything else that lives in the runtime directory
/// (a kept directory, kenari's other files) is left alone.
pub fn sweep_stale(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.filter_map(|e| e.ok()) {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let path = entry.path();
        if let Some(dir_name) = name.strip_suffix(LOCK_SUFFIX) {
            if parse_run_dir_name(dir_name).is_some() {
                sweep_orphan_lock(&root.join(dir_name), &path);
            }
            continue;
        }
        if let Some(dir_name) = name.strip_suffix(KEEP_SUFFIX) {
            // A mark whose directory is gone (it was renamed, or the user moved it).
            if parse_run_dir_name(dir_name).is_some() && !entry_exists(&root.join(dir_name)) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        let Some(pid) = parse_run_dir_name(name) else {
            continue;
        };
        if !entry.file_type().is_ok_and(|t| t.is_dir()) || pid == std::process::id() {
            continue;
        }
        if sweep_dir(&path, pid) {
            removed.push(path);
        }
    }
    removed.sort();
    removed
}

/// `<pid>-<hex>` gives the pid.
pub(super) fn parse_run_dir_name(name: &str) -> Option<u32> {
    let (pid, rand) = name.split_once('-')?;
    let hex = !rand.is_empty() && rand.bytes().all(|b| b.is_ascii_hexdigit());
    let digits = !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit());
    if !(hex && digits) {
        return None;
    }
    pid.parse().ok()
}

/// Delete `dir` if its launch is dead and nothing marks it as kept. The lock, when
/// there is one, is held until the deletion is done, and the mark is looked for again
/// once it is held: a launch keeping its directory marks it while it holds the lock, so
/// a sweep that got the lock after that must see the mark, whatever it saw before.
fn sweep_dir(dir: &Path, pid: u32) -> bool {
    sweep_dir_with(dir, pid, &|| {})
}

/// [`sweep_dir`], calling `after_lock` once the lock is held and before anything is
/// decided about the directory. A seam for the test of the race between a sweep and a
/// launch that is keeping its directory.
pub(super) fn sweep_dir_with(dir: &Path, pid: u32, after_lock: &dyn Fn()) -> bool {
    if is_marked_kept(dir) {
        return false;
    }
    let lock_path = lock_path_of(dir);
    match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
    {
        Ok(lock) => {
            if FileExt::try_lock(&lock).is_err() {
                return false;
            }
            after_lock();
            if is_marked_kept(dir) {
                return false;
            }
            let gone = remove_tree(dir).is_ok();
            drop(lock);
            if gone {
                let _ = fs::remove_file(&lock_path);
            }
            gone
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            no_lock_file_means_dead(dir, pid) && !is_marked_kept(dir) && remove_tree(dir).is_ok()
        }
        Err(_) => false,
    }
}

/// A lock file whose directory is gone: left by a launch that died after taking the lock
/// and before making the directory, or by a sweep that could not remove the lock file.
fn sweep_orphan_lock(dir: &Path, lock_path: &Path) {
    if dir.exists() {
        return;
    }
    let old_enough = fs::metadata(lock_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > ORPHAN_LOCK_AGE);
    if !old_enough {
        return;
    }
    let Ok(lock) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
    else {
        return;
    };
    if FileExt::try_lock(&lock).is_ok() {
        drop(lock);
        let _ = fs::remove_file(lock_path);
    }
}

#[cfg(unix)]
fn no_lock_file_means_dead(_dir: &Path, pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return true;
    };
    // EPERM means it exists but belongs to someone else: alive.
    matches!(rustix::process::test_kill_process(pid), Err(e) if e == rustix::io::Errno::SRCH)
}

#[cfg(windows)]
fn no_lock_file_means_dead(dir: &Path, _pid: u32) -> bool {
    fs::metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > ORPHAN_AGE)
}

/// Test-only failure injection for marking a directory: a full disk or exhausted
/// inodes cannot be produced on demand, and root ignores permissions.
#[cfg(test)]
pub(super) mod fault {
    use std::cell::Cell;

    /// Renaming the lock file into the mark fails.
    pub(in crate::launch) const LOCK_RENAME: u8 = 1;
    /// Creating the marker file inside the directory fails.
    pub(in crate::launch) const MARKER_FILE: u8 = 2;

    thread_local! {
        static FAILING: Cell<u8> = const { Cell::new(0) };
    }

    /// Fail the steps in `which` (a mask of the constants above) on this thread.
    pub(in crate::launch) fn fail(which: u8) {
        FAILING.with(|c| c.set(which));
    }

    pub(super) fn fails(step: u8) -> bool {
        FAILING.with(|c| c.get() & step != 0)
    }
}
