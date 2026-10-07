//! Signals and exit codes of a launch.

use std::io;
use std::process::ExitStatus;

use kenari_core::paths::Os;
use kenari_core::Result;

#[cfg(unix)]
use crate::probe::host_os;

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

/// Whether to pass `signal` on, given where it came from.
///
/// Ctrl-C and a closing terminal reach every process in the foreground group, and a
/// harness that kenari started is in it. Passing those on as well delivers them twice,
/// and a harness that treats the second Ctrl-C as "quit now" dies before it can save.
/// So SIGINT and SIGHUP that the terminal made are not forwarded while the harness
/// shares kenari's process group, and are when it does not (it started a session of its
/// own and the terminal cannot reach it). A signal another process sent with `kill` is
/// always forwarded: nobody else delivers it to the harness.
#[cfg(unix)]
pub(crate) fn should_forward(
    signal: ForwardedSignal,
    sent_by_a_process: bool,
    child_shares_our_group: bool,
) -> bool {
    match signal {
        ForwardedSignal::Int | ForwardedSignal::Hup => sent_by_a_process || !child_shares_our_group,
        ForwardedSignal::Term | ForwardedSignal::Winch => true,
    }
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
pub(super) struct Forwarding {
    signals: signal_hook::iterator::SignalsInfo<signal_hook::iterator::exfiltrator::WithOrigin>,
}

#[cfg(unix)]
impl Forwarding {
    pub fn register() -> Result<Forwarding> {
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
        let signals = signal_hook::iterator::SignalsInfo::new(numbers).map_err(|e| {
            kenari_core::Error::msg(format!(
                "could not install signal handlers: {e}. Run kenari from a normal terminal session"
            ))
        })?;
        Ok(Forwarding { signals })
    }

    /// Wait for the child while passing signals on to it.
    pub fn run(self, child: &mut std::process::Child) -> io::Result<ExitStatus> {
        use rustix::process::{getpgid, kill_process, Pid, Signal};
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
                for origin in signals.forever() {
                    let (signal, name) = match origin.signal {
                        SIGINT => (Signal::INT, ForwardedSignal::Int),
                        SIGTERM => (Signal::TERM, ForwardedSignal::Term),
                        SIGHUP => (Signal::HUP, ForwardedSignal::Hup),
                        SIGWINCH => (Signal::WINCH, ForwardedSignal::Winch),
                        _ => continue,
                    };
                    let Some(pid) = pid else { continue };
                    if done.load(Ordering::SeqCst) {
                        continue;
                    }
                    // A kill from another process names that process. The terminal does
                    // not.
                    let by_a_process = origin.process.is_some();
                    let shares_group = matches!(
                        (getpgid(Some(pid)), getpgid(None)),
                        (Ok(child_group), Ok(our_group)) if child_group == our_group
                    );
                    if should_forward(name, by_a_process, shares_group) {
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
pub(super) struct Forwarding;

#[cfg(windows)]
impl Forwarding {
    pub fn register() -> Result<Forwarding> {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = ctrlc::set_handler(|| {});
        });
        Ok(Forwarding)
    }

    pub fn run(self, child: &mut std::process::Child) -> io::Result<ExitStatus> {
        child.wait()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_interrupt_is_not_doubled_when_the_harness_is_in_our_group() {
        for sig in [ForwardedSignal::Int, ForwardedSignal::Hup] {
            assert!(
                !should_forward(sig, false, true),
                "{sig:?} from the terminal"
            );
            assert!(should_forward(sig, true, true), "{sig:?} sent by `kill`");
            assert!(
                should_forward(sig, false, false),
                "{sig:?} to a harness the terminal cannot reach"
            );
        }
    }

    #[test]
    fn termination_and_resize_are_always_forwarded() {
        for sig in [ForwardedSignal::Term, ForwardedSignal::Winch] {
            for by_process in [true, false] {
                for same_group in [true, false] {
                    assert!(should_forward(sig, by_process, same_group));
                }
            }
        }
    }
}
