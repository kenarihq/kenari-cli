//! Safe file primitives for everything kenari does to files outside its own process:
//! reads, deletes that refuse symlinks, per-file advisory locks, and timestamped
//! backups. Writes go through [`kenari_core::fsx`] (review decision R4); this module has
//! no atomic writer of its own.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fs4::{FileExt, TryLockError};
use kenari_core::fsx::{self, Mode};
use kenari_core::paths::Paths;
use kenari_core::{Error, Result};
use sha2::{Digest, Sha256};

/// Backups kept per file. DESIGN.md §5.6.
pub const BACKUPS_KEPT: usize = 10;

/// Mode for files that may hold a key and for kenari's own state.
pub const PRIVATE_FILE_MODE: u32 = 0o600;

/// A file problem with the path and what to do about it.
pub(crate) fn file_err(path: &Path, message: impl Into<String>) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

/// An io failure while `doing` something to `path`, ending in a next step that fits the
/// kind of failure, so a plain "permission denied" never reaches the user alone.
pub(crate) fn io_err(path: &Path, doing: &str, e: &io::Error) -> Error {
    let next = match e.kind() {
        io::ErrorKind::PermissionDenied => {
            "Check that you own it and can write there (ls -l), then run the command again"
        }
        io::ErrorKind::NotFound => "Check that the path exists, then run the command again",
        io::ErrorKind::AlreadyExists => "Move the existing one aside, then run the command again",
        io::ErrorKind::StorageFull => "Free some disk space, then run the command again",
        _ => "Check the disk and the permissions on it, then run the command again",
    };
    file_err(path, format!("cannot {doing} ({e}). {next}"))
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
    match kenari_core::fsx::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(path, "read it", &e)),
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

/// The permission bits of an existing file (never through a symlink), `None` when it
/// does not exist or the OS has no such bits.
pub fn existing_mode(path: &Path) -> Option<u32> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Make an existing file exactly `mode`, without rewriting it. For a secret copy whose
/// content was already right but whose mode was not (a 0644 file kenari wrote into
/// earlier, or the user chmod-ed). A symlink is refused, not followed. A no-op where
/// modes do not exist.
pub fn ensure_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path).map_err(|e| io_err(path, "inspect it", &e))?;
        if meta.file_type().is_symlink() {
            return Err(file_err(
                path,
                "is a symlink. kenari will not change its permissions. Point kenari at the real file",
            ));
        }
        if meta.permissions().mode() & 0o7777 != mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))
                .map_err(|e| io_err(path, &format!("set its mode to {mode:o}"), &e))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Delete `path`. Refuses symlinks for the same reason [`fsx::write_atomic`] does.
/// Returns whether a file was removed.
pub fn remove_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(file_err(
            path,
            "is a symlink. kenari will not delete it. Remove it by hand if you no longer want it",
        )),
        Ok(_) => fs::remove_file(path)
            .map(|()| true)
            .map_err(|e| io_err(path, "delete it", &e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(path, "inspect it", &e)),
    }
}

/// An advisory lock held until dropped. The OS releases it if the process dies, so
/// there is no stale-lock problem to solve (the Node CLI needed pid files for that).
#[derive(Debug)]
pub struct FileLock {
    file: File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

/// Lock files live under `<state>/locks/`, named by a hash of the target path, so
/// nothing is ever dropped next to the user's own config files. They are never
/// deleted: removing a lock file another process has open would split the lock.
fn lock_path(state: &Path, target: &Path) -> PathBuf {
    let hash = hash_bytes(target.to_string_lossy().as_bytes());
    state.join("locks").join(format!("{}.lock", &hash[..24]))
}

/// Take an exclusive lock for `target`, polling until `timeout`.
pub fn lock(paths: &Paths, target: &Path, timeout: Duration) -> Result<FileLock> {
    lock_in(&paths.state, target, timeout)
}

/// [`lock`] for a caller that has the state directory but not the whole [`Paths`].
pub fn lock_in(state: &Path, target: &Path, timeout: Duration) -> Result<FileLock> {
    let lock_file = lock_path(state, target);
    if let Some(dir) = lock_file.parent() {
        fsx::ensure_private_dir(dir)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_file)
        .map_err(|e| io_err(&lock_file, "open the lock file", &e))?;
    let deadline = Instant::now() + timeout;
    loop {
        match FileExt::try_lock(&file) {
            Ok(()) => return Ok(FileLock { file }),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(io_err(&lock_file, "lock it", &e)),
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

/// The directories above `path` that do not exist yet, outermost first: what a write of
/// `path` would create. Recorded with the file, so `remove` can take them away again.
pub fn missing_dirs(path: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d.as_os_str().is_empty() || std::fs::symlink_metadata(d).is_ok() {
            break;
        }
        missing.push(d.to_path_buf());
        dir = d.parent();
    }
    missing.reverse();
    missing
}

/// Remove `dirs` (outermost first, as [`missing_dirs`] lists them), innermost first, each
/// only while it is empty. One that holds anything stays, and so do its parents: it is
/// somebody's now.
pub fn remove_empty_dirs(dirs: &[PathBuf]) {
    for dir in dirs.iter().rev() {
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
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
    fsx::ensure_private_dir(&dir)?;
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
    fsx::write_atomic(&dest, &bytes, Mode::Private)?;
    prune_backups(&dir)?;
    Ok(Some(dest))
}

fn prune_backups(dir: &Path) -> Result<()> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .map_err(|e| io_err(dir, "list the backups", &e))?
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
