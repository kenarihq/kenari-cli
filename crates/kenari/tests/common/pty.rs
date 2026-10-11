//! Run the binary on a pseudo-terminal, so `isatty` is true and kenari asks its questions,
//! and answer them as a person would: wait for the text of a prompt, then type a line.

#![cfg(unix)]
#![allow(dead_code)]

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub struct Session {
    /// Everything the program wrote to the terminal, carriage returns removed.
    pub output: String,
    pub status: ExitStatus,
}

fn openpty() -> (File, OwnedFd) {
    use rustix::fs::{open, Mode, OFlags};
    use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("a pseudo-terminal");
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY,
        Mode::empty(),
    )
    .unwrap();
    (File::from(master), slave)
}

/// Run `command` with its three standard streams on a terminal. For each `(expect, send)`
/// in order: wait until `expect` has appeared in what the program printed since the last
/// step, then type `send` and Enter. Panics with the transcript when a prompt never comes
/// or the program does not finish in a minute.
pub fn run(mut command: Command, steps: &[(&str, &str)]) -> Session {
    let (mut master, slave) = openpty();
    command
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave.try_clone().unwrap()));
    let mut child = command.spawn().expect("the binary starts");
    // The child has its copies; with ours closed the master reads EOF when it exits.
    drop(slave);
    drop(command);

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut output = String::new();
    let mut seen_to = 0usize;
    let mut next = 0usize;
    let mut buf = [0u8; 4096];
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out; next step {:?}; transcript:\n{output}",
            steps.get(next)
        );
        let mut fds = [rustix::event::PollFd::new(
            &master,
            rustix::event::PollFlags::IN,
        )];
        let timeout = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 100_000_000,
        };
        let ready = rustix::event::poll(&mut fds, Some(&timeout)).unwrap_or(0);
        if ready > 0 {
            match master.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => output.push_str(&String::from_utf8_lossy(&buf[..n]).replace('\r', "")),
            }
        }
        while let Some((expect, send)) = steps.get(next) {
            let Some(at) = output[seen_to..].find(expect) else {
                break;
            };
            seen_to += at + expect.len();
            master.write_all(format!("{send}\n").as_bytes()).unwrap();
            next += 1;
        }
    }
    let status = child.wait().unwrap();
    assert_eq!(
        next,
        steps.len(),
        "the program ended before this prompt came: {:?}; transcript:\n{output}",
        steps.get(next)
    );
    Session { output, status }
}

/// Run `command` with its three standard streams on a terminal and type all of `input` at
/// once, as a person pasting several answers would, then the end-of-file character: a prompt
/// that wants more than was given sees the end of the input. The program's output is what the
/// terminal showed, with the echo of the input in it.
pub fn run_with_input(mut command: Command, input: &str) -> Session {
    let (mut master, slave) = openpty();
    command
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave.try_clone().unwrap()));
    let mut child = command.spawn().expect("the binary starts");
    drop(slave);
    drop(command);
    // The program may end before it has read everything: a write that finds it gone is fine.
    let _ = master.write_all(input.as_bytes());
    let _ = master.write_all(b"\x04");

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut output = String::new();
    let mut buf = [0u8; 4096];
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out; transcript:\n{output}"
        );
        let mut fds = [rustix::event::PollFd::new(
            &master,
            rustix::event::PollFlags::IN,
        )];
        let timeout = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 100_000_000,
        };
        let ready = rustix::event::poll(&mut fds, Some(&timeout)).unwrap_or(0);
        if ready > 0 {
            match master.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => output.push_str(&String::from_utf8_lossy(&buf[..n]).replace('\r', "")),
            }
        }
    }
    let status = child.wait().unwrap();
    Session { output, status }
}
