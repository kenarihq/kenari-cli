//! R100 (Fable 6): `Expect: 100-continue` through the router. The router strips `expect`
//! before forwarding and relies on its HTTP server to answer the interim `100 Continue`
//! when the body is first read; under the stand-in the refusal is sent before the body is
//! read, so a client that waits for the `100` never sends a body it was not allowed to.

mod common;

use std::time::Duration;

use common::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";
const CHAT: &str = "/v1/chat/completions";

/// The bytes read from `stream` until `needle` appears or `secs` pass.
async fn read_until(stream: &mut tokio::net::TcpStream, needle: &str, secs: u64) -> String {
    let mut text = String::new();
    let mut buf = [0u8; 1024];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !text.contains(needle) {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, stream.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => text.push_str(&String::from_utf8_lossy(&buf[..n])),
            _ => break,
        }
    }
    text
}

fn head(host: &str, auth: Option<&str>, length: usize) -> String {
    let auth = auth
        .map(|a| format!("authorization: {a}\r\n"))
        .unwrap_or_default();
    format!(
        "POST {CHAT} HTTP/1.1\r\nhost: {host}\r\n{auth}content-type: application/json\r\ncontent-length: {length}\r\nexpect: 100-continue\r\n\r\n"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_authenticated_expect_request_gets_100_then_its_answer_and_expect_is_not_forwarded() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .start();
    let body = json!({ "model": "glm-5-2", "messages": [] }).to_string();
    let mut stream = raw_connect(rig.url()).await;
    let auth = format!("Bearer {STAND_IN}");
    stream
        .write_all(head(rig.host(), Some(&auth), body.len()).as_bytes())
        .await
        .unwrap();
    // The client waits for the interim answer before it sends the body.
    let interim = read_until(&mut stream, "100 Continue", 5).await;
    assert!(
        interim.starts_with("HTTP/1.1 100 Continue"),
        "no 100 Continue before the body: {interim:?}"
    );
    stream.write_all(body.as_bytes()).await.unwrap();
    let rest = read_until(&mut stream, "\"ok\":true", 5).await;
    assert!(rest.contains("HTTP/1.1 200"), "{rest:?}");
    assert_eq!(gateway.count(), 1);
    let seen = &gateway.seen()[0];
    assert_eq!(seen.header("expect"), None, "expect reached the gateway");
    assert_eq!(seen.raw, body.as_bytes());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_expect_request_is_answered_without_a_100_and_the_body_is_never_read() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .start();
    for auth in [None, Some("Bearer kenari-router-wrong")] {
        let mut stream = raw_connect(rig.url()).await;
        // A body the client would send if it were told to, and is not.
        stream
            .write_all(head(rig.host(), auth, 4096).as_bytes())
            .await
            .unwrap();
        let answer = read_until(&mut stream, "error", 5).await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{auth:?}: {answer:?}");
        assert!(
            !answer.contains("100 Continue"),
            "a refused request was told to continue: {answer:?}"
        );
    }
    assert_eq!(gateway.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expect_on_a_native_route_is_stripped_too() {
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url).start();
    let body = json!({ "model": "gpt-5-6-luna" }).to_string();
    let mut stream = raw_connect(rig.url()).await;
    stream
        .write_all(head(rig.host(), Some("Bearer native-login"), body.len()).as_bytes())
        .await
        .unwrap();
    let interim = read_until(&mut stream, "100 Continue", 5).await;
    assert!(interim.starts_with("HTTP/1.1 100 Continue"), "{interim:?}");
    stream.write_all(body.as_bytes()).await.unwrap();
    let rest = read_until(&mut stream, "\"ok\":true", 5).await;
    assert!(rest.contains("HTTP/1.1 200"), "{rest:?}");
    assert_eq!(native.seen()[0].header("expect"), None);
    assert_eq!(kenari.count(), 0);
}
