//! The real [`Probe`], the binary resolution the launcher and the installer share, and
//! the one bounded way to run a short command ([`run_with_timeout`]).
//!
//! Ported from `supervisor.js` of the v2 Node CLI (`binaryCandidates`, `resolveBinary`).
//! Every function takes the platform and the environment as arguments instead of
//! reading them, so the Windows behaviour is covered by tests that run on any machine.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kenari_core::endpoint::{is_launch_key_env, LEGACY_KEY_ENVS};
use kenari_core::paths::Os;
use kenari_core::{Error, Result};
use kenari_plan::{FileState, Probe, ProbeOutput, Program, UnreadReason};

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// `Probe::output` gives a harness this long to print its version.
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(5);
/// `Probe::read_to_string` is for config files, not for logs or databases.
const READ_LIMIT: u64 = 1024 * 1024;
/// Most bytes [`run_with_timeout`] keeps of each stream. A tool that prints more has
/// the rest read and dropped, so it never blocks on a full pipe.
const CAPTURE_LIMIT: usize = 256 * 1024;
/// After a command exits, how long its pipes may stay open before kenari stops waiting
/// for them. A descendant that inherited them (`tool &`) would otherwise hold kenari
/// for as long as it lives.
const DRAIN_GRACE: Duration = Duration::from_millis(500);

/// A process environment. `OsString` on both sides: a path with a byte that is not
/// UTF-8 is a legal value on Unix and has to reach the harness unchanged.
pub(crate) type Env = BTreeMap<OsString, OsString>;

/// The running process's whole environment, nothing dropped.
pub(crate) fn process_env() -> Env {
    std::env::vars_os().collect()
}

/// Whether `name` is a variable the Kenari key travels under, or ever did (R81): a legacy
/// name (`KENARI_API_KEY`) or one shaped like a per-launch name. Windows folds case.
pub(crate) fn is_key_name(name: &str, os: Os) -> bool {
    let matches = |candidate: &str| match os {
        Os::Windows => name.eq_ignore_ascii_case(candidate),
        _ => name == candidate,
    };
    LEGACY_KEY_ENVS.iter().any(|n| matches(n))
        || is_launch_key_env(&match os {
            Os::Windows => name.to_ascii_uppercase(),
            _ => name.to_string(),
        })
}

/// `env` as a child may see it (R35, R81): without `KENARI_API_KEY`, without a variable
/// named like a per-launch key (a stale one from a nested run) and without any variable
/// whose value is the current Kenari key. A child gets the key only from an explicit
/// `EnvValue::Key`, never by inheriting it.
pub(crate) fn without_key(env: &Env, key: Option<&str>, os: Os) -> Env {
    without_key_reporting(env, key, os).0
}

/// [`without_key`], and the names of the variables dropped only because their value held the
/// key (R92), in order. A variable dropped for its name (`KENARI_API_KEY`) is not reported:
/// it is kenari's own and always dropped.
pub(crate) fn without_key_reporting(env: &Env, key: Option<&str>, os: Os) -> (Env, Vec<OsString>) {
    let key = key.filter(|k| !k.is_empty());
    let mut dropped = Vec::new();
    let kept = env
        .iter()
        .filter(|(name, value)| {
            let named = name.to_str().is_some_and(|n| is_key_name(n, os));
            // R92: the key anywhere in the value, not only the whole value, and in a value
            // that is not Unicode too.
            let copy = key.is_some_and(|k| holds(value.as_encoded_bytes(), k.as_bytes()));
            if !named && copy {
                dropped.push((*name).clone());
            }
            !named && !copy
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (kept, dropped)
}

/// Whether `needle` occurs in `haystack`.
pub(crate) fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// An environment from text pairs (tests, and callers that only have Unicode).
pub(crate) fn env_from_strings(pairs: &BTreeMap<String, String>) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

/// The OS this binary was built for.
pub(crate) fn host_os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::MacOs
    } else {
        Os::Linux
    }
}

/// Environment lookup that follows the platform's rules. Windows variable names are
/// case-insensitive and PATH is routinely spelled `Path`; an exact match wins so a
/// map with both spellings stays deterministic. Empty counts as unset.
pub(crate) fn env_get<'a>(env: &'a Env, name: &str, os: Os) -> Option<&'a OsStr> {
    let exact = env.get(OsStr::new(name)).map(OsString::as_os_str);
    let found = match (exact, os) {
        (Some(v), _) => Some(v),
        (None, Os::Windows) => env
            .iter()
            .find(|(k, _)| k.to_str().is_some_and(|k| k.eq_ignore_ascii_case(name)))
            .map(|(_, v)| v.as_os_str()),
        (None, _) => None,
    };
    found.filter(|v| !v.is_empty())
}

// Windows cannot execute a file whose extension it does not recognise. npm installs
// three shims side by side, `claude` for a Unix-like shell, `claude.cmd` for cmd and
// PowerShell, and `claude.ps1`. Joining the directory and the bare name found the
// first one, so CreateProcess answered "not found" for a file that plainly exists.
// The bare name stays as the last candidate rather than being dropped, because an
// extensionless file that is a real executable image does run on Windows.
// PATHEXT is conventionally uppercase while npm writes `claude.cmd` in lowercase, so
// each extension is tried in both cases. A normal Windows filesystem is case
// insensitive and would match either, but a directory can be marked case sensitive
// through WSL interop, and there the case has to be right.
pub fn binary_candidates(name: &str, env: &Env, os: Os) -> Vec<String> {
    if os != Os::Windows || Path::new(name).extension().is_some() {
        return vec![name.to_string()];
    }
    let pathext = env_get(env, "PATHEXT", os)
        .and_then(OsStr::to_str)
        .unwrap_or(DEFAULT_PATHEXT);
    let mut names: Vec<String> = Vec::new();
    for raw in pathext.split(';') {
        let ext = raw.trim();
        if ext.is_empty() {
            continue;
        }
        for cased in [ext.to_string(), ext.to_lowercase()] {
            let candidate = format!("{name}{cased}");
            if !names.contains(&candidate) {
                names.push(candidate);
            }
        }
    }
    names.push(name.to_string());
    names
}

/// What to run: a program and its arguments. Nothing is rewritten on the way: a
/// Windows `.cmd` or `.bat` goes to `Command` as it is, and the standard library
/// quotes its arguments for the batch interpreter, or refuses the ones it cannot make
/// safe (Rust 1.77.2 and later). The old hand-built `cmd.exe /d /c` line broke on paths
/// with spaces and let `&` and `>` in an argument run a second command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnTarget {
    pub file: PathBuf,
    pub args: Vec<OsString>,
}

impl SpawnTarget {
    pub fn new(file: impl Into<PathBuf>, args: impl IntoIterator<Item = OsString>) -> SpawnTarget {
        SpawnTarget {
            file: file.into(),
            args: args.into_iter().collect(),
        }
    }
}

pub(crate) fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn is_runnable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The directories of a PATH value written for `os`: separated by `;` on Windows and `:`
/// elsewhere, whatever the host splitting it uses.
pub(crate) fn split_path_var(path: &OsStr, os: Os) -> Vec<PathBuf> {
    if (os == Os::Windows) == cfg!(windows) {
        return std::env::split_paths(path).collect();
    }
    let separator = if os == Os::Windows { ';' } else { ':' };
    path.to_string_lossy()
        .split(separator)
        .map(PathBuf::from)
        .collect()
}

/// Look `name` up on `env`'s PATH. `exclude` lists files (compared by real path) and
/// directories (anything found directly inside them) that must never be returned:
/// kenari's own executable and its shim directory, so `kenari opencode` cannot find
/// the shim that points back at itself. Returns the real path, as the v2 CLI did.
pub fn resolve_binary(name: &str, env: &Env, os: Os, exclude: &[PathBuf]) -> Result<PathBuf> {
    if name.is_empty() || name.chars().any(std::path::is_separator) {
        if !name.is_empty() && Path::new(name).exists() {
            return Ok(PathBuf::from(name));
        }
        return Err(Error::msg(format!(
            "{} was not found. Install it, then run: kenari doctor",
            if name.is_empty() {
                "(missing name)"
            } else {
                name
            }
        )));
    }
    let excluded: Vec<PathBuf> = exclude.iter().map(|p| canonical(p)).collect();
    let path_var = env_get(env, "PATH", os).unwrap_or_default();
    let mut searched: Vec<String> = Vec::new();
    for dir in split_path_var(path_var, os)
        .into_iter()
        .filter(|d| !d.as_os_str().is_empty())
    {
        let dir_real = canonical(&dir);
        let dir_excluded = excluded.contains(&dir_real);
        for candidate_name in binary_candidates(name, env, os) {
            let candidate = dir.join(&candidate_name);
            searched.push(candidate.display().to_string());
            if dir_excluded {
                continue;
            }
            let Ok(real) = dunce::canonicalize(&candidate) else {
                continue;
            };
            if excluded.contains(&real) || !is_runnable(&real) {
                continue;
            }
            return Ok(real);
        }
    }
    Err(Error::msg(format!(
        "{name} was not found on PATH (searched {}). Install it, then run: kenari doctor",
        if searched.is_empty() {
            "an empty PATH".to_string()
        } else {
            searched.join(", ")
        }
    )))
}

/// The one way a plan's [`Program`] becomes a file to run, for launch and install alike:
/// a path is used as given, a name is looked up on PATH with `exclude` skipped.
pub(crate) fn resolve_program(
    program: &Program,
    env: &Env,
    os: Os,
    exclude: &[PathBuf],
) -> Result<PathBuf> {
    match program {
        Program::Path(path) => Ok(path.clone()),
        Program::Name(name) => resolve_binary(name, env, os, exclude),
    }
}

/// The paths kenari must never resolve a harness to: its own executable and the
/// shim directory.
pub fn own_exclusions(shim_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = shim_dirs.to_vec();
    if let Ok(exe) = std::env::current_exe() {
        out.push(exe);
    }
    out
}

// ---- running a short command ------------------------------------------------------

/// What a finished command printed. `stdout` and `stderr` hold at most
/// [`CAPTURE_LIMIT`] bytes each.
#[derive(Debug)]
pub(crate) struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// A stream held more than the limit, or a descendant kept its pipe open past the
    /// grace period: what is here is a prefix.
    pub incomplete: bool,
}

#[derive(Debug)]
pub(crate) enum RunFailure {
    /// The program could not be started.
    Spawn(io::Error),
    /// It did not exit in time and was stopped (its whole process group, on Unix).
    TimedOut,
    /// Waiting for it failed.
    Wait(io::Error),
}

/// What a reader thread has collected so far, readable at any moment so a timeout can
/// still report what arrived.
#[derive(Default)]
struct Pipe {
    bytes: Vec<u8>,
    overflowed: bool,
    eof: bool,
}

fn drain<R: Read + Send + 'static>(reader: R, limit: usize) -> Arc<Mutex<Pipe>> {
    let shared = Arc::new(Mutex::new(Pipe::default()));
    let writer = Arc::clone(&shared);
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut chunk = [0u8; 8192];
        loop {
            let n = match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut pipe = writer.lock().unwrap_or_else(|e| e.into_inner());
            let room = limit.saturating_sub(pipe.bytes.len());
            pipe.bytes.extend_from_slice(&chunk[..n.min(room)]);
            // Past the limit the rest is read and dropped, so the child never blocks.
            pipe.overflowed |= n > room;
        }
        writer.lock().unwrap_or_else(|e| e.into_inner()).eof = true;
    });
    shared
}

fn snapshot(pipe: &Arc<Mutex<Pipe>>) -> (Vec<u8>, bool, bool) {
    let pipe = pipe.lock().unwrap_or_else(|e| e.into_inner());
    (pipe.bytes.clone(), pipe.overflowed, pipe.eof)
}

/// Run `target` with exactly `env` (nothing inherited), no stdin, and capture what it
/// prints. One deadline covers everything: the command has `timeout` to exit, and once
/// it has, its pipes get the rest of that time but never more than [`DRAIN_GRACE`], so a
/// background descendant that kept them open cannot hold kenari. Output is bounded.
pub(crate) fn run_with_timeout(
    target: &SpawnTarget,
    env: &Env,
    timeout: Duration,
) -> std::result::Result<Captured, RunFailure> {
    run_with_limit(target, env, timeout, CAPTURE_LIMIT)
}

/// [`run_with_timeout`] keeping at most `limit` bytes of each stream.
pub(crate) fn run_with_limit(
    target: &SpawnTarget,
    env: &Env,
    timeout: Duration,
    limit: usize,
) -> std::result::Result<Captured, RunFailure> {
    let mut command = Command::new(&target.file);
    command
        .args(&target.args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so a timeout can stop the whole tree and not just the shell
    // at the top of it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(RunFailure::Spawn)?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RunFailure::Spawn(io::Error::other("no pipes")));
    };
    let out = drain(stdout, limit);
    let err = drain(stderr, limit);

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                stop(&mut child);
                return Err(RunFailure::TimedOut);
            }
            Err(e) => {
                stop(&mut child);
                return Err(RunFailure::Wait(e));
            }
        }
    };
    let drain_until = deadline.min(Instant::now() + DRAIN_GRACE);
    loop {
        let done = snapshot(&out).2 && snapshot(&err).2;
        if done || Instant::now() >= drain_until {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (stdout, out_over, out_eof) = snapshot(&out);
    let (stderr, err_over, err_eof) = snapshot(&err);
    Ok(Captured {
        status,
        stdout,
        stderr,
        incomplete: out_over || err_over || !out_eof || !err_eof,
    })
}

/// Stop `child` and everything it started.
fn stop(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The file is not there: missing, or a parent that is not a directory.
fn is_absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Why a read failed, in words that carry no path and no content (R82).
pub(crate) fn classify_unread(e: &io::Error) -> UnreadReason {
    match e.kind() {
        io::ErrorKind::PermissionDenied => UnreadReason::PermissionDenied,
        // `read_to_string` reports bytes that are not UTF-8 this way.
        io::ErrorKind::InvalidData => UnreadReason::NotUtf8,
        // `Display` of an `io::Error` can carry the OS message only; the path is not in it.
        _ => UnreadReason::Other(format!("the read failed: {e}")),
    }
}

// ---- the probe --------------------------------------------------------------------

/// A snapshot of the machine as the launcher will see it.
#[derive(Debug, Clone)]
pub struct RealProbe {
    home: PathBuf,
    env: Env,
    os: Os,
    exclude: Vec<PathBuf>,
    /// The current Kenari key, when the caller has it: no child inherits it (R35).
    key: Option<String>,
    /// The directory the harness will be launched in.
    cwd: Option<PathBuf>,
}

impl RealProbe {
    pub fn new(home: PathBuf, env: BTreeMap<String, String>, os: Os) -> RealProbe {
        RealProbe {
            home,
            env: env_from_strings(&env),
            os,
            exclude: Vec::new(),
            key: None,
            cwd: None,
        }
    }

    /// The running process: its environment, this OS, and kenari's own executable
    /// plus `shim_dirs` excluded from `which`.
    pub fn from_process(home: PathBuf, shim_dirs: &[PathBuf]) -> RealProbe {
        RealProbe {
            home,
            env: process_env(),
            os: host_os(),
            exclude: own_exclusions(shim_dirs),
            key: None,
            // A launch inherits kenari's own working directory.
            cwd: std::env::current_dir().ok(),
        }
    }

    /// Tell the probe the current Kenari key, so a variable holding it is not passed to
    /// the commands it runs either. `KENARI_API_KEY` is never passed, key or not.
    pub fn without_key(mut self, key: &str) -> RealProbe {
        self.key = Some(key.to_string());
        self
    }

    /// Build a command with the same filtered environment as a probe.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(without_key(&self.env, self.key.as_deref(), self.os));
        command
    }

    /// The directory the harness will be launched in, for [`Probe::read_project_file`].
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> RealProbe {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn exclude(mut self, path: impl Into<PathBuf>) -> RealProbe {
        self.exclude.push(path.into());
        self
    }
}

impl Probe for RealProbe {
    fn which(&self, name: &str) -> Option<PathBuf> {
        resolve_binary(name, &self.env, self.os, &self.exclude).ok()
    }

    /// stdout then stderr (version banners go to either), at most `limit` bytes of each,
    /// whatever the exit status:
    /// `codex login status` exits 1 and says why. None when the program cannot start
    /// or does not finish in 5 s.
    fn output(&self, binary: &Path, args: &[&str], limit: usize) -> Option<ProbeOutput> {
        // R92: never run with the key on the command line, whole or inside an argument.
        if let Some(key) = self.key.as_deref().filter(|k| !k.is_empty()) {
            if args.iter().any(|arg| arg.contains(key)) {
                return None;
            }
        }
        let target = SpawnTarget::new(binary, args.iter().map(OsString::from));
        let env = without_key(&self.env, self.key.as_deref(), self.os);
        let captured = run_with_limit(&target, &env, OUTPUT_TIMEOUT, limit).ok()?;
        let mut text = String::from_utf8_lossy(&captured.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&captured.stderr));
        Some(ProbeOutput {
            text,
            truncated: captured.incomplete,
        })
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        self.read_file(path).into_text()
    }

    /// Regular files only, decided before opening: a project file is the repository's,
    /// and opening a named pipe there would block this process for good. Anything that
    /// is there and not read says why (R82); a missing file, a path below a file and a
    /// link to nothing are `Absent`, as a loader would find them.
    fn read_file(&self, path: &Path) -> FileState {
        let meta = match std::fs::metadata(path) {
            Ok(meta) => meta,
            Err(e) if is_absent(&e) => return FileState::Absent,
            Err(e) => return FileState::Unread(classify_unread(&e)),
        };
        if !meta.is_file() {
            return FileState::Unread(UnreadReason::NotRegular);
        }
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if is_absent(&e) => return FileState::Absent,
            Err(e) => return FileState::Unread(classify_unread(&e)),
        };
        let mut text = String::new();
        if let Err(e) = file.take(READ_LIMIT + 1).read_to_string(&mut text) {
            return FileState::Unread(classify_unread(&e));
        }
        if text.len() as u64 > READ_LIMIT {
            return FileState::Unread(UnreadReason::TooLarge { limit: READ_LIMIT });
        }
        FileState::Text(text)
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn env(&self, name: &str) -> Option<String> {
        env_get(&self.env, name, self.os)
            .and_then(OsStr::to_str)
            .map(str::to_string)
    }

    fn os(&self) -> Os {
        self.os
    }

    fn cwd(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        let real = std::fs::canonicalize(path).ok()?;
        // Windows answers `\\?\C:\x`; Node's `realpath` and every other tool print `C:\x`.
        #[cfg(windows)]
        if let Some(plain) = real.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            if !plain.starts_with("UNC\\") {
                return Some(PathBuf::from(plain));
            }
        }
        Some(real)
    }
}

#[cfg(test)]
mod tests;
