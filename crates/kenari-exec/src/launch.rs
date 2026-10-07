//! Launching a harness from a [`LaunchPlan`] (strategies Env, Flags, Overlay,
//! ShadowHome; DESIGN.md §5). Ported from `supervisor.js` of the v2 Node CLI, minus
//! the router, which arrives in M2.
//!
//! Everything a launch creates lives in one per-process directory,
//! `<runtime>/<pid>-<random>` (mode 0700), and is removed again on every path out:
//! normal exit, spawn failure, error, panic. A process killed outright cannot clean up
//! after itself, so the next launch sweeps directories whose owner is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use fs4::FileExt;
use kenari_core::credentials::ApiKey;
use kenari_core::paths::{Os, Paths};
use kenari_core::{Error, Result};
use kenari_plan::{Arg, EnvValue, LaunchPlan, NoticeLevel, Program, TempId, KEY_PLACEHOLDER};

use crate::probe::{host_os, own_exclusions, resolve_binary, spawn_target};
use crate::shadow::Shadow;

const LOCK_FILE: &str = ".lock";
const SHADOW_DIR: &str = "home";

/// A runtime dir without a lock file (a launch that died between `mkdir` and taking
/// the lock) is only swept on Windows after this long, where a pid cannot be probed.
#[cfg(windows)]
const ORPHAN_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Run the plan's harness to completion and return its exit code. `key` is required
/// when the plan uses the Kenari key (`EnvValue::Key` or the key placeholder in a
/// file). Notices and warnings go to stderr, before the harness takes the terminal.
pub fn launch(plan: &LaunchPlan, key: Option<&ApiKey>, paths: &Paths) -> Result<i32> {
    let env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let exclude = own_exclusions(&[paths.legacy_home.join("bin")]);
    let host = Host {
        env: &env,
        os: host_os(),
        runtime: &paths.runtime,
        exclude: &exclude,
    };
    launch_with(plan, key.map(ApiKey::expose), &host, &mut io::stderr())
}

/// Everything a launch reads from the machine, injected so tests do not touch the
/// real environment.
pub(crate) struct Host<'a> {
    pub env: &'a BTreeMap<String, String>,
    pub os: Os,
    pub runtime: &'a Path,
    pub exclude: &'a [PathBuf],
}

pub(crate) fn launch_with(
    plan: &LaunchPlan,
    key: Option<&str>,
    host: &Host<'_>,
    diag: &mut dyn Write,
) -> Result<i32> {
    reject_router(plan)?;
    if key.is_none() && plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key) {
        return Err(Error::LoginRequired);
    }
    let temp_names = temp_names(plan)?;
    let program = resolve_program(&plan.program, host)?;

    let _ = sweep_stale(host.runtime);
    let run = RunDir::create(host.runtime)?;

    let mut temp_paths: BTreeMap<&'static str, PathBuf> = BTreeMap::new();
    for file in &plan.temp_files {
        let path = run.path().join(&temp_names[file.id.0]);
        write_private(&path, substitute_key(&file.contents, key)?.as_bytes())
            .map_err(|e| file_err(&path, e))?;
        temp_paths.insert(file.id.0, path);
    }
    let shadow = match &plan.shadow_home {
        Some(spec) => Some(Shadow::build_with_key(
            spec,
            &run.path().join(SHADOW_DIR),
            key,
        )?),
        None => None,
    };
    let resolver = Resolver {
        temp_paths: &temp_paths,
        shadow: shadow.as_ref().map(Shadow::path),
    };

    let mut args: Vec<OsString> = Vec::with_capacity(plan.args.len());
    for arg in &plan.args {
        args.push(match arg {
            Arg::Lit(s) => OsString::from(s),
            Arg::TempPath(id) => resolver.temp(*id)?.into(),
            Arg::ShadowHome => resolver.shadow()?.into(),
        });
    }
    // One stand-in per launch, so two variables that must agree do.
    let mut stand_in: Option<String> = None;
    let mut env_set: Vec<(String, String)> = Vec::with_capacity(plan.env_set.len());
    for (name, value) in &plan.env_set {
        let text = match value {
            EnvValue::Lit(s) => s.clone(),
            EnvValue::Key => key.ok_or(Error::LoginRequired)?.to_string(),
            EnvValue::TempPath(id) => resolver.temp(*id)?,
            EnvValue::ShadowHome => resolver.shadow()?,
            EnvValue::StandIn => match &stand_in {
                Some(s) => s.clone(),
                None => stand_in.insert(new_stand_in()?).clone(),
            },
            EnvValue::RouterUrl { .. } | EnvValue::RouterToken => {
                unreachable!("rejected by reject_router")
            }
        };
        env_set.push((name.clone(), text));
    }

    let target = spawn_target(&program, &args, host.env, host.os);
    let mut command = Command::new(&target.file);
    command.args(&target.args).env_clear().envs(host.env);
    for name in &plan.env_remove {
        command.env_remove(name);
    }
    for (name, value) in &env_set {
        command.env(name, value);
    }

    for notice in &plan.notices {
        let label = match notice.level {
            NoticeLevel::Info => "note",
            NoticeLevel::Warning => "warning",
        };
        let _ = writeln!(diag, "{label}: {}", notice.text);
    }
    let _ = diag.flush();

    // Handlers go in before the spawn: a signal in the gap would otherwise kill kenari
    // and leave the harness running without its parent.
    let forwarding = Forwarding::register()?;
    let mut child = command.spawn().map_err(|e| spawn_error(&program, &e))?;
    let status = forwarding
        .run(&mut child)
        .map_err(|e| Error::msg(format!("waiting for {} failed: {e}", program.display())))?;

    if let Some(shadow) = &shadow {
        for outcome in shadow.write_back() {
            if let Some(warning) = outcome.warning() {
                let _ = writeln!(diag, "warning: {warning}");
            }
        }
    }
    drop(run);
    Ok(exit_code(status))
}

fn spawn_error(program: &Path, e: &io::Error) -> Error {
    if e.kind() == io::ErrorKind::NotFound {
        Error::msg(format!(
            "could not start {}: it does not exist. Install it, then run: kenari doctor",
            program.display()
        ))
    } else {
        Error::msg(format!("could not start {}: {e}", program.display()))
    }
}

fn reject_router(plan: &LaunchPlan) -> Result<()> {
    let uses_url = plan
        .env_set
        .iter()
        .any(|(_, v)| matches!(v, EnvValue::RouterUrl { .. } | EnvValue::RouterToken));
    if plan.router.is_some() || uses_url {
        return Err(Error::msg(
            "the router arrives in M2: this launch needs it (mixed routing, catalog rewriting or --trace), so it cannot run yet",
        ));
    }
    Ok(())
}

/// Temp file names are files directly inside the run dir; ids are unique.
fn temp_names(plan: &LaunchPlan) -> Result<BTreeMap<&'static str, String>> {
    let mut ids: BTreeMap<&'static str, String> = BTreeMap::new();
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for file in &plan.temp_files {
        let simple = !file.name.is_empty()
            && file.name != "."
            && file.name != ".."
            && !file
                .name
                .chars()
                .any(|c| std::path::is_separator(c) || c == '\0');
        if !simple || file.name == LOCK_FILE || file.name == SHADOW_DIR {
            return Err(Error::msg(format!(
                "the plan names a temp file `{}`, which is not a plain file name",
                file.name
            )));
        }
        if ids.insert(file.id.0, file.name.clone()).is_some() || !names.insert(&file.name) {
            return Err(Error::msg(format!(
                "the plan defines the temp file `{}` twice",
                file.id.0
            )));
        }
    }
    Ok(ids)
}

struct Resolver<'a> {
    temp_paths: &'a BTreeMap<&'static str, PathBuf>,
    shadow: Option<&'a Path>,
}

impl Resolver<'_> {
    fn temp(&self, id: TempId) -> Result<String> {
        let path = self.temp_paths.get(id.0).ok_or_else(|| {
            Error::msg(format!(
                "the plan refers to the temp file `{}` but does not define it",
                id.0
            ))
        })?;
        utf8(path)
    }

    fn shadow(&self) -> Result<String> {
        match self.shadow {
            Some(path) => utf8(path),
            None => Err(Error::msg(
                "the plan refers to the shadow home but does not define one",
            )),
        }
    }
}

fn utf8(path: &Path) -> Result<String> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        Error::msg(format!(
            "{} is not valid UTF-8, so a harness cannot be given it",
            path.display()
        ))
    })
}

fn resolve_program(program: &Program, host: &Host<'_>) -> Result<PathBuf> {
    match program {
        Program::Path(path) => Ok(path.clone()),
        Program::Name(name) => resolve_binary(name, host.env, host.os, host.exclude),
    }
}

fn new_stand_in() -> Result<String> {
    Ok(format!("kenari-router-{}", random_hex(24)?))
}

/// `bytes` random bytes as `2 * bytes` hex characters.
fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf)
        .map_err(|e| Error::msg(format!("the system random source failed: {e}")))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn file_err(path: &Path, e: io::Error) -> Error {
    Error::File {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

// ---- helpers shared with the shadow home ------------------------------------------

/// Replace [`KEY_PLACEHOLDER`] with the key. A file that wants the key when there is
/// none is a login problem, not a silently broken config.
pub(crate) fn substitute_key(text: &str, key: Option<&str>) -> Result<String> {
    if !text.contains(KEY_PLACEHOLDER) {
        return Ok(text.to_string());
    }
    let key = key.ok_or(Error::LoginRequired)?;
    Ok(text.replace(KEY_PLACEHOLDER, key))
}

/// A new directory only the owner can enter. The parent must exist.
pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    dir_builder(false).create(path)
}

fn dir_builder(recursive: bool) -> fs::DirBuilder {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// A new file only the owner can read. Fails if the path exists: nothing here ever
/// overwrites, and `create_new` does not follow a planted symlink.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(contents)
}

// ---- the run directory ------------------------------------------------------------

/// The per-process directory. Holds an advisory lock on `.lock` for as long as it
/// lives, which is how the sweep tells a live launch from a dead one on every OS
/// (a pid alone can be reused, and cannot be probed on Windows without `unsafe`).
struct RunDir {
    path: PathBuf,
    lock: Option<fs::File>,
}

impl RunDir {
    fn create(root: &Path) -> Result<RunDir> {
        if !root.is_dir() {
            dir_builder(true)
                .create(root)
                .map_err(|e| file_err(root, e))?;
        }
        let path = root.join(format!("{}-{}", std::process::id(), random_hex(8)?));
        private_dir(&path).map_err(|e| file_err(&path, e))?;
        let mut run = RunDir { path, lock: None };
        let lock_path = run.path.join(LOCK_FILE);
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| file_err(&lock_path, e))?;
        FileExt::try_lock(&lock)
            .map_err(|e| Error::msg(format!("{}: {e}", lock_path.display())))?;
        run.lock = Some(lock);
        Ok(run)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        // Windows refuses to delete a file that is still open.
        self.lock = None;
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Remove run directories whose launch is gone. Returns what was removed. Only
/// directories named `<pid>-<hex>` are considered, so anything else that lives in the
/// runtime directory is left alone.
pub fn sweep_stale(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.filter_map(|e| e.ok()) {
        let Some(pid) = entry.file_name().to_str().and_then(parse_run_dir_name) else {
            continue;
        };
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir())
            || pid == std::process::id()
            || !is_stale(&path, pid)
        {
            continue;
        }
        if fs::remove_dir_all(&path).is_ok() {
            removed.push(path);
        }
    }
    removed.sort();
    removed
}

/// `<pid>-<hex>` gives the pid.
fn parse_run_dir_name(name: &str) -> Option<u32> {
    let (pid, rand) = name.split_once('-')?;
    let hex = !rand.is_empty() && rand.bytes().all(|b| b.is_ascii_hexdigit());
    let digits = !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit());
    if !(hex && digits) {
        return None;
    }
    pid.parse().ok()
}

fn is_stale(dir: &Path, pid: u32) -> bool {
    match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(LOCK_FILE))
    {
        Ok(lock) => match FileExt::try_lock(&lock) {
            Ok(()) => {
                let _ = FileExt::unlock(&lock);
                true
            }
            Err(_) => false,
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => no_lock_file_means_dead(dir, pid),
        Err(_) => false,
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

// ---- signals and exit codes -------------------------------------------------------

/// A signal kenari passes on to the harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardedSignal {
    Int,
    Term,
    Hup,
    Winch,
}

impl ForwardedSignal {
    pub fn name(self) -> &'static str {
        match self {
            ForwardedSignal::Int => "SIGINT",
            ForwardedSignal::Term => "SIGTERM",
            ForwardedSignal::Hup => "SIGHUP",
            ForwardedSignal::Winch => "SIGWINCH",
        }
    }
}

// Windows has no signal delivery. Killing a process there terminates it whatever the
// signal is called, so forwarding SIGWINCH killed the wrapped session outright: the CI
// runner reported the child dead after a resize. The other three are forwarded because
// termination is what they mean anyway. On POSIX all four are real signals and a
// resize has to reach the TUI for it to redraw.
pub fn forwarded_signals(os: Os) -> Vec<ForwardedSignal> {
    let mut signals = vec![
        ForwardedSignal::Int,
        ForwardedSignal::Term,
        ForwardedSignal::Hup,
    ];
    if os != Os::Windows {
        signals.push(ForwardedSignal::Winch);
    }
    signals
}

/// The harness's exit code, or 128 plus the signal that ended it, as a shell reports.
pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    1
}

#[cfg(unix)]
struct Forwarding {
    signals: signal_hook::iterator::Signals,
}

#[cfg(unix)]
impl Forwarding {
    fn register() -> Result<Forwarding> {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGWINCH};
        let numbers: Vec<i32> = forwarded_signals(host_os())
            .into_iter()
            .map(|s| match s {
                ForwardedSignal::Int => SIGINT,
                ForwardedSignal::Term => SIGTERM,
                ForwardedSignal::Hup => SIGHUP,
                ForwardedSignal::Winch => SIGWINCH,
            })
            .collect();
        let signals = signal_hook::iterator::Signals::new(numbers)
            .map_err(|e| Error::msg(format!("could not install signal handlers: {e}")))?;
        Ok(Forwarding { signals })
    }

    /// Wait for the child while passing signals on to it.
    fn run(self, child: &mut std::process::Child) -> io::Result<ExitStatus> {
        use rustix::process::{kill_process, Pid, Signal};
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGWINCH};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let handle = self.signals.handle();
        let done = Arc::new(AtomicBool::new(false));
        let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
        let forwarder = {
            let done = Arc::clone(&done);
            let mut signals = self.signals;
            std::thread::spawn(move || {
                for raw in signals.forever() {
                    let signal = match raw {
                        SIGINT => Signal::INT,
                        SIGTERM => Signal::TERM,
                        SIGHUP => Signal::HUP,
                        SIGWINCH => Signal::WINCH,
                        _ => continue,
                    };
                    if let (Some(pid), false) = (pid, done.load(Ordering::SeqCst)) {
                        let _ = kill_process(pid, signal);
                    }
                }
            })
        };
        let status = child.wait();
        done.store(true, Ordering::SeqCst);
        handle.close();
        let _ = forwarder.join();
        status
    }
}

// Ctrl-C and Ctrl-Break reach every process on the console, the harness included, so
// forwarding is not needed. What is needed is that kenari itself does not die first
// and abandon the harness, which a registered handler prevents.
#[cfg(windows)]
struct Forwarding;

#[cfg(windows)]
impl Forwarding {
    fn register() -> Result<Forwarding> {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = ctrlc::set_handler(|| {});
        });
        Ok(Forwarding)
    }

    fn run(self, child: &mut std::process::Child) -> io::Result<ExitStatus> {
        child.wait()
    }
}

#[cfg(test)]
mod tests {
    // Most tests run `/bin/sh`; on Windows only the pure ones apply.
    #![cfg_attr(not(unix), allow(dead_code, unused_imports))]

    use super::*;
    use kenari_plan::{NoticeLevel, ShadowContent, ShadowFile, ShadowSpec};
    use std::sync::{Mutex, MutexGuard};

    /// A launch registers process-wide signal handlers, and the signal tests send
    /// signals to the test process. Run launch tests one at a time so one test's
    /// signal is never forwarded into another test's harness.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|p| p.into_inner())
    }

    struct Sandbox {
        dir: tempfile::TempDir,
        runtime: PathBuf,
        env: BTreeMap<String, String>,
        exclude: Vec<PathBuf>,
    }

    impl Sandbox {
        fn new() -> Sandbox {
            let dir = tempfile::tempdir().unwrap();
            let runtime = dir.path().join("run");
            let mut env = BTreeMap::new();
            env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
            env.insert("KEEP".to_string(), "kept".to_string());
            env.insert("DROP".to_string(), "dropped".to_string());
            Sandbox {
                dir,
                runtime,
                env,
                exclude: Vec::new(),
            }
        }

        fn host(&self) -> Host<'_> {
            Host {
                env: &self.env,
                os: host_os(),
                runtime: &self.runtime,
                exclude: &self.exclude,
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn run(&self, plan: LaunchPlan, key: Option<&str>) -> (Result<i32>, String) {
            let mut diag = Vec::new();
            let result = launch_with(&plan, key, &self.host(), &mut diag);
            (result, String::from_utf8(diag).unwrap())
        }

        fn run_ok(&self, plan: LaunchPlan, key: Option<&str>) -> i32 {
            let (result, diag) = self.run(plan, key);
            result.unwrap_or_else(|e| panic!("launch failed: {e}\n{diag}"))
        }

        fn leftovers(&self) -> Vec<String> {
            match fs::read_dir(&self.runtime) {
                Ok(read) => read
                    .map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect(),
                Err(_) => Vec::new(),
            }
        }
    }

    fn sh(script: &str) -> LaunchPlan {
        LaunchPlan::new(Program::Path("/bin/sh".into()))
            .arg("-c")
            .arg(script)
    }

    // ---- signals and exit codes ----

    // A resize has to reach the TUI on POSIX so it can redraw, and must not be
    // forwarded on Windows, where kill terminates rather than signals. The other three
    // mean termination on both, so they are forwarded everywhere.
    #[test]
    fn a_resize_is_forwarded_on_posix_and_withheld_on_windows() {
        let names = |os| {
            forwarded_signals(os)
                .into_iter()
                .map(ForwardedSignal::name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(Os::MacOs),
            ["SIGINT", "SIGTERM", "SIGHUP", "SIGWINCH"]
        );
        assert_eq!(
            names(Os::Linux),
            ["SIGINT", "SIGTERM", "SIGHUP", "SIGWINCH"]
        );
        assert_eq!(names(Os::Windows), ["SIGINT", "SIGTERM", "SIGHUP"]);
    }

    #[cfg(unix)]
    fn send_to_self(signal: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_raw(std::process::id() as i32).unwrap();
        rustix::process::kill_process(pid, signal).unwrap();
    }

    #[cfg(unix)]
    fn wait_for(path: &Path) {
        for _ in 0..400 {
            if path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("{} never appeared", path.display());
    }

    /// A harness that reports the first signal it gets by exiting with `code`, and
    /// gives up with 99 after about ten seconds, so a signal that never arrives fails
    /// the test instead of hanging it.
    #[cfg(unix)]
    fn trap_script(ready: &Path, out: &Path, signal: &str, code: i32) -> String {
        format!(
            "trap 'echo {signal} > {out}; exit {code}' {signal}; touch {ready}; i=0; while [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; exit 99",
            out = out.display(),
            ready = ready.display()
        )
    }

    // The justification for the split above, kept as a live check rather than a
    // comment: a child that listens for a resize is sent one, and on POSIX it must
    // arrive, and must not end the child by itself.
    #[cfg(unix)]
    #[test]
    fn a_resize_reaches_a_posix_child() {
        let _guard = serial();
        let sb = Sandbox::new();
        let (ready, out) = (sb.path("ready"), sb.path("out"));
        // Report the resize, keep running, and only exit on a later TERM: a resize
        // that terminated the child would show as the wrong exit code.
        let script = format!(
            "trap 'echo RESIZED > {out}' WINCH; trap 'exit 5' TERM; touch {ready}; i=0; while [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; exit 99",
            out = out.display(),
            ready = ready.display()
        );
        let plan = sh(&script);
        let sender = std::thread::spawn({
            let (ready, out) = (ready.clone(), out.clone());
            move || {
                wait_for(&ready);
                send_to_self(rustix::process::Signal::WINCH);
                wait_for(&out);
                std::thread::sleep(std::time::Duration::from_millis(200));
                send_to_self(rustix::process::Signal::TERM);
            }
        });
        assert_eq!(sb.run_ok(plan, None), 5);
        sender.join().unwrap();
        assert_eq!(fs::read_to_string(&out).unwrap().trim(), "RESIZED");
    }

    #[cfg(unix)]
    #[test]
    fn termination_signals_are_forwarded_to_the_harness() {
        let _guard = serial();
        use rustix::process::Signal;
        for (name, signal, code) in [
            ("TERM", Signal::TERM, 11),
            ("INT", Signal::INT, 12),
            ("HUP", Signal::HUP, 13),
        ] {
            let sb = Sandbox::new();
            let (ready, out) = (sb.path("ready"), sb.path("out"));
            let plan = sh(&trap_script(&ready, &out, name, code));
            let sender = std::thread::spawn({
                let ready = ready.clone();
                move || {
                    wait_for(&ready);
                    send_to_self(signal);
                }
            });
            assert_eq!(sb.run_ok(plan, None), code, "{name}");
            sender.join().unwrap();
            assert_eq!(fs::read_to_string(&out).unwrap().trim(), name);
        }
    }

    // Port of "supervisor returns child exit code".
    #[cfg(unix)]
    #[test]
    fn the_supervisor_returns_the_childs_exit_code() {
        let _guard = serial();
        let sb = Sandbox::new();
        assert_eq!(sb.run_ok(sh("exit 7"), None), 7);
        assert_eq!(sb.run_ok(sh("exit 0"), None), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_harness_killed_by_a_signal_maps_to_128_plus_the_signal() {
        let _guard = serial();
        let sb = Sandbox::new();
        assert_eq!(sb.run_ok(sh("kill -TERM $$"), None), 128 + 15);
        assert_eq!(sb.run_ok(sh("kill -KILL $$"), None), 128 + 9);
    }

    // ---- environment ----

    #[cfg(unix)]
    #[test]
    fn env_is_inherited_then_removed_then_set() {
        let _guard = serial();
        let sb = Sandbox::new();
        let out = sb.path("env.out");
        let plan = sh(&format!(
            "echo \"$KEEP|${{DROP-unset}}|$NEW|$OVERRIDDEN\" > {}",
            out.display()
        ))
        .unset("DROP")
        .unset("OVERRIDDEN")
        .env_lit("NEW", "n")
        .env_lit("OVERRIDDEN", "set wins");
        assert_eq!(sb.run_ok(plan, None), 0);
        assert_eq!(fs::read_to_string(&out).unwrap(), "kept|unset|n|set wins\n");
    }

    #[cfg(unix)]
    #[test]
    fn the_key_stand_in_and_paths_resolve_into_the_env() {
        let _guard = serial();
        let sb = Sandbox::new();
        let out = sb.path("env.out");
        let plan = sh(&format!(
            "printf '%s\\n' \"$K\" \"$S1\" \"$S2\" \"$T\" \"$H\" > {}",
            out.display()
        ))
        .env("K", EnvValue::Key)
        .env("S1", EnvValue::StandIn)
        .env("S2", EnvValue::StandIn)
        .env("T", EnvValue::TempPath(TempId("cfg")))
        .env("H", EnvValue::ShadowHome)
        .temp(
            TempId("cfg"),
            "cfg.json",
            "{\"key\":\"{{kenari:api-key}}\"}",
        );
        let mut plan = plan;
        plan.shadow_home = Some(ShadowSpec {
            real: sb.path("nohome"),
            files: vec![],
        });
        plan.args.push(Arg::TempPath(TempId("cfg")));
        plan.args.push(Arg::ShadowHome);
        assert_eq!(sb.run_ok(plan, Some("kn-test-key")), 0);
        let text = fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "kn-test-key");
        // 48 hex characters after the prefix, never the key, one per launch.
        let hex = lines[1].strip_prefix("kenari-router-").unwrap();
        assert_eq!(hex.len(), 48);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(lines[1], "kn-test-key");
        assert_eq!(lines[1], lines[2], "two uses in one launch agree");
        assert!(
            lines[3].ends_with("/cfg.json") && lines[3].contains(&std::process::id().to_string()),
            "{}",
            lines[3]
        );
        assert!(lines[4].ends_with("/home"), "{}", lines[4]);
    }

    #[cfg(unix)]
    #[test]
    fn stand_ins_differ_between_launches() {
        let _guard = serial();
        let sb = Sandbox::new();
        let out = sb.path("s.out");
        let plan = || sh(&format!("echo \"$S\" >> {}", out.display())).env("S", EnvValue::StandIn);
        sb.run_ok(plan(), None);
        sb.run_ok(plan(), None);
        let text = fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_ne!(lines[0], lines[1]);
    }

    #[cfg(unix)]
    #[test]
    fn args_reach_the_harness_untouched_in_order() {
        let _guard = serial();
        let sb = Sandbox::new();
        let out = sb.path("args.out");
        let plan = LaunchPlan::new(Program::Path("/bin/sh".into())).args([
            "-c",
            &format!("printf '%s|' \"$@\" > {}", out.display()),
            "argv0",
            "a b",
            "--flag=\"x\"",
            "$HOME",
            "",
        ]);
        sb.run_ok(plan, None);
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "a b|--flag=\"x\"|$HOME||"
        );
    }

    // ---- temp files and the run dir ----

    #[cfg(unix)]
    #[test]
    fn temp_files_are_private_substituted_and_gone_after_exit() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = serial();
        let sb = Sandbox::new();
        let out = sb.path("report");
        let plan = sh(&format!(
            "d=\"$(dirname \"$CFG\")\"; printf '%s\\n%s\\n%s\\n' \"$(cat \"$CFG\")\" \"$(ls -ld \"$CFG\" | cut -c1-10)\" \"$(ls -ld \"$d\" | cut -c1-10)\" > {}",
            out.display()
        ))
        .env("CFG", EnvValue::TempPath(TempId("cfg")))
        .temp(TempId("cfg"), "settings.json", "{\"apiKey\":\"{{kenari:api-key}}\"}");
        assert_eq!(sb.run_ok(plan, Some("kn-secret")), 0);
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "{\"apiKey\":\"kn-secret\"}\n-rw-------\ndrwx------\n"
        );
        assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
        let _ = fs::metadata(&sb.runtime).unwrap().permissions().mode();
    }

    #[cfg(unix)]
    #[test]
    fn the_run_dir_is_removed_when_the_harness_fails_or_cannot_start() {
        let _guard = serial();
        let sb = Sandbox::new();
        assert_eq!(sb.run_ok(sh("exit 3").temp(TempId("a"), "a", "x"), None), 3);
        assert!(sb.leftovers().is_empty());
        let (result, _) = sb.run(
            LaunchPlan::new(Program::Path(sb.path("does-not-exist"))).temp(TempId("a"), "a", "x"),
            None,
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("does-not-exist") && err.contains("kenari doctor"),
            "{err}"
        );
        assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
    }

    #[cfg(unix)]
    #[test]
    fn a_run_dir_is_named_pid_dash_random() {
        let _guard = serial();
        let sb = Sandbox::new();
        let out = sb.path("d");
        sb.run_ok(
            sh(&format!(
                "basename \"$(dirname \"$F\")\" > {}",
                out.display()
            ))
            .env("F", EnvValue::TempPath(TempId("f")))
            .temp(TempId("f"), "f", ""),
            None,
        );
        let name = fs::read_to_string(&out).unwrap();
        let name = name.trim();
        assert_eq!(parse_run_dir_name(name), Some(std::process::id()), "{name}");
        assert_eq!(name.split_once('-').unwrap().1.len(), 16);
    }

    #[cfg(unix)]
    #[test]
    fn a_shadow_home_is_built_run_against_written_back_and_removed() {
        let _guard = serial();
        let sb = Sandbox::new();
        let real = sb.path("real-home");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("auth.json"), "old").unwrap();
        fs::write(real.join("models.json"), "user models").unwrap();
        let out = sb.path("seen");
        // The harness reads its login through the link, atomically saves a new one,
        // and sees only the Kenari file where the user's models file would be.
        let script = format!(
            "cat \"$H/auth.json\" > {out}; cat \"$H/models.json\" >> {out}; echo new > \"$H/tmp\"; mv \"$H/tmp\" \"$H/auth.json\"",
            out = out.display()
        );
        let mut plan = sh(&script).env("H", EnvValue::ShadowHome);
        plan.shadow_home = Some(ShadowSpec {
            real: real.clone(),
            files: vec![ShadowFile {
                rel: "models.json".into(),
                content: ShadowContent::Replace {
                    contents: "kenari".into(),
                },
            }],
        });
        assert_eq!(sb.run_ok(plan, None), 0);
        assert_eq!(fs::read_to_string(&out).unwrap(), "oldkenari");
        assert_eq!(fs::read_to_string(real.join("auth.json")).unwrap(), "new\n");
        assert_eq!(
            fs::read_to_string(real.join("models.json")).unwrap(),
            "user models"
        );
        assert!(sb.leftovers().is_empty());
    }

    // Removing the run dir must delete the links, not what they point at.
    #[cfg(unix)]
    #[test]
    fn cleanup_never_follows_shadow_links_into_the_real_home() {
        let _guard = serial();
        let sb = Sandbox::new();
        let real = sb.path("real-home");
        fs::create_dir_all(real.join("sessions")).unwrap();
        fs::write(real.join("sessions/s"), "precious").unwrap();
        let mut plan = sh("exit 0");
        plan.shadow_home = Some(ShadowSpec {
            real: real.clone(),
            files: vec![],
        });
        sb.run_ok(plan, None);
        assert_eq!(
            fs::read_to_string(real.join("sessions/s")).unwrap(),
            "precious"
        );
        assert!(sb.leftovers().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_write_back_conflict_is_reported_on_stderr_before_launch_returns() {
        let _guard = serial();
        let sb = Sandbox::new();
        let real = sb.path("real-home");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a"), "old").unwrap();
        let script = format!(
            "echo s > \"$H/t\"; mv \"$H/t\" \"$H/a\"; echo other > {}/a",
            real.display()
        );
        let mut plan = sh(&script).env("H", EnvValue::ShadowHome);
        plan.shadow_home = Some(ShadowSpec {
            real: real.clone(),
            files: vec![],
        });
        let (result, diag) = sb.run(plan, None);
        assert_eq!(result.unwrap(), 0);
        assert!(
            diag.contains("warning:") && diag.contains("a.kenari-conflict"),
            "{diag}"
        );
        assert_eq!(fs::read_to_string(real.join("a")).unwrap(), "other\n");
    }

    // ---- notices ----

    #[cfg(unix)]
    #[test]
    fn notices_are_printed_to_the_diagnostic_stream_before_the_harness_runs() {
        let _guard = serial();
        let sb = Sandbox::new();
        let marker = sb.path("started");
        let plan = sh(&format!("touch {}", marker.display()))
            .notice(NoticeLevel::Info, "using the Kenari model glm-5-2")
            .notice(NoticeLevel::Warning, "opencode 2.0 is newer than tested");
        let (result, diag) = sb.run(plan, None);
        assert_eq!(result.unwrap(), 0);
        assert_eq!(
            diag,
            "note: using the Kenari model glm-5-2\nwarning: opencode 2.0 is newer than tested\n"
        );
    }

    // ---- refusals ----

    #[test]
    fn a_plan_that_needs_the_router_is_refused_before_anything_is_created() {
        let sb = Sandbox::new();
        let router = kenari_plan::RouterSpec {
            native_base: None,
            kenari_base: "https://kenari.id".into(),
            hooks: "passthrough",
            hooks_config: serde_json::Value::Null,
            capability_token: false,
            trace: false,
        };
        let mut with_spec = sh("exit 0");
        with_spec.router = Some(router);
        let with_url = sh("exit 0").env("U", EnvValue::RouterUrl { suffix: "/v1" });
        let with_token = sh("exit 0").env("T", EnvValue::RouterToken);
        for plan in [with_spec, with_url, with_token] {
            let (result, diag) = sb.run(plan, Some("kn-x"));
            let err = result.unwrap_err().to_string();
            assert!(err.contains("the router arrives in M2"), "{err}");
            assert!(diag.is_empty());
        }
        assert!(!sb.runtime.exists());
    }

    #[test]
    fn a_plan_that_needs_the_key_without_one_asks_for_login() {
        let sb = Sandbox::new();
        let (result, _) = sb.run(sh("exit 0").env("K", EnvValue::Key), None);
        assert!(matches!(result.unwrap_err(), Error::LoginRequired));
        let (result, _) = sb.run(
            sh("exit 0").temp(TempId("c"), "c", "{{kenari:api-key}}"),
            None,
        );
        assert!(matches!(result.unwrap_err(), Error::LoginRequired));
        assert!(sb.leftovers().is_empty());
    }

    #[test]
    fn a_plan_with_a_dangling_reference_or_bad_temp_name_is_rejected() {
        let sb = Sandbox::new();
        let cases: Vec<(LaunchPlan, &str)> = vec![
            (
                sh("x").env("T", EnvValue::TempPath(TempId("nope"))),
                "does not define it",
            ),
            (
                sh("x").env("H", EnvValue::ShadowHome),
                "does not define one",
            ),
            (
                sh("x").temp(TempId("a"), "../escape", ""),
                "not a plain file name",
            ),
            (
                sh("x").temp(TempId("a"), "dir/file", ""),
                "not a plain file name",
            ),
            (sh("x").temp(TempId("a"), "", ""), "not a plain file name"),
            (
                sh("x").temp(TempId("a"), ".lock", ""),
                "not a plain file name",
            ),
            (
                sh("x").temp(TempId("a"), "home", ""),
                "not a plain file name",
            ),
            (
                sh("x")
                    .temp(TempId("a"), "one", "")
                    .temp(TempId("a"), "two", ""),
                "twice",
            ),
            (
                sh("x")
                    .temp(TempId("a"), "same", "")
                    .temp(TempId("b"), "same", ""),
                "twice",
            ),
        ];
        for (plan, expect) in cases {
            let (result, _) = sb.run(plan, Some("kn-x"));
            let err = result.unwrap_err().to_string();
            assert!(err.contains(expect), "{expect}: {err}");
        }
        assert!(sb.leftovers().is_empty());
    }

    // ---- program resolution ----

    #[cfg(unix)]
    #[test]
    fn a_named_program_is_found_on_the_path_skipping_excluded_shims() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = serial();
        let mut sb = Sandbox::new();
        let shims = sb.path("shims");
        let bin = sb.path("bin");
        fs::create_dir(&shims).unwrap();
        fs::create_dir(&bin).unwrap();
        let out = sb.path("who");
        for (dir, who) in [(&shims, "shim"), (&bin, "real")] {
            let file = dir.join("tool");
            fs::write(
                &file,
                format!("#!/bin/sh\necho {who} > {}\n", out.display()),
            )
            .unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths([&shims, &bin]).unwrap();
        sb.env.insert("PATH".into(), path.into_string().unwrap());
        sb.exclude = vec![shims.clone()];
        assert_eq!(sb.run_ok(LaunchPlan::new(Program::Name("tool")), None), 0);
        assert_eq!(fs::read_to_string(&out).unwrap(), "real\n");
    }

    #[test]
    fn a_named_program_that_is_missing_says_where_it_looked() {
        let sb = Sandbox::new();
        let (result, _) = sb.run(LaunchPlan::new(Program::Name("no-such-harness-xyz")), None);
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("no-such-harness-xyz") && err.contains("not found on PATH"),
            "{err}"
        );
        assert!(sb.leftovers().is_empty());
    }

    // ---- sweeping ----

    #[test]
    fn run_dir_names_are_recognised_strictly() {
        assert_eq!(parse_run_dir_name("123-abcdef0123456789"), Some(123));
        assert_eq!(parse_run_dir_name("1-a"), Some(1));
        for bad in [
            "",
            "-abc",
            "123-",
            "123",
            "abc-def0",
            "123-xyz",
            "12 3-ab",
            "123-ab-cd",
            "router.sock",
            ".lock",
        ] {
            assert_eq!(parse_run_dir_name(bad), None, "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn sweep_removes_dirs_of_dead_pids_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let dead = root.path().join("2147483000-aaaaaaaaaaaaaaaa");
        fs::create_dir(&dead).unwrap();
        fs::write(dead.join("settings.json"), "x").unwrap();
        let mine = root
            .path()
            .join(format!("{}-bbbbbbbbbbbbbbbb", std::process::id()));
        fs::create_dir(&mine).unwrap();
        // pid 1 is alive and not ours.
        let alive = root.path().join("1-cccccccccccccccc");
        fs::create_dir(&alive).unwrap();
        let stranger_dir = root.path().join("not-a-run-dir");
        fs::create_dir(&stranger_dir).unwrap();
        let stranger_file = root.path().join("2147483000-dddddddddddddddd");
        fs::write(&stranger_file, "a file, not a directory").unwrap();

        assert_eq!(sweep_stale(root.path()), vec![dead.clone()]);
        assert!(!dead.exists());
        for kept in [&mine, &alive, &stranger_dir, &stranger_file] {
            assert!(kept.exists(), "{}", kept.display());
        }
    }

    #[test]
    fn sweep_of_a_missing_root_is_a_no_op() {
        assert!(sweep_stale(Path::new("/definitely/not/here")).is_empty());
    }

    // A held lock is what proves the launch is alive, even when the pid in the name
    // is long gone or has been reused by something unrelated.
    #[test]
    fn sweep_keeps_a_dir_whose_lock_is_held_and_removes_it_once_released() {
        let root = tempfile::tempdir().unwrap();
        let run = RunDir::create(root.path()).unwrap();
        // Pretend another process owns it: same layout, different pid in the name.
        let foreign = root.path().join("2147483000-eeeeeeeeeeeeeeee");
        fs::rename(run.path(), &foreign).unwrap();
        assert!(sweep_stale(root.path()).is_empty(), "locked, so alive");
        let lock = run.lock.as_ref().unwrap();
        FileExt::unlock(lock).unwrap();
        assert_eq!(sweep_stale(root.path()), vec![foreign]);
        // Dropping after the sweep must not panic or recreate anything.
        let mut run = run;
        run.path = root.path().join("gone");
        drop(run);
    }

    #[cfg(unix)]
    #[test]
    fn launching_sweeps_the_dead_runs_of_earlier_crashes() {
        let _guard = serial();
        let sb = Sandbox::new();
        let dead = sb.runtime.join("2147483000-ffffffffffffffff");
        fs::create_dir_all(&dead).unwrap();
        fs::write(dead.join("settings.json"), "left by a crash").unwrap();
        assert_eq!(sb.run_ok(sh("exit 0"), None), 0);
        assert!(!dead.exists());
    }

    #[cfg(unix)]
    #[test]
    fn two_concurrent_launches_do_not_share_or_sweep_each_other() {
        let _guard = serial();
        let sb = Sandbox::new();
        let (ready, out) = (sb.path("ready"), sb.path("who"));
        let first = sh(&format!(
            "touch {ready}; i=0; while [ ! -e {out} ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; [ -e {out} ]",
            ready = ready.display(),
            out = out.display()
        ));
        let runtime = sb.runtime.clone();
        let env = sb.env.clone();
        let handle = std::thread::spawn(move || {
            let host = Host {
                env: &env,
                os: host_os(),
                runtime: &runtime,
                exclude: &[],
            };
            launch_with(&first, None, &host, &mut io::sink())
        });
        wait_for(&ready);
        // The second launch sweeps while the first is mid-flight and must leave it alone.
        let live_before = sb.leftovers();
        assert_eq!(live_before.len(), 1);
        assert_eq!(sb.run_ok(sh(&format!("touch {}", out.display())), None), 0);
        assert_eq!(handle.join().unwrap().unwrap(), 0);
        assert!(sb.leftovers().is_empty());
    }

    // ---- helpers ----

    #[test]
    fn substitute_key_only_needs_a_key_when_the_placeholder_is_present() {
        assert_eq!(substitute_key("plain", None).unwrap(), "plain");
        assert_eq!(
            substitute_key("a {{kenari:api-key}} b {{kenari:api-key}}", Some("kn-1")).unwrap(),
            "a kn-1 b kn-1"
        );
        assert!(matches!(
            substitute_key("{{kenari:api-key}}", None),
            Err(Error::LoginRequired)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn write_private_never_overwrites_or_follows_a_planted_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("victim");
        fs::write(&target, "mine").unwrap();
        let planted = dir.path().join("planted");
        std::os::unix::fs::symlink(&target, &planted).unwrap();
        assert!(write_private(&planted, b"x").is_err());
        assert!(write_private(&target, b"x").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
    }

    #[test]
    fn random_hex_has_the_requested_length_and_is_not_constant() {
        assert_eq!(random_hex(24).unwrap().len(), 48);
        assert_ne!(random_hex(16).unwrap(), random_hex(16).unwrap());
    }

    // The public entry point reads the real environment and Paths.
    #[cfg(unix)]
    #[test]
    fn launch_runs_under_paths_runtime_with_the_process_environment() {
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            config: dir.path().join("config"),
            state: dir.path().join("state"),
            cache: dir.path().join("cache"),
            runtime: dir.path().join("run"),
            legacy_home: dir.path().join(".kenari"),
        };
        let out = dir.path().join("out");
        let plan = sh(&format!(
            "echo \"$(dirname \"$F\")\" > {}; exit 4",
            out.display()
        ))
        .env("F", EnvValue::TempPath(TempId("f")))
        .temp(TempId("f"), "f", "");
        assert_eq!(launch(&plan, None, &paths).unwrap(), 4);
        let used = fs::read_to_string(&out).unwrap();
        assert!(Path::new(used.trim()).starts_with(&paths.runtime), "{used}");
        assert_eq!(fs::read_dir(&paths.runtime).unwrap().count(), 0);
    }
}
