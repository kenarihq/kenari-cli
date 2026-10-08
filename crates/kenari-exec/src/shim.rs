//! Shims (docs/m4-spec.md D5): `~/.kenari/bin/<binary>` scripts that run
//! `kenari run <harness> -- "$@"`, so a plain `opencode` goes through the router.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::{Error, Result};
use kenari_plan::{InstallPlan, Op};

use crate::probe::{binary_candidates, canonical, is_runnable};

/// Present in the first lines of every shim, in a comment of its language. What
/// [`is_shim_file`] looks for.
pub const MARKER: &str = "kenari-shim v1";
/// Set to `1` by a shim before it runs `kenari run`.
pub const SHIM_ENV: &str = "KENARI_SHIM";

/// One file of a shim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShimFile {
    pub path: PathBuf,
    pub contents: String,
    pub mode: u32,
}

/// The manifest record id of the shim of `harness`: distinct from a persistent setup of the
/// same harness.
pub fn record_id(harness: &str) -> String {
    format!("shim:{harness}")
}

/// The harness id of a shim record id.
pub fn harness_of_record(record: &str) -> Option<&str> {
    record.strip_prefix("shim:")
}

/// A name a shim may have: plain characters only, so it cannot leave its directory, be
/// taken for an option or run a command, and never `kenari` (a shim of kenari is a loop).
fn check_binary(binary: &str) -> Result<()> {
    let plain = !binary.is_empty()
        && binary
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !binary.starts_with(['-', '.']);
    let kenari = binary.eq_ignore_ascii_case("kenari");
    if plain && !kenari {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "{binary:?} cannot be the name of a shim: use the name of the program the harness installs"
        )))
    }
}

fn check_harness(harness: &str) -> Result<()> {
    let plain = !harness.is_empty()
        && harness
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if plain {
        Ok(())
    } else {
        Err(Error::msg(format!("{harness:?} is not a harness id")))
    }
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The files of the shim for `binary`, which runs `harness` through `kenari_exe`:
/// POSIX `sh` (`<binary>`), or on Windows a `.cmd` and a `.ps1`. Each is an owned file of
/// mode 0755, written into `dir`.
pub fn shim_files(
    dir: &Path,
    binary: &str,
    harness: &str,
    kenari_exe: &Path,
    os: Os,
) -> Result<Vec<ShimFile>> {
    check_binary(binary)?;
    check_harness(harness)?;
    let exe = kenari_exe.display().to_string();
    if os != Os::Windows {
        let contents = format!(
            "#!/bin/sh\n\
             # {MARKER} for {harness}. Written by `kenari shim install {harness}`; `kenari shim remove {harness}` deletes it.\n\
             {SHIM_ENV}=1\n\
             export {SHIM_ENV}\n\
             KENARI_BIN={}\n\
             [ -x \"$KENARI_BIN\" ] || KENARI_BIN=kenari\n\
             exec \"$KENARI_BIN\" run {harness} -- \"$@\"\n",
            sh_quote(&exe)
        );
        return Ok(vec![ShimFile {
            path: dir.join(binary),
            contents,
            mode: 0o755,
        }]);
    }
    let cmd_exe = exe.replace('%', "%%");
    let cmd = [
        "@echo off".to_string(),
        format!("rem {MARKER} for {harness}. Written by `kenari shim install {harness}`; `kenari shim remove {harness}` deletes it."),
        "setlocal".to_string(),
        format!("set \"{SHIM_ENV}=1\""),
        format!("\"{cmd_exe}\" run {harness} -- %*"),
        "exit /b %ERRORLEVEL%".to_string(),
    ]
    .join("\r\n")
        + "\r\n";
    let ps_exe = exe.replace('\'', "''");
    let ps1 = format!(
        "# {MARKER} for {harness}. Written by `kenari shim install {harness}`; `kenari shim remove {harness}` deletes it.\n\
         $env:{SHIM_ENV} = '1'\n\
         try {{\n\
         \x20 & '{ps_exe}' run {harness} -- @args\n\
         \x20 exit $LASTEXITCODE\n\
         }} finally {{\n\
         \x20 Remove-Item Env:{SHIM_ENV} -ErrorAction SilentlyContinue\n\
         }}\n"
    );
    Ok(vec![
        ShimFile {
            path: dir.join(format!("{binary}.cmd")),
            contents: cmd,
            mode: 0o755,
        },
        ShimFile {
            path: dir.join(format!("{binary}.ps1")),
            contents: ps1,
            mode: 0o755,
        },
    ])
}

/// The plan that writes `files`: owned files, so `remove` deletes them and nothing else.
pub fn shim_plan(files: &[ShimFile]) -> InstallPlan {
    InstallPlan {
        ops: files
            .iter()
            .map(|f| Op::WriteOwnedFile {
                path: f.path.clone(),
                contents: f.contents.clone(),
                mode: Some(f.mode),
            })
            .collect(),
        ..InstallPlan::default()
    }
}

/// Whether `path` is a shim kenari wrote: a regular file with [`MARKER`] in its first
/// lines. A program that mentions the word deeper in is not one.
pub fn is_shim_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = Vec::new();
    if file.take(512).read_to_end(&mut head).is_err() {
        return false;
    }
    String::from_utf8_lossy(&head)
        .lines()
        .take(3)
        .any(|line| line.contains(MARKER))
}

/// Where a shim stands on PATH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathStatus {
    /// The shim directory comes before any directory that has the program: the shim wins.
    Ahead,
    /// A directory before it has the program; this file is found first.
    Behind { first: PathBuf },
    /// The shim directory is not on PATH.
    NotOnPath,
}

/// Where the shim directory `dir` stands against `binary` on `path_var`.
pub fn path_status(dir: &Path, binary: &str, path_var: &OsStr, os: Os) -> PathStatus {
    let shim_dir = canonical(dir);
    let no_env = crate::probe::Env::new();
    let on_path = std::env::split_paths(path_var)
        .any(|entry| !entry.as_os_str().is_empty() && canonical(&entry) == shim_dir);
    if !on_path {
        return PathStatus::NotOnPath;
    }
    for entry in std::env::split_paths(path_var) {
        if entry.as_os_str().is_empty() {
            continue;
        }
        if canonical(&entry) == shim_dir {
            return PathStatus::Ahead;
        }
        for name in binary_candidates(binary, &no_env, os) {
            let candidate = entry.join(&name);
            if is_runnable(&canonical(&candidate)) {
                return PathStatus::Behind { first: candidate };
            }
        }
    }
    PathStatus::NotOnPath
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShimShell {
    Sh,
    Fish,
    Pwsh,
}

fn under_home(dir: &Path, home: Option<&Path>) -> Option<String> {
    let rest = dir.strip_prefix(home?).ok()?;
    let rest = rest.to_str()?;
    Some(format!("$HOME/{}", rest.replace('\\', "/")))
}

fn double_quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        if matches!(c, '\\' | '"' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// The one line that puts `dir` first on PATH in `shell`. A directory under `home` is
/// written with `$HOME`, so the line is the same on every machine of the person's.
pub fn path_line(shell: ShimShell, dir: &Path, home: Option<&Path>) -> String {
    let shown = dir.display().to_string();
    let homed = under_home(dir, home);
    match shell {
        ShimShell::Sh => {
            // `$HOME` must stay live; a `$` anywhere else is text.
            let inner = match &homed {
                Some(h) => h.clone(),
                None => shown
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('$', "\\$")
                    .replace('`', "\\`"),
            };
            format!("export PATH=\"{inner}:$PATH\"")
        }
        ShimShell::Fish => match &homed {
            Some(h)
                if h.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'$' | b'/' | b'.' | b'_' | b'-')
                }) =>
            {
                format!("fish_add_path {h}")
            }
            Some(h) => format!(
                "fish_add_path {}",
                double_quoted(h).replace("\\$HOME", "$HOME")
            ),
            None => format!(
                "fish_add_path '{}'",
                shown.replace('\\', "\\\\").replace('\'', "\\'")
            ),
        },
        ShimShell::Pwsh => format!(
            "$env:PATH = '{}' + [IO.Path]::PathSeparator + $env:PATH",
            shown.replace('\'', "''")
        ),
    }
}

#[cfg(test)]
mod tests;
