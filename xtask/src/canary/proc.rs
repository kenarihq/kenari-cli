//! Running things: throttled, with a deadline, in their own process group, with their output
//! in a log file. "Kill everything you start" is enforced here: a deadline kills the whole
//! group, and `reap_marked` finds the daemons a harness started behind our back (Cline's hub
//! leaves the group) by the marker variable every process of a world inherits.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::verdict::Exit;

/// The variable every process of a scratch world carries, valued with the world's token.
pub const MARKER: &str = "KENARI_CANARY_WORLD";

/// Whether `tool` is a program on PATH.
pub fn have(tool: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(tool);
        candidate.is_file() && is_executable(&candidate)
    })
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    true
}

/// A command that runs at the lowest CPU and disk priority where the OS has the tools: the
/// canary runs on machines that do other work (and on the production host).
pub fn throttled(program: impl AsRef<OsStr>) -> Command {
    let mut wrapper: Vec<&str> = Vec::new();
    if cfg!(unix) && have("nice") {
        wrapper.extend(["nice", "-n", "19"]);
        if cfg!(target_os = "linux") && have("ionice") {
            wrapper.extend(["ionice", "-c3"]);
        }
    }
    match wrapper.split_first() {
        None => Command::new(program),
        Some((first, rest)) => {
            let mut cmd = Command::new(first);
            cmd.args(rest).arg(program);
            cmd
        }
    }
}

/// Process groups started here and not yet finished, so an interrupt can signal them all.
static LIVE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn live() -> std::sync::MutexGuard<'static, Vec<u32>> {
    LIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How many times Ctrl-C (or SIGTERM) has been received.
static INTERRUPTS: AtomicU32 = AtomicU32::new(0);

/// How long a group that was told to stop gets before it is killed.
const GRACE: Duration = Duration::from_secs(3);

/// Whether the run was interrupted. Nothing new is started after that, and what runs is
/// stopped and waited for, so the run can end the way a normal one does (M5-2).
pub fn interrupted() -> bool {
    INTERRUPTS.load(Ordering::SeqCst) > 0
}

/// Record an interrupt; returns how many there have been, this one included.
pub fn note_interrupt() -> u32 {
    INTERRUPTS.fetch_add(1, Ordering::SeqCst) + 1
}

/// The process groups still running.
#[cfg(test)]
pub fn live_pids() -> Vec<u32> {
    live().clone()
}

/// Kill one of the groups in [`live_pids`]. Only a pid in that list is ever signalled: a
/// finished group's pid may belong to someone else by now.
#[cfg(test)]
pub fn kill_live(pid: u32) {
    if live().contains(&pid) {
        kill_group_of(pid);
    }
}

/// Ask every live group to stop (`kill` false: SIGTERM), or kill it. The list is locked
/// while signalling and a group leaves it under the same lock as it is reaped, so a pid
/// that has been handed on is never signalled.
pub fn signal_live(kill: bool) {
    for pid in live().iter() {
        signal_group_of(*pid, kill);
    }
}

fn signal_group_of(pid: u32, kill: bool) {
    #[cfg(unix)]
    {
        use rustix::process::{kill_process_group, Pid, Signal};
        if let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
            let _ = kill_process_group(pid, if kill { Signal::KILL } else { Signal::TERM });
        }
    }
    #[cfg(not(unix))]
    let _ = (pid, kill);
}

fn kill_group_of(pid: u32) {
    signal_group_of(pid, true);
}

pub struct Proc {
    child: Child,
}

impl Proc {
    /// Start `cmd` with its output appended to `log`, `stdin` written to it (or closed), in
    /// a new process group.
    pub fn spawn(cmd: Command, stdin: Option<&str>, log: &Path) -> std::io::Result<Proc> {
        Proc::spawn_split(cmd, stdin, log, log)
    }

    /// Like [`Proc::spawn`], with standard output and standard error in separate files
    /// (they may be the same path).
    pub fn spawn_split(
        mut cmd: Command,
        stdin: Option<&str>,
        out: &Path,
        err: &Path,
    ) -> std::io::Result<Proc> {
        if interrupted() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "the run was interrupted",
            ));
        }
        let open = |p: &Path| File::options().create(true).append(true).open(p);
        let stdout = open(out)?;
        let stderr = if out == err {
            stdout.try_clone()?
        } else {
            open(err)?
        };
        cmd.stdout(Stdio::from(stdout));
        cmd.stderr(Stdio::from(stderr));
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let text = text.to_owned();
            // A thread, so a child that never reads cannot block us on a full pipe.
            std::thread::spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
            });
        }
        {
            // Registered, then the flag is read again: an interrupt that came in between
            // either finds the group in the list or is seen here.
            let mut list = live();
            list.push(child.id());
            if interrupted() {
                signal_group_of(child.id(), false);
            }
        }
        Ok(Proc { child })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Wait up to `timeout`; past it, kill the whole group. After an interrupt the group has
    /// been asked to stop; one that is still running [`GRACE`] later is killed.
    pub fn wait(mut self, timeout: Duration) -> Exit {
        let started = Instant::now();
        let pid = self.child.id();
        let mut interrupted_at: Option<Instant> = None;
        let mut killed = false;
        let exit = loop {
            if interrupted() && interrupted_at.is_none() {
                interrupted_at = Some(Instant::now());
            }
            if !killed && interrupted_at.is_some_and(|at| at.elapsed() >= GRACE) {
                self.kill_group();
                killed = true;
            }
            let polled = {
                // Reaped and removed from the list in one step (see `signal_live`).
                let mut list = live();
                let polled = self.child.try_wait();
                if !matches!(polled, Ok(None)) {
                    list.retain(|p| *p != pid);
                }
                polled
            };
            match polled {
                Ok(Some(status)) => break status.code().map_or(Exit::NoCode, Exit::Code),
                Ok(None) if started.elapsed() >= timeout => {
                    self.kill_group();
                    let _ = self.child.wait();
                    break Exit::TimedOut {
                        seconds: timeout.as_secs(),
                    };
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break Exit::NoCode,
            }
        };
        live().retain(|p| *p != pid);
        exit
    }

    /// Kill the group while the child is still ours (not yet reaped), so its pid cannot
    /// have been reused.
    fn kill_group(&mut self) {
        kill_group_of(self.child.id());
        let _ = self.child.kill();
    }
}

/// Run to the end (or the deadline).
pub fn run(
    cmd: Command,
    stdin: Option<&str>,
    timeout: Duration,
    log: &Path,
) -> std::io::Result<Exit> {
    Ok(Proc::spawn(cmd, stdin, log)?.wait(timeout))
}

/// The last `max` bytes of a log, lossy.
pub fn tail(log: &Path, max: u64) -> String {
    let Ok(mut file) = File::open(log) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file.seek(SeekFrom::Start(len.saturating_sub(max))).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Kill every process whose environment carries `MARKER=<token>`, except this one. Linux
/// only; elsewhere the group kill is all there is. Returns how many it killed.
pub fn reap_marked(token: &str) -> usize {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{kill_process, Pid, Signal};
        let needle = format!("{MARKER}={token}");
        let me = std::process::id();
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return 0;
        };
        let mut killed = 0;
        for entry in dir.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == me {
                continue;
            }
            let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) else {
                continue;
            };
            let marked = environ
                .split(|b| *b == 0)
                .any(|item| item == needle.as_bytes());
            if marked {
                if let Some(p) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
                    if kill_process(p, Signal::KILL).is_ok() {
                        killed += 1;
                    }
                }
            }
        }
        killed
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = token;
        0
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn a_command_that_ends_reports_its_exit_code_and_its_output_is_logged() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let exit = run(
            sh("echo to-out; echo to-err >&2; exit 3"),
            None,
            Duration::from_secs(10),
            &log,
        )
        .unwrap();
        assert_eq!(exit, Exit::Code(3));
        let text = tail(&log, 1000);
        assert!(text.contains("to-out") && text.contains("to-err"), "{text}");
    }

    #[test]
    fn stdin_is_delivered_and_then_closed() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let exit = run(sh("cat"), Some("hello\n"), Duration::from_secs(10), &log).unwrap();
        assert_eq!(exit, Exit::Code(0));
        assert!(tail(&log, 100).contains("hello"));
    }

    #[test]
    fn without_stdin_the_command_reads_end_of_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let exit = run(sh("cat; echo done"), None, Duration::from_secs(10), &log).unwrap();
        assert_eq!(exit, Exit::Code(0));
    }

    #[test]
    fn tail_keeps_only_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("l");
        std::fs::write(&log, "0123456789").unwrap();
        assert_eq!(tail(&log, 4), "6789");
        assert_eq!(tail(&log, 100), "0123456789");
        assert_eq!(tail(&dir.path().join("missing"), 4), "");
    }

    #[test]
    fn a_deadline_kills_the_command_and_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let pidfile = dir.path().join("child.pid");
        let script = format!("sleep 60 & echo $! > {}; wait", pidfile.display());
        let t0 = Instant::now();
        let exit = run(sh(&script), None, Duration::from_millis(600), &log).unwrap();
        assert_eq!(exit, Exit::TimedOut { seconds: 0 });
        assert!(t0.elapsed() < Duration::from_secs(20));
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Give the kernel a moment to reap.
        std::thread::sleep(Duration::from_millis(200));
        if cfg!(target_os = "linux") {
            let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            assert!(
                state.is_empty() || state.contains(") Z"),
                "the child outlived the deadline: {state}"
            );
        }
    }

    #[test]
    fn a_running_group_is_listed_and_an_interrupt_can_kill_it_by_pid() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let p = Proc::spawn(sh("sleep 60"), None, &log).unwrap();
        let pid = p.pid();
        assert!(live_pids().contains(&pid));
        kill_live(pid);
        assert_eq!(p.wait(Duration::from_secs(20)), Exit::NoCode);
        assert!(
            !live_pids().contains(&pid),
            "a finished group must leave the list"
        );
        // A pid that is not live is never signalled.
        kill_live(pid);
    }

    #[test]
    fn have_finds_a_program_on_path_and_not_a_missing_one() {
        assert!(have("sh"));
        assert!(!have("definitely-not-a-program-0xdead"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reap_marked_kills_a_daemon_that_left_the_process_group() {
        let token = format!("test-token-{}", std::process::id());
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("d.pid");
        // setsid: a new session and group, like a hub that daemonizes.
        let mut c = Command::new("setsid");
        c.args([
            "sh",
            "-c",
            &format!("echo $$ > {}; exec sleep 60", pidfile.display()),
        ])
        .env(MARKER, &token)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        let mut child = c.spawn().unwrap();
        for _ in 0..50 {
            if pidfile.exists() && !std::fs::read_to_string(&pidfile).unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(Path::new(&format!("/proc/{pid}")).exists());
        let killed = reap_marked(&token);
        assert!(killed >= 1);
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(200));
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        assert!(
            state.is_empty() || state.contains(") Z"),
            "still running: {state}"
        );
        // And a different token kills nothing.
        assert_eq!(reap_marked("no-such-token-xyz"), 0);
    }
}
