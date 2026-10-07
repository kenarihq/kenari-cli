//! The locks around a write-back (R75).
//!
//! A `MergeBack` (or a removal-only `Merge`) file is written back in one transaction:
//! check that the real file is as it was at launch, read it, merge what the session
//! saved, rename the result into place. Two sessions, or a session and the harness's own
//! writer in another terminal, can interleave those steps and lose a credential, so the
//! whole transaction runs under two locks, taken in this order:
//!
//! 1. kenari's own: an exclusive `flock` on a file under [`Paths::locks_dir`], named by a
//!    hash of the real file's canonical path (so a symlink and its target share one).
//! 2. the harness's own lock convention for that file, when the plan declares one
//!    ([`LockConvention`]), taken with a bounded wait. Pi's native writers hold
//!    `proper-lockfile`'s `<file>.lock` directory around every read-modify-write of
//!    `auth.json`; taking it too keeps a login Pi saves between our check and our
//!    rename from being overwritten.
//!
//! When a lock cannot be taken in time the session's file goes to recovery with a
//! warning, as for any other failed write-back: it is never written unlocked.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use fs4::{FileExt, TryLockError};
use kenari_core::fsx;
use kenari_plan::{LaunchPlan, LockConvention, ShadowId};
use sha2::{Digest, Sha256};

/// How long a transaction waits for another kenari's. A transaction is a read and a
/// rename, so this is long.
const KENARI_WAIT: Duration = Duration::from_secs(15);

/// How often a lock that is held is looked at again.
const POLL: Duration = Duration::from_millis(15);

/// The lock directory and the harness's own conventions for the files of one shadow home.
#[derive(Debug, Clone)]
pub struct Locks {
    dir: PathBuf,
    native: Vec<(PathBuf, LockConvention)>,
    wait: Duration,
}

impl Locks {
    /// Kenari's own locks only, kept under `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Locks {
        Locks {
            dir: dir.into(),
            native: Vec::new(),
            wait: KENARI_WAIT,
        }
    }

    /// The locks for the shadow home `shadow` of `plan`: kenari's, and every native
    /// convention the plan declares for a file of that home.
    pub fn for_shadow(dir: &Path, plan: &LaunchPlan, shadow: ShadowId) -> Locks {
        let mut locks = Locks::new(dir);
        for lock in plan.native_locks.iter().filter(|l| l.shadow == shadow) {
            locks = locks.with_native(lock.rel.clone(), lock.convention.clone());
        }
        locks
    }

    /// Also take `convention` around the write-back of `rel` (relative to the home).
    pub fn with_native(mut self, rel: impl Into<PathBuf>, convention: LockConvention) -> Locks {
        self.native.push((rel.into(), convention));
        self
    }

    /// How long to wait for another kenari's lock.
    #[cfg(test)]
    pub(crate) fn waiting(mut self, wait: Duration) -> Locks {
        self.wait = wait;
        self
    }

    /// Take the locks for the real file `real` (the home's `rel` below it). `Err` says,
    /// in words for the user, which lock could not be taken.
    pub(crate) fn hold(&self, real: &Path, rel: &Path) -> Result<Held, String> {
        let file = self.take_kenari_lock(real)?;
        let native = match self.native.iter().find(|(r, _)| r == rel) {
            Some((_, convention)) => take_native(real, convention)?,
            None => None,
        };
        Ok(Held {
            _flock: file,
            native,
        })
    }

    fn take_kenari_lock(&self, real: &Path) -> Result<fs::File, String> {
        fsx::ensure_private_dir(&self.dir)
            .map_err(|e| format!("could not create the lock directory ({e})"))?;
        let path = self.dir.join(format!("{}.lock", key_of(real)));
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("could not open the lock file {} ({e})", path.display()))?;
        let deadline = Instant::now() + self.wait;
        loop {
            match FileExt::try_lock(&file) {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(POLL),
                Err(TryLockError::WouldBlock) => {
                    return Err(format!(
                        "another kenari has been writing {} for more than {} s",
                        real.display(),
                        self.wait.as_secs().max(1)
                    ))
                }
                Err(TryLockError::Error(e)) => {
                    return Err(format!(
                        "could not lock {} ({e}). Check that this filesystem supports file locks",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// The name of the lock file for `real`: a hash of its canonical path, so a symlink and
/// the file it points at (or a path with `..` in it) share one lock. A file that does not
/// exist yet is named through its directory.
pub(crate) fn key_of(real: &Path) -> String {
    let canonical =
        dunce::canonicalize(real).unwrap_or_else(|_| match (real.parent(), real.file_name()) {
            (Some(parent), Some(name)) => dunce::canonicalize(parent)
                .map(|p| p.join(name))
                .unwrap_or_else(|_| real.to_path_buf()),
            _ => real.to_path_buf(),
        });
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// The harness's own lock for `real`, with the bounded wait the convention names.
/// `Ok(None)` when there is nothing to lock: the directory the file lives in does not
/// exist, so no native writer can be in it.
fn take_native(real: &Path, convention: &LockConvention) -> Result<Option<PathBuf>, String> {
    let LockConvention::ProperLockfile { stale_ms, wait_ms } = convention;
    let mut name: OsString = real.as_os_str().to_owned();
    name.push(".lock");
    let lock = PathBuf::from(name);
    let wait = Duration::from_millis(*wait_ms);
    let stale = Duration::from_millis(*stale_ms);
    let deadline = Instant::now() + wait;
    let mut pause = Duration::from_millis(10);
    loop {
        match fs::create_dir(&lock) {
            Ok(()) => return Ok(Some(lock)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                match fs::metadata(&lock).and_then(|m| m.modified()) {
                    // Gone since we looked: try to make it again at once.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    // A holder touches the directory while it works; one that has not for
                    // `stale` is dead, and proper-lockfile removes it and takes over. A
                    // lock that cannot be removed is waited for like a live one.
                    Ok(mtime)
                        if SystemTime::now()
                            .duration_since(mtime)
                            .is_ok_and(|age| age > stale)
                            && fs::remove_dir(&lock).is_ok() =>
                    {
                        continue
                    }
                    _ => {}
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "{} is locked by another process and stayed so for {} s",
                        real.display(),
                        (wait.as_millis() as f64 / 1000.0).max(0.001)
                    ));
                }
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(250));
            }
            Err(e) => return Err(format!("could not take the lock {} ({e})", lock.display())),
        }
    }
}

/// The locks a transaction holds. Dropping it releases them.
#[derive(Debug)]
pub(crate) struct Held {
    _flock: fs::File,
    native: Option<PathBuf>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(dir) = self.native.take() {
            let _ = fs::remove_dir(dir);
        }
    }
}

#[cfg(test)]
mod tests;
