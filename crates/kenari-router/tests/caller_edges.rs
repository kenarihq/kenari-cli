//! R106: two edges of caller authentication that the per-mode tests do not pin. An OPTIONS
//! request that carries no authenticator is refused in every authenticated mode (nothing
//! of it reaches the gateway, and the key is never attached), and on one kept-alive
//! connection a pipelined sequence that mixes valid and invalid authenticators gets the key
//! on the valid requests only, in order.

mod common;

use common::*;
use http::Method;
use kenari_plan::CallerAuth;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";
const KENARI_MODEL: &str = "kenari/glm-5-2";
const NATIVE_MODEL: &str = "gpt-5-6-luna";

struct World {
    kenari: Upstream,
    native: Upstream,
    rig: Rig,
    /// The header that authenticates a caller of this mode.
    auth: (String, String),
}

async fn world(mode: CallerAuth) -> World {
    let kenari = upstream(|_| async { json_ok() }).await;
    let native = upstream(|_| async { json_ok() }).await;
    let mut setup = Setup::new(&native.url, &kenari.url).auth(mode);
    match mode {
        CallerAuth::StandIn => {
            setup = setup.stand_in(STAND_IN);
        }
        CallerAuth::KenariStandIn => setup = setup.with_stand_in(STAND_IN),
        _ => {}
    }
    let rig = setup.start();
    let auth = match mode {
        CallerAuth::StandIn | CallerAuth::KenariStandIn => {
            ("authorization".to_string(), format!("Bearer {STAND_IN}"))
        }
        _ => (
            "x-kenari-capability".to_string(),
            rig.router.capability_token.clone().unwrap(),
        ),
    };
    World {
        kenari,
        native,
        rig,
        auth,
    }
}

const AUTHENTICATED_MODES: [CallerAuth; 4] = [
    CallerAuth::Capability,
    CallerAuth::StandIn,
    CallerAuth::KenariCapability,
    CallerAuth::KenariStandIn,
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_options_request_without_an_authenticator_is_refused_in_every_authenticated_mode() {
    for mode in AUTHENTICATED_MODES {
        let w = world(mode).await;
        // A bare preflight, and one naming a Kenari model in a body, which is how a request
        // reaches the gateway in the modes that also have a native upstream.
        for path in ["/v1/chat/completions", "/v1/messages", "/", "/v1/models"] {
            for body in [String::new(), json!({ "model": KENARI_MODEL }).to_string()] {
                let global = matches!(mode, CallerAuth::Capability | CallerAuth::StandIn);
                if !global && body.is_empty() {
                    continue; // a mixed router sends a model-less request native; below
                }
                let response = send(
                    w.rig.url(),
                    Method::OPTIONS,
                    path,
                    &[
                        ("content-type", "application/json"),
                        ("access-control-request-method", "POST"),
                        ("origin", "http://localhost"),
                    ],
                    full(body.clone()),
                )
                .await;
                let status = response.status.as_u16();
                let text = response.text().await;
                assert!(
                    status == 401 || status == 403,
                    "{mode:?} OPTIONS {path} body={body:?}: {status} {text}"
                );
                assert!(!text.contains(KEY) && !text.contains(STAND_IN), "{text}");
            }
        }
        assert_eq!(
            w.kenari.count(),
            0,
            "{mode:?}: an unauthenticated OPTIONS reached the gateway: {:?}",
            w.kenari.seen().iter().map(|s| &s.uri).collect::<Vec<_>>()
        );
        assert_eq!(
            w.native.count(),
            0,
            "{mode:?}: an unauthenticated OPTIONS reached the native upstream"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_options_request_that_authenticates_carries_the_key_and_one_that_is_native_does_not() {
    for mode in AUTHENTICATED_MODES {
        let w = world(mode).await;
        let headers = [
            (w.auth.0.as_str(), w.auth.1.as_str()),
            ("content-type", "application/json"),
        ];
        let body = json!({ "model": KENARI_MODEL }).to_string();
        let response = send(
            w.rig.url(),
            Method::OPTIONS,
            "/v1/chat/completions",
            &headers,
            full(body),
        )
        .await;
        assert_eq!(response.status, 200, "{mode:?}");
        let _ = response.bytes().await;
        let seen = w.kenari.seen();
        assert_eq!(seen.len(), 1, "{mode:?}");
        assert_eq!(seen[0].method, Method::OPTIONS);
        assert_eq!(
            seen[0].header("authorization"),
            Some(&*format!("Bearer {KEY}")),
            "{mode:?}"
        );
        if matches!(
            mode,
            CallerAuth::KenariCapability | CallerAuth::KenariStandIn
        ) {
            // A model-less OPTIONS is the native upstream's, with no Kenari credential on it.
            let response = send(
                w.rig.url(),
                Method::OPTIONS,
                "/v1/chat/completions",
                &[("authorization", "Bearer native-login")],
                full(String::new()),
            )
            .await;
            let _ = response.bytes().await;
            let native = w.native.seen();
            assert_eq!(native.len(), 1, "{mode:?}");
            assert_eq!(
                native[0].header("authorization"),
                Some("Bearer native-login")
            );
            assert!(!format!("{:?}", native[0].headers).contains(KEY));
            assert_eq!(w.kenari.count(), 1, "{mode:?}");
        }
    }
}

/// Read what the router writes on `stream` until it has been quiet for a moment or has
/// closed, and return the status codes of the responses in the order they arrived.
async fn statuses(stream: &mut tokio::net::TcpStream) -> Vec<u16> {
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match tokio::time::timeout(std::time::Duration::from_millis(700), stream.read(&mut buf))
            .await
        {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
            Ok(Ok(n)) => got.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&got).into_owned();
    text.match_indices("HTTP/1.1 ")
        .filter_map(|(at, _)| text[at + 9..at + 12].parse().ok())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_listener_checks_host_and_origin_before_authentication() {
    let w = world(CallerAuth::StandIn).await;
    let host = w.rig.host();
    let port = host.split_once(':').unwrap().1;
    for (headers, expected) in [
        (String::new(), 403),
        (format!("Host: example.org:{port}\r\n"), 403),
        ("Host: 127.0.0.1:0\r\n".to_string(), 403),
        (format!("Host: {host}\r\nHost: {host}\r\n"), 403),
        (format!("Host: {host}\r\nOrigin: null\r\n"), 403),
        (format!("Host: {host}\r\n"), 401),
        (format!("Host: localhost:{port}\r\n"), 401),
    ] {
        let mut stream = raw_connect(w.rig.url()).await;
        let wire = format!("GET /v1/models HTTP/1.1\r\n{headers}Connection: close\r\n\r\n");
        stream.write_all(wire.as_bytes()).await.unwrap();
        assert_eq!(statuses(&mut stream).await, [expected], "{headers:?}");
    }
    let headers = [("origin", "null"), ("x-api-key", STAND_IN)];
    assert_eq!(get(w.rig.url(), "/v1/models", &headers).await.status, 403);
    assert_eq!(w.kenari.count(), 0);
}

fn request(host: &str, auth: Option<(&str, &str)>, model: &str, tag: &str) -> String {
    let body = json!({ "model": model, "tag": tag }).to_string();
    let auth = auth
        .map(|(n, v)| format!("{n}: {v}\r\n"))
        .unwrap_or_default();
    format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\n{auth}content-length: {}\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pipelined_connection_mixing_valid_and_invalid_authenticators_gets_the_key_on_the_valid_ones_only(
) {
    for mode in AUTHENTICATED_MODES {
        let w = world(mode).await;
        let good = (w.auth.0.as_str(), w.auth.1.as_str());
        let wrong_value = format!("{}x", w.auth.1);
        let wrong = (w.auth.0.as_str(), wrong_value.as_str());
        // Valid, invalid (wrong value), valid, invalid (none), valid: written in one go on one
        // socket, so the router parses them back to back from a single read.
        let host = w.rig.host();
        let mut wire = String::new();
        wire += &request(host, Some(good), KENARI_MODEL, "v1");
        wire += &request(host, Some(wrong), KENARI_MODEL, "bad1");
        wire += &request(host, Some(good), KENARI_MODEL, "v2");
        wire += &request(host, None, KENARI_MODEL, "bad2");
        wire += &request(host, Some(good), KENARI_MODEL, "v3");
        let mut stream = raw_connect(w.rig.url()).await;
        stream.write_all(wire.as_bytes()).await.unwrap();
        let got = statuses(&mut stream).await;
        let seen = w.kenari.seen();
        let tags: Vec<String> = seen
            .iter()
            .map(|s| s.json()["tag"].as_str().unwrap().to_string())
            .collect();
        assert!(
            tags.iter().all(|t| t.starts_with('v')),
            "{mode:?}: an invalid authenticator was forwarded: {tags:?}"
        );
        for s in &seen {
            assert_eq!(
                s.header("authorization"),
                Some(&*format!("Bearer {KEY}")),
                "{mode:?}"
            );
            assert!(!format!("{:?}", s.headers).contains(STAND_IN), "{mode:?}");
        }
        // One answer per request, in request order: 200 for each valid one, the mode's
        // refusal for each invalid one, and the gateway saw the three valid ones only.
        let refusal = match mode {
            CallerAuth::Capability | CallerAuth::KenariCapability => 403,
            _ => 401,
        };
        assert_eq!(got, vec![200, refusal, 200, refusal, 200], "{mode:?}");
        assert_eq!(tags, ["v1", "v2", "v3"], "{mode:?}");
        assert_eq!(w.native.count(), 0, "{mode:?}");
    }
}

/// A native request pipelined behind a Kenari one is not given the key by the request before
/// it, and the Kenari one does not lose it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_request_on_a_pipeline_is_not_given_the_key_by_the_request_before_it() {
    for mode in [CallerAuth::KenariCapability, CallerAuth::KenariStandIn] {
        let w = world(mode).await;
        let good = (w.auth.0.as_str(), w.auth.1.as_str());
        let host = w.rig.host();
        let mut wire = String::new();
        wire += &request(host, Some(good), KENARI_MODEL, "k");
        wire += &request(
            host,
            Some(("authorization", "Bearer native-login")),
            NATIVE_MODEL,
            "n",
        );
        let mut stream = raw_connect(w.rig.url()).await;
        stream.write_all(wire.as_bytes()).await.unwrap();
        let got = statuses(&mut stream).await;
        assert_eq!(got, vec![200, 200], "{mode:?}");
        let native = w.native.seen();
        assert_eq!(native.len(), 1, "{mode:?}");
        assert_eq!(
            native[0].header("authorization"),
            Some("Bearer native-login")
        );
        assert!(
            !format!("{:?}", native[0].headers).contains(KEY),
            "{mode:?}"
        );
        let kenari = w.kenari.seen();
        assert_eq!(kenari.len(), 1);
        assert_eq!(
            kenari[0].header("authorization"),
            Some(&*format!("Bearer {KEY}"))
        );
    }
}
