//! `kenari login`: the loopback OAuth + PKCE flow, ported from kenarihq/cli
//! `src/oauth.js` and `loginLoopback`/`exchangeCode`/`finishLogin` in `src/cli.js`.
//! Also `--api-key`: a masked prompt on a TTY, one line from stdin otherwise, and a
//! key passed on argv is rejected.
//!
//! The flow: bind `127.0.0.1:<random port>` first (so the URL can carry the port),
//! print the approval URL and try to open it in a browser, wait for the browser to be
//! sent back to `/callback?code=..&state=..`, check the state, then trade the code and
//! the PKCE verifier for a key at `POST /api/cli-auth/token`. The caller stores the key
//! and prints "signed in"; nothing here writes to disk.

use std::io::{BufRead, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Once};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::credentials::{ApiKey, KEYS_URL};
use crate::endpoint::Gateway;
use crate::gateway::{CliGrant, Client};
use crate::paths::Os;
use crate::{Error, Result};

/// How long a person gets to approve in the browser.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

// ---------------------------------------------------------------------------
// PKCE and URL
// ---------------------------------------------------------------------------

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf)
        .map_err(|e| Error::msg(format!("cannot read random bytes from the OS: {e}")))?;
    Ok(buf)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

/// `challenge = base64url(sha256(verifier))`, unpadded (RFC 7636, S256).
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A verifier of 43 characters (32 random bytes, base64url) and its challenge.
pub fn gen_pkce() -> Result<Pkce> {
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes::<32>()?);
    let challenge = pkce_challenge(&verifier);
    Ok(Pkce {
        verifier,
        challenge,
    })
}

/// 64 hex characters from 32 random bytes. Compared against the callback's `state`
/// so a page the person did not start cannot hand us a code.
pub fn gen_state() -> Result<String> {
    Ok(random_bytes::<32>()?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// JavaScript's `encodeURIComponent`: the gateway's page decodes with `URLSearchParams`
/// either way, but matching it keeps the URL byte for byte what the Node CLI printed.
fn encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The page the person approves on. `base` is the gateway origin.
pub fn build_loopback_url(
    base: &str,
    challenge: &str,
    state: &str,
    port: u16,
    host: &str,
) -> String {
    format!(
        "{base}/cli-auth?challenge={}&state={}&port={port}&host={}",
        encode_component(challenge),
        encode_component(state),
        encode_component(host)
    )
}

// ---------------------------------------------------------------------------
// Browser
// ---------------------------------------------------------------------------

/// A program and its arguments, never a shell command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserCommand {
    pub file: &'static str,
    pub args: Vec<String>,
}

/// How to hand the login URL to the desktop browser, per platform. Pure, so the
/// platform matrix is testable without spawning anything.
///
/// Windows must NOT go through cmd.exe. There, an unquoted `&` is a command separator
/// and `%NAME%` expands, so `cmd /c start "" <url>` opened `...?challenge=abc` and
/// tried to run `state=...`, `port=...` and `host=...` as commands. The browser landed
/// on /cli-auth with only the challenge and the page answered "This login link is
/// invalid" every time. `rundll32` is a real executable, so the URL stays one argv
/// entry with no shell parsing at all (kenarihq/cli commit 5d238a7).
pub fn browser_command(os: Os, url: &str) -> BrowserCommand {
    match os {
        Os::MacOs => BrowserCommand {
            file: "open",
            args: vec![url.to_string()],
        },
        Os::Windows => BrowserCommand {
            file: "rundll32.exe",
            args: vec!["url.dll,FileProtocolHandler".to_string(), url.to_string()],
        },
        Os::Linux => BrowserCommand {
            file: "xdg-open",
            args: vec![url.to_string()],
        },
    }
}

fn current_os() -> Os {
    if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Linux
    }
}

/// Best effort: the URL is already printed, so a missing `xdg-open` (SSH, containers)
/// is not an error.
pub fn open_browser(url: &str) {
    let command = browser_command(current_os(), url);
    let mut process = std::process::Command::new(command.file);
    process
        .args(&command.args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        // Its own process group, so Ctrl-C at the terminal does not close the browser.
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Ok(mut child) = process.spawn() {
        // Reap it so a short-lived launcher does not linger as a zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

// ---------------------------------------------------------------------------
// Callback server
// ---------------------------------------------------------------------------

// Self-contained: never reflects the code or a key. Just tells the person to go back
// to the terminal.
const CALLBACK_HTML: &str =
    "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>kenari</title></head>\n\
<body style=\"font-family: system-ui, sans-serif; padding: 2rem; color: #241F1B;\">\n\
<p>You are signed in. You can close this tab and return to your terminal.</p>\n\
</body></html>\n";

/// What the callback handler decided for one request.
#[derive(Debug, PartialEq, Eq)]
pub struct CallbackReply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: &'static str,
    /// Set only for a valid callback.
    pub code: Option<String>,
}

fn reply(status: u16, body: &'static str) -> CallbackReply {
    CallbackReply {
        status,
        content_type: "text/plain; charset=utf-8",
        body,
        code: None,
    }
}

/// Decide the answer to one request. Pure, so it is tested without a socket, as the
/// Node CLI's `handleCallbackRequest` was.
///
/// Only `GET /callback` to `127.0.0.1:<port>` or `localhost:<port>` is served: any other
/// `Host` is a DNS-rebinding attempt from a web page. A wrong state is a 400 and the
/// server keeps listening, so a stray request cannot end the login.
pub fn handle_callback_request(
    method: &str,
    target: &str,
    host: Option<&str>,
    expected_state: &str,
    port: u16,
) -> CallbackReply {
    let host_ok =
        host.is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
    let Ok(url) = url::Url::parse(&format!("http://127.0.0.1:{port}{target}")) else {
        return reply(404, "not found");
    };
    if method != "GET" || url.path() != "/callback" || !host_ok {
        return reply(404, "not found");
    }
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if param("state").as_deref() != Some(expected_state) {
        return reply(400, "state mismatch");
    }
    match param("code").filter(|c| !c.is_empty()) {
        // A valid state with no code means the gateway page broke; keep waiting rather
        // than "succeed" with nothing to exchange.
        None => reply(400, "missing code"),
        Some(code) => CallbackReply {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: CALLBACK_HTML,
            code: Some(code),
        },
    }
}

/// How waiting for the browser ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    Code(String),
    TimedOut,
    Cancelled,
}

/// The loopback listener. Bound before the URL is built, because the URL carries its port.
pub struct CallbackServer {
    listener: TcpListener,
    port: u16,
    expected_state: String,
}

impl CallbackServer {
    pub fn bind(expected_state: &str) -> Result<CallbackServer> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| {
            Error::msg(format!(
                "cannot open a local port for the login callback: {e}"
            ))
        })?;
        // Read once at bind time, never per request: the Node CLI crashed when a
        // late `/favicon.ico` asked for the port after the server had closed.
        let port = listener.local_addr()?.port();
        Ok(CallbackServer {
            listener,
            port,
            expected_state: expected_state.to_string(),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Serve until a valid callback lands, `timeout` passes, or `cancel` is set.
    /// Each connection gets its own thread: browsers open idle speculative connections
    /// that would otherwise stall the real callback behind them.
    pub fn wait_for_code(&self, timeout: Duration, cancel: &AtomicBool) -> Result<Waited> {
        self.listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;
        let (tx, rx) = mpsc::channel();
        loop {
            if let Ok(code) = rx.try_recv() {
                return Ok(Waited::Code(code));
            }
            if cancel.load(Ordering::SeqCst) {
                return Ok(Waited::Cancelled);
            }
            if Instant::now() >= deadline {
                return Ok(Waited::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let (tx, state, port) = (tx.clone(), self.expected_state.clone(), self.port);
                    std::thread::spawn(move || serve_connection(stream, &state, port, &tx));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

const MAX_REQUEST_HEAD: usize = 16 * 1024;

/// Read the request head, answer it, and only then pass a valid code on, so the
/// browser has its "you can close this tab" page before the CLI moves on.
fn serve_connection(mut stream: TcpStream, state: &str, port: u16, tx: &mpsc::Sender<String>) {
    use std::io::Read;
    // Accepted sockets can inherit the listener's non-blocking mode.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > MAX_REQUEST_HEAD {
            return;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or("").split(' ');
    let (method, target) = (
        request_line.next().unwrap_or(""),
        request_line.next().unwrap_or(""),
    );
    let host = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim().to_string());

    let answer = handle_callback_request(method, target, host.as_deref(), state, port);
    let reason = match answer.status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let response = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\r\n{}",
        answer.status,
        answer.content_type,
        answer.body.len(),
        answer.body
    );
    let written = stream
        .write_all(response.as_bytes())
        .and_then(|()| stream.flush());
    let _ = stream.shutdown(std::net::Shutdown::Write);
    if let (Some(code), Ok(())) = (answer.code, written) {
        let _ = tx.send(code);
    }
}

// ---------------------------------------------------------------------------
// The flow
// ---------------------------------------------------------------------------

static CANCEL: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static HANDLER: Once = Once::new();

/// Ask a running [`login_loopback`] to stop with "login cancelled". Called by our own
/// Ctrl-C handler; a CLI that installs its own handler (ctrlc allows only one) calls
/// this from it instead.
pub fn cancel_login() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Ctrl-C during login cancels the login. Outside a login it keeps its normal meaning
/// (exit, 130), since a process-wide handler replaces the default for good.
fn install_interrupt_handler() {
    HANDLER.call_once(|| {
        // Err means the CLI already installed a handler; it then calls `cancel_login`.
        let _ = ctrlc::set_handler(|| {
            if ACTIVE.load(Ordering::SeqCst) {
                cancel_login();
            } else {
                std::process::exit(130);
            }
        });
    });
}

struct ActiveGuard;

impl ActiveGuard {
    fn enter() -> ActiveGuard {
        CANCEL.store(false, Ordering::SeqCst);
        ACTIVE.store(true, Ordering::SeqCst);
        ActiveGuard
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// Browser login. Prints the approval URL to `out` (always, so a headless machine can
/// copy it elsewhere), opens it when `open_browser` is true, and returns the key the
/// gateway issues. Errors: `login timed out, run \`kenari login\` again` after five
/// minutes, `login cancelled` on Ctrl-C, or the gateway's own reason when the code
/// exchange fails. The caller stores the key.
pub fn login_loopback(
    gateway: &Gateway,
    host_label: &str,
    open_browser_flag: bool,
    out: &mut dyn Write,
) -> Result<ApiKey> {
    install_interrupt_handler();
    let _active = ActiveGuard::enter();
    let client = Client::new(gateway.clone(), None);
    let opener = |url: &str| {
        if open_browser_flag {
            open_browser(url);
        }
    };
    let grant = run_login(
        &gateway.origin(),
        host_label,
        out,
        &opener,
        LOGIN_TIMEOUT,
        &CANCEL,
        &|code, verifier| client.exchange_cli_code(code, verifier),
    )?;
    Ok(grant.key)
}

type Exchange<'a> = &'a dyn Fn(&str, &str) -> Result<CliGrant>;

/// [`login_loopback`] with its collaborators injected.
fn run_login(
    base: &str,
    host_label: &str,
    out: &mut dyn Write,
    opener: &dyn Fn(&str),
    timeout: Duration,
    cancel: &AtomicBool,
    exchange: Exchange<'_>,
) -> Result<CliGrant> {
    let pkce = gen_pkce()?;
    let state = gen_state()?;
    let server = CallbackServer::bind(&state)?;
    let url = build_loopback_url(base, &pkce.challenge, &state, server.port(), host_label);
    writeln!(out, "Open this URL to approve:")?;
    writeln!(out, "{url}")?;
    out.flush()?;
    opener(&url);
    match server.wait_for_code(timeout, cancel)? {
        Waited::TimedOut => Err(Error::msg("login timed out, run `kenari login` again")),
        Waited::Cancelled => Err(Error::msg("login cancelled")),
        Waited::Code(code) => exchange(&code, &pkce.verifier),
    }
}

// ---------------------------------------------------------------------------
// --api-key
// ---------------------------------------------------------------------------

fn no_key_entered() -> Error {
    Error::msg(format!("no API key entered. Create one at {KEYS_URL}"))
}

/// Hidden prompt on a terminal, one line from stdin when piped, so one flag covers both
/// an SSH session and a container entrypoint. `stdin_is_tty` gates on stdin alone:
/// stdout may be redirected while the operator is still typing at a real terminal.
/// The prompt goes to stderr for the same reason.
pub fn read_api_key(stdin_is_tty: bool) -> Result<ApiKey> {
    if !stdin_is_tty {
        return read_key_line(&mut std::io::stdin().lock());
    }
    let mut err = std::io::stderr();
    writeln!(err, "Create a key at {KEYS_URL}")?;
    let line = prompt_masked("Paste your kenari API key: ", &mut err)?;
    key_from_input(&line)
}

fn key_from_input(line: &str) -> Result<ApiKey> {
    let line = line.trim();
    if line.is_empty() {
        return Err(no_key_entered());
    }
    ApiKey::parse(line)
}

/// One line from a pipe. Closed stdin or an empty line is "no key entered", so the
/// command fails instead of storing nothing and exiting 0.
fn read_key_line(reader: &mut dyn BufRead) -> Result<ApiKey> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    key_from_input(&line)
}

/// A key press, reduced to what the prompt cares about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Char(char),
    Backspace,
    Enter,
    /// Ctrl-D: ends input when the line is empty, ignored otherwise (as readline does).
    Eof,
    /// Ctrl-U: clear the line.
    Clear,
    /// Ctrl-C.
    Interrupt,
}

/// ASCII mask on purpose: a bullet renders as `?` in a legacy Windows console codepage.
const MASK: char = '*';

/// Redraws the prompt with one mask character per character entered so far, from the
/// current line rather than the last key: a paste shows its full width and backspace
/// shrinks the row.
fn render_masked(out: &mut dyn Write, prompt: &str, len: usize) -> std::io::Result<()> {
    use crossterm::{
        cursor::MoveToColumn,
        style::Print,
        terminal::{Clear, ClearType},
        QueueableCommand,
    };
    let mut line = String::with_capacity(prompt.len() + len);
    line.push_str(prompt);
    line.extend(std::iter::repeat_n(MASK, len));
    out.queue(MoveToColumn(0))?
        .queue(Clear(ClearType::CurrentLine))?
        .queue(Print(line))?;
    out.flush()
}

/// The prompt loop, with key presses injected so it runs without a terminal.
fn read_masked(
    prompt: &str,
    out: &mut dyn Write,
    mut next: impl FnMut() -> Result<Press>,
    echo: bool,
) -> Result<String> {
    let mut line = String::new();
    write!(out, "{prompt}")?;
    out.flush()?;
    loop {
        match next()? {
            Press::Enter => break,
            Press::Eof if line.is_empty() => break,
            Press::Eof => {}
            Press::Interrupt => {
                writeln!(out)?;
                return Err(Error::msg("login cancelled"));
            }
            Press::Backspace => {
                line.pop();
            }
            Press::Clear => line.clear(),
            Press::Char(c) if !c.is_control() => line.push(c),
            Press::Char(_) => {}
        }
        // Masking needs a terminal to redraw. With stderr redirected, stay silent
        // rather than write escape codes into whatever is capturing the output.
        if echo {
            render_masked(out, prompt, line.chars().count())?;
        }
    }
    writeln!(out)?;
    Ok(line)
}

/// Restores cooked mode on every exit path, panics included.
struct RawMode;

impl RawMode {
    fn enter() -> Result<RawMode> {
        crossterm::terminal::enable_raw_mode()
            .map_err(|e| Error::msg(format!("cannot read from the terminal: {e}")))?;
        Ok(RawMode)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn next_terminal_press() -> Result<Press> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    loop {
        let event =
            event::read().map_err(|e| Error::msg(format!("cannot read from the terminal: {e}")))?;
        let Event::Key(key) = event else { continue };
        // Windows reports key release too; counting both would double every character.
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        return Ok(match key.code {
            KeyCode::Enter => Press::Enter,
            KeyCode::Backspace => Press::Backspace,
            KeyCode::Char('c') if ctrl => Press::Interrupt,
            KeyCode::Char('d') if ctrl => Press::Eof,
            KeyCode::Char('u') if ctrl => Press::Clear,
            KeyCode::Char(_) if ctrl => continue,
            KeyCode::Char(c) => Press::Char(c),
            _ => continue,
        });
    }
}

fn prompt_masked(prompt: &str, out: &mut dyn Write) -> Result<String> {
    use std::io::IsTerminal;
    let echo = std::io::stderr().is_terminal();
    let _raw = RawMode::enter()?;
    read_masked(prompt, out, next_terminal_press, echo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::test_server::{Reply, TestServer};
    use std::io::Read;
    use std::sync::{Arc, Mutex};

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    // ----- PKCE, state, URL -----

    #[test]
    fn pkce_challenge_is_base64url_of_sha256_of_the_verifier_rfc_7636_vector() {
        // Precomputed independently (RFC 7636 Appendix B) so this fails if the base64url
        // or sha256 encoding drifts, not just an echo of the code above it.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn gen_pkce_verifier_is_43_unreserved_chars_and_challenge_matches_it() {
        let Pkce {
            verifier,
            challenge,
        } = gen_pkce().unwrap();
        assert_eq!(verifier.len(), 43);
        assert!(
            verifier
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "{verifier}"
        );
        assert_eq!(challenge, pkce_challenge(&verifier));
        assert_ne!(verifier, gen_pkce().unwrap().verifier);
    }

    #[test]
    fn gen_state_is_64_hex_chars_different_each_call() {
        let (a, b) = (gen_state().unwrap(), gen_state().unwrap());
        for s in [&a, &b] {
            assert_eq!(s.len(), 64);
            assert!(s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')), "{s}");
        }
        assert_ne!(a, b);
    }

    #[test]
    fn build_loopback_url_has_challenge_state_port_host_and_a_valid_integer_port() {
        let url = build_loopback_url("https://kenari.id", "c1", "s1", 54321, "my host");
        let u = url::Url::parse(&url).unwrap();
        assert_eq!(
            format!("{}{}", u.origin().ascii_serialization(), u.path()),
            "https://kenari.id/cli-auth"
        );
        let get = |k: &str| {
            u.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
        };
        assert_eq!(get("challenge").as_deref(), Some("c1"));
        assert_eq!(get("state").as_deref(), Some("s1"));
        assert_eq!(get("host").as_deref(), Some("my host"));
        assert_eq!(get("port").unwrap().parse::<u16>().unwrap(), 54321);
        // encodeURIComponent, not form encoding: a space is %20.
        assert!(url.ends_with("&host=my%20host"), "{url}");
    }

    #[test]
    fn host_labels_with_metacharacters_cannot_inject_parameters() {
        let url = build_loopback_url("https://kenari.id", "c", "s", 1, "a&port=2#x");
        let u = url::Url::parse(&url).unwrap();
        let ports: Vec<_> = u.query_pairs().filter(|(k, _)| k == "port").collect();
        assert_eq!(ports.len(), 1);
        assert_eq!(
            u.query_pairs().find(|(k, _)| k == "host").unwrap().1,
            "a&port=2#x"
        );
    }

    // ----- browser -----

    // The login URL always carries `&` and `?`, both of which a Windows shell eats.
    // Every platform cell must therefore pass the URL as one untouched argv entry and
    // must not route it through a shell: `cmd /c start "" <url>` opened the URL cut at
    // the first `&`, so /cli-auth saw only the challenge and answered "This login link
    // is invalid" on every Windows run.
    #[test]
    fn browser_command_every_platform_passes_the_url_as_one_verbatim_argv_entry_never_through_a_shell(
    ) {
        let url = build_loopback_url(
            "https://kenari.id",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            &gen_state().unwrap(),
            54321,
            "DESKTOP-A1B2C3",
        );
        assert!(
            url.contains('&') && url.contains('?'),
            "premise: the login URL carries shell metacharacters"
        );

        let is_shell = |f: &str| {
            [
                "cmd",
                "cmd.exe",
                "command.com",
                "powershell",
                "powershell.exe",
                "pwsh",
                "sh",
                "bash",
                "zsh",
            ]
            .contains(&f.to_ascii_lowercase().as_str())
        };
        // freebsd and the other unixes land on Os::Linux and xdg-open.
        for (os, file) in [
            (Os::MacOs, "open"),
            (Os::Windows, "rundll32.exe"),
            (Os::Linux, "xdg-open"),
        ] {
            let cmd = browser_command(os, &url);
            assert_eq!(cmd.file, file, "{os:?}: launcher");
            assert!(!is_shell(cmd.file), "{os:?}: must not launch a shell");
            assert_eq!(
                cmd.args.iter().filter(|a| **a == url).count(),
                1,
                "{os:?}: URL passed verbatim, exactly once"
            );
            for arg in cmd.args.iter().filter(|a| **a != url) {
                assert!(
                    !arg.contains(&url),
                    "{os:?}: URL must not be embedded in a larger argument"
                );
                assert!(
                    !arg.contains(['&', '"', '^', '%']),
                    "{os:?}: no shell metacharacters in the other arguments"
                );
            }
        }
    }

    // ----- callback handler (pure) -----

    #[test]
    fn handle_callback_request_a_host_header_not_matching_the_bound_port_404s() {
        let r = handle_callback_request(
            "GET",
            "/callback?code=x&state=s1",
            Some("evil.example:9999"),
            "s1",
            12345,
        );
        assert_eq!(r.status, 404);
        assert_eq!(r.code, None);
        let r = handle_callback_request("GET", "/callback?code=x&state=s1", None, "s1", 12345);
        assert_eq!(r.status, 404);
        // Right port, wrong name: a rebinding page could not have produced this Host.
        let r = handle_callback_request(
            "GET",
            "/callback?code=x&state=s1",
            Some("evil.example:12345"),
            "s1",
            12345,
        );
        assert_eq!(r.status, 404);
        for host in ["127.0.0.1:12345", "localhost:12345"] {
            let r = handle_callback_request(
                "GET",
                "/callback?code=x&state=s1",
                Some(host),
                "s1",
                12345,
            );
            assert_eq!((r.status, r.code.as_deref()), (200, Some("x")), "{host}");
        }
    }

    #[test]
    fn handle_callback_request_state_and_code_checks() {
        let h = Some("127.0.0.1:1");
        let ask = |target: &str| handle_callback_request("GET", target, h, "s1", 1);
        assert_eq!(ask("/callback?code=x&state=nope").status, 400);
        assert_eq!(ask("/callback?code=x").status, 400);
        assert_eq!(ask("/callback?state=s1").status, 400);
        assert_eq!(ask("/callback?state=s1&code=").status, 400);
        assert_eq!(
            ask("/callback?state=s1&code=x%20y").code.as_deref(),
            Some("x y")
        );
        assert_eq!(ask("/other?code=x&state=s1").status, 404);
        assert_eq!(ask("//").status, 404);
        assert_eq!(
            handle_callback_request("POST", "/callback?code=x&state=s1", h, "s1", 1).status,
            404
        );
    }

    #[test]
    fn the_callback_page_never_reflects_the_code() {
        let r = handle_callback_request(
            "GET",
            "/callback?code=the-code&state=s1",
            Some("127.0.0.1:1"),
            "s1",
            1,
        );
        assert!(r.body.contains("signed in"));
        assert!(!r.body.contains("the-code"));
    }

    // ----- callback server (real sockets) -----

    /// One request on a fresh connection; returns `(status, body)`.
    fn http_get(port: u16, target: &str, host: &str, method: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            s,
            "{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        let status = raw.split(' ').nth(1).unwrap().parse().unwrap();
        (
            status,
            raw.split("\r\n\r\n").nth(1).unwrap_or("").to_string(),
        )
    }

    fn wait(server: &CallbackServer) -> Waited {
        server
            .wait_for_code(Duration::from_secs(10), &AtomicBool::new(false))
            .unwrap()
    }

    #[test]
    fn callback_server_wrong_state_is_rejected_and_keeps_listening_right_state_resolves_with_the_code(
    ) {
        let state = gen_state().unwrap();
        let server = CallbackServer::bind(&state).unwrap();
        let port = server.port();
        let host = format!("127.0.0.1:{port}");
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(&server));
            let (status, body) =
                http_get(port, "/callback?code=abc&state=not-the-state", &host, "GET");
            assert_eq!((status, body.as_str()), (400, "state mismatch"));

            // Still listening after a bad callback: a second request gets a real response
            // instead of a connection error.
            let (status, body) = http_get(
                port,
                &format!("/callback?code=the-code&state={state}"),
                &host,
                "GET",
            );
            assert_eq!(status, 200);
            assert!(body.contains("signed in"));
            assert!(
                !body.contains("the-code"),
                "the callback page must not reflect the code"
            );
            assert_eq!(waiting.join().unwrap(), Waited::Code("the-code".into()));
        });
    }

    #[test]
    fn path_and_method_guard_a_post_to_callback_and_a_get_to_any_other_path_both_404() {
        let state = gen_state().unwrap();
        let server = CallbackServer::bind(&state).unwrap();
        let port = server.port();
        let host = format!("127.0.0.1:{port}");
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(&server));
            let target = format!("/callback?code=x&state={state}");
            assert_eq!(http_get(port, &target, &host, "POST").0, 404);
            assert_eq!(
                http_get(
                    port,
                    &format!("/not-callback?code=x&state={state}"),
                    &host,
                    "GET"
                )
                .0,
                404
            );
            assert_eq!(http_get(port, &target, "evil.example:80", "GET").0, 404);
            // None of that ended the login.
            assert_eq!(http_get(port, &target, &host, "GET").0, 200);
            assert_eq!(waiting.join().unwrap(), Waited::Code("x".into()));
        });
    }

    // A browser asks for /favicon.ico on the same keep-alive connection right after the
    // callback page renders, and the caller drops the server as soon as the code lands,
    // so that request arrives after the close. The Node CLI read the port off the server
    // per request, which made this an uncaught TypeError that killed the login process:
    // "Cannot read properties of null (reading 'port')". Here the port is fixed at bind
    // time and every response says `Connection: close`, so a late request must be
    // answered or refused, never fatal.
    #[test]
    fn a_request_arriving_after_the_server_is_gone_is_answered_or_refused_not_fatal() {
        let state = gen_state().unwrap();
        let server = CallbackServer::bind(&state).unwrap();
        let port = server.port();
        let (code, received) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(&server));
            let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                socket,
                "GET /callback?code=the-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: keep-alive\r\n\r\n"
            )
            .unwrap();
            let code = waiting.join().unwrap();
            // The listening side has returned; the favicon request follows on the same socket.
            let _ = write!(
                socket,
                "GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            );
            let mut received = String::new();
            let _ = socket.read_to_string(&mut received);
            (code, received)
        });
        drop(server);
        assert_eq!(code, Waited::Code("the-code".into()));
        assert!(received.starts_with("HTTP/1.1 200"), "{received}");
        assert!(received.to_ascii_lowercase().contains("connection: close"));
        // The port is closed now; a late connection is refused, not a crash.
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn an_idle_speculative_connection_does_not_block_the_real_callback() {
        // Chrome opens a spare connection and sends nothing on it.
        let state = gen_state().unwrap();
        let server = CallbackServer::bind(&state).unwrap();
        let port = server.port();
        let _idle = TcpStream::connect(("127.0.0.1", port)).unwrap();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(&server));
            let started = Instant::now();
            let (status, _) = http_get(
                port,
                &format!("/callback?code=c&state={state}"),
                &format!("127.0.0.1:{port}"),
                "GET",
            );
            assert_eq!(status, 200);
            assert_eq!(waiting.join().unwrap(), Waited::Code("c".into()));
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "the idle connection stalled the callback"
            );
        });
    }

    #[test]
    fn garbage_and_oversized_requests_do_not_end_the_login() {
        let state = gen_state().unwrap();
        let server = CallbackServer::bind(&state).unwrap();
        let port = server.port();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(&server));
            let mut junk = TcpStream::connect(("127.0.0.1", port)).unwrap();
            junk.write_all(&vec![b'A'; 40 * 1024]).unwrap_or(());
            drop(junk);
            let mut binary = TcpStream::connect(("127.0.0.1", port)).unwrap();
            binary.write_all(b"\x00\x01\x02\r\n\r\n").unwrap();
            let mut sink = String::new();
            let _ = binary.read_to_string(&mut sink);
            assert!(sink.starts_with("HTTP/1.1 404"), "{sink}");
            let (status, _) = http_get(
                port,
                &format!("/callback?code=ok&state={state}"),
                &format!("127.0.0.1:{port}"),
                "GET",
            );
            assert_eq!(status, 200);
            assert_eq!(waiting.join().unwrap(), Waited::Code("ok".into()));
        });
    }

    #[test]
    fn waiting_ends_on_timeout_and_on_cancel() {
        let server = CallbackServer::bind("s").unwrap();
        let started = Instant::now();
        let waited = server
            .wait_for_code(Duration::from_millis(150), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(waited, Waited::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));

        let cancel = AtomicBool::new(true);
        assert_eq!(
            server
                .wait_for_code(Duration::from_secs(30), &cancel)
                .unwrap(),
            Waited::Cancelled
        );
    }

    // ----- the whole flow against a fake gateway -----

    fn query(url: &str, name: &str) -> String {
        let u = url::Url::parse(url).unwrap();
        let found = u
            .query_pairs()
            .find(|(k, _)| k == name)
            .unwrap()
            .1
            .into_owned();
        found
    }

    /// Plays the browser: opens the callback URL from a thread once the CLI prints the URL.
    fn browser_that_approves(code: &'static str) -> impl Fn(&str) + Send + Sync {
        move |url: &str| {
            let (port, state): (u16, String) =
                (query(url, "port").parse().unwrap(), query(url, "state"));
            std::thread::spawn(move || {
                // First a stray hit with the wrong state, as a stale tab might send.
                http_get(
                    port,
                    "/callback?code=stale&state=wrong",
                    &format!("127.0.0.1:{port}"),
                    "GET",
                );
                http_get(
                    port,
                    &format!("/callback?code={code}&state={state}"),
                    &format!("localhost:{port}"),
                    "GET",
                );
            });
        }
    }

    #[test]
    fn login_flow_exchanges_the_code_with_the_verifier_that_matches_the_challenge() {
        let body = format!(r#"{{"key":"{KEY}","prefix":"kn-f4ke…1234"}}"#);
        let gateway_server = TestServer::start(move |_| Reply::json(200, &body));
        let gateway = Gateway::parse(&gateway_server.origin(), true).unwrap();
        let client = Client::direct(gateway.clone(), None);
        let printed_url = Arc::new(Mutex::new(String::new()));
        let seen = printed_url.clone();
        let approve = browser_that_approves("the-code");
        let opener = move |url: &str| {
            *seen.lock().unwrap() = url.to_string();
            approve(url);
        };
        let mut out = Vec::new();
        let grant = run_login(
            &gateway.origin(),
            "my-laptop",
            &mut out,
            &opener,
            Duration::from_secs(10),
            &AtomicBool::new(false),
            &|code, verifier| client.exchange_cli_code(code, verifier),
        )
        .unwrap();
        assert_eq!(grant.key.expose(), KEY);

        let url = printed_url.lock().unwrap().clone();
        let out = String::from_utf8(out).unwrap();
        assert_eq!(out, format!("Open this URL to approve:\n{url}\n"));
        assert!(url.starts_with(&format!("{}/cli-auth?", gateway_server.origin())));
        assert_eq!(query(&url, "host"), "my-laptop");

        let sent = gateway_server.recorded();
        assert_eq!(
            sent.len(),
            1,
            "the stale tab's code must never reach the gateway"
        );
        let sent: serde_json::Value = serde_json::from_str(&sent[0].body).unwrap();
        assert_eq!(sent["code"], "the-code");
        assert_eq!(
            pkce_challenge(sent["verifier"].as_str().unwrap()),
            query(&url, "challenge")
        );
    }

    #[test]
    fn login_flow_surfaces_the_gateways_reason_when_the_exchange_fails() {
        let gateway_server = TestServer::start(|_| Reply::text(400, "code expired"));
        let gateway = Gateway::parse(&gateway_server.origin(), true).unwrap();
        let client = Client::direct(gateway.clone(), None);
        let approve = browser_that_approves("late");
        let err = run_login(
            &gateway.origin(),
            "h",
            &mut Vec::new(),
            &approve,
            Duration::from_secs(10),
            &AtomicBool::new(false),
            &|code, verifier| client.exchange_cli_code(code, verifier),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "code expired");
    }

    #[test]
    fn login_flow_times_out_with_the_rerun_hint_and_never_calls_the_gateway() {
        let called = AtomicBool::new(false);
        let err = run_login(
            "https://kenari.id",
            "h",
            &mut Vec::new(),
            &|_| {},
            Duration::from_millis(100),
            &AtomicBool::new(false),
            &|_, _| {
                called.store(true, Ordering::SeqCst);
                Err(Error::msg("unreachable"))
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "login timed out, run `kenari login` again");
        assert!(!called.load(Ordering::SeqCst));
    }

    #[test]
    fn login_flow_cancelled_says_so() {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        // Ctrl-C arrives after the URL is shown.
        let opener = move |_: &str| flag.store(true, Ordering::SeqCst);
        let err = run_login(
            "https://kenari.id",
            "h",
            &mut Vec::new(),
            &opener,
            Duration::from_secs(30),
            &cancel,
            &|_, _| Err(Error::msg("unreachable")),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "login cancelled");
    }

    #[test]
    fn login_loopback_stops_on_cancel_login_and_resets_for_the_next_run() {
        // The only test that uses the process-wide cancel flag, so it cannot race another.
        let gateway = Gateway::parse("http://127.0.0.1:9", true).unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        let canceller = std::thread::spawn(move || {
            // `login_loopback` clears the flag on entry, so keep asking until it returns.
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(25));
                cancel_login();
            }
        });
        let mut out = Vec::new();
        let err = login_loopback(&gateway, "h", false, &mut out).unwrap_err();
        finished.store(true, Ordering::SeqCst);
        assert_eq!(err.to_string(), "login cancelled");
        assert!(String::from_utf8(out).unwrap().contains("/cli-auth?"));
        canceller.join().unwrap();
        assert!(!ACTIVE.load(Ordering::SeqCst));
    }

    // ----- --api-key -----

    #[test]
    fn piped_key_is_one_line_trimmed_and_validated() {
        assert_eq!(
            read_key_line(&mut format!("  {KEY}  \nsecond line\n").as_bytes())
                .unwrap()
                .expose(),
            KEY
        );
        assert_eq!(
            read_key_line(&mut KEY.as_bytes()).unwrap().expose(),
            KEY,
            "no trailing newline"
        );
    }

    #[test]
    fn empty_or_closed_stdin_is_no_key_entered_not_a_silent_success() {
        for input in ["", "\n", "   \n"] {
            let err = read_key_line(&mut input.as_bytes())
                .unwrap_err()
                .to_string();
            assert_eq!(
                err,
                format!("no API key entered. Create one at {KEYS_URL}"),
                "{input:?}"
            );
        }
    }

    #[test]
    fn a_piped_key_that_is_not_a_kenari_key_is_refused() {
        let err = read_key_line(&mut "sk-live-123456789\n".as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("kn-"), "{err}");
        assert!(
            !err.contains("sk-live"),
            "the rejected input is never echoed back"
        );
    }

    fn typed(presses: Vec<Press>) -> impl FnMut() -> Result<Press> {
        let mut it = presses.into_iter();
        move || {
            Ok(it
                .next()
                .expect("prompt asked for more input than the test typed"))
        }
    }

    fn chars(s: &str) -> Vec<Press> {
        s.chars().map(Press::Char).collect()
    }

    /// The text a terminal would end up showing for the last redraw.
    fn last_row(out: &[u8]) -> String {
        let text = String::from_utf8_lossy(out).into_owned();
        let last = text.rsplit("\u{1b}[2K").next().unwrap().to_string();
        last.trim_end_matches('\n').to_string()
    }

    #[test]
    fn masked_prompt_shows_one_star_per_character_and_never_the_key() {
        let mut keys = chars(KEY);
        keys.push(Press::Enter);
        let mut out = Vec::new();
        let line = read_masked("Paste: ", &mut out, typed(keys), true).unwrap();
        assert_eq!(line, KEY);
        let shown = String::from_utf8_lossy(&out).into_owned();
        assert_eq!(last_row(&out), format!("Paste: {}", "*".repeat(KEY.len())));
        assert!(
            !shown.contains("kn-f4ke"),
            "the key leaked to the terminal: {shown:?}"
        );
    }

    #[test]
    fn masked_prompt_backspace_shrinks_the_row_and_ctrl_u_clears_it() {
        let mut keys = chars("kn-ab");
        keys.extend([Press::Backspace, Press::Backspace]);
        let mut out = Vec::new();
        let mut script = keys.clone();
        script.push(Press::Enter);
        assert_eq!(
            read_masked("> ", &mut out, typed(script), true).unwrap(),
            "kn-"
        );
        assert_eq!(last_row(&out), "> ***");

        let mut out = Vec::new();
        let mut script = chars("abc");
        script.extend([Press::Clear]);
        script.extend(chars("kn-z"));
        script.push(Press::Enter);
        assert_eq!(
            read_masked("> ", &mut out, typed(script), true).unwrap(),
            "kn-z"
        );
        assert_eq!(last_row(&out), "> ****");

        // Backspace on an empty line is harmless.
        let mut out = Vec::new();
        let script = vec![Press::Backspace, Press::Char('a'), Press::Enter];
        assert_eq!(
            read_masked("> ", &mut out, typed(script), true).unwrap(),
            "a"
        );
    }

    #[test]
    fn masked_prompt_counts_characters_not_bytes() {
        let mut out = Vec::new();
        let mut script = chars("é日");
        script.push(Press::Enter);
        read_masked("> ", &mut out, typed(script), true).unwrap();
        assert_eq!(last_row(&out), "> **");
    }

    #[test]
    fn masked_prompt_ctrl_d_ends_only_an_empty_line_and_ctrl_c_cancels() {
        let mut out = Vec::new();
        assert_eq!(
            read_masked("> ", &mut out, typed(vec![Press::Eof]), true).unwrap(),
            ""
        );

        let mut out = Vec::new();
        let script = vec![Press::Char('a'), Press::Eof, Press::Char('b'), Press::Enter];
        assert_eq!(
            read_masked("> ", &mut out, typed(script), true).unwrap(),
            "ab"
        );

        let mut out = Vec::new();
        let err = read_masked(
            "> ",
            &mut out,
            typed(
                chars("kn-x")
                    .into_iter()
                    .chain([Press::Interrupt])
                    .collect(),
            ),
            true,
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "login cancelled");
    }

    #[test]
    fn masked_prompt_ignores_control_characters() {
        let mut out = Vec::new();
        let script = vec![
            Press::Char('\u{1b}'),
            Press::Char('a'),
            Press::Char('\t'),
            Press::Enter,
        ];
        assert_eq!(
            read_masked("> ", &mut out, typed(script), true).unwrap(),
            "a"
        );
    }

    #[test]
    fn masked_prompt_with_output_redirected_writes_no_escape_codes() {
        // Masking needs a terminal to redraw. With stderr redirected, stay silent rather
        // than write escape codes into whatever is capturing the output.
        let mut out = Vec::new();
        let mut script = chars(KEY);
        script.push(Press::Enter);
        read_masked("Paste: ", &mut out, typed(script), false).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert_eq!(shown, "Paste: \n");
    }

    #[test]
    fn a_blank_masked_line_is_no_key_entered() {
        let err = key_from_input("   ").unwrap_err().to_string();
        assert!(err.starts_with("no API key entered"), "{err}");
        assert_eq!(key_from_input(&format!(" {KEY} ")).unwrap().expose(), KEY);
    }
}
