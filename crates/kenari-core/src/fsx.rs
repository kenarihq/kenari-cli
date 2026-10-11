//! The one safe-write module. DESIGN.md §1 and §5.6, review decision R4.
//!
//! Everything kenari writes to disk (config, catalog cache, credentials, and what
//! `kenari-exec` writes into harness configs) goes through [`write_atomic`]:
//!
//! - the bytes land in a unique, exclusively created temp file next to the target
//!   (random suffix, `create_new`), are flushed, then renamed over the target, so a
//!   reader never sees half a file and two writers never share a temp file;
//! - a symlink at the destination is refused: never followed, never replaced;
//! - the mode is chosen per call with [`Mode`];
//! - on Windows the rename is retried, because editors and antivirus hold files open
//!   for a moment (PermissionDenied, and raw errors 32 and 33).
//!
//! Directories kenari owns are made private with [`ensure_private_dir`]: mode 0700,
//! tightened when they already exist. Arbitrary ancestors are never touched, and a
//! directory that is a symlink is checked and warned about, never chmodded (R18).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use crate::{Error, Result};

/// How [`write_atomic`] chooses the mode of the file it writes (Unix; ignored elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A file kenari owns: always 0600, and its parent directory is made private
    /// (0700, tightened if it already exists).
    Private,
    /// A file somebody else owns: an existing file keeps its mode, a new one gets
    /// `new`. Missing parents are created with default permissions and existing ones
    /// are left alone.
    Keep { new: u32 },
    /// Exactly this mode, whatever the file had before (secret copies are 0600 even
    /// when the user's file was 0644). Parents are treated as in [`Mode::Keep`].
    Exact(u32),
}

/// Replace `path` with `contents`. See the module docs for the guarantees.
pub fn write_atomic(path: &Path, contents: &[u8], mode: Mode) -> Result<()> {
    write_atomic_checked(path, contents, mode, &|| Ok(()))
}

/// [`write_atomic`] that asks `before_rename` once the new bytes are on disk beside `path`
/// and the rename is next. When it returns an error nothing replaces `path`: the
/// temporary file is removed and the error is returned. For a write that must hold a lock
/// to the last moment (R84): the caller checks there that it still owns it.
pub fn write_atomic_checked(
    path: &Path,
    contents: &[u8],
    mode: Mode,
    before_rename: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let existing_mode = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(file_err(
                path,
                "is a symlink. kenari will not replace it with a regular file. \
                 Point kenari at the real file, or edit it by hand",
            ));
        }
        Ok(meta) if meta.is_dir() => {
            return Err(file_err(
                path,
                "is a directory, but kenari needs to write a file there. Move the directory away, then retry",
            ));
        }
        Ok(meta) => Some(mode_bits(&meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(file_err(
                path,
                format!("cannot inspect it ({e}). Check the permissions of its directory"),
            ));
        }
    };
    let file_mode = match mode {
        Mode::Private => 0o600,
        Mode::Keep { new } => existing_mode.flatten().unwrap_or(new),
        Mode::Exact(exact) => exact,
    };

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if mode == Mode::Private {
        ensure_private_dir(parent)?;
    } else {
        fs::create_dir_all(parent).map_err(|e| {
            file_err(
                parent,
                format!("cannot create the directory ({e}). Check that its parent is writable"),
            )
        })?;
    }

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (tmp, mut file) = create_temp(parent, &name, file_mode).map_err(|e| {
        file_err(
            path,
            format!("cannot write it ({e}). Check that its directory is writable and the disk is not full"),
        )
    })?;
    let written = file
        .write_all(contents)
        .and_then(|()| set_mode(&file, file_mode))
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(file_err(
            path,
            format!("cannot write it ({e}). Check that the disk is not full"),
        ));
    }
    if let Err(e) = before_rename() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let attempts = if cfg!(windows) { 5 } else { 1 };
    if let Err(e) = rename_with_retry(&tmp, path, attempts) {
        let _ = fs::remove_file(&tmp);
        return Err(file_err(
            path,
            format!(
                "cannot replace it ({e}). If another program has it open, close that and retry"
            ),
        ));
    }
    Ok(())
}

/// Create `dir` (and missing parents, all 0700 on Unix) and make sure `dir` itself is
/// 0700. For directories kenari owns: its config, cache and state directories and the
/// run directories under them. Never call it on a directory that belongs to the user.
///
/// A `dir` that is a symlink is never chmodded (R18): the target may be a directory
/// somebody else owns and shares. kenari checks the target's mode instead and prints a
/// warning to stderr, once per path per process, when it is not 0700.
///
/// Inside [`collecting_warnings`] the line is kept for the caller instead of printed: a
/// thread that runs while a harness owns the terminal must not write into it (R49).
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
    if let Some(warning) = ensure_private_dir_reporting(dir)? {
        if let Some(line) = warning_line_once(dir, &warning) {
            let kept = COLLECTED.with(|sink| match sink.borrow_mut().as_mut() {
                Some(lines) => {
                    lines.push(line.clone());
                    true
                }
                None => false,
            });
            if !kept {
                eprintln!("{line}");
            }
        }
    }
    Ok(())
}

thread_local! {
    static COLLECTED: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// Run `body`, keeping the warnings [`ensure_private_dir`] would have printed on this
/// thread, and return them with its result. The quiet variant for threads that run
/// beside a harness: they cannot print, and the caller says what they found once the
/// harness has exited.
pub fn collecting_warnings<T>(body: impl FnOnce() -> T) -> (T, Vec<String>) {
    let before = COLLECTED.with(|sink| sink.borrow_mut().replace(Vec::new()));
    let result = body();
    let lines = COLLECTED.with(|sink| std::mem::replace(&mut *sink.borrow_mut(), before));
    (result, lines.unwrap_or_default())
}

/// [`ensure_private_dir`], returning the warning instead of printing it.
pub fn ensure_private_dir_reporting(dir: &Path) -> Result<Option<String>> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| {
        file_err(
            dir,
            format!("cannot create the directory ({e}). Check that its parent is writable"),
        )
    })?;
    #[cfg(unix)]
    let warning = tighten(dir)?;
    #[cfg(not(unix))]
    let warning = None;
    Ok(warning)
}

#[cfg(unix)]
fn tighten(dir: &Path) -> Result<Option<String>> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let inspect = |e: io::Error| {
        file_err(
            dir,
            format!("cannot inspect the directory ({e}). Check its permissions"),
        )
    };
    let link = fs::symlink_metadata(dir).map_err(inspect)?;
    if link.file_type().is_symlink() {
        // Look at the target, never change it.
        let target = fs::metadata(dir).map_err(inspect)?;
        let bits = target.permissions().mode() & 0o777;
        return Ok((bits != 0o700).then(|| {
            // Paths are text we did not write and may embed a key (R5, G5).
            crate::redact::redact(&format!(
                "{} is a symlink to a directory with mode {bits:03o}. kenari does not change \
                 permissions through a symlink, so files kenari keeps there may be readable by \
                 others. Run: chmod 700 {}",
                dir.display(),
                fs::canonicalize(dir)
                    .unwrap_or_else(|_| dir.to_path_buf())
                    .display()
            ))
        }));
    }
    // `mode` in the builder applies only to directories we just created. One that was
    // already there (an older version, `mkdir` by hand) may be 0755 or worse, and then a
    // 0600 file inside it can still be replaced by anyone with write access to it.
    if link.permissions().mode() & 0o777 != 0o700 {
        // chmod the directory we inspected, not whatever the name points at by now: open
        // it, and refuse if it is not the same inode (swapped for a symlink meanwhile).
        let handle = fs::File::open(dir).map_err(inspect)?;
        let opened = handle.metadata().map_err(inspect)?;
        if (opened.dev(), opened.ino()) != (link.dev(), link.ino()) {
            return Err(file_err(
                dir,
                "changed while kenari was checking it. Retry the command",
            ));
        }
        handle
            .set_permissions(fs::Permissions::from_mode(0o700))
            .map_err(|e| {
                file_err(
                    dir,
                    format!(
                        "cannot make the directory private ({e}). Run: chmod 700 {}",
                        dir.display()
                    ),
                )
            })?;
    }
    Ok(None)
}

/// The stderr line for `warning`, the first time `dir` is seen in this process.
fn warning_line_once(dir: &Path, warning: &str) -> Option<String> {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    let first = seen
        .lock()
        .map(|mut s| s.insert(dir.to_path_buf()))
        .unwrap_or(true);
    first.then(|| crate::redact::redact(&format!("kenari: warning: {warning}")))
}

/// A uniquely named sibling of the target, created exclusively so it can neither be
/// shared with another writer nor be a planted symlink.
fn create_temp(parent: &Path, name: &str, mode: u32) -> io::Result<(std::path::PathBuf, fs::File)> {
    let mut last = None;
    for _ in 0..16 {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random)
            .map_err(|e| io::Error::other(format!("no random numbers available: {e}")))?;
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let tmp = parent.join(format!(".{name}.kenari-{suffix}.tmp"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = mode;
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temp file name")))
}

#[cfg(unix)]
fn mode_bits(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_bits(_: &fs::Metadata) -> Option<u32> {
    None
}

/// The open mode is masked by the umask, and an existing file's mode must win, so the
/// final mode is always set explicitly.
#[cfg(unix)]
fn set_mode(file: &fs::File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &fs::File, _: u32) -> io::Result<()> {
    Ok(())
}

/// A Windows rename onto a file another process has open fails transiently with
/// PermissionDenied, or a sharing (32) or lock (33) violation.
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

/// `fs::read`, for a file another kenari process or thread may be replacing at this moment.
///
/// [`write_atomic`] swaps the new file in with a rename. On Unix a reader holds the old file
/// or the new one, never neither. On Windows the swap has a moment in which opening the
/// name fails with "access denied" (the old file is being deleted, the new one not yet
/// there), so a reader that gives up on the first refusal reports a credentials file as
/// unreadable that is only being rewritten. The same transient errors the writer retries
/// are retried here, a few times, before they are reported.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let attempts = if cfg!(windows) { 20 } else { 1 };
    retrying(attempts, || fs::read(path))
}

/// [`read`] as text.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    let attempts = if cfg!(windows) { 20 } else { 1 };
    retrying(attempts, || fs::read_to_string(path))
}

fn retrying<T>(mut attempts: u32, mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match action() {
            Ok(value) => return Ok(value),
            Err(e) => {
                attempts = attempts.saturating_sub(1);
                if attempts == 0 || !retriable(&e) {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn file_err(path: &Path, message: impl Into<String>) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

#[cfg(test)]
mod tests;
