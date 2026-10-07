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

/// Written into a directory that must outlive its launch. The sweep skips such a
/// directory, because its lock file is gone with the launch even when the rename that
/// should have hidden it from the sweep failed.
const KEEP_MARKER: &str = ".kenari-keep";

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

fn lock_path_of(dir: &Path) -> PathBuf {
    let mut name = dir
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_default();
    name.push(LOCK_SUFFIX);
    dir.with_file_name(name)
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
    /// Protection comes first (R24): `kept` is set and a marker the sweep honours is
    /// written before the rename is tried, so a failing rename cannot end in the
    /// directory being deleted. When the rename fails the directory stays under its own
    /// name and the error carries that path.
    pub fn keep(mut self) -> std::result::Result<PathBuf, KeepFailed> {
        self.kept = true;
        // Best effort: without it a failed rename leaves a directory whose lock is gone.
        let _ = fs::write(self.path.join(KEEP_MARKER), "kenari keeps this directory\n");
        let mut name = std::ffi::OsString::from("kept-");
        name.push(self.path.file_name().unwrap_or_default());
        let kept = self.path.with_file_name(name);
        match fs::rename(&self.path, &kept) {
            Ok(()) => {
                self.path = kept.clone();
                Ok(kept)
            }
            Err(e) => Err(KeepFailed {
                path: self.path.clone(),
                error: io_err(&self.path, "keep the run directory", &e),
            }),
        }
    }
}

/// [`RunDir::keep`] could not rename the directory. It was not deleted.
#[derive(Debug)]
pub(super) struct KeepFailed {
    /// Where the directory still is.
    pub path: PathBuf,
    pub error: kenari_core::Error,
}

impl Drop for RunDir {
    fn drop(&mut self) {
        // The directory first, with the lock still held so no sweep starts on it. A
        // kept directory stays, under a name no sweep looks at.
        if !self.kept {
            let _ = fs::remove_dir_all(&self.path);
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

/// Delete `dir` if its launch is dead. The lock, when there is one, is held until the
/// deletion is done.
fn sweep_dir(dir: &Path, pid: u32) -> bool {
    if dir.join(KEEP_MARKER).exists() {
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
            let gone = fs::remove_dir_all(dir).is_ok();
            drop(lock);
            if gone {
                let _ = fs::remove_file(&lock_path);
            }
            gone
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            no_lock_file_means_dead(dir, pid) && fs::remove_dir_all(dir).is_ok()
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
