//! `cargo xtask canary` and Ctrl-C (decision M5-2): an interrupt ends the run like a normal
//! end. The processes are stopped and waited for, the prefix is removed (or kept with
//! `--keep`) and its path is printed. A second Ctrl-C quits at once and prints the path.
//!
//! The canary runs for real here, with a stub `npm` first on PATH that parks the install,
//! and `true` standing in for the two binaries under test (an install that is still
//! running never reaches them). Nothing is installed and nothing leaves the machine.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};

struct Run {
    child: Child,
    prefix: PathBuf,
    stub: PathBuf,
    _dir: tempfile::TempDir,
}

/// `name` from the system's own directories: `/bin/true` is `/usr/bin/true` on macOS.
fn program_on_path(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("no {name} on PATH"))
}

/// Start the canary on `pi` (an npm recipe) with an `npm` that parks as `npm_body` says,
/// and wait until it is parked.
fn start(npm_body: &str, extra: &[&str]) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let stub = dir.path().join("stub");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&stub).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let npm = stub.join("npm");
    std::fs::write(
        &npm,
        format!("#!/bin/sh\nD=\"$(dirname \"$0\")\"\n{npm_body}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&npm, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let prefix = dir.path().join("prefix");
    let path = format!(
        "{}:{}",
        stub.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let a_program_that_exits = program_on_path("true");
    let child = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["canary", "--harness", "pi", "--prefix"])
        .arg(&prefix)
        .args(["--kenari"])
        .arg(&a_program_that_exits)
        .args(["--fakegw"])
        .arg(&a_program_that_exits)
        .args(extra)
        .env("PATH", path)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run xtask canary");
    let mut run = Run {
        child,
        prefix,
        stub,
        _dir: dir,
    };
    wait_for(&mut run, "sleep.pid");
    run
}

/// Wait until the stub has written `name`. When it never does, say what the canary printed:
/// the canary may have stopped early for a reason of its own.
fn wait_for(run: &mut Run, name: &str) {
    let file = run.stub.join(name);
    let t0 = Instant::now();
    while std::fs::read_to_string(&file).map_or(true, |t| t.trim().is_empty()) {
        if t0.elapsed() >= Duration::from_secs(60) || run.child.try_wait().unwrap().is_some() {
            let exited = run.child.try_wait().unwrap();
            let _ = run.child.kill();
            let mut err = String::new();
            let _ = std::io::Read::read_to_string(run.child.stderr.as_mut().unwrap(), &mut err);
            panic!(
                "{} never appeared (canary exit: {exited:?})\n{err}",
                file.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pid_in(file: &Path) -> u32 {
    std::fs::read_to_string(file)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn sigint(pid: u32) {
    let pid = Pid::from_raw(pid as i32).unwrap();
    kill_process(pid, Signal::INT).unwrap();
}

/// Not running (a zombie that nobody reaped is not running either). `ps` rather than
/// `/proc`, which macOS does not have.
fn gone(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    stat.is_empty() || stat.starts_with('Z')
}

fn wait_gone(pid: u32) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(10) {
        if gone(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    gone(pid)
}

/// Wait for the xtask to exit and return its code and what it printed.
fn finish(mut run: Run) -> (Option<i32>, String, Run) {
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = run.child.try_wait().unwrap() {
            break s;
        }
        if t0.elapsed() > Duration::from_secs(60) {
            run.child.kill().unwrap();
            panic!("the canary did not end after the interrupt");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut err = String::new();
    std::io::Read::read_to_string(run.child.stderr.as_mut().unwrap(), &mut err).unwrap();
    (status.code(), err, run)
}

/// An `npm` that parks the install: it records its pid and its grandchild's, then waits.
const PARKED: &str = "echo $$ > \"$D/npm.pid\"\nsleep 120 &\necho $! > \"$D/sleep.pid\"\nwait";

#[test]
fn an_interrupted_run_leaves_no_prefix_and_no_process_and_says_so() {
    let run = start(PARKED, &[]);
    let (npm, sleep) = (
        pid_in(&run.stub.join("npm.pid")),
        pid_in(&run.stub.join("sleep.pid")),
    );
    assert!(run.prefix.is_dir());
    sigint(run.child.id());
    let (code, err, run) = finish(run);
    assert_eq!(code, Some(130), "{err}");
    assert!(!run.prefix.exists(), "the prefix is still there: {err}");
    assert!(
        wait_gone(npm) && wait_gone(sleep),
        "a process outlived the run"
    );
    assert!(
        err.contains("interrupted") && err.contains(&run.prefix.display().to_string()),
        "{err}"
    );
    assert!(err.contains("removed"), "{err}");
}

#[test]
fn an_interrupted_run_with_keep_keeps_the_prefix_and_names_it() {
    let run = start(PARKED, &["--keep"]);
    let sleep = pid_in(&run.stub.join("sleep.pid"));
    sigint(run.child.id());
    let (code, err, run) = finish(run);
    assert_eq!(code, Some(130), "{err}");
    assert!(run.prefix.is_dir(), "--keep keeps the prefix: {err}");
    assert!(wait_gone(sleep));
    assert!(
        err.contains("kept") && err.contains(&run.prefix.display().to_string()),
        "{err}"
    );
}

#[test]
fn a_second_ctrl_c_quits_at_once_and_prints_the_prefix() {
    // The install ignores the first signal, so the run is still waiting for it.
    let run = start(&format!("trap '' TERM INT\n{PARKED}"), &[]);
    let sleep = pid_in(&run.stub.join("sleep.pid"));
    let t0 = Instant::now();
    sigint(run.child.id());
    std::thread::sleep(Duration::from_millis(400));
    sigint(run.child.id());
    let (code, err, run) = finish(run);
    assert_eq!(code, Some(130), "{err}");
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "the second Ctrl-C waited {:?}",
        t0.elapsed()
    );
    assert!(
        err.contains(&run.prefix.display().to_string()),
        "the prefix path is not printed: {err}"
    );
    assert!(wait_gone(sleep), "the second Ctrl-C leaves nothing running");
    // The test cleans up after the run that was told to leave in a hurry.
    let _ = std::fs::remove_dir_all(&run.prefix);
}
