//! Running a harness's own CLI during install, and opening links.
//!
//! A command is resolved the way a launch resolves its harness (R14): a name is looked up
//! on PATH with kenari's own executable and shim directory skipped, and then runs under
//! the one deadline of [`run_with_timeout`] (R13), so a descendant that keeps the pipes
//! open cannot hold an install. Neither carries the key: it is never on argv (R1).

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use kenari_core::paths::{Os, Paths};
use kenari_core::{Error, Result};

use super::secret::redact;
use crate::manifest::{ProgramRecord, UndoRecord};
use crate::probe::{
    host_os, own_exclusions, process_env, resolve_binary, run_with_timeout, without_key, Env,
    RunFailure, SpawnTarget,
};

/// How long a harness's own CLI may run before kenari gives up on it.
pub(super) const RUN_TIMEOUT: Duration = Duration::from_secs(120);

/// How many of the last lines of a failed command are shown.
const TAIL_LINES: usize = 8;

/// The machine commands run on: the environment they inherit, the OS, and what must
/// never be resolved to (kenari itself). Injected so tests do not depend on the host.
pub(crate) struct Machine {
    pub env: Env,
    pub os: Os,
    pub exclude: Vec<PathBuf>,
}

impl Machine {
    pub fn process(paths: &Paths) -> Machine {
        Machine {
            env: process_env(),
            os: host_os(),
            exclude: own_exclusions(&[paths.legacy_home.join("bin")]),
        }
    }
}

pub(super) fn program_name(program: &ProgramRecord) -> String {
    match program {
        ProgramRecord::Path(p) => p.display().to_string(),
        ProgramRecord::Name(n) => n.clone(),
    }
}

/// What a command printed and how it ended.
#[derive(Debug)]
pub(super) struct Ran {
    pub code: Option<i32>,
    pub output: String,
}

pub(super) fn run_command(
    machine: &Machine,
    program: &ProgramRecord,
    args: &[String],
    key: &str,
    timeout: Duration,
) -> Result<Ran> {
    let name = program_name(program);
    let file = match program {
        ProgramRecord::Path(path) => path.clone(),
        ProgramRecord::Name(n) => resolve_binary(n, &machine.env, machine.os, &machine.exclude)?,
    };
    // R92: the key is not on a command line either, whole or inside a longer argument.
    if !key.is_empty() && args.iter().any(|arg| arg.contains(key)) {
        return Err(Error::msg(format!(
            "kenari will not run {name}: one of its arguments would put the Kenari key on the command line, where any program on this machine can read it (`ps`). This is a bug in kenari, not in your setup. Please report it, naming {name}"
        )));
    }
    let target = SpawnTarget::new(file, args.iter().map(OsString::from));
    // R35, R92: the command is not handed the key it was not given, nor a value that holds it.
    let env = without_key(&machine.env, Some(key), machine.os);
    let captured = run_with_timeout(&target, &env, timeout).map_err(|e| match e {
        RunFailure::Spawn(e) if e.kind() == io::ErrorKind::NotFound => Error::msg(format!(
            "{name} was not found. Install it and make sure it is on your PATH, then run kenari again"
        )),
        RunFailure::Spawn(e) if e.kind() == io::ErrorKind::PermissionDenied => Error::msg(format!(
            "{name} is not allowed to run ({e}). Check that the file is executable, then run kenari again"
        )),
        RunFailure::Spawn(e) => Error::msg(format!(
            "cannot start {name}: {e}. Run `{name} --version` yourself to see why, then run kenari again"
        )),
        RunFailure::TimedOut => Error::msg(format!(
            "{name} did not finish within {} seconds and was stopped. Run it yourself to see what it waits for, then run kenari again",
            timeout.as_secs().max(1)
        )),
        RunFailure::Wait(e) => Error::msg(format!(
            "lost track of {name}: {e}. Check whether it is still running, then run kenari again"
        )),
    })?;
    let mut output = String::from_utf8_lossy(&captured.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&captured.stderr);
    if !stderr.trim().is_empty() {
        output.push_str(&stderr);
    }
    if captured.incomplete {
        output.push_str("\n(the rest of its output was not kept)");
    }
    Ok(Ran {
        code: captured.status.code(),
        output: redact(output.trim(), key),
    })
}

pub(super) fn run_checked(
    machine: &Machine,
    program: &ProgramRecord,
    args: &[String],
    shown: &str,
    key: &str,
) -> Result<String> {
    let ran = run_command(machine, program, args, key, RUN_TIMEOUT)?;
    if ran.code == Some(0) {
        return Ok(ran.output);
    }
    let code = ran
        .code
        .map_or("a signal".to_string(), |c| format!("exit code {c}"));
    let tail: Vec<&str> = ran.output.lines().rev().take(TAIL_LINES).collect();
    let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
    Err(Error::msg(format!(
        "`{shown}` failed ({code}).{} Run it yourself to see the whole message, then run kenari again",
        if tail.is_empty() {
            String::new()
        } else {
            format!("\n{tail}\n")
        }
    )))
}

/// An undo command as shown to people. Arguments the plan marked sensitive are hidden,
/// and so is anything shaped like a key.
pub(super) fn show_undo(undo: &UndoRecord) -> String {
    let mut parts = vec![program_name(&undo.program)];
    for (i, a) in undo.args.iter().enumerate() {
        parts.push(if undo.redact.contains(&i) {
            "***".into()
        } else {
            a.clone()
        });
    }
    redact(&parts.join(" "), "")
}

/// Open `url` in a browser. False when there is none, or it could not be started: the
/// caller prints the link instead.
pub(super) fn open_url(url: &str) -> bool {
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        // rundll32 avoids cmd.exe, which would treat `&` in the URL as a command separator.
        ("rundll32", vec!["url.dll,FileProtocolHandler", url])
    } else {
        // No display, no browser: report the link instead of failing noisily.
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        ("xdg-open", vec![url])
    };
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}
