//! What the router does to bytes in flight: streaming, hanging up, size limits,
//! headers, credentials, tracing and lifecycle. New for the Rust port; the Node suite
//! covered some of it only through a real child process.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use common::*;
use http::Method;
use http_body_util::BodyExt;
use kenari_router::RouterError;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const ROUTES: [(&str, &str); 2] = [("native", "gpt-5-6-luna"), ("kenari", "kenari/glm-5-2")];

/// The router with both upstreams being the same server, so one handler serves a
/// request whichever side it was routed to.
async fn one_upstream_rig<F, Fut>(handler: F) -> (Upstream, Rig)
where
    F: Fn(Seen) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = http::Response<Body>> + Send + 'static,
{
    let up = upstream(handler).await;
    let rig = Setup::new(&up.url, &up.url).start();
    (up, rig)
}

// ---------------------------------------------------------------------------------
// streaming
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sse_chunks_arrive_incrementally_not_buffered() {
    // Both routes. A router that collected the upstream body before answering would
    // never deliver the first chunk: the upstream withholds the second until the
    // client has read the first.
    for (route, model) in ROUTES {
        let (go_tx, go_rx) = oneshot::channel::<()>();
        let go = Arc::new(Mutex::new(Some(go_rx)));
        let (_up, rig) = one_upstream_rig(move |_| {
            let go = go.clone();
            async move {
                let rx = go.lock().unwrap().take().unwrap();
                let (tx, body) = chan_body();
                tokio::spawn(async move {
                    let _ = tx.send(Ok(Bytes::from_static(b"data: one\n\n"))).await;
                    let _ = rx.await;
                    let _ = tx.send(Ok(Bytes::from_static(b"data: two\n\n"))).await;
                });
                http::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(body)
                    .unwrap()
            }
        })
        .await;

        // Even the response head must arrive while the upstream is still writing.
        let head = post(
            rig.url(),
            "/v1/messages",
            &[],
            json!({ "model": model, "stream": true }),
        );
        let mut response = within(5, "the response head must not wait for the body", head).await;
        assert_eq!(response.status, 200, "{route}");
        let first = within(
            5,
            "the first chunk must arrive before the stream ends",
            response.body.frame(),
        )
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
        assert_eq!(first, "data: one\n\n", "{route}");

        go_tx.send(()).unwrap();
        let rest = within(5, "the second chunk", response.body.collect())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(rest, "data: two\n\n", "{route}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sized_upstream_response_that_closes_early_aborts_the_downstream_response() {
    // Promises 100 bytes, delivers 15, hangs up. The router answers chunked, so a
    // clean end would hand the client a truncated answer that looks complete.
    for (route, model) in ROUTES {
        let (url, _task) = raw_upstream(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 100\r\n\r\ndata: partial\n\n",
        )
        .await;
        let rig = Setup::new(&url, &url).start();
        let response = post(rig.url(), "/v1/messages", &[], json!({ "model": model })).await;
        assert_eq!(response.status, 200, "{route}");
        let outcome = within(5, "the stream must not stay open", response.bytes()).await;
        assert!(
            outcome.is_err(),
            "{route}: a truncated upstream body must not end cleanly"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upstream_that_dies_before_the_response_is_a_502_naming_the_side() {
    // Two ways to be dead: nothing listens (the connection is refused), and the
    // socket is accepted and hung up on before a status line. Port 1 is never a
    // listener we own; a port we bound and released could be handed to another test's
    // upstream in the same run.
    let refused = "http://127.0.0.1:1".to_string();
    let hangup = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hung_up = format!("http://{}", hangup.local_addr().unwrap());
    let acceptor = tokio::spawn(async move {
        while let Ok((socket, _)) = hangup.accept().await {
            drop(socket);
        }
    });
    let live = upstream(|_| async { json_ok() }).await;
    for dead in [&refused, &hung_up] {
        let rig = Setup::new(dead, dead).start();
        for (side, model) in [("native", "gpt-5-6-luna"), ("Kenari", "kenari/glm-5-2")] {
            let response = post(rig.url(), "/v1/messages", &[], json!({ "model": model })).await;
            assert_eq!(response.status, 502, "{side} via {dead}");
            // R40: the body says what to check and how to see the cause.
            let message = response.json().await["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            assert!(
                message.starts_with(&format!("{side} upstream error")),
                "{message}"
            );
            assert!(message.contains("proxies or firewalls"), "{message}");
            assert!(message.contains("kenari trace"), "{message}");
            // Never the transport detail, which can carry a URL or an address.
            assert!(!message.contains("tcp connect"), "{message}");
        }
    }
    acceptor.abort();
    // And a router with one live side keeps serving it while the other is dead.
    let rig = Setup::new(&live.url, &refused).start();
    let response = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "gpt-5-6-luna" }),
    )
    .await;
    assert_eq!(response.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_goes_away_mid_stream_aborts_the_upstream_request() {
    for (route, model) in ROUTES {
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        let (_up, rig) = one_upstream_rig(move |_| {
            let flag = flag.clone();
            async move {
                let (tx, body) = chan_body();
                tokio::spawn(async move {
                    // Writes until the router stops reading: the first failed write
                    // is the upstream learning that its request was abandoned.
                    loop {
                        if tx
                            .send(Ok(Bytes::from_static(b"data: tick\n\n")))
                            .await
                            .is_err()
                        {
                            flag.store(true, Ordering::SeqCst);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                });
                http::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(body)
                    .unwrap()
            }
        })
        .await;

        let mut response = post(
            rig.url(),
            "/v1/messages",
            &[],
            json!({ "model": model, "stream": true }),
        )
        .await;
        let first = within(5, "a first chunk", response.body.frame())
            .await
            .unwrap()
            .unwrap();
        assert!(first.is_data(), "{route}");
        assert!(
            !closed.load(Ordering::SeqCst),
            "{route}: the stream was still wanted"
        );

        response.hang_up().await;
        eventually(
            5,
            &format!("{route}: the upstream must see its request abandoned"),
            || closed.load(Ordering::SeqCst),
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_goes_away_before_the_response_aborts_the_upstream_request() {
    // The upstream is thinking (a long first token). The client gives up. The
    // upstream's handler must be dropped, not left to finish for nobody.
    for (route, model) in ROUTES {
        let (guard_tx, guard_rx) = oneshot::channel::<()>();
        let guard = Arc::new(Mutex::new(Some(guard_tx)));
        let (up, rig) = one_upstream_rig(move |_| {
            let guard = guard.lock().unwrap().take();
            async move {
                // Held for as long as the handler is alive.
                let _guard = guard;
                std::future::pending::<()>().await;
                unreachable!()
            }
        })
        .await;

        let mut socket = raw_connect(rig.url()).await;
        let body = json!({ "model": model }).to_string();
        let request = format!(
            "POST /v1/messages HTTP/1.1\r\nhost: {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            rig.host(),
            body.len()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        eventually(5, "the request reaches the upstream", || up.count() == 1).await;
        drop(socket);

        let outcome = within(
            5,
            &format!("{route}: the upstream handler must be dropped"),
            guard_rx,
        )
        .await;
        assert!(
            outcome.is_err(),
            "{route}: the handler was dropped, nobody sent on the guard"
        );
    }
}

// ---------------------------------------------------------------------------------
// request size
// ---------------------------------------------------------------------------------

async fn read_status_line(socket: &mut tokio::net::TcpStream) -> String {
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    within(10, "a response", async {
        while !got.windows(2).any(|w| w == b"\r\n") {
            match socket.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
        }
    })
    .await;
    String::from_utf8_lossy(&got)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_length_over_the_limit_is_413_before_any_body_is_sent() {
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    let mut socket = raw_connect(rig.url()).await;
    // 64 MiB + 1, and not a byte of it follows: the refusal cannot depend on reading.
    let host = rig.host();
    let head = format!(
        "POST /v1/messages HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: 67108865\r\n\r\n"
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    assert!(read_status_line(&mut socket).await.contains("413"));
    assert_eq!(up.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_streamed_body_over_the_limit_is_413_and_never_reaches_an_upstream() {
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    let socket = raw_connect(rig.url()).await;
    let (mut read, mut write) = socket.into_split();
    let host = rig.host();
    let head = format!(
        "POST /v1/messages HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n"
    );
    let writer = tokio::spawn(async move {
        write.write_all(head.as_bytes()).await.ok();
        // 70 MiB with no declared length, 1 MiB at a time. Stops when the router
        // hangs up.
        let chunk = vec![b'a'; 1024 * 1024];
        for _ in 0..70 {
            if write.write_all(b"100000\r\n").await.is_err()
                || write.write_all(&chunk).await.is_err()
                || write.write_all(b"\r\n").await.is_err()
            {
                return;
            }
        }
        let _ = write.write_all(b"0\r\n\r\n").await;
    });
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    within(30, "a 413", async {
        while !got.windows(2).any(|w| w == b"\r\n") {
            match read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
        }
    })
    .await;
    let line = String::from_utf8_lossy(&got)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    assert!(line.contains("413"), "got {line:?}");
    writer.abort();
    assert_eq!(up.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_exactly_at_the_limit_goes_through_untouched() {
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    let prefix = r#"{"model":"gpt-5-6-luna","pad":""#;
    let suffix = r#""}"#;
    let limit = 64 * 1024 * 1024;
    let body = format!(
        "{prefix}{}{suffix}",
        "a".repeat(limit - prefix.len() - suffix.len())
    );
    assert_eq!(body.len(), limit);
    let response = post_raw(rig.url(), "/v1/messages", &[], &body).await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
    assert_eq!(up.seen()[0].raw.len(), limit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_kenari_body_is_rewritten_like_a_small_one() {
    // Past the size where the router moves the parse off its async workers.
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    let pad = "b".repeat(3 * 1024 * 1024);
    let response = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/glm-5-2", "pad": pad }),
    )
    .await;
    assert_eq!(response.status, 200);
    let sent = up.seen()[0].json();
    assert_eq!(sent["model"], "glm-5-2");
    assert_eq!(sent["pad"].as_str().unwrap().len(), 3 * 1024 * 1024);
}

// ---------------------------------------------------------------------------------
// headers
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hop_by_hop_headers_and_the_capability_token_are_never_forwarded() {
    for (route, model) in ROUTES {
        let (up, rig) = {
            let up = upstream(|_| async { json_ok() }).await;
            let rig = Setup::new(&up.url, &up.url).capability().start();
            (up, rig)
        };
        let token = rig.router.capability_token.clone().unwrap();
        let response = post(
            rig.url(),
            "/v1/messages",
            &[
                ("x-kenari-capability", &token),
                ("connection", "keep-alive, x-hop-secret"),
                ("x-hop-secret", "must not be forwarded"),
                ("proxy-authorization", "Basic abc"),
                ("proxy-connection", "keep-alive"),
                ("te", "trailers"),
                ("keep-alive", "timeout=5"),
                ("accept-encoding", "gzip, br"),
                ("x-custom", "kept"),
                ("user-agent", "claude-cli/2.1.282"),
                ("anthropic-version", "2023-06-01"),
            ],
            json!({ "model": model }),
        )
        .await;
        assert_eq!(response.status, 200, "{route}");
        let seen = &up.seen()[0];
        for gone in [
            "x-kenari-capability",
            "x-hop-secret",
            "proxy-authorization",
            "proxy-connection",
            "te",
            "keep-alive",
            "accept-encoding",
        ] {
            assert_eq!(seen.header(gone), None, "{route}: {gone} leaked upstream");
        }
        assert_eq!(seen.header("x-custom"), Some("kept"), "{route}");
        assert_eq!(
            seen.header("user-agent"),
            Some("claude-cli/2.1.282"),
            "{route}"
        );
        assert_eq!(
            seen.header("anthropic-version"),
            Some("2023-06-01"),
            "{route}"
        );
        // Host names the upstream, not the router.
        assert_eq!(
            seen.header("host"),
            Some(up.url.trim_start_matches("http://")),
            "{route}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hop_by_hop_response_headers_are_dropped_and_the_rest_pass() {
    let up = upstream(|_| async {
        http::Response::builder()
            .header("content-type", "application/json")
            .header("x-request-id", "req-1")
            .header("x-kenari-gated-effort", "high")
            .header("keep-alive", "timeout=5")
            .header("proxy-authenticate", "Basic")
            .header("connection", "x-up-hop")
            .header("x-up-hop", "must not reach the client")
            .body(full(r#"{"ok":true}"#))
            .unwrap()
    })
    .await;
    let rig = Setup::new(&up.url, &up.url).start();
    let response = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("x-request-id"), Some("req-1"));
    assert_eq!(response.header("x-kenari-gated-effort"), Some("high"));
    assert_eq!(response.header("content-type"), Some("application/json"));
    for gone in ["keep-alive", "proxy-authenticate", "x-up-hop"] {
        assert_eq!(response.header(gone), None, "{gone}");
    }
    assert_eq!(response.json().await, json!({ "ok": true }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_native_auth_header_is_replaced_on_the_kenari_route_and_kept_on_native() {
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    let auth = [
        ("authorization", "Bearer native-secret"),
        ("x-api-key", "native-key"),
        ("api-key", "native-key-2"),
        ("anthropic-api-key", "native-key-3"),
    ];
    for model in ["kenari/glm-5-2", "gpt-5-6-luna"] {
        let response = post(rig.url(), "/v1/messages", &auth, json!({ "model": model })).await;
        let _ = response.bytes().await;
    }
    let seen = up.seen();
    assert_eq!(
        seen[0].header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    for gone in ["x-api-key", "api-key", "anthropic-api-key"] {
        assert_eq!(seen[0].header(gone), None, "kenari route kept {gone}");
        assert!(seen[1].header(gone).is_some(), "native route lost {gone}");
    }
    assert_eq!(
        seen[1].header("authorization"),
        Some("Bearer native-secret")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_attribution_header_is_added_to_kenari_requests_only() {
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url)
        .attribution("X-Kenari-Client", "kenari/0.1.0 claude")
        .attribution("x-extra", "2")
        .start();
    // R97, the ported M2 test: a client that sends its own X-Kenari-Client does not get to
    // choose what Kenari sees.
    let spoof = [("x-kenari-client", "spoofed")];
    for model in ["gpt-5-6-luna", "kenari/glm-5-2"] {
        let response = post(rig.url(), "/v1/messages", &spoof, json!({ "model": model })).await;
        let _ = response.bytes().await;
    }
    let (n, k) = (&native.seen()[0], &kenari.seen()[0]);
    assert_eq!(k.header("x-kenari-client"), Some("kenari/0.1.0 claude"));
    assert_eq!(k.headers.get_all("x-kenari-client").iter().count(), 1);
    assert_eq!(k.header("x-extra"), Some("2"));
    // Native is not attributed: whatever the client sent is its own business.
    assert_eq!(n.header("x-extra"), None);
    assert_eq!(n.header("x-kenari-client"), Some("spoofed"));
}

// R97: every attribution header the plan names is the router's to set on a Kenari request,
// whatever case the client spelled it in and however many it sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_attribution_header_is_replaced_on_kenari_requests_whatever_the_client_sent() {
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url)
        .attribution("X-Kenari-Client", "kenari/0.1.0 claude")
        .attribution("x-extra", "2")
        .start();
    let spoof = [
        ("X-KENARI-CLIENT", "spoofed-1"),
        ("x-kenari-client", "spoofed-2"),
        ("x-extra", "spoofed-extra"),
    ];
    let response = post(
        rig.url(),
        "/v1/messages",
        &spoof,
        json!({ "model": "kenari/glm-5-2" }),
    )
    .await;
    let _ = response.bytes().await;
    let k = &kenari.seen()[0];
    assert_eq!(k.headers.get_all("x-kenari-client").iter().count(), 1);
    assert_eq!(k.header("x-kenari-client"), Some("kenari/0.1.0 claude"));
    assert_eq!(k.headers.get_all("x-extra").iter().count(), 1);
    assert_eq!(k.header("x-extra"), Some("2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_attribution_header_is_added_to_the_kenari_catalog_request_too() {
    let kenari = upstream(|_| async { http::Response::new(full(r#"{"data":[]}"#)) }).await;
    let native = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url)
        .hooks(
            "grok",
            json!({ "roles": {
            "main": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
        } }),
        )
        .attribution("x-kenari-client", "kenari/0.1.0 grok")
        .start();
    let response = get(
        rig.url(),
        "/v1/models",
        &[("authorization", "Bearer stand-in")],
    )
    .await;
    assert_eq!(response.status, 200);
    let seen = &kenari.seen()[0];
    assert_eq!(seen.header("x-kenari-client"), Some("kenari/0.1.0 grok"));
    assert_eq!(
        seen.header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_catalog_request_needs_a_key_like_any_kenari_request() {
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&kenari.url, &kenari.url)
        .hooks(
            "grok",
            json!({ "roles": {
            "main": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
        } }),
        )
        .no_key()
        .start();
    let response = get(rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 401);
    assert_eq!(kenari.count(), 0);
}

// ---------------------------------------------------------------------------------
// capability, errors
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capability_token_is_required_exactly_and_issued_per_router() {
    let up = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&up.url, &up.url).capability().start();
    let token = rig.router.capability_token.clone().unwrap();
    let random = token
        .strip_prefix(kenari_core::endpoint::STAND_IN_PREFIX)
        .unwrap();
    assert!(!kenari_core::redact::redact_secrets(&token).contains(&token));
    assert_eq!(
        random.len(),
        43,
        "32 random bytes, base64url without padding"
    );
    assert!(token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    let other = Setup::new(&up.url, &up.url).capability().start();
    assert_ne!(other.router.capability_token, rig.router.capability_token);
    assert_eq!(
        Setup::new(&up.url, &up.url).start().router.capability_token,
        None
    );

    for (headers, expected) in [
        (vec![], 403),
        (vec![("x-kenari-capability", "wrong")], 403),
        (
            vec![("x-kenari-capability", &token[..token.len() - 1])],
            403,
        ),
        (vec![("x-kenari-capability", &*token)], 200),
    ] {
        let response = post(
            rig.url(),
            "/v1/messages",
            &headers,
            json!({ "model": "gpt-5" }),
        )
        .await;
        assert_eq!(response.status, expected, "{headers:?}");
        let body = response.text().await;
        if expected == 403 {
            assert!(body.contains("invalid router capability"), "{body}");
        }
    }
    assert_eq!(up.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_errors_are_the_json_envelope_with_the_documented_messages() {
    let up = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&up.url, &up.url).models(&["known"]).start();
    let bad = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/nope" }),
    )
    .await;
    assert_eq!(bad.status, 400);
    assert_eq!(bad.header("content-type"), Some("application/json"));
    assert_eq!(
        bad.json().await,
        json!({ "error": { "message": "unknown or unavailable Kenari model \"kenari/nope\"" } })
    );
    let rig = Setup::new(&up.url, &up.url)
        .models(&["known"])
        .no_key()
        .start();
    let denied = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/known" }),
    )
    .await;
    assert_eq!(denied.status, 401);
    assert_eq!(
        denied.json().await,
        json!({ "error": { "message": "Kenari login required. Run: kenari login" } })
    );
}

// ---------------------------------------------------------------------------------
// routing details
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_upstream_base_path_is_prefixed_and_the_query_survives() {
    let kenari = upstream(|_| async { json_ok() }).await;
    let native = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(
        &format!("{}/backend-api/codex", native.url),
        &format!("{}/gw/", kenari.url),
    )
    .start();
    let response = post(
        rig.url(),
        "/v1/messages?beta=true&x=1",
        &[],
        json!({ "model": "kenari/glm-5-2" }),
    )
    .await;
    let _ = response.bytes().await;
    let response = post(rig.url(), "/responses", &[], json!({ "model": "gpt-5" })).await;
    let _ = response.bytes().await;
    assert_eq!(kenari.seen()[0].uri, "/gw/v1/messages?beta=true&x=1");
    assert_eq!(native.seen()[0].uri, "/backend-api/codex/responses");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bodyless_native_request_is_forwarded_as_is() {
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    for method in [Method::GET, Method::DELETE, Method::HEAD] {
        let response = send(
            rig.url(),
            method.clone(),
            "/v1/files/abc",
            &[("x-trace", "1")],
            full(""),
        )
        .await;
        assert_eq!(response.status, 200, "{method}");
        let _ = response.bytes().await;
    }
    let seen = up.seen();
    assert_eq!(seen.len(), 3);
    assert!(seen
        .iter()
        .all(|s| s.raw.is_empty() && s.uri == "/v1/files/abc"));
    assert_eq!(seen[1].method, Method::DELETE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_native_upstream_every_request_goes_to_kenari_with_the_real_key() {
    // `kenari trace` on a harness that already talks to Kenari: the harness's own
    // (stand-in or copied) credential is replaced, and nothing needs a prefix.
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("unused", &kenari.url).no_native().start();
    let raw = "{ \"model\": \"glm-5-2\",   \"stream\": true }";
    let response = post_raw(
        rig.url(),
        "/v1/chat/completions",
        &[
            ("authorization", "Bearer stand-in"),
            ("x-api-key", "stand-in"),
        ],
        raw,
    )
    .await;
    assert_eq!(response.status, 200);
    let seen = &kenari.seen()[0];
    assert_eq!(seen.raw, raw.as_bytes(), "passthrough rewrites nothing");
    assert_eq!(
        seen.header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(seen.header("x-api-key"), None);

    let response = get(rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 200);
    assert_eq!(kenari.count(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passthrough_leaves_a_claude_style_request_alone() {
    // The same request that the claude hook set would remap and answer locally.
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url).capability().start();
    let token = rig.router.capability_token.clone().unwrap();
    let raw = r#"{"model":"claude-haiku-4-5"}"#;
    let response = post_raw(
        rig.url(),
        "/v1/messages",
        &[
            ("x-claude-code-request-class", "auxiliary"),
            ("x-kenari-capability", &token),
        ],
        raw,
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(native.seen()[0].raw, raw.as_bytes());
    assert_eq!(kenari.count(), 0);
    // /api/hello is just another path without the claude hooks.
    let hello = get(rig.url(), "/api/hello", &[("x-kenari-capability", &token)]).await;
    let _ = hello.bytes().await;
    assert_eq!(native.count(), 2);
}

// ---------------------------------------------------------------------------------
// events and trace
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_event_channel_never_blocks_the_proxy() {
    let up = upstream(|_| async { json_ok() }).await;
    // Room for one event and nobody reading.
    let rig = Setup::new(&up.url, &up.url).channel(1).start();
    within(
        10,
        "requests must not wait for a reader that never comes",
        async {
            for effort in ["low", "medium", "high", "max", "low", "high"] {
                let response = post(
                    rig.url(),
                    "/v1/messages",
                    &[],
                    json!({ "model": "kenari/glm-5-2", "output_config": { "effort": effort } }),
                )
                .await;
                assert_eq!(response.status, 200);
                let _ = response.bytes().await;
            }
        },
    )
    .await;
    // One event fits; the rest were dropped, not queued.
    assert_eq!(rig.efforts().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trace_writes_one_redacted_line_per_request_and_nothing_without_the_flag() {
    let up = upstream(|_| async {
        http::Response::builder()
            .header("x-request-id", "req-42")
            .header("x-kenari-gated-effort", "high")
            .body(full("{}"))
            .unwrap()
    })
    .await;
    let rig = Setup::new(&up.url, &up.url).trace().start();
    // A key-shaped string in the path (a harness that puts its key in a query).
    let response = post(
        rig.url(),
        "/v1/messages/kn-abcdefghijklmnop1234?api_key=kn-abcdefghijklmnop1234&foo=bar",
        &[("authorization", "Bearer kn-abcdefghijklmnop1234")],
        json!({ "model": "kenari/glm-5-2", "messages": [{ "role": "user", "content": "top secret prompt" }] }),
    )
    .await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
    let unknown = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/nope" }),
    )
    .await;
    assert_eq!(unknown.status, 400);

    let lines = rig.traces();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let first: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(first["route"], "kenari");
    assert_eq!(first["method"], "POST");
    assert_eq!(first["model"], "glm-5-2");
    assert_eq!(first["status"], 200);
    assert_eq!(first["request_id"], "req-42");
    assert_eq!(first["gated_effort"], "high");
    assert!(first["ts"].as_u64().unwrap() > 1_700_000_000_000);
    assert!(first["ms"].is_u64() && first["req_bytes"].as_u64().unwrap() > 0);
    // Neither the key, nor the prompt, nor any header or body is in the line.
    for line in &lines {
        assert!(!line.contains("abcdefghijklmnop1234"), "{line}");
        assert!(!line.contains("top secret prompt"), "{line}");
        assert!(
            !line.to_ascii_lowercase().contains("authorization"),
            "{line}"
        );
    }
    // R40: the path is recorded without its query, so a credential a harness puts in
    // `?api_key=` and every other parameter never reach the trace.
    assert_eq!(first["path"], "/v1/messages/kn-****", "{first}");
    assert!(
        !lines[0].contains("api_key") && !lines[0].contains("foo=bar"),
        "{}",
        lines[0]
    );
    let second: Value = serde_json::from_str(&lines[1]).unwrap();
    assert_eq!(
        (second["route"].as_str(), second["status"].as_u64()),
        (Some("local"), Some(400))
    );
    assert!(second["error"]
        .as_str()
        .unwrap()
        .contains("unknown or unavailable"));

    let quiet = Setup::new(&up.url, &up.url).start();
    let response = post(
        quiet.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/glm-5-2" }),
    )
    .await;
    let _ = response.bytes().await;
    assert!(
        quiet.traces().is_empty(),
        "nothing is logged without the trace flag"
    );
}

// ---------------------------------------------------------------------------------
// lifecycle
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_handle_stops_the_router() {
    // Replaces `router child exits when wrapper parent IPC closes`: there is no child
    // process, the lifetime is the handle's.
    let up = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&up.url, &up.url).start();
    let url = rig.url().to_string();
    assert_eq!(
        post(&url, "/v1/messages", &[], json!({ "model": "gpt-5" }))
            .await
            .status,
        200
    );
    drop(rig);
    let addr = url.trim_start_matches("http://").to_string();
    assert!(
        tokio::net::TcpStream::connect(&addr).await.is_err(),
        "the port must be closed once the handle is gone"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_closes_open_connections_including_a_stream_in_flight() {
    let (_up, rig) = one_upstream_rig(|_| async {
        let (tx, body) = chan_body();
        tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from_static(b"data: one\n\n"))).await;
            std::future::pending::<()>().await;
            drop(tx);
        });
        http::Response::builder().body(body).unwrap()
    })
    .await;
    let Rig {
        router,
        events: _events,
    } = rig;
    let url = router.url.clone();
    let head = post(&url, "/v1/messages", &[], json!({ "model": "gpt-5" }));
    let mut response = within(5, "response head", head).await;
    let first = within(5, "first chunk", response.body.frame())
        .await
        .unwrap()
        .unwrap();
    assert!(first.is_data());
    tokio::task::spawn_blocking(move || router.shutdown())
        .await
        .unwrap();
    let rest = within(
        5,
        "the stream must be cut by shutdown",
        response.body.collect(),
    )
    .await;
    assert!(
        rest.is_err(),
        "a stream cut by shutdown must not look finished"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_router_binds_loopback_on_an_ephemeral_port() {
    let up = upstream(|_| async { json_ok() }).await;
    let a = Setup::new(&up.url, &up.url).start();
    let b = Setup::new(&up.url, &up.url).start();
    assert!(a.url().starts_with("http://127.0.0.1:"), "{}", a.url());
    assert_ne!(a.url(), b.url());
}

// ---------------------------------------------------------------------------------
// start errors
// ---------------------------------------------------------------------------------

fn start_error(setup: Setup) -> RouterError {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| setup.try_start())) {
        Ok(Err(error)) => error,
        Ok(Ok(_)) => panic!("expected the router not to start"),
        Err(_) => panic!("start panicked"),
    }
}

#[test]
fn start_refuses_what_it_cannot_serve_with_an_error_that_says_why() {
    let base = "http://127.0.0.1:9";
    assert!(matches!(
        start_error(Setup::new(base, base).hooks("cursor", Value::Null)),
        RouterError::UnknownHooks(id) if id == "cursor"
    ));
    let error =
        start_error(Setup::new(base, base).hooks("claude", json!({ "roles": { "main": 3 } })));
    assert!(
        matches!(&error, RouterError::Config(m) if m.contains("roles.main")),
        "{error}"
    );
    let error = start_error(Setup::new(base, "http://kenari.id"));
    assert!(error.to_string().contains("unencrypted"), "{error}");
    let error = start_error(Setup::new(base, "not a url"));
    assert!(matches!(error, RouterError::Config(_)), "{error}");
    let error = start_error(Setup::new(base, base).attribution("bad name", "x"));
    assert!(error.to_string().contains("attribution header"), "{error}");
    let error = start_error(Setup::new(base, base).attribution("x-ok", "line\nbreak"));
    assert!(error.to_string().contains("attribution header"), "{error}");
}

// R39: the hint depends on what went wrong. "Nothing is blocking local connections"
// is advice for a socket that would not bind, not for a bad setting or a bad hook id.
#[test]
fn r39_router_error_hints_are_per_variant() {
    let bind = RouterError::Bind(std::io::Error::other("address in use"));
    assert!(
        bind.hint().contains("blocking local connections"),
        "{}",
        bind.hint()
    );
    let config = RouterError::Config("kenari_base: bad".into());
    let unknown = RouterError::UnknownHooks("cursor".into());
    for other in [&config, &unknown] {
        assert!(!other.hint().is_empty(), "{other}");
        assert!(
            !other.hint().contains("blocking local connections"),
            "{other}: {}",
            other.hint()
        );
    }
    assert_ne!(config.hint(), unknown.hint());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_trickling_client_is_not_cut_off_by_a_read_timeout() {
    // A harness writing a long request body slowly (a big prompt over a slow pipe)
    // must not hit a header or body timeout of the router's own making.
    let (up, rig) = one_upstream_rig(|_| async { json_ok() }).await;
    let mut socket = raw_connect(rig.url()).await;
    let body = json!({ "model": "gpt-5" }).to_string();
    socket
        .write_all(
            format!(
                "POST /v1/messages HTTP/1.1\r\nhost: {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                rig.host(),
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    for piece in body.as_bytes().chunks(4) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        socket.write_all(piece).await.unwrap();
    }
    assert!(read_status_line(&mut socket).await.contains("200"));
    assert_eq!(up.count(), 1);
}

/// Run by hand (`cargo test -p kenari-router --test transport -- --ignored`): the TLS
/// path to a real HTTPS server with the bundled roots. Offline CI has no use for it,
/// and every other test talks plain HTTP to loopback.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the network: TLS to a real server"]
async fn tls_to_a_real_https_upstream_with_the_bundled_roots() {
    let rig = Setup::new("https://kenari.id", "https://kenari.id").start();
    let response = get(rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 200);
    let body = response.json().await;
    assert!(
        body["data"]
            .as_array()
            .is_some_and(|models| !models.is_empty()),
        "{body}"
    );
}
