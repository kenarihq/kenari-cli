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
fn browser_command_every_platform_passes_the_url_as_one_verbatim_argv_entry_never_through_a_shell()
{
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
        let r =
            handle_callback_request("GET", "/callback?code=x&state=s1", Some(host), "s1", 12345);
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
fn callback_server_wrong_state_is_rejected_and_keeps_listening_right_state_resolves_with_the_code()
{
    let state = gen_state().unwrap();
    let server = CallbackServer::bind(&state).unwrap();
    let port = server.port();
    let host = format!("127.0.0.1:{port}");
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| wait(&server));
        let (status, body) = http_get(port, "/callback?code=abc&state=not-the-state", &host, "GET");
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
        // The page for the callback comes first and the server closes after it. It is read
        // before the late request goes out, as a browser renders it before asking for the
        // icon: on Windows a connection reset throws away what the client has not read yet.
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut received = String::new();
        let _ = socket.read_to_string(&mut received);
        // The listening side has returned; the favicon request follows on the same socket.
        let _ = write!(
            socket,
            "GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        );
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
    assert_eq!(
        err.to_string(),
        "login failed (HTTP 400): code expired. Run: kenari login to start over"
    );
}

#[test]
fn cancelling_during_the_exchange_never_returns_a_key() {
    // Astra core R3: the exchange is a blocking request, so Ctrl-C during it used to
    // be ignored and the grant came back as Ok.
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let approve = browser_that_approves("the-code");
    let grant = CliGrant {
        key: ApiKey::parse(KEY).unwrap(),
        prefix: None,
    };
    let err = run_login(
        "https://kenari.id",
        "h",
        &mut Vec::new(),
        &approve,
        Duration::from_secs(10),
        &cancel,
        &move |_, _| {
            // The callback was received; Ctrl-C lands while the request is in flight.
            flag.store(true, Ordering::SeqCst);
            Ok(grant.clone())
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.starts_with("login cancelled"), "{err}");
    assert!(
        err.contains("not stored") && err.contains(KEYS_URL),
        "{err}"
    );
    assert!(!err.contains("f4kef4ke"), "{err}");
}

#[test]
fn cancelling_during_a_slow_real_exchange_is_not_a_success() {
    let body = format!(r#"{{"key":"{KEY}"}}"#);
    let gateway_server = TestServer::start(move |_| {
        let mut reply = Reply::json(200, &body);
        reply.delay = Duration::from_millis(400);
        reply
    });
    let gateway = Gateway::parse(&gateway_server.origin(), true).unwrap();
    let client = Client::direct(gateway.clone(), None);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let approve = browser_that_approves("the-code");
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        flag.store(true, Ordering::SeqCst);
    });
    let result = run_login(
        &gateway.origin(),
        "h",
        &mut Vec::new(),
        &approve,
        Duration::from_secs(10),
        &cancel,
        &|code, verifier| {
            // The request goes out only once the callback has landed, so the cancel
            // arrives mid-request or just before it; both must end as cancelled.
            client.exchange_cli_code(code, verifier)
        },
    );
    canceller.join().unwrap();
    assert!(result
        .unwrap_err()
        .to_string()
        .starts_with("login cancelled"));
}

#[test]
fn a_failed_exchange_after_cancel_still_reads_as_cancelled() {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let approve = browser_that_approves("the-code");
    let err = run_login(
        "https://kenari.id",
        "h",
        &mut Vec::new(),
        &approve,
        Duration::from_secs(10),
        &cancel,
        &move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Err(Error::msg("cannot reach"))
        },
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "login cancelled");
}

#[test]
fn io_errors_in_the_flow_say_which_step_failed() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("pipe closed"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let err = run_login(
        "https://kenari.id",
        "h",
        &mut Broken,
        &|_| {},
        Duration::from_millis(50),
        &AtomicBool::new(false),
        &|_, _| unreachable!(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.starts_with("login: cannot print the approval URL: pipe closed"),
        "{err}"
    );
    assert!(err.contains("kenari login"), "{err}");

    struct BrokenRead;
    impl std::io::Read for BrokenRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("stdin gone"))
        }
    }
    let err = read_key_line(&mut std::io::BufReader::new(BrokenRead))
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("login: cannot read the key from stdin: stdin gone"),
        "{err}"
    );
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

// ----- the words of login can be replaced (docs/m5-spec.md D3) -----

fn indonesian() -> LoginText {
    LoginText {
        open_url: "Buka URL ini untuk menyetujui:".into(),
        create_key: "Buat key di {url}".into(),
        paste_prompt: "Tempel API key kenari Anda: ".into(),
        no_key: "tidak ada API key yang dimasukkan. Buat di {url}".into(),
        timed_out: "login melewati batas waktu".into(),
        cancelled: "login dibatalkan".into(),
        cancelled_key_made: "login dibatalkan. Hapus key di {url}".into(),
    }
}

#[test]
fn the_approval_prompt_and_the_login_errors_use_the_callers_words() {
    let text = indonesian();
    let mut out = Vec::new();
    let err = run_login_with(
        "https://kenari.id",
        "h",
        &mut out,
        &|_| {},
        Duration::from_millis(50),
        &AtomicBool::new(false),
        &|_, _| unreachable!(),
        &text,
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "login melewati batas waktu");
    assert!(String::from_utf8(out)
        .unwrap()
        .starts_with("Buka URL ini untuk menyetujui:\n"));

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let approve = browser_that_approves("the-code");
    let err = run_login_with(
        "https://kenari.id",
        "h",
        &mut Vec::new(),
        &approve,
        Duration::from_secs(10),
        &cancel,
        &move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Err(Error::msg("cannot reach"))
        },
        &text,
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "login dibatalkan");

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let err = run_login_with(
        "https://kenari.id",
        "h",
        &mut Vec::new(),
        &browser_that_approves("the-code"),
        Duration::from_secs(10),
        &cancel,
        &move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(CliGrant {
                key: ApiKey::parse(KEY).unwrap(),
                prefix: None,
            })
        },
        &text,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("login dibatalkan. Hapus key di {KEYS_URL}")
    );
}

#[test]
fn the_key_prompts_use_the_callers_words() {
    let text = indonesian();
    let err = read_key_line_with(&mut "".as_bytes(), &text)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        format!("tidak ada API key yang dimasukkan. Buat di {KEYS_URL}")
    );
    let mut out = Vec::new();
    let err = read_masked_with(
        "Tempel: ",
        &mut out,
        typed(vec![Press::Interrupt]),
        true,
        &text,
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "login dibatalkan");
}

#[test]
fn the_default_words_are_the_english_the_tests_above_assert() {
    let text = LoginText::default();
    assert_eq!(text.open_url, "Open this URL to approve:");
    assert_eq!(text.cancelled, "login cancelled");
    assert!(text.no_key.contains("{url}") && text.create_key.contains("{url}"));
}
