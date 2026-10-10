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
use crate::paths::{EnvSource, Os, RealEnv};
use crate::{Error, Result};

/// How long a person gets to approve in the browser.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The sentences login prints and the errors it raises for the person's own doing (a timeout,
/// Ctrl-C, no key typed). English by default; the `kenari` binary passes its language. `{url}`
/// is replaced by the page where keys are made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginText {
    /// Printed before the approval URL.
    pub open_url: String,
    /// Printed above the hidden key prompt, on a terminal.
    pub create_key: String,
    /// The hidden prompt itself (the caller's trailing space included).
    pub paste_prompt: String,
    pub no_key: String,
    pub timed_out: String,
    pub cancelled: String,
    /// Ctrl-C after the gateway had already issued a key.
    pub cancelled_key_made: String,
}

impl Default for LoginText {
    fn default() -> LoginText {
        let s = |text: &str| text.to_string();
        LoginText {
            open_url: s("Open this URL to approve:"),
            create_key: s("Create a key at {url}"),
            paste_prompt: s("Paste your kenari API key: "),
            no_key: s("no API key entered. Create one at {url}"),
            timed_out: s("login timed out, run `kenari login` again"),
            cancelled: s("login cancelled"),
            cancelled_key_made: s(
                "login cancelled. The key that was just created was not stored; delete it at {url} if you do not want it",
            ),
        }
    }
}

fn with_url(template: &str) -> String {
    template.replace("{url}", KEYS_URL)
}

// ---------------------------------------------------------------------------
// PKCE and URL
// ---------------------------------------------------------------------------

/// Context for an I/O failure inside the login flow, so the person sees which step
/// failed rather than a bare OS message.
fn io_context(what: &'static str) -> impl FnOnce(std::io::Error) -> Error {
    move |e| {
        Error::msg(format!(
            "login: cannot {what}: {e}. Run `kenari login` again"
        ))
    }
}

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

/// Best effort: the URL is already printed, so a missing `xdg-open` (SSH, containers)
/// is not an error.
pub fn open_browser(url: &str) {
    let command = browser_command(RealEnv.os(), url);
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
        let port = listener
            .local_addr()
            .map_err(io_context("read the local callback port"))?
            .port();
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
        self.listener
            .set_nonblocking(true)
            .map_err(io_context("listen for the browser callback"))?;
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
                Err(e) => return Err(io_context("accept the browser callback")(e)),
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
static HANDLER: Once = Once::new();

/// Ask a running [`login_loopback`] to stop with "login cancelled". Called by our own
/// Ctrl-C handler; a CLI that installs its own handler (ctrlc allows only one) calls
/// this from it instead.
pub fn cancel_login() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Ctrl-C during login cancels the login: the handler does nothing but set the cancel
/// flag, which [`CallbackServer::wait_for_code`] polls and [`run_login`] checks again
/// after the token exchange. It never exits the process: a process-wide handler
/// replaces the default Ctrl-C action for good, so exiting from it would be the
/// default's job taken over by code that cannot know what else is running (a harness
/// launched after login, say). Callers that do long work after login install their own
/// signal handling.
fn install_interrupt_handler() {
    HANDLER.call_once(|| {
        // Err means the CLI already installed a handler; it then calls `cancel_login`.
        let _ = ctrlc::set_handler(cancel_login);
    });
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
    login_loopback_with(
        gateway,
        host_label,
        open_browser_flag,
        out,
        &LoginText::default(),
    )
}

/// [`login_loopback`] with the sentences in `text`.
pub fn login_loopback_with(
    gateway: &Gateway,
    host_label: &str,
    open_browser_flag: bool,
    out: &mut dyn Write,
    text: &LoginText,
) -> Result<ApiKey> {
    install_interrupt_handler();
    CANCEL.store(false, Ordering::SeqCst);
    let client = Client::new(gateway.clone(), None);
    let opener = |url: &str| {
        if open_browser_flag {
            open_browser(url);
        }
    };
    let grant = run_login_with(
        &gateway.origin(),
        host_label,
        out,
        &opener,
        LOGIN_TIMEOUT,
        &CANCEL,
        &|code, verifier| client.exchange_cli_code(code, verifier),
        text,
    )?;
    Ok(grant.key)
}

type Exchange<'a> = &'a dyn Fn(&str, &str) -> Result<CliGrant>;

/// [`login_loopback`] with its collaborators injected.
#[cfg(test)]
fn run_login(
    base: &str,
    host_label: &str,
    out: &mut dyn Write,
    opener: &dyn Fn(&str),
    timeout: Duration,
    cancel: &AtomicBool,
    exchange: Exchange<'_>,
) -> Result<CliGrant> {
    run_login_with(
        base,
        host_label,
        out,
        opener,
        timeout,
        cancel,
        exchange,
        &LoginText::default(),
    )
}

/// [`run_login`] with the sentences in `text`.
#[allow(clippy::too_many_arguments)]
fn run_login_with(
    base: &str,
    host_label: &str,
    out: &mut dyn Write,
    opener: &dyn Fn(&str),
    timeout: Duration,
    cancel: &AtomicBool,
    exchange: Exchange<'_>,
    text: &LoginText,
) -> Result<CliGrant> {
    let pkce = gen_pkce()?;
    let state = gen_state()?;
    let server = CallbackServer::bind(&state)?;
    let url = build_loopback_url(base, &pkce.challenge, &state, server.port(), host_label);
    let shown = writeln!(out, "{}", text.open_url)
        .and_then(|()| writeln!(out, "{url}"))
        .and_then(|()| out.flush());
    shown.map_err(io_context("print the approval URL"))?;
    opener(&url);
    match server.wait_for_code(timeout, cancel)? {
        Waited::TimedOut => Err(Error::msg(&text.timed_out)),
        Waited::Cancelled => Err(Error::msg(&text.cancelled)),
        Waited::Code(code) => {
            let grant = exchange(&code, &pkce.verifier);
            // Ctrl-C during the exchange is only seen now, because the exchange itself
            // is a blocking request. A cancelled login never hands a key to the caller,
            // so it cannot be stored by accident (Astra core R3).
            if cancel.load(Ordering::SeqCst) {
                return Err(Error::msg(if grant.is_ok() {
                    with_url(&text.cancelled_key_made)
                } else {
                    text.cancelled.clone()
                }));
            }
            grant
        }
    }
}

// ---------------------------------------------------------------------------
// --api-key
// ---------------------------------------------------------------------------

fn no_key_entered(text: &LoginText) -> Error {
    Error::msg(with_url(&text.no_key))
}

/// Hidden prompt on a terminal, one line from stdin when piped, so one flag covers both
/// an SSH session and a container entrypoint. `stdin_is_tty` gates on stdin alone:
/// stdout may be redirected while the operator is still typing at a real terminal.
/// The prompt goes to stderr for the same reason.
pub fn read_api_key(stdin_is_tty: bool) -> Result<ApiKey> {
    read_api_key_with(stdin_is_tty, &LoginText::default())
}

/// [`read_api_key`] with the sentences in `text`.
pub fn read_api_key_with(stdin_is_tty: bool, text: &LoginText) -> Result<ApiKey> {
    if !stdin_is_tty {
        return read_key_line_with(&mut std::io::stdin().lock(), text);
    }
    let mut err = std::io::stderr();
    writeln!(err, "{}", with_url(&text.create_key)).map_err(io_context("write the key prompt"))?;
    let line = prompt_masked(&text.paste_prompt, &mut err, text)?;
    key_from_input_with(&line, text)
}

#[cfg(test)]
fn key_from_input(line: &str) -> Result<ApiKey> {
    key_from_input_with(line, &LoginText::default())
}

fn key_from_input_with(line: &str, text: &LoginText) -> Result<ApiKey> {
    let line = line.trim();
    if line.is_empty() {
        return Err(no_key_entered(text));
    }
    ApiKey::parse(line)
}

/// One line from a pipe. Closed stdin or an empty line is "no key entered", so the
/// command fails instead of storing nothing and exiting 0.
#[cfg(test)]
fn read_key_line(reader: &mut dyn BufRead) -> Result<ApiKey> {
    read_key_line_with(reader, &LoginText::default())
}

fn read_key_line_with(reader: &mut dyn BufRead, text: &LoginText) -> Result<ApiKey> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(io_context("read the key from stdin"))?;
    key_from_input_with(&line, text)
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
#[cfg(test)]
fn read_masked(
    prompt: &str,
    out: &mut dyn Write,
    next: impl FnMut() -> Result<Press>,
    echo: bool,
) -> Result<String> {
    read_masked_with(prompt, out, next, echo, &LoginText::default())
}

fn read_masked_with(
    prompt: &str,
    out: &mut dyn Write,
    mut next: impl FnMut() -> Result<Press>,
    echo: bool,
    text: &LoginText,
) -> Result<String> {
    let mut line = String::new();
    write!(out, "{prompt}")
        .and_then(|()| out.flush())
        .map_err(io_context("write the key prompt"))?;
    loop {
        match next()? {
            Press::Enter => break,
            Press::Eof if line.is_empty() => break,
            Press::Eof => {}
            Press::Interrupt => {
                let _ = writeln!(out);
                return Err(Error::msg(&text.cancelled));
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
            render_masked(out, prompt, line.chars().count())
                .map_err(io_context("redraw the key prompt"))?;
        }
    }
    writeln!(out).map_err(io_context("write the key prompt"))?;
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

fn prompt_masked(prompt: &str, out: &mut dyn Write, text: &LoginText) -> Result<String> {
    use std::io::IsTerminal;
    let echo = std::io::stderr().is_terminal();
    let _raw = RawMode::enter()?;
    read_masked_with(prompt, out, next_terminal_press, echo, text)
}

#[cfg(test)]
mod tests;
