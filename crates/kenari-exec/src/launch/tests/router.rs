//! Launches that have a router: it runs while the harness runs, hands the harness its
//! address and token, forwards what the harness sends, records what it observes, and is
//! gone, with its port closed, on every way out.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kenari_core::ModelSpec;
use kenari_plan::RouterSpec;
use serde_json::json;

use super::super::router::LAST_URL;
use super::*;
use crate::effort;

const KEY: &str = "kn-testkey1234abcdWXYZ";

fn spec(kenari_base: &str, hooks: &'static str, config: serde_json::Value) -> RouterSpec {
    RouterSpec {
        native_base: None,
        kenari_base: kenari_base.to_string(),
        hooks,
        hooks_config: config,
        caller_auth: kenari_plan::CallerAuth::None,
        trace: false,
    }
}

/// A harness that writes the given variables to `out`, tells the test it is up, and
/// waits for `go` (or gives up after about ten seconds).
pub(super) fn waiting_harness(out: &Path, ready: &Path, go: &Path, vars: &[&str]) -> LaunchPlan {
    let dump: String = vars
        .iter()
        .map(|v| format!("printf '%s\\n' \"${v}\""))
        .collect::<Vec<_>>()
        .join("; ");
    sh(&format!(
        "{{ {dump}; }} > {out}; touch {ready}; i=0; while [ ! -e {go} ] && [ $i -lt 400 ]; do sleep 0.025; i=$((i+1)); done",
        out = out.display(),
        ready = ready.display(),
        go = go.display(),
    ))
}

fn catalog(ids: &[&str]) -> Vec<ModelSpec> {
    ids.iter()
        .map(|id| serde_json::from_value(json!({ "id": id })).unwrap())
        .collect()
}

pub(super) fn last_router_url() -> String {
    LAST_URL
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .expect("a router was started")
}

pub(super) fn port_is_closed(url: &str) -> bool {
    let addr = url.trim_start_matches("http://");
    match TcpStream::connect(addr) {
        Err(_) => true,
        // Nothing listens, and the kernel picked the same port as the source of this very
        // connection: TCP connects the socket to itself (a "self-connect"). The router's
        // port is in the ephemeral range, so that happens now and then; it is not the router.
        Ok(stream) => stream.local_addr().ok() == stream.peer_addr().ok(),
    }
}

/// One HTTP exchange over a raw socket: the status line and the whole response text.
pub(super) fn exchange(url: &str, request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut text = String::new();
    let _ = stream.read_to_string(&mut text);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, text)
}

pub(super) fn post(url: &str, path: &str, extra_headers: &str, body: &str) -> (u16, String) {
    exchange(
        url,
        &format!(
            "POST {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\ncontent-type: application/json\r\n{extra_headers}content-length: {}\r\n\r\n{body}",
            url.trim_start_matches("http://"),
            body.len()
        )
    )
}

/// Wait for a file the harness makes.
pub(super) fn wait_for_file(path: &Path) {
    wait_for(path);
}

/// A stand-in for the gateway: answers every request 200 with a gated-effort header
/// and keeps what it received (request head, then body).
pub(super) struct Upstream {
    pub(super) url: String,
    pub(super) seen: Arc<Mutex<Vec<(String, String)>>>,
}

pub(super) fn upstream() -> Upstream {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, mut body) = loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break (String::from_utf8_lossy(&buf).into_owned(), Vec::new());
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break (
                        String::from_utf8_lossy(&buf[..at]).into_owned(),
                        buf[at + 4..].to_vec(),
                    );
                }
            };
            let length: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            while body.len() < length {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..n]);
            }
            log.lock()
                .unwrap()
                .push((head, String::from_utf8_lossy(&body).into_owned()));
            let reply = r#"{"ok":true}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-kenari-gated-effort: high\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    Upstream { url, seen }
}

// The router belongs to one launch: reachable while the harness runs, and the port is
// closed once the launch returns, so nothing outlives the session.
#[test]
fn the_router_runs_while_the_harness_runs_and_its_port_is_closed_after() {
    let _guard = serial();
    let sb = Sandbox::new();
    std::fs::create_dir_all(sb.dir.path()).unwrap();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan =
        waiting_harness(&out, &ready, &go, &["R"]).env("R", EnvValue::RouterUrl { suffix: "/v1" });
    plan.router = Some(spec(
        "http://127.0.0.1:1",
        "passthrough",
        serde_json::Value::Null,
    ));
    let url = std::thread::scope(|scope| {
        let launched = scope.spawn(|| sb.run_routed(plan, Some(KEY), RouterInputs::default()));
        wait_for_file(&ready);
        let seen = std::fs::read_to_string(&out).unwrap();
        let seen = seen.trim();
        assert!(seen.starts_with("http://127.0.0.1:"), "{seen}");
        let base = seen.strip_suffix("/v1").expect("the suffix is appended");
        // Up while the harness runs: a connection is accepted and answered.
        let host = base.trim_start_matches("http://");
        let req = format!("GET /anything HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n");
        let (status, _) = exchange(base, &req);
        assert_ne!(status, 0, "the router did not answer");
        std::fs::write(&go, "").unwrap();
        let (result, diag) = launched.join().unwrap();
        assert_eq!(result.unwrap(), 0, "{diag}");
        base.to_string()
    });
    assert_eq!(url, last_router_url());
    assert!(
        port_is_closed(&url),
        "the router is still listening on {url}"
    );
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
}

// The capability token is the router's lock for harnesses that can send a header
// (Claude Code): nothing else on the machine can use the port without it.
#[test]
fn the_capability_token_reaches_the_harness_and_the_router_demands_it() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan = waiting_harness(&out, &ready, &go, &["H", "U"])
        .env(
            "H",
            EnvValue::Concat(vec![
                Part::Lit("X-Kenari-Capability: ".into()),
                Part::RouterToken,
            ]),
        )
        .env("U", EnvValue::RouterUrl { suffix: "" });
    let mut router = spec("http://127.0.0.1:1", "passthrough", serde_json::Value::Null);
    router.caller_auth = kenari_plan::CallerAuth::Capability;
    plan.router = Some(router);
    std::thread::scope(|scope| {
        let launched = scope.spawn(|| sb.run_routed(plan, Some(KEY), RouterInputs::default()));
        wait_for_file(&ready);
        let text = std::fs::read_to_string(&out).unwrap();
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        let url = lines.next().unwrap();
        let token = header.strip_prefix("X-Kenari-Capability: ").unwrap();
        assert!(token.starts_with(kenari_core::endpoint::STAND_IN_PREFIX));

        let host = url.trim_start_matches("http://");
        let request = |headers: &str| {
            format!("GET /v1/models HTTP/1.1\r\nhost: {host}\r\n{headers}connection: close\r\n\r\n")
        };
        assert_eq!(exchange(url, &request("")).0, 403);
        let wrong = request("x-kenari-capability: nope\r\n");
        assert_eq!(exchange(url, &wrong).0, 403);
        let right = request(&format!("x-kenari-capability: {token}\r\n"));
        assert_ne!(
            exchange(url, &right).0,
            403,
            "the right token is let through"
        );
        std::fs::write(&go, "").unwrap();
        let (result, diag) = launched.join().unwrap();
        assert_eq!(result.unwrap(), 0, "{diag}");
    });
    assert!(port_is_closed(&last_router_url()));
}

// The key is the router's, never the harness's: the harness gets a stand-in or a token,
// and a Kenari request leaves with the key and the attribution header.
#[test]
fn a_kenari_request_leaves_with_the_key_and_the_attribution_header_and_the_effort_is_recorded() {
    let _guard = serial();
    let sb = Sandbox::new();
    let gateway = upstream();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan = waiting_harness(&out, &ready, &go, &["U", "S"])
        .env("U", EnvValue::RouterUrl { suffix: "" })
        .env("S", EnvValue::StandIn);
    plan.router = Some(spec(
        &gateway.url,
        "grok",
        json!({
            "roles": {
                "main": {"mode": "fixed", "model": "kenari/glm-5-2", "effort": "max"},
                "subagents": {"mode": "fixed", "model": "kenari/glm-5-2", "effort": "max"},
            },
            "effort_pins": {"glm-5-2": "max"},
        }),
    ));
    let models = catalog(&["glm-5-2"]);
    let attribution = vec![(
        "X-Kenari-Client".to_string(),
        "kenari/0.1.0 grok/1.0.0".to_string(),
    )];
    let inputs = RouterInputs {
        catalog: &models,
        attribution: &attribution,
        ..RouterInputs::default()
    };
    std::thread::scope(|scope| {
        let launched = scope.spawn(|| sb.run_routed(plan, Some(KEY), inputs));
        wait_for_file(&ready);
        let text = std::fs::read_to_string(&out).unwrap();
        let mut lines = text.lines();
        let url = lines.next().unwrap();
        let stand_in = lines.next().unwrap();
        assert!(stand_in.starts_with("kenari-router-"));
        // The harness sends its stand-in, as Grok does; the router must not pass it on.
        let (status, _) = post(
            url,
            "/v1/responses",
            &format!("authorization: Bearer {stand_in}\r\n"),
            r#"{"model":"kenari/glm-5-2","input":"hi"}"#,
        );
        assert_eq!(status, 200);
        std::fs::write(&go, "").unwrap();
        let (result, diag) = launched.join().unwrap();
        assert_eq!(result.unwrap(), 0, "{diag}");
        // The harness only ever held the stand-in.
        assert!(!text.contains(KEY));
    });

    let seen = gateway.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (head, body) = &seen[0];
    let head = head.to_ascii_lowercase();
    assert!(
        head.contains(&format!(
            "authorization: bearer {}",
            KEY.to_ascii_lowercase()
        )),
        "{head}"
    );
    assert!(
        !head.contains("kenari-router-"),
        "the stand-in leaked: {head}"
    );
    assert!(
        head.contains("x-kenari-client: kenari/0.1.0 grok/1.0.0"),
        "{head}"
    );
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["model"], "glm-5-2", "the prefix is removed");
    assert_eq!(body["output_config"]["effort"], "max", "the pin is applied");

    let records = effort::load(&sb.state);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].model, "glm-5-2");
    assert_eq!(records[0].requested.as_deref(), Some("max"));
    assert_eq!(records[0].gated.as_deref(), Some("high"));
    assert_eq!(records[0].status, 200);
    assert!(records[0].pinned);
    assert!(records[0].at > 0);
}

// `kenari trace`: one redacted line per request, in a private file the user can attach to
// a support ticket.
#[test]
fn trace_lines_go_to_a_private_file_and_the_launch_says_where() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    let gateway = upstream();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan =
        waiting_harness(&out, &ready, &go, &["U"]).env("U", EnvValue::RouterUrl { suffix: "" });
    let mut router = spec(&gateway.url, "passthrough", serde_json::Value::Null);
    router.trace = true;
    plan.router = Some(router);
    let models = catalog(&["glm-5-2"]);
    let (result, diag) = std::thread::scope(|scope| {
        let launched = scope.spawn(|| {
            sb.run_routed(
                plan,
                Some(KEY),
                RouterInputs {
                    catalog: &models,
                    attribution: &[],
                    ..RouterInputs::default()
                },
            )
        });
        wait_for_file(&ready);
        let url = std::fs::read_to_string(&out).unwrap().trim().to_string();
        let (status, _) = post(&url, "/v1/responses", "", r#"{"model":"kenari/glm-5-2"}"#);
        assert_eq!(status, 200);
        std::fs::write(&go, "").unwrap();
        launched.join().unwrap()
    });
    assert_eq!(result.unwrap(), 0, "{diag}");
    let dir = sb.state.join("traces");
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    assert!(diag.contains(&files[0].display().to_string()), "{diag}");
    assert_eq!(
        std::fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let text = std::fs::read_to_string(&files[0]).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(line["route"], "kenari");
    assert_eq!(line["status"], 200);
    assert!(!text.contains(KEY));
}

// The port must close on the ways out that are not a clean exit as well.
#[test]
fn the_router_is_shut_down_when_the_harness_exits_with_an_error_code() {
    let _guard = serial();
    let sb = Sandbox::new();
    let mut plan = sh("exit 3");
    plan.router = Some(spec(
        "http://127.0.0.1:1",
        "passthrough",
        serde_json::Value::Null,
    ));
    assert_eq!(sb.run_ok(plan, Some(KEY)), 3);
    assert!(port_is_closed(&last_router_url()));
    assert!(sb.leftovers().is_empty());
}

#[test]
fn the_router_is_shut_down_when_the_harness_cannot_be_started() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    // A file nobody may execute: the spawn itself fails after the router is up. (Not a file
    // with garbage in it and the execute bit set: macOS runs such a file as a shell script
    // instead of refusing it.)
    let bad = sb.path("not-a-program");
    std::fs::write(&bad, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut plan = LaunchPlan::new(Program::Path(bad));
    plan.router = Some(spec(
        "http://127.0.0.1:1",
        "passthrough",
        serde_json::Value::Null,
    ));
    let (result, _) = sb.run(plan, Some(KEY));
    assert!(result.is_err());
    assert!(port_is_closed(&last_router_url()));
    assert!(sb.leftovers().is_empty());
}

#[test]
fn the_router_is_shut_down_when_a_value_cannot_be_resolved_after_it_started() {
    let _guard = serial();
    let sb = Sandbox::new();
    // The router issues no token, so this value can never be made.
    let mut plan = sh("exit 0").env("T", EnvValue::RouterToken);
    plan.router = Some(spec(
        "http://127.0.0.1:1",
        "passthrough",
        serde_json::Value::Null,
    ));
    let (result, diag) = sb.run(plan, Some(KEY));
    let err = result.unwrap_err().to_string();
    assert!(err.contains("capability token"), "{err}");
    assert!(diag.is_empty());
    assert!(port_is_closed(&last_router_url()));
    assert!(sb.leftovers().is_empty());
}

#[test]
fn a_router_that_cannot_start_fails_the_launch_before_the_harness_runs() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let mut plan = sh(&format!("touch {}", marker.display()));
    plan.router = Some(spec("not a url", "passthrough", serde_json::Value::Null));
    let (result, _) = sb.run(plan, Some(KEY));
    assert!(result.is_err());
    assert!(!marker.exists());
    assert!(sb.leftovers().is_empty());
    // And a hook set nobody has is named, not guessed.
    let mut plan = sh("exit 0");
    plan.router = Some(spec(
        "http://127.0.0.1:1",
        "nonesuch",
        serde_json::Value::Null,
    ));
    let err = sb.run(plan, Some(KEY)).0.unwrap_err().to_string();
    assert!(err.contains("nonesuch"), "{err}");
}

// A key that is not one is refused before anything runs, instead of failing on the
// first Kenari request.
#[test]
fn a_malformed_key_is_refused_for_a_launch_with_a_router() {
    let _guard = serial();
    let sb = Sandbox::new();
    let mut plan = sh("exit 0");
    plan.router = Some(spec(
        "http://127.0.0.1:1",
        "passthrough",
        serde_json::Value::Null,
    ));
    let err = sb.run(plan, Some("not-a-key")).0.unwrap_err().to_string();
    assert!(err.contains("Kenari key"), "{err}");
}

// R39: the hint under a router start failure is the variant's own. A setting the router
// refuses is not a blocked local connection, and the message must say which setting.
#[test]
fn a_router_configuration_error_gets_its_own_hint_not_the_bind_one() {
    let _guard = serial();
    let sb = Sandbox::new();
    let mut plan = sh("exit 0");
    plan.router = Some(spec(
        "http://kenari.example.test",
        "passthrough",
        serde_json::Value::Null,
    ));
    let err = sb.run(plan, Some(KEY)).0.unwrap_err().to_string();
    assert!(err.contains("KENARI_ALLOW_HTTP"), "{err}");
    assert!(!err.contains("blocking local connections"), "{err}");
    assert!(err.contains("Fix the setting named above"), "{err}");
}

// R49: the trace file is created once the router is up. A router that cannot start
// leaves nothing behind in the state directory.
#[test]
fn a_router_that_cannot_start_leaves_no_trace_file() {
    let _guard = serial();
    let sb = Sandbox::new();
    let mut plan = sh("exit 0");
    let mut router = spec(
        "http://kenari.example.test",
        "passthrough",
        serde_json::Value::Null,
    );
    router.trace = true;
    plan.router = Some(router);
    let result = sb.run(plan, Some(KEY)).0;
    assert!(result.is_err());
    let dir = sb.state.join("traces");
    let left: Vec<_> = match std::fs::read_dir(&dir) {
        Ok(read) => read.map(|e| e.unwrap().path()).collect(),
        Err(_) => Vec::new(),
    };
    assert!(left.is_empty(), "a failed start left {left:?}");
}

// R49: the self-test `status --check` runs starts a router, gets an answer and leaves
// no port open behind it.
#[test]
fn the_router_self_test_starts_answers_and_closes_the_port() {
    let _guard = serial();
    router_self_test().unwrap();
    let url = last_router_url();
    assert!(port_is_closed(&url), "the self-test left {url} open");
}

// R49: the event thread writes effort records while the harness owns the terminal, so
// whatever it has to say (a state directory that is a symlink to an open one) is kept and
// printed after the harness exits, never into the harness's terminal.
#[test]
fn a_warning_the_event_thread_runs_into_is_printed_after_the_harness_exits() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    let shared = sb.path("shared-locks");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(&sb.state).unwrap();
    std::os::unix::fs::symlink(&shared, sb.state.join("locks")).unwrap();

    let gateway = upstream();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan =
        waiting_harness(&out, &ready, &go, &["U"]).env("U", EnvValue::RouterUrl { suffix: "" });
    plan.router = Some(spec(
        &gateway.url,
        "grok",
        json!({"roles": {"main": {"mode": "fixed", "model": "kenari/glm-5-2"}}}),
    ));
    let models = catalog(&["glm-5-2"]);
    let (result, diag) = std::thread::scope(|scope| {
        let launched = scope.spawn(|| {
            sb.run_routed(
                plan,
                Some(KEY),
                RouterInputs {
                    catalog: &models,
                    attribution: &[],
                    ..RouterInputs::default()
                },
            )
        });
        wait_for_file(&ready);
        let url = std::fs::read_to_string(&out).unwrap().trim().to_string();
        let (status, _) = post(
            &url,
            "/v1/responses",
            "",
            r#"{"model":"kenari/glm-5-2","input":"hi"}"#,
        );
        assert_eq!(status, 200);
        std::fs::write(&go, "").unwrap();
        launched.join().unwrap()
    });
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert!(
        diag.contains("is a symlink to a directory with mode 755"),
        "the warning the event thread hit was not collected for the end of the launch: {diag}"
    );
    assert_eq!(
        effort::load(&sb.state).len(),
        1,
        "the record is still written"
    );
}
