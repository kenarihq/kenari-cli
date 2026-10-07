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
//! tightened when they already exist. Arbitrary ancestors are never touched.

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
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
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
    {
        use std::os::unix::fs::PermissionsExt;
        // `mode` above applies only to directories we just created. One that was already
        // there (an older version, `mkdir` by hand) may be 0755 or worse, and then a
        // 0600 file inside it can still be replaced by anyone with write access to it.
        let meta = fs::metadata(dir).map_err(|e| {
            file_err(
                dir,
                format!("cannot inspect the directory ({e}). Check its permissions"),
            )
        })?;
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
                file_err(
                    dir,
                    format!(
                        "cannot make the directory private ({e}). Run: chmod 700 {}",
                        dir.display()
                    ),
                )
            })?;
        }
    }
    Ok(())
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

fn file_err(path: &Path, message: impl Into<String>) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

#[cfg(test)]
mod tests;
