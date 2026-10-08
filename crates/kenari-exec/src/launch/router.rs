//! The router of one launch (DESIGN.md §5.5): started before the harness, stopped after
//! it on every path out.
//!
//! The router runs on its own thread inside this process, so there is no child to
//! orphan: what has to be guaranteed is that the port is closed and the event thread is
//! done by the time the launch returns, whether the harness ran, failed to start or
//! panicked. [`RouterSession`] does that in `finish`, and again in `Drop`.
//!
//! Events from the router come back over a bounded channel (the router drops what does
//! not fit, it never waits). A small thread drains it: effort observations go to
//! [`crate::effort`] for `kenari status`, and with `trace` every trace line is appended
//! to a private file under `<state>/trace/`.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kenari_core::credentials::ApiKey;
use kenari_core::fsx;
use kenari_core::{Error, ModelSpec, Result};
use kenari_plan::RouterSpec;
use kenari_router::{RouterEvent, RouterHandle};

use crate::effort::{self, EffortRecord};
use crate::store::io_err;

/// How many events may wait for the drain thread. More than this are dropped by the
/// router, which is fine for a diagnostic.
const EVENT_QUEUE: usize = 256;
const POLL: Duration = Duration::from_millis(50);

/// What the router needs from the caller, none of which a plan can carry: the live
/// model list (for the unknown-model check and Grok's catalog answer) and the
/// attribution headers (`X-Kenari-Client`), already empty when attribution is off.
#[derive(Debug, Clone, Copy, Default)]
pub struct RouterInputs<'a> {
    pub catalog: &'a [ModelSpec],
    pub attribution: &'a [(String, String)],
    /// The id of the harness being launched (`opencode`), for the messages that say whose
    /// plan was refused. Empty falls back to the program's file name.
    pub harness: &'a str,
    /// The arguments the person typed after the harness's name, which the plan carries
    /// through untouched (R99). A kenari placeholder in one is the person's mistake, not a
    /// bug in a plan, and is refused with a message that says so.
    pub user_args: &'a [String],
}

impl RouterInputs<'_> {
    /// How a refusal names the harness (R90 item 5).
    pub(super) fn harness_label(&self, plan: &kenari_plan::LaunchPlan) -> String {
        if !self.harness.is_empty() {
            return self.harness.to_string();
        }
        match &plan.program {
            kenari_plan::Program::Name(name) => (*name).to_string(),
            kenari_plan::Program::Path(path) => path.file_stem().map_or_else(
                || "the program".to_string(),
                |s| s.to_string_lossy().into_owned(),
            ),
        }
    }
}

/// `kenari status --check`: start a router on a loopback port, send it one request, see
/// that it answers, and stop it. Nothing leaves the machine: both upstreams are a closed
/// local port, so the answer is the router's own (an error naming the side that failed).
/// What it proves is that this machine lets kenari bind and talk to its own router.
pub fn router_self_test() -> std::result::Result<(), String> {
    use std::io::Read;
    use std::net::TcpStream;

    let spec = RouterSpec {
        native_base: Some("https://127.0.0.1:9".to_string()),
        kenari_base: "https://127.0.0.1:9".to_string(),
        hooks: "passthrough",
        hooks_config: serde_json::Value::Null,
        caller_auth: kenari_plan::CallerAuth::None,
        trace: false,
    };
    let (tx, _rx) = mpsc::sync_channel::<RouterEvent>(1);
    let handle = kenari_router::start(&spec, None, None, &[], &[], tx)
        .map_err(|e| format!("{e}. {}", e.hint()))?;
    #[cfg(test)]
    {
        *LAST_URL.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle.url.clone());
    }
    let address = handle.url.trim_start_matches("http://").to_string();
    let answered = (|| -> std::io::Result<bool> {
        let mut stream = TcpStream::connect(&address)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        stream.write_all(
            format!("GET /self-test HTTP/1.1\r\nhost: {address}\r\nconnection: close\r\n\r\n")
                .as_bytes(),
        )?;
        let mut head = [0u8; 12];
        stream.read_exact(&mut head)?;
        Ok(head.starts_with(b"HTTP/1."))
    })();
    handle.shutdown();
    match answered {
        Ok(true) => Ok(()),
        Ok(false) => Err("the router answered something that is not HTTP".to_string()),
        Err(e) => Err(format!(
            "the router started but did not answer on {address}: {e}. Check that nothing is blocking local connections"
        )),
    }
}

/// The address of the router started last, so a test can check that it is gone.
#[cfg(test)]
pub(super) static LAST_URL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(super) struct RouterSession {
    handle: Option<RouterHandle>,
    url: String,
    token: Option<String>,
    done: Arc<AtomicBool>,
    events: Option<JoinHandle<Vec<String>>>,
    /// What the event thread had to say while the harness owned the terminal (R49).
    warnings: Vec<String>,
    trace_file: Option<PathBuf>,
}

impl RouterSession {
    /// Start the router for `spec`. `key` is the Kenari key as text, parsed here: only a
    /// launch that has a router needs it to be well formed.
    pub(super) fn start(
        spec: &RouterSpec,
        key: Option<&str>,
        stand_in: &str,
        inputs: &RouterInputs<'_>,
        state: &Path,
    ) -> Result<RouterSession> {
        let key = key.map(ApiKey::parse).transpose()?;
        let (tx, rx) = mpsc::sync_channel::<RouterEvent>(EVENT_QUEUE);
        let handle = kenari_router::start(
            spec,
            key.as_ref(),
            Some(stand_in),
            inputs.attribution,
            inputs.catalog,
            tx,
        )
        .map_err(|e| Error::msg(format!("{e}. {}", e.hint())))?;
        // After the router is up (R49): a start that fails must not leave an empty trace
        // file behind. The router only queues trace lines, the event thread writes them.
        let trace_file = if spec.trace {
            match create_trace_file(state) {
                Ok(path) => Some(path),
                Err(e) => {
                    handle.shutdown();
                    return Err(e);
                }
            }
        } else {
            None
        };
        let done = Arc::new(AtomicBool::new(false));
        let drain = {
            let done = Arc::clone(&done);
            let state = state.to_path_buf();
            let trace = trace_file.clone();
            std::thread::Builder::new()
                .name("kenari-events".into())
                .spawn(move || {
                    fsx::collecting_warnings(|| drain(&rx, &done, &state, trace.as_deref())).1
                })
        };
        let events = match drain {
            Ok(thread) => Some(thread),
            Err(e) => {
                handle.shutdown();
                return Err(Error::msg(format!(
                    "cannot start the router's event thread ({e}). Check the system's thread limit, then run the command again"
                )));
            }
        };
        #[cfg(test)]
        {
            *LAST_URL.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle.url.clone());
        }
        Ok(RouterSession {
            url: handle.url.clone(),
            token: handle.capability_token.clone(),
            handle: Some(handle),
            done,
            events,
            warnings: Vec::new(),
            trace_file,
        })
    }

    /// `http://127.0.0.1:<port>`.
    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Where `--trace` writes, when it does.
    pub(super) fn trace_file(&self) -> Option<&Path> {
        self.trace_file.as_deref()
    }

    /// The warnings the event thread collected, once, after [`RouterSession::finish`].
    pub(super) fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Close the port, cut whatever is still streaming, and finish the event thread
    /// after it has written what was already queued. Safe to call twice.
    pub(super) fn finish(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown();
        }
        self.done.store(true, Ordering::SeqCst);
        if let Some(thread) = self.events.take() {
            if let Ok(lines) = thread.join() {
                self.warnings.extend(lines);
            }
        }
    }
}

impl Drop for RouterSession {
    fn drop(&mut self) {
        self.finish();
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn drain(rx: &mpsc::Receiver<RouterEvent>, done: &AtomicBool, state: &Path, trace: Option<&Path>) {
    let mut sink: Option<File> = trace.and_then(|p| OpenOptions::new().append(true).open(p).ok());
    let mut handle = |event: RouterEvent| match event {
        RouterEvent::Effort {
            model,
            requested,
            gated,
            status,
            pinned,
        } => {
            // Diagnostic, never load bearing: a failed write must not disturb the
            // session, and nothing is printed because the harness owns the terminal.
            let _ = effort::record(
                state,
                EffortRecord {
                    model,
                    requested,
                    gated,
                    status,
                    pinned,
                    at: now_millis(),
                },
            );
        }
        RouterEvent::Trace(line) => {
            if let Some(file) = sink.as_mut() {
                let _ = writeln!(file, "{line}").and_then(|()| file.flush());
            }
        }
    };
    loop {
        match rx.recv_timeout(POLL) {
            Ok(event) => handle(event),
            Err(RecvTimeoutError::Timeout) if !done.load(Ordering::SeqCst) => {}
            // Stopped: write what was queued before the router went away, then end.
            Err(_) => {
                while let Ok(event) = rx.try_recv() {
                    handle(event);
                }
                return;
            }
        }
    }
}

/// `<state>/trace/<epoch ms>-<pid>.jsonl`, created exclusively and private: a trace is
/// redacted, but it is still a record of what was asked.
fn create_trace_file(state: &Path) -> Result<PathBuf> {
    let dir = state.join("trace");
    fsx::ensure_private_dir(&dir)?;
    let path = dir.join(format!("{}-{}.jsonl", now_millis(), std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(&path)
        .map_err(|e| io_err(&path, "create the trace file", &e))?;
    Ok(path)
}
