//! Safe file primitives for everything kenari writes outside its own process:
//! atomic writes that refuse symlinks, per-file advisory locks, and timestamped
//! backups. Port of `writeFileAtomic` and `withLock` from the Node CLI's `store.js`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fs4::{FileExt, TryLockError};
use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use sha2::{Digest, Sha256};

/// Backups kept per file. DESIGN.md §5.6.
pub const BACKUPS_KEPT: usize = 10;

/// Mode for files that may hold a key and for kenari's own state.
pub const PRIVATE_FILE_MODE: u32 = 0o600;

fn file_err(path: &Path, message: impl Into<String>) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

/// Lowercase hex SHA-256, the content hash used by the manifest.
pub fn hash_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// `None` when the file does not exist. A symlink is read through: only writes refuse
/// them.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(file_err(path, format!("cannot read it ({e})"))),
    }
}

pub fn read_optional_string(path: &Path) -> Result<Option<String>> {
    match read_optional(path)? {
        None => Ok(None),
        Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            file_err(
                path,
                "is not valid UTF-8, so kenari will not edit it. Fix or move it, then retry",
            )
        }),
    }
}

/// The permission bits of an existing file, `None` when it does not exist.
#[cfg(unix)]
pub fn existing_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
pub fn existing_mode(path: &Path) -> Option<u32> {
    fs::symlink_metadata(path).ok().map(|_| 0o644)
}

/// Set permission bits on an existing file. A no-op where modes do not exist.
pub fn set_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|e| file_err(path, format!("cannot set its mode to {mode:o} ({e})")))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Create `dir` and parents. Newly created directories are 0700 when `private`.
pub fn ensure_dir(dir: &Path, private: bool) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    #[cfg(not(unix))]
    let _ = private;
    builder
        .create(dir)
        .map_err(|e| file_err(dir, format!("cannot create the directory ({e})")))
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replace `path` with `contents` atomically: write a sibling temp file, fsync, rename.
///
/// - A symlink at `path` is refused, never replaced and never followed: the user
///   pointed their config somewhere on purpose.
/// - An existing file keeps its mode. A new file gets `new_mode`.
/// - On Windows the rename is retried, because editors and antivirus hold files open
///   for a moment (EPERM, EBUSY, EACCES).
pub fn write_atomic(path: &Path, contents: &[u8], new_mode: u32) -> Result<()> {
    let mode = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(file_err(
                path,
                "is a symlink. kenari will not replace it with a regular file. Point kenari at the real file, or edit it by hand",
            ));
        }
        Ok(_) => existing_mode(path).unwrap_or(new_mode),
        Err(e) if e.kind() == io::ErrorKind::NotFound => new_mode,
        Err(e) => return Err(file_err(path, format!("cannot inspect it ({e})"))),
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure_dir(parent, false)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(
        ".{name}.kenari-{}-{}.tmp",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    write_temp(&tmp, contents, mode).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        file_err(path, format!("cannot write it ({e})"))
    })?;
    let attempts = if cfg!(windows) { 5 } else { 1 };
    rename_with_retry(&tmp, path, attempts).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        file_err(path, format!("cannot replace it ({e})"))
    })
}

fn write_temp(tmp: &Path, contents: &[u8], mode: u32) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    let mut file = options.open(tmp)?;
    // The open mode is masked by the umask, and an existing file's mode must win.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    file.write_all(contents)?;
    file.sync_all()
}

/// EPERM, EBUSY and EACCES on Windows; sharing and lock violations (32, 33) too.
fn retriable(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32 | 33))
}

fn rename_with_retry(from: &Path, to: &Path, mut attempts: u32) -> io::Result<()> {
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                attempts = attempts.saturating_sub(1);
                if attempts == 0 || !retriable(&e) {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Delete `path`. Refuses symlinks for the same reason [`write_atomic`] does.
/// Returns whether a file was removed.
pub fn remove_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(file_err(
            path,
            "is a symlink. kenari will not delete it. Remove it by hand if you no longer want it",
        )),
        Ok(_) => fs::remove_file(path)
            .map(|()| true)
            .map_err(|e| file_err(path, format!("cannot delete it ({e})"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(file_err(path, format!("cannot inspect it ({e})"))),
    }
}

/// An advisory lock held until dropped. The OS releases it if the process dies, so
/// there is no stale-lock problem to solve (the Node CLI needed pid files for that).
#[derive(Debug)]
pub struct FileLock {
    file: File,
    target: PathBuf,
}

impl FileLock {
    pub fn target(&self) -> &Path {
        &self.target
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

/// Lock files live under `<state>/locks/`, named by a hash of the target path, so
/// nothing is ever dropped next to the user's own config files. They are never
/// deleted: removing a lock file another process has open would split the lock.
fn lock_path(paths: &Paths, target: &Path) -> PathBuf {
    let hash = hash_bytes(target.to_string_lossy().as_bytes());
    paths
        .state
        .join("locks")
        .join(format!("{}.lock", &hash[..24]))
}

/// Take an exclusive lock for `target`, polling until `timeout`.
pub fn lock(paths: &Paths, target: &Path, timeout: Duration) -> Result<FileLock> {
    let lock_file = lock_path(paths, target);
    if let Some(dir) = lock_file.parent() {
        ensure_dir(dir, true)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_file)
        .map_err(|e| file_err(&lock_file, format!("cannot open the lock file ({e})")))?;
    let deadline = Instant::now() + timeout;
    loop {
        match FileExt::try_lock(&file) {
            Ok(()) => {
                return Ok(FileLock {
                    file,
                    target: target.to_path_buf(),
                })
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => {
                return Err(file_err(&lock_file, format!("cannot lock it ({e})")))
            }
        }
        if Instant::now() >= deadline {
            return Err(Error::msg(format!(
                "another kenari process is changing {}. Wait for it to finish, then run the command again",
                target.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn backup_dir_for(paths: &Paths, target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let hash = hash_bytes(target.to_string_lossy().as_bytes());
    paths.backups_dir().join(format!("{name}-{}", &hash[..8]))
}

/// Copy the current `target` into `<backups>/<name>-<hash>/<epoch-ms>.bak` (0600:
/// it may hold a key) and prune to the newest [`BACKUPS_KEPT`]. `None` when there is
/// nothing to back up.
pub fn backup(paths: &Paths, target: &Path) -> Result<Option<PathBuf>> {
    let Some(bytes) = read_optional(target)? else {
        return Ok(None);
    };
    let dir = backup_dir_for(paths, target);
    ensure_dir(&dir, true)?;
    // Strictly increasing even within one millisecond (or after a clock step back), or
    // pruning could delete a newer backup that sorts before an older one.
    let newest = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_suffix(".bak")?
                .parse::<u128>()
                .ok()
        })
        .max();
    let stamp = newest.map_or(now_millis(), |n| (n + 1).max(now_millis()));
    let dest = dir.join(format!("{stamp:016}.bak"));
    write_atomic(&dest, &bytes, PRIVATE_FILE_MODE)?;
    prune_backups(&dir)?;
    Ok(Some(dest))
}

fn prune_backups(dir: &Path) -> Result<()> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .map_err(|e| file_err(dir, format!("cannot list backups ({e})")))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bak"))
        .map(|entry| entry.path())
        .collect();
    // Zero-padded timestamps sort lexically in time order.
    names.sort();
    let excess = names.len().saturating_sub(BACKUPS_KEPT);
    for old in names.into_iter().take(excess) {
        let _ = fs::remove_file(old);
    }
    Ok(())
}

/// Backups of `target`, oldest first.
pub fn list_backups(paths: &Paths, target: &Path) -> Vec<PathBuf> {
    let mut found: Vec<_> = fs::read_dir(backup_dir_for(paths, target))
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

#[cfg(test)]
pub(crate) fn test_paths(root: &Path) -> Paths {
    Paths {
        config: root.join("config"),
        state: root.join("state"),
        cache: root.join("cache"),
        runtime: root.join("run"),
        legacy_home: root.join("legacy"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn write_atomic_creates_parents_and_writes() {
        let dir = tmp();
        let f = dir.path().join("a").join("b.txt");
        write_atomic(&f, b"hello", 0o600).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "hello");
    }

    #[test]
    fn write_atomic_leaves_no_temp_files() {
        let dir = tmp();
        let f = dir.path().join("x.txt");
        write_atomic(&f, b"1", 0o600).unwrap();
        write_atomic(&f, b"2", 0o600).unwrap();
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_refuses_symlink() {
        let dir = tmp();
        let real = dir.path().join("real.txt");
        fs::write(&real, "x").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = write_atomic(&link, b"y", 0o600).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&real).unwrap(), "x");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_preserves_existing_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let f = dir.path().join("m.txt");
        fs::write(&f, "x").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&f, b"y", 0o600).unwrap();
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_new_file_gets_the_requested_mode_despite_umask() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let f = dir.path().join("secret.txt");
        write_atomic(&f, b"k", 0o600).unwrap();
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn read_optional_is_none_when_missing() {
        let dir = tmp();
        assert_eq!(read_optional(&dir.path().join("nope")).unwrap(), None);
    }

    #[test]
    fn read_optional_string_rejects_non_utf8() {
        let dir = tmp();
        let f = dir.path().join("bin");
        fs::write(&f, [0xff, 0xfe]).unwrap();
        assert!(read_optional_string(&f)
            .unwrap_err()
            .to_string()
            .contains("UTF-8"));
    }

    #[cfg(unix)]
    #[test]
    fn remove_file_refuses_symlink_and_tolerates_missing() {
        let dir = tmp();
        let real = dir.path().join("real");
        fs::write(&real, "x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(remove_file(&link).is_err());
        assert!(real.exists());
        assert!(remove_file(&real).unwrap());
        assert!(!remove_file(&real).unwrap());
    }

    #[test]
    fn hash_is_stable_sha256() {
        assert_eq!(
            hash_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn lock_serializes_and_times_out_with_a_clear_message() {
        let dir = tmp();
        let paths = test_paths(dir.path());
        let target = dir.path().join("settings.json");
        let held = lock(&paths, &target, Duration::from_secs(1)).unwrap();
        let err = lock(&paths, &target, Duration::from_millis(100)).unwrap_err();
        assert!(err.to_string().contains("another kenari process"), "{err}");
        assert!(err.to_string().contains("settings.json"), "{err}");
        drop(held);
        lock(&paths, &target, Duration::from_millis(100)).unwrap();
    }

    #[test]
    fn locks_for_different_files_do_not_block_each_other() {
        let dir = tmp();
        let paths = test_paths(dir.path());
        let _a = lock(&paths, &dir.path().join("a"), Duration::from_millis(50)).unwrap();
        let _b = lock(&paths, &dir.path().join("b"), Duration::from_millis(50)).unwrap();
    }

    #[test]
    fn lock_waits_for_a_release_inside_the_timeout() {
        let dir = tmp();
        let paths = test_paths(dir.path());
        let target = dir.path().join("t");
        let held = lock(&paths, &target, Duration::from_secs(1)).unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(held);
        });
        lock(&paths, &target, Duration::from_secs(5)).unwrap();
        releaser.join().unwrap();
    }

    #[test]
    fn backup_copies_current_contents_and_skips_missing_files() {
        let dir = tmp();
        let paths = test_paths(dir.path());
        let f = dir.path().join("cfg.json");
        assert_eq!(backup(&paths, &f).unwrap(), None);
        fs::write(&f, "v1").unwrap();
        let b = backup(&paths, &f).unwrap().unwrap();
        assert!(b.starts_with(paths.backups_dir()));
        assert_eq!(fs::read_to_string(b).unwrap(), "v1");
    }

    #[test]
    fn backups_keep_the_latest_ten_per_file() {
        let dir = tmp();
        let paths = test_paths(dir.path());
        let f = dir.path().join("cfg.json");
        let other = dir.path().join("other.json");
        fs::write(&other, "o").unwrap();
        backup(&paths, &other).unwrap();
        for i in 0..14 {
            fs::write(&f, format!("v{i}")).unwrap();
            backup(&paths, &f).unwrap();
        }
        let kept = list_backups(&paths, &f);
        assert_eq!(kept.len(), BACKUPS_KEPT);
        assert_eq!(
            fs::read_to_string(&kept[0]).unwrap(),
            "v4",
            "oldest four are pruned"
        );
        assert_eq!(fs::read_to_string(kept.last().unwrap()).unwrap(), "v13");
        assert_eq!(
            list_backups(&paths, &other).len(),
            1,
            "other files are untouched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn backups_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let paths = test_paths(dir.path());
        let f = dir.path().join("cfg.json");
        fs::write(&f, "key").unwrap();
        let b = backup(&paths, &f).unwrap().unwrap();
        assert_eq!(
            fs::metadata(&b).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(b.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
