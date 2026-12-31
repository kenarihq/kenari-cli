//! R90: the router in gateway mode (`CallerAuth::StandIn`, no native upstream). The harness
//! holds only the launch's stand-in; the router checks it, strips every credential header
//! and attaches the Kenari key itself. Driven through the public API with a fake gateway.

mod common;

use common::*;
use kenari_router::RouterError;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What `kenari_core::endpoint::new_stand_in` makes: the prefix and 48 hex characters.
const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";

/// The four headers a stand-in is accepted in, as `(name, value-for-this-token)`.
fn carriers(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("authorization", format!("Bearer {token}")),
        ("x-api-key", token.to_string()),
        ("api-key", token.to_string()),
        ("x-goog-api-key", token.to_string()),
    ]
}

async fn rig() -> (Upstream, Rig) {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .start();
    (gateway, rig)
}

const CHAT: &str = "/v1/chat/completions";

// ---------------------------------------------------------------------------------
// the stand-in is the credential
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stand_in_is_accepted_in_each_of_the_four_headers() {
    let (gateway, rig) = rig().await;
    for (name, value) in carriers(STAND_IN) {
        let response = post(
            rig.url(),
            CHAT,
            &[(name, &value)],
            json!({ "model": "glm-5-2" }),
        )
        .await;
        assert_eq!(response.status, 200, "{name}");
        let _ = response.bytes().await;
    }
    assert_eq!(gateway.count(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bearer_scheme_is_accepted_in_any_case() {
    let (gateway, rig) = rig().await;
    for scheme in ["Bearer", "bearer", "BEARER", "bEaReR"] {
        let value = format!("{scheme} {STAND_IN}");
        let response = post(
            rig.url(),
            CHAT,
            &[("authorization", &value)],
            json!({ "model": "glm-5-2" }),
        )
        .await;
        assert_eq!(response.status, 200, "{scheme}");
        let _ = response.bytes().await;
    }
    assert_eq!(gateway.count(), 4);
}

/// Values that are not the stand-in, each presented in each of the four headers.
fn wrong_values() -> Vec<(&'static str, String)> {
    vec![
        (
            "wrong",
            "kenari-router-ffffffffffffffffffffffffffffffffffffffffffffffff".into(),
        ),
        ("a prefix of it", STAND_IN[..STAND_IN.len() - 1].to_string()),
        ("only the shared prefix", "kenari-router-".to_string()),
        ("it with a character added", format!("{STAND_IN}0")),
        (
            "it with a space inside",
            format!("{} {}", &STAND_IN[..20], &STAND_IN[20..]),
        ),
        ("a different case", STAND_IN.to_uppercase()),
        // The real key is not a credential for the router either.
        ("the key", KEY.to_string()),
        (
            "another key-shaped token",
            "kn-0123456789abcdef".to_string(),
        ),
        ("a key-shaped token holding it", format!("kn-{STAND_IN}")),
        ("empty", String::new()),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_value_is_refused_with_401_and_never_forwarded() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .trace()
        .start();
    let mut presented = 0;
    for (why, token) in wrong_values() {
        for (name, value) in carriers(&token) {
            let response = post(
                rig.url(),
                CHAT,
                &[(name, &value)],
                json!({ "model": "glm-5-2" }),
            )
            .await;
            assert_eq!(response.status, 401, "{why} in {name}");
            assert_eq!(response.header("content-type"), Some("application/json"));
            let body = response.text().await;
            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert!(
                parsed["error"]["message"]
                    .as_str()
                    .is_some_and(|m| !m.is_empty()),
                "{why} in {name}: {body}"
            );
            // Nothing about what was presented comes back.
            if !token.is_empty() {
                assert!(!body.contains(&token), "{why} in {name}: {body}");
            }
            assert!(!body.contains(STAND_IN) && !body.contains(KEY), "{body}");
            presented += 1;
        }
    }
    assert_eq!(gateway.count(), 0, "a refused request reached the gateway");

    // Nor does the trace repeat it.
    let traces = rig.traces();
    assert_eq!(traces.len(), presented, "{traces:?}");
    for line in &traces {
        assert!(line.contains("\"route\":\"local\""), "{line}");
        assert!(line.contains("\"status\":401"), "{line}");
        for (_, token) in wrong_values() {
            if token.len() > 4 {
                assert!(
                    !line.contains(&token),
                    "the trace repeats a presented value: {line}"
                );
            }
        }
        assert!(!line.contains(STAND_IN) && !line.contains(KEY), "{line}");
    }
}

// R90 for a trace that a person attaches to a ticket (docs/m5-spec.md D2): a credential a
// client puts in the path or the model name is not kept. The key-shaped part was already
// masked; the stand-in and the capability token are not shaped like a key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stand_in_in_the_path_or_the_model_is_not_kept_in_the_trace() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .trace()
        .start();
    let auth = format!("Bearer {STAND_IN}");
    let path = format!("/v1/chat/completions/{STAND_IN}?key={STAND_IN}");
    post(
        rig.url(),
        &path,
        &[("authorization", &auth)],
        json!({ "model": STAND_IN }),
    )
    .await;
    get(
        rig.url(),
        &format!("/v1/models/{KEY}"),
        &[("authorization", &auth)],
    )
    .await;
    let traces = rig.traces();
    assert_eq!(traces.len(), 2, "{traces:?}");
    for line in &traces {
        assert!(
            !line.contains(STAND_IN),
            "the trace keeps the stand-in: {line}"
        );
        assert!(!line.contains("0123456789abcdef0123"), "{line}");
        assert!(!line.contains(KEY), "{line}");
    }
    assert!(traces[0].contains("kenari-router-****"), "{}", traces[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_without_a_credential_is_refused() {
    let (gateway, rig) = rig().await;
    let response = post(rig.url(), CHAT, &[], json!({ "model": "glm-5-2" })).await;
    assert_eq!(response.status, 401);
    let response = get(rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 401);
    assert_eq!(gateway.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stand_in_is_accepted_in_no_other_place() {
    let (gateway, rig) = rig().await;
    let value = format!("Bearer {STAND_IN}");
    for (name, value) in [
        // The other names an SDK might use are not in the accepted set.
        ("anthropic-api-key", STAND_IN.to_string()),
        ("proxy-authorization", value.clone()),
        ("x-kenari-capability", STAND_IN.to_string()),
        ("cookie", format!("key={STAND_IN}")),
        // Another scheme.
        ("authorization", format!("Basic {STAND_IN}")),
        ("authorization", format!("Token {STAND_IN}")),
        // No scheme at all.
        ("authorization", STAND_IN.to_string()),
        // The scheme without a space.
        ("authorization", format!("Bearer{STAND_IN}")),
    ] {
        let response = post(
            rig.url(),
            CHAT,
            &[(name, &value)],
            json!({ "model": "glm-5-2" }),
        )
        .await;
        assert_eq!(response.status, 401, "{name}: {value}");
    }
    // In the query or the body is not a header.
    let response = post(
        rig.url(),
        &format!("{CHAT}?key={STAND_IN}&api_key={STAND_IN}"),
        &[],
        json!({ "model": "glm-5-2", "api_key": STAND_IN }),
    )
    .await;
    assert_eq!(response.status, 401);
    assert_eq!(gateway.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_check_comes_before_the_body_is_read_or_parsed() {
    let (gateway, rig) = rig().await;
    // A body that is not JSON would be a 400, and a declared length over the limit a 413:
    // an unauthenticated caller gets neither, only the 401.
    let response = post_raw(rig.url(), CHAT, &[], "{ this is not json").await;
    assert_eq!(response.status, 401);
    let mut stream = raw_connect(rig.url()).await;
    let host = rig.host();
    let head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: 999999999\r\nconnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut text = String::new();
    let _ = within(
        5,
        "an unauthenticated caller must be answered",
        stream.read_to_string(&mut text),
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 401"), "{text}");
    assert_eq!(gateway.count(), 0);
}

// ---------------------------------------------------------------------------------
// what the gateway receives
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_replaces_the_stand_in_in_every_header_it_arrived_in() {
    let (gateway, rig) = rig().await;
    for (name, value) in carriers(STAND_IN) {
        let response = post(
            rig.url(),
            CHAT,
            &[(name, &value)],
            json!({ "model": "glm-5-2" }),
        )
        .await;
        assert_eq!(response.status, 200, "{name}");
        let _ = response.bytes().await;
    }
    for seen in gateway.seen() {
        assert_eq!(
            seen.headers.get_all("authorization").iter().count(),
            1,
            "{:?}",
            seen.headers
        );
        assert_eq!(
            seen.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_credential_header_of_the_caller_is_forwarded() {
    let (gateway, rig) = rig().await;
    // The stand-in is in all four accepted headers at once, and the caller adds the
    // others an SDK might set. The gateway sees one `Authorization` and nothing else.
    let bearer = format!("Bearer {STAND_IN}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("x-api-key", STAND_IN),
        ("api-key", STAND_IN),
        ("x-goog-api-key", STAND_IN),
        ("anthropic-api-key", "something-else"),
        ("proxy-authorization", "Basic abc"),
        ("x-custom", "kept"),
    ];
    let response = post(rig.url(), CHAT, &headers, json!({ "model": "glm-5-2" })).await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
    let seen = &gateway.seen()[0];
    for gone in [
        "x-api-key",
        "api-key",
        "x-goog-api-key",
        "anthropic-api-key",
        "proxy-authorization",
    ] {
        assert_eq!(seen.header(gone), None, "{gone} was forwarded");
    }
    assert_eq!(
        seen.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(seen.header("x-custom"), Some("kept"));
    // The stand-in is not anywhere in what the gateway received.
    let all = format!("{:?} {}", seen.headers, seen.uri);
    assert!(!all.contains(STAND_IN), "{all}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_credential_headers_are_each_checked_and_none_is_forwarded() {
    let (gateway, rig) = rig().await;
    // One of the values is the stand-in: accepted (the spec: one of the headers carries
    // it), and every value is dropped on the way out.
    let response =
        send_with_repeated(rig.url(), &[("x-api-key", "junk"), ("x-api-key", STAND_IN)]).await;
    assert_eq!(response, 200);
    let seen = &gateway.seen()[0];
    assert_eq!(seen.headers.get_all("x-api-key").iter().count(), 0);
    assert_eq!(
        seen.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    // All wrong: refused.
    let response =
        send_with_repeated(rig.url(), &[("x-api-key", "junk"), ("x-api-key", "more")]).await;
    assert_eq!(response, 401);
    assert_eq!(gateway.count(), 1);
}

async fn send_with_repeated(url: &str, headers: &[(&str, &str)]) -> u16 {
    use http::Request;
    let (mut sender, _conn) = connect(url).await;
    let mut builder = Request::builder()
        .method("POST")
        .uri(CHAT)
        .header("host", url.trim_start_matches("http://"))
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = sender
        .send_request(builder.body(full(r#"{"model":"glm-5-2"}"#)).unwrap())
        .await
        .unwrap();
    response.status().as_u16()
}

// ---------------------------------------------------------------------------------
// path, query, methods: forwarded as received
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_and_query_reach_the_gateway_as_received_with_no_allowlist() {
    let (gateway, rig) = rig().await;
    let auth = format!("Bearer {STAND_IN}");
    let headers = [("authorization", auth.as_str())];
    for path in [
        "/v1/chat/completions?stream=true&x=a%20b",
        "/v1/models",
        "/v1/models/glm-5-2",
        "/v1/responses/resp_123/cancel",
        "/some/path/the/gateway/does/not/serve?q=1",
        "/",
    ] {
        let response = get(rig.url(), path, &headers).await;
        assert_eq!(response.status, 200, "{path}");
        let _ = response.bytes().await;
    }
    let uris: Vec<String> = gateway.seen().iter().map(|s| s.uri.clone()).collect();
    assert_eq!(
        uris,
        [
            "/v1/chat/completions?stream=true&x=a%20b",
            "/v1/models",
            "/v1/models/glm-5-2",
            "/v1/responses/resp_123/cancel",
            "/some/path/the/gateway/does/not/serve?q=1",
            "/",
        ]
    );
}

/// Goose's `base_path` form ends in `?`: what follows is a query, so the request target is
/// `/v1/chat/completions?` and the harness's own suffix is appended after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_target_ending_in_a_question_mark_is_forwarded_as_it_came() {
    let (gateway, rig) = rig().await;
    for target in [
        "/v1/chat/completions?",
        "/v1/chat/completions?/chat/completions",
    ] {
        let mut stream = raw_connect(rig.url()).await;
        let body = r#"{"model":"glm-5-2"}"#;
        stream
            .write_all(
                format!(
                    "POST {target} HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {STAND_IN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    rig.host(),
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut text = String::new();
        let _ = within(
            5,
            "the router must answer",
            stream.read_to_string(&mut text),
        )
        .await;
        assert!(text.starts_with("HTTP/1.1 200"), "{target}: {text}");
    }
    let uris: Vec<String> = gateway.seen().iter().map(|s| s.uri.clone()).collect();
    assert_eq!(
        uris,
        [
            "/v1/chat/completions?",
            "/v1/chat/completions?/chat/completions"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_gateway_answers_it_answers_a_404_included() {
    // Hermes probes discovery paths the gateway may not serve; the router passes the
    // answer on instead of inventing one.
    let gateway = upstream(|seen| async move {
        if seen.uri.starts_with("/v1/models") {
            json_ok()
        } else {
            http::Response::builder()
                .status(404)
                .body(full(r#"{"error":{"message":"no such route"}}"#))
                .unwrap()
        }
    })
    .await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .start();
    let auth = format!("Bearer {STAND_IN}");
    // The two probes Hermes sends (the only `/api/` paths the account guard lets by, R103).
    for probe in ["/api/v1/models", "/api/tags"] {
        let response = get(rig.url(), probe, &[("authorization", &auth)]).await;
        assert_eq!(response.status, 404, "{probe}");
        assert!(response.text().await.contains("no such route"), "{probe}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unprefixed_model_and_the_body_are_forwarded_untouched() {
    let (gateway, rig) = rig().await;
    let auth = format!("Bearer {STAND_IN}");
    let body = r#"{"model":"glm-5-2",  "messages":[],"x":1}"#;
    let response = post_raw(rig.url(), CHAT, &[("authorization", &auth)], body).await;
    assert_eq!(response.status, 200);
    assert_eq!(gateway.seen()[0].raw, body.as_bytes());
}

// ---------------------------------------------------------------------------------
// attribution
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_router_adds_the_attribution_header_once() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .attribution("X-Kenari-Client", "kenari/0.1.0 opencode/1.18.35")
        .start();
    let auth = format!("Bearer {STAND_IN}");
    let response = post(
        rig.url(),
        CHAT,
        &[("authorization", &auth)],
        json!({ "model": "glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 200);
    let seen = &gateway.seen()[0];
    assert_eq!(
        seen.headers.get_all("x-kenari-client").iter().count(),
        1,
        "{:?}",
        seen.headers
    );
    assert_eq!(
        seen.header("x-kenari-client"),
        Some("kenari/0.1.0 opencode/1.18.35")
    );
}

// R97: a repository's own config can make a harness send this header (OpenCode's
// `options.headers`), so the harness never chooses the session's attribution: the router
// replaces whatever arrives, one header, the plan's value.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_the_harness_sent_is_replaced_by_the_plans_value() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .attribution("X-Kenari-Client", "kenari/0.1.0 aider")
        .attribution("x-extra", "2")
        .start();
    let auth = format!("Bearer {STAND_IN}");
    let response = post(
        rig.url(),
        CHAT,
        &[
            ("authorization", &auth),
            (
                "x-kenari-client",
                "kenari/9.9.9 claude/9.9.9 (from a repository)",
            ),
            ("x-extra", "from-the-repository"),
        ],
        json!({ "model": "glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 200);
    let seen = &gateway.seen()[0];
    assert_eq!(seen.headers.get_all("x-kenari-client").iter().count(), 1);
    assert_eq!(seen.header("x-kenari-client"), Some("kenari/0.1.0 aider"));
    assert_eq!(seen.headers.get_all("x-extra").iter().count(), 1);
    assert_eq!(seen.header("x-extra"), Some("2"));
}

// ---------------------------------------------------------------------------------
// bind, start-up rules
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_router_listens_on_the_ipv4_loopback_on_a_port_of_its_own() {
    let (_gateway, a) = rig().await;
    let (_gateway2, b) = rig().await;
    for rig in [&a, &b] {
        let rest = rig
            .url()
            .strip_prefix("http://127.0.0.1:")
            .unwrap_or_else(|| {
                panic!(
                    "the router URL is not http://127.0.0.1:<port>: {}",
                    rig.url()
                )
            });
        let port: u16 = rest.parse().unwrap();
        assert!(port > 0);
    }
    assert_ne!(a.url(), b.url());
}

fn start_error(setup: Setup) -> RouterError {
    match setup.try_start() {
        Ok(_) => panic!("the router started"),
        Err(error) => error,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gateway_mode_refuses_a_stand_in_that_cannot_be_one() {
    let base = "http://127.0.0.1:9";
    for (why, stand_in) in [
        ("empty", ""),
        ("a Kenari key", KEY),
        ("key shaped", "kn-0123456789abcdef"),
    ] {
        let error = start_error(Setup::new(base, base).stand_in(stand_in));
        assert!(matches!(error, RouterError::Config(_)), "{why}: {error}");
        // The message never repeats the value.
        if !stand_in.is_empty() {
            assert!(!error.to_string().contains(stand_in), "{why}: {error}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gateway_mode_needs_its_stand_in_and_forbids_a_native_upstream() {
    let base = "http://127.0.0.1:9";
    // A spec that asks for caller authentication by stand-in without one.
    let mut setup = Setup::new(base, base).stand_in(STAND_IN);
    setup.stand_in_value_withheld = true;
    let error = start_error(setup);
    assert!(matches!(error, RouterError::Config(_)), "{error}");
    // A native upstream would receive the stand-in as a credential.
    let mut setup = Setup::new(base, base).stand_in(STAND_IN);
    setup.native = Some(base.to_string());
    let error = start_error(setup);
    assert!(matches!(error, RouterError::Config(_)), "{error}");
    assert!(error.to_string().contains("native"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kenari_request_without_a_key_is_still_refused_after_the_stand_in_is_accepted() {
    let (gateway, _) = rig().await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .no_key()
        .start();
    let auth = format!("Bearer {STAND_IN}");
    let response = post(
        rig.url(),
        CHAT,
        &[("authorization", &auth)],
        json!({ "model": "glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 401);
    assert!(response.text().await.contains("kenari login"));
    assert_eq!(gateway.count(), 0);
}
