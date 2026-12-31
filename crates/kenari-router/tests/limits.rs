//! R95: the router bounds the work a caller can make it do before it has proved who it is: a
//! finite header-read deadline, a cap on open connections, and an aggregate cap on buffered
//! request bodies. The limits are small here (`start_with`); the defaults are asserted once.

mod common;

use std::time::Duration;

use common::*;
use kenari_router::Limits;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";
const CHAT: &str = "/v1/chat/completions";

fn limits(header_ms: u64, connections: usize, buffered: usize) -> Limits {
    Limits {
        header_timeout: Duration::from_millis(header_ms),
        max_connections: connections,
        max_buffered_bytes: buffered,
    }
}

#[test]
fn the_defaults_are_ten_seconds_256_connections_and_256_mib() {
    let d = Limits::default();
    assert_eq!(d.header_timeout, Duration::from_secs(10));
    assert_eq!(d.max_connections, 256);
    assert_eq!(d.max_buffered_bytes, 256 * 1024 * 1024);
}

async fn gateway_rig(l: Limits) -> (Upstream, Rig) {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .limits(l)
        .start();
    (gateway, rig)
}

/// Whether the router has closed `stream` within `secs`: a read that ends in EOF or reset.
async fn closed_within(stream: &mut tokio::net::TcpStream, secs: u64) -> bool {
    let mut buf = [0u8; 256];
    match tokio::time::timeout(Duration::from_secs(secs), stream.read(&mut buf)).await {
        Ok(Ok(0)) | Ok(Err(_)) => true,
        Ok(Ok(_)) => false,
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------------
// header deadline
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_never_finishes_its_headers_is_closed() {
    let (gateway, rig) = gateway_rig(limits(300, 256, 1 << 20)).await;
    let mut stream = raw_connect(rig.url()).await;
    stream
        .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nx-slow: ")
        .await
        .unwrap();
    assert!(
        closed_within(&mut stream, 3).await,
        "the router held a half-sent head open"
    );
    assert_eq!(gateway.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_sends_nothing_is_closed() {
    let (_gateway, rig) = gateway_rig(limits(300, 256, 1 << 20)).await;
    let mut stream = raw_connect(rig.url()).await;
    assert!(
        closed_within(&mut stream, 3).await,
        "the router held a silent connection open"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_head_dripped_a_byte_at_a_time_is_closed_before_it_completes() {
    let (gateway, rig) = gateway_rig(limits(400, 256, 1 << 20)).await;
    let mut stream = raw_connect(rig.url()).await;
    let host = rig.host();
    let head = format!(
        "POST {CHAT} HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {STAND_IN}\r\ncontent-length: 2\r\n\r\n{{}}"
    );
    let mut closed = false;
    for byte in head.bytes() {
        if stream.write_all(&[byte]).await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        let mut peek = [0u8; 1];
        if let Ok(Ok(0)) =
            tokio::time::timeout(Duration::from_millis(1), stream.read(&mut peek)).await
        {
            closed = true;
            break;
        }
    }
    assert!(closed, "a slow head was served");
    assert_eq!(gateway.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_request_is_served_and_a_slow_upstream_is_not_cut_by_the_header_deadline() {
    let gateway = upstream(|_| async {
        // Slower than the router's header deadline: the deadline is for the caller's head.
        tokio::time::sleep(Duration::from_millis(1200)).await;
        json_ok()
    })
    .await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .limits(limits(300, 256, 1 << 20))
        .start();
    let auth = format!("Bearer {STAND_IN}");
    let response = within(
        10,
        "slow upstream",
        post(
            rig.url(),
            CHAT,
            &[("authorization", &auth)],
            json!({ "model": "glm-5-2" }),
        ),
    )
    .await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_response_that_goes_quiet_longer_than_the_deadline_is_not_cut() {
    // A model that thinks for a while between events: the deadline is for the caller's
    // request head, not for a stream the router is still sending.
    let gateway = upstream(|_| async {
        let (tx, body) = chan_body();
        tokio::spawn(async move {
            let _ = tx
                .send(Ok(bytes::Bytes::from_static(b"data: one\n\n")))
                .await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let _ = tx
                .send(Ok(bytes::Bytes::from_static(b"data: two\n\n")))
                .await;
        });
        http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(body)
            .unwrap()
    })
    .await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .limits(limits(300, 256, 1 << 20))
        .start();
    let auth = format!("Bearer {STAND_IN}");
    let response = post(
        rig.url(),
        CHAT,
        &[("authorization", &auth)],
        json!({ "model": "glm-5-2", "stream": true }),
    )
    .await;
    assert_eq!(response.status, 200);
    let text = within(10, "the whole stream", response.text()).await;
    assert!(
        text.contains("data: one") && text.contains("data: two"),
        "{text}"
    );
}

// ---------------------------------------------------------------------------------
// connection cap
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_past_the_cap_are_closed_and_a_freed_slot_is_reusable() {
    let (_gateway, rig) = gateway_rig(limits(60_000, 4, 1 << 20)).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(raw_connect(rig.url()).await);
    }
    // Let the router accept the four before the fifth knocks.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut excess = raw_connect(rig.url()).await;
    assert!(
        closed_within(&mut excess, 3).await,
        "a connection past the cap was kept"
    );
    // One goes away; the slot comes back (the router learns of the close a beat later).
    drop(held.pop());
    let mut served = false;
    for _ in 0..100 {
        if try_chat(rig.url()).await.as_deref() == Some("HTTP/1.1 200") {
            served = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(served, "the freed slot was never usable");
}

/// One request on a fresh connection by hand: the first twelve bytes of the answer, or None
/// when the router closed the connection instead.
async fn try_chat(url: &str) -> Option<String> {
    let host = url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.ok()?;
    let body = r#"{"model":"glm-5-2"}"#;
    let request = format!(
        "POST {CHAT} HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {STAND_IN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut head = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut head))
        .await
        .ok()?
        .ok()?;
    Some(String::from_utf8_lossy(&head).into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_on_a_kept_alive_connection_count_as_one_connection() {
    let (gateway, rig) = gateway_rig(limits(60_000, 1, 1 << 20)).await;
    let auth = format!("Bearer {STAND_IN}");
    let (mut sender, _conn) = connect(rig.url()).await;
    for _ in 0..3 {
        let request = http::Request::builder()
            .method("POST")
            .uri(CHAT)
            .header("host", rig.host())
            .header("authorization", &auth)
            .header("content-type", "application/json")
            .body(full(r#"{"model":"glm-5-2"}"#))
            .unwrap();
        // hyper's client refuses a request before the connection task has reported itself
        // ready again ("connection was not ready"): under load that is a race in the test,
        // not in the router. Wait for the connection, as hyper documents.
        sender.ready().await.unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.status(), 200);
        use http_body_util::BodyExt;
        let _ = response.into_body().collect().await;
    }
    assert_eq!(gateway.count(), 3);
}

// ---------------------------------------------------------------------------------
// aggregate body budget
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_body_over_the_budget_is_503_and_not_forwarded() {
    let (gateway, rig) = gateway_rig(limits(60_000, 256, 1000)).await;
    let auth = format!("Bearer {STAND_IN}");
    let big = format!(r#"{{"model":"glm-5-2","pad":"{}"}}"#, "x".repeat(2000));
    let response = post_raw(rig.url(), CHAT, &[("authorization", &auth)], &big).await;
    assert_eq!(response.status, 503);
    assert!(response.header("retry-after").is_some());
    let text = response.text().await;
    assert!(text.contains("error"), "{text}");
    assert_eq!(gateway.count(), 0);
    // A request that fits is still served.
    let response = post(
        rig.url(),
        CHAT,
        &[("authorization", &auth)],
        json!({ "model": "glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_without_a_declared_length_is_counted_as_it_arrives() {
    let (gateway, rig) = gateway_rig(limits(60_000, 256, 1000)).await;
    let mut stream = raw_connect(rig.url()).await;
    let host = rig.host();
    let head = format!(
        "POST {CHAT} HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {STAND_IN}\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let chunk = "x".repeat(400);
    let mut answer = Vec::new();
    for _ in 0..4 {
        let framed = format!("{:x}\r\n{chunk}\r\n", chunk.len());
        if stream.write_all(framed.as_bytes()).await.is_err() {
            break;
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut answer)).await;
    let text = String::from_utf8_lossy(&answer);
    assert!(text.starts_with("HTTP/1.1 503"), "{text}");
    assert_eq!(gateway.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bodies_in_flight_share_the_budget_and_give_it_back() {
    let (gateway, rig) = gateway_rig(limits(60_000, 256, 1000)).await;
    let auth = format!("Bearer {STAND_IN}");
    let body = format!(r#"{{"model":"glm-5-2","pad":"{}"}}"#, "y".repeat(500));
    // First request: declares its length, sends part of the body and waits.
    let mut first = raw_connect(rig.url()).await;
    let host = rig.host();
    let head = format!(
        "POST {CHAT} HTTP/1.1\r\nhost: {host}\r\nauthorization: {auth}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    first.write_all(head.as_bytes()).await.unwrap();
    first.write_all(&body.as_bytes()[..100]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Second request of the same size: over the budget while the first holds its share.
    let response = post_raw(rig.url(), CHAT, &[("authorization", &auth)], &body).await;
    assert_eq!(response.status, 503, "the budget was not shared");
    let _ = response.bytes().await;
    // The first finishes: served, and its share is back.
    first.write_all(&body.as_bytes()[100..]).await.unwrap();
    let mut answer = vec![0u8; 12];
    first.read_exact(&mut answer).await.unwrap();
    assert_eq!(
        &answer,
        b"HTTP/1.1 200",
        "{}",
        String::from_utf8_lossy(&answer)
    );
    drop(first);
    let mut ok = false;
    for _ in 0..50 {
        let response = post_raw(rig.url(), CHAT, &[("authorization", &auth)], &body).await;
        if response.status == 200 {
            ok = true;
            break;
        }
        let _ = response.bytes().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ok, "the budget was never given back");
    assert!(gateway.count() >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_without_the_stand_in_cannot_use_up_the_budget() {
    let (gateway, rig) = gateway_rig(limits(60_000, 256, 1000)).await;
    let big = "z".repeat(900);
    // Unauthenticated: refused before its body is counted, so the budget is untouched.
    let mut hog = raw_connect(rig.url()).await;
    let host = rig.host();
    let head = format!(
        "POST {CHAT} HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: 900\r\n\r\n"
    );
    hog.write_all(head.as_bytes()).await.unwrap();
    hog.write_all(big.as_bytes()[..10].as_ref()).await.unwrap();
    let mut answer = vec![0u8; 12];
    hog.read_exact(&mut answer).await.unwrap();
    assert_eq!(
        &answer,
        b"HTTP/1.1 401",
        "{}",
        String::from_utf8_lossy(&answer)
    );
    let auth = format!("Bearer {STAND_IN}");
    let body = format!(r#"{{"model":"glm-5-2","pad":"{}"}}"#, "w".repeat(600));
    let response = post_raw(rig.url(), CHAT, &[("authorization", &auth)], &body).await;
    assert_eq!(response.status, 200);
    assert_eq!(gateway.count(), 1);
}
