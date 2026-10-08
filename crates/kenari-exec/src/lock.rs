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
//!
//! A native lock is held the way its owners hold theirs (R84). `proper-lockfile` calls a
//! lock dead when nobody has touched its mtime for `stale`, and takes it over, so a holder
//! touches it at the library's update interval from a thread of its own. The directory it
//! made is held open and its (device, inode) is fixed then (R88): the touch (`futimens`) goes
//! through that descriptor, never by path, so it cannot land on a successor and make it
//! look like kenari's. It remembers the mtime it last set, and before it replaces the real
//! file and before it removes the lock checks that the path still leads to that directory
//! with that mtime. A lock that was removed,
//! or whose identity is not the one kenari set, is lost: [`Held::check_owned`] says so,
//! the write is not made (the session's file goes to recovery), and the lock is never
//! removed, because it is somebody else's now. Hermes's `.env.lock` is a plain advisory
//! `flock` on a sibling file; the open file description is the lock, so it is held for the
//! transaction, never removed, and checked only for the file having been replaced.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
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

/// How often Hermes's `_file_lock` retries a lock somebody holds.
const FLOCK_POLL: Duration = Duration::from_millis(50);

/// The `stale` option `proper-lockfile` applies when a caller names none, which is what
/// Pi's synchronous writers (`lockSync(path, { realpath: false })`) run with.
const PROPER_LOCKFILE_DEFAULT_STALE_MS: u64 = 10_000;

/// The library clamps `stale` to at least 2 s.
const PROPER_LOCKFILE_MIN_STALE_MS: u64 = 2_000;

/// The lock directory and the harness's own conventions for the files of one shadow home.
#[derive(Debug, Clone)]
pub struct Locks {
    dir: PathBuf,
    native: Vec<(PathBuf, LockConvention)>,
    wait: Duration,
    update: Option<Duration>,
}

impl Locks {
    /// Kenari's own locks only, kept under `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Locks {
        Locks {
            dir: dir.into(),
            native: Vec::new(),
            wait: KENARI_WAIT,
            update: None,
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

    #[cfg(test)]
    pub(crate) fn updating_every(mut self, every: Duration) -> Locks {
        self.update = Some(every);
        self
    }

    /// Take the locks for the real file `real` (the home's `rel` below it). `Err` says,
    /// in words for the user, which lock could not be taken.
    pub(crate) fn hold(&self, real: &Path, rel: &Path) -> Result<Held, String> {
        let file = self.take_kenari_lock(real)?;
        let native = match self.native.iter().find(|(r, _)| r == rel) {
            Some((_, convention)) => take_native(real, convention, self.update)?,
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
fn take_native(
    real: &Path,
    convention: &LockConvention,
    update: Option<Duration>,
) -> Result<Option<Native>, String> {
    match convention {
        LockConvention::ProperLockfile { stale_ms, wait_ms } => {
            take_lock_directory(real, *stale_ms, *wait_ms, update)
        }
        LockConvention::SiblingFlock { wait_ms } => take_sibling_flock(real, *wait_ms),
    }
}

fn lock_name(real: &Path) -> PathBuf {
    let mut name: OsString = real.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// How often the holder of a `proper-lockfile` lock must touch it. The library clamps
/// `stale` to at least 2 s and touches every `stale / 2` (never less often than that, never
/// more often than every second). The strictest of Pi's writers is the synchronous one with
/// the library default of 10 s, which calls a lock dead when it is 10 s old, so a holder
/// keeps up with at most that, whatever longer time the plan names for its own waiting.
pub(crate) fn proper_lockfile_update(stale_ms: u64) -> Duration {
    let stale = stale_ms.clamp(
        PROPER_LOCKFILE_MIN_STALE_MS,
        PROPER_LOCKFILE_DEFAULT_STALE_MS,
    );
    Duration::from_millis((stale / 2).max(1_000))
}

/// `proper-lockfile`'s lock: the directory `<file>.lock`, made with `mkdir`.
fn take_lock_directory(
    real: &Path,
    stale_ms: u64,
    wait_ms: u64,
    update: Option<Duration>,
) -> Result<Option<Native>, String> {
    let lock = lock_name(real);
    let wait = Duration::from_millis(wait_ms);
    let stale = Duration::from_millis(stale_ms);
    let deadline = Instant::now() + wait;
    let mut pause = Duration::from_millis(10);
    loop {
        match fs::create_dir(&lock) {
            Ok(()) => {
                let every = update.unwrap_or_else(|| proper_lockfile_update(stale_ms));
                let holder_stale = Duration::from_millis(stale_ms.clamp(
                    PROPER_LOCKFILE_MIN_STALE_MS,
                    PROPER_LOCKFILE_DEFAULT_STALE_MS,
                ));
                return DirLock::start(real, lock, every, holder_stale)
                    .map(|held| Some(Native::Dir(held)));
            }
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

/// Hermes's `.env.lock`: `flock(LOCK_EX | LOCK_NB)` on `<file>.lock`, retried every 50 ms.
fn take_sibling_flock(real: &Path, wait_ms: u64) -> Result<Option<Native>, String> {
    let lock = lock_name(real);
    let wait = Duration::from_millis(wait_ms);
    let deadline = Instant::now() + wait;
    // Opened for appending, as Hermes does (`open("a+")`), and created when it is not
    // there: Hermes leaves it behind too.
    let file = match fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(&lock)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "could not open the lock file {} ({e})",
                lock.display()
            ))
        }
    };
    loop {
        match FileExt::try_lock(&file) {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(FLOCK_POLL),
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "{} is locked by another process and stayed so for {} s",
                    real.display(),
                    (wait.as_millis() as f64 / 1000.0).max(0.001)
                ))
            }
            Err(TryLockError::Error(e)) => {
                return Err(format!(
                    "could not lock {} ({e}). Check that this filesystem supports file locks",
                    lock.display()
                ))
            }
        }
    }
    Ok(Some(Native::Flock(FlockLock {
        real: real.to_path_buf(),
        path: lock,
        file,
    })))
}

/// The locks a transaction holds. Dropping it releases them.
#[derive(Debug)]
pub(crate) struct Held {
    _flock: fs::File,
    native: Option<Native>,
}

#[derive(Debug)]
enum Native {
    Dir(DirLock),
    Flock(FlockLock),
}

impl Held {
    /// Whether the native lock is still the one this transaction took (R84). Asked
    /// immediately before the real file is replaced: a lock that was taken over while the
    /// transaction ran means another writer may have saved since the stamp was checked, and
    /// the error says so. `Ok` when there is no native lock to hold.
    pub(crate) fn check_owned(&self) -> Result<(), String> {
        match &self.native {
            Some(Native::Dir(lock)) => lock.check_owned(),
            Some(Native::Flock(lock)) => lock.check_owned(),
            None => Ok(()),
        }
    }
}

fn lost_message(real: &Path, lock: &Path, why: &str) -> String {
    format!(
        "the lock {} that kenari held for {} was {why}, so another writer may have saved it since kenari looked. The real file is untouched",
        lock.display(),
        real.display()
    )
}

// ---- proper-lockfile's directory -------------------------------------------------------

/// Which directory it is: its (device, inode) on Unix. Fixed when kenari makes the lock and
/// never replaced (R88): a successor that removed ours and made its own has another one,
/// and refreshing the mtime must never be a way to take that one on. There is nothing like
/// it to read on other platforms, where the mtime kenari set is all there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirKey {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn dir_key_of(meta: &fs::Metadata) -> DirKey {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        DirKey {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        DirKey {}
    }
}

/// What `path` is right now: which directory and its mtime. Read by path, so it is what a
/// successor sees, and never used to learn what kenari holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    key: DirKey,
    mtime: SystemTime,
}

fn identity_of(path: &Path) -> io::Result<Identity> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the lock is not a directory any more",
        ));
    }
    Ok(Identity {
        key: dir_key_of(&meta),
        mtime: meta.modified()?,
    })
}

/// A descriptor on the directory kenari just made. Everything kenari does to the lock
/// afterwards is done through it, never through the path.
fn open_dir(path: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS: the only way to open a directory.
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(0x0200_0000)
            .open(path)
    }
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        // Not a link, and a directory: the path was made with `mkdir` a moment ago.
        fs::OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::DIRECTORY | OFlags::NOFOLLOW).bits() as i32)
            .open(path)
    }
}

/// Set the mtime of the held directory to `to` (`futimens` on Unix) and read back what is
/// stored, both through the descriptor.
fn stamp_dir(dir: &fs::File, to: SystemTime) -> io::Result<SystemTime> {
    dir.set_modified(to)?;
    dir.metadata()?.modified()
}

#[derive(Debug)]
struct DirState {
    /// The directory kenari made, held open for as long as the lock is.
    dir: fs::File,
    /// Which directory that is. Set once.
    key: DirKey,
    /// The mtime kenari last set on it.
    mtime: SystemTime,
    refreshed: Instant,
    lost: Option<String>,
    stop: bool,
}

impl DirState {
    /// Whether `path` still leads to the directory kenari holds, with the mtime kenari set.
    fn owns(&self, now: &Identity) -> bool {
        now.key == self.key && now.mtime == self.mtime
    }
}

#[derive(Debug)]
struct DirShared {
    state: Mutex<DirState>,
    wake: Condvar,
}

fn locked(shared: &DirShared) -> MutexGuard<'_, DirState> {
    shared.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// A held `proper-lockfile` directory and the thread that keeps it alive.
#[derive(Debug)]
struct DirLock {
    real: PathBuf,
    path: PathBuf,
    shared: Arc<DirShared>,
    stale: Duration,
    heartbeat: Option<thread::JoinHandle<()>>,
}

impl DirLock {
    /// `path` was just made by this process. Stamp it with an mtime of kenari's own, as the
    /// library does, remember that, and start touching it every `every`.
    fn start(
        real: &Path,
        path: PathBuf,
        every: Duration,
        stale: Duration,
    ) -> Result<DirLock, String> {
        let held = open_dir(&path).and_then(|dir| {
            let key = dir_key_of(&dir.metadata()?);
            let mtime = stamp_dir(&dir, SystemTime::now())?;
            Ok((dir, key, mtime))
        });
        let (dir, key, mtime) = match held {
            Ok(held) => held,
            Err(e) => {
                let _ = fs::remove_dir(&path);
                return Err(format!("could not take the lock {} ({e})", path.display()));
            }
        };
        let shared = Arc::new(DirShared {
            state: Mutex::new(DirState {
                dir,
                key,
                mtime,
                refreshed: Instant::now(),
                lost: None,
                stop: false,
            }),
            wake: Condvar::new(),
        });
        let beat = {
            let shared = shared.clone();
            let path = path.clone();
            thread::Builder::new()
                .name("kenari-lock-heartbeat".into())
                .spawn(move || heartbeat(&shared, &path, every, stale))
        };
        let heartbeat = match beat {
            Ok(handle) => handle,
            Err(e) => {
                let _ = fs::remove_dir(&path);
                return Err(format!(
                    "could not keep the lock {} alive ({e})",
                    path.display()
                ));
            }
        };
        Ok(DirLock {
            real: real.to_path_buf(),
            path,
            shared,
            stale,
            heartbeat: Some(heartbeat),
        })
    }

    fn check_owned(&self) -> Result<(), String> {
        let mut state = locked(&self.shared);
        if let Some(why) = &state.lost {
            return Err(lost_message(&self.real, &self.path, why));
        }
        match identity_of(&self.path) {
            Ok(id) if state.owns(&id) => {}
            Ok(_) => return Err(self.lose(&mut state, "taken over by another process")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(self.lose(&mut state, "removed"))
            }
            Err(e) => {
                return Err(format!(
                    "could not check the lock {} ({e})",
                    self.path.display()
                ))
            }
        }
        if state.refreshed.elapsed() > self.stale {
            return Err(self.lose(
                &mut state,
                "not refreshed within the time after which the library lets another process take it",
            ));
        }
        Ok(())
    }

    fn lose(&self, state: &mut DirState, why: &str) -> String {
        state.lost = Some(why.to_string());
        self.shared.wake.notify_all();
        lost_message(&self.real, &self.path, why)
    }
}

/// `proper-lockfile`'s `updateLock`, kept up for as long as the lock is held: every
/// `every`, if the directory is still the one kenari made, set its mtime to now. A lock
/// that is gone or is not ours is lost for good and left alone; a touch that fails is tried
/// again in a second, until the library would let another process take the lock.
fn heartbeat(shared: &DirShared, path: &Path, every: Duration, stale: Duration) {
    let mut delay = every;
    let mut state = locked(shared);
    loop {
        let (guard, _) = shared
            .wake
            .wait_timeout_while(state, delay, |s| !s.stop && s.lost.is_none())
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
        if state.stop || state.lost.is_some() {
            return;
        }
        let over_threshold = state.refreshed.elapsed() > stale;
        let id = match identity_of(path) {
            Ok(id) => id,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                state.lost = Some("removed".to_string());
                return;
            }
            Err(_) if over_threshold => {
                state.lost = Some("not refreshed in time".to_string());
                return;
            }
            Err(_) => {
                delay = Duration::from_secs(1);
                continue;
            }
        };
        if !state.owns(&id) {
            state.lost = Some("taken over by another process".to_string());
            return;
        }
        #[cfg(test)]
        hooks::before_touch(path);
        // Through the descriptor on the directory kenari made: if the path was given to a
        // successor since the check above, the touch lands on the old directory and the
        // check below sees the successor. The identity kenari holds is never read back
        // from the path.
        match stamp_dir(&state.dir, SystemTime::now()) {
            Ok(mtime) => {
                state.mtime = mtime;
                state.refreshed = Instant::now();
                delay = every;
                match identity_of(path) {
                    Ok(now) if now.key == state.key => {}
                    Ok(_) => {
                        state.lost = Some("taken over by another process".to_string());
                        return;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        state.lost = Some("removed".to_string());
                        return;
                    }
                    Err(_) => {}
                }
            }
            Err(_) if over_threshold => {
                state.lost = Some("not refreshed in time".to_string());
                return;
            }
            Err(_) => delay = Duration::from_secs(1),
        }
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        {
            let mut state = locked(&self.shared);
            state.stop = true;
            self.shared.wake.notify_all();
        }
        if let Some(handle) = self.heartbeat.take() {
            let _ = handle.join();
        }
        // Only a lock that is still the one kenari made is kenari's to remove: after a
        // takeover the directory belongs to the new owner.
        let state = locked(&self.shared);
        if state.lost.is_none() && identity_of(&self.path).is_ok_and(|id| state.owns(&id)) {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

// ---- Hermes's flock ----------------------------------------------------------------------

#[derive(Debug)]
struct FlockLock {
    real: PathBuf,
    path: PathBuf,
    file: fs::File,
}

impl FlockLock {
    /// An `flock` belongs to the open file, so what can go wrong is that the name no longer
    /// leads to it: somebody deleted `<file>.lock`, or replaced it, and a writer that opens
    /// the name now locks another file.
    #[cfg(unix)]
    fn check_owned(&self) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let ours = self
            .file
            .metadata()
            .map_err(|e| format!("could not check the lock {} ({e})", self.path.display()))?;
        match fs::metadata(&self.path) {
            Ok(there) if there.dev() == ours.dev() && there.ino() == ours.ino() => Ok(()),
            Ok(_) => Err(lost_message(
                &self.real,
                &self.path,
                "replaced by another file",
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(lost_message(&self.real, &self.path, "removed"))
            }
            Err(e) => Err(format!(
                "could not check the lock {} ({e})",
                self.path.display()
            )),
        }
    }

    #[cfg(not(unix))]
    fn check_owned(&self) -> Result<(), String> {
        match fs::metadata(&self.path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(lost_message(&self.real, &self.path, "removed"))
            }
            Err(e) => Err(format!(
                "could not check the lock {} ({e})",
                self.path.display()
            )),
        }
    }
}

impl Drop for FlockLock {
    fn drop(&mut self) {
        // Released by closing the file; said out loud first. The lock file stays: Hermes
        // leaves its own behind, and removing it would let two writers lock two files.
        let _ = FileExt::unlock(&self.file);
    }
}

/// Test-only points where a test can act as the successor at an exact moment of the
/// heartbeat. Keyed by the lock's path so tests running side by side do not meet.
#[cfg(test)]
pub(crate) mod hooks {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    type Action = Box<dyn FnOnce() + Send>;

    static BEFORE_TOUCH: Mutex<Vec<(PathBuf, Action)>> = Mutex::new(Vec::new());

    /// Run `action` once, in the heartbeat of the lock at `path`, after it has checked the
    /// directory's identity and before it refreshes the mtime.
    pub(crate) fn on_before_touch(path: &Path, action: impl FnOnce() + Send + 'static) {
        BEFORE_TOUCH
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((path.to_path_buf(), Box::new(action)));
    }

    pub(super) fn before_touch(path: &Path) {
        let action = {
            let mut all = BEFORE_TOUCH.lock().unwrap_or_else(|e| e.into_inner());
            all.iter()
                .position(|(p, _)| p == path)
                .map(|at| all.remove(at).1)
        };
        if let Some(action) = action {
            action();
        }
    }
}

#[cfg(test)]
mod tests;
