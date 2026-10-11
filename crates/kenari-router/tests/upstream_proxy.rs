//! R94: the router's connection to the gateway honours `HTTPS_PROXY` / `ALL_PROXY` /
//! `NO_PROXY` the way `kenari-core`'s gateway client does: a CONNECT tunnel through the
//! proxy, the TLS handshake to the gateway done by the router inside it, so the proxy sees
//! only ciphertext and never the key. Driven with a small CONNECT proxy of the test's own.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kenari_router::{RouterError, UpstreamProxy};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";
const CHAT: &str = "/v1/chat/completions";

/// What the proxy saw: the CONNECT request head, and the bytes the client sent through the
/// tunnel afterwards.
#[derive(Default)]
struct ProxyLog {
    connects: Vec<String>,
    heads: Vec<String>,
    tunnelled: Vec<u8>,
}

enum Answer {
    /// 200, then copy bytes both ways.
    Tunnel,
    /// This status line and no tunnel.
    Refuse(&'static str),
}

struct TestProxy {
    url: String,
    log: Arc<Mutex<ProxyLog>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestProxy {
    fn connects(&self) -> Vec<String> {
        self.log.lock().unwrap().connects.clone()
    }
    fn heads(&self) -> Vec<String> {
        self.log.lock().unwrap().heads.clone()
    }
    fn tunnelled(&self) -> Vec<u8> {
        self.log.lock().unwrap().tunnelled.clone()
    }
}

async fn proxy(answer: Answer) -> TestProxy {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Arc<Mutex<ProxyLog>> = Arc::default();
    let shared = log.clone();
    let answer = Arc::new(answer);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                return;
            };
            let log = shared.clone();
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match client.read(&mut byte).await {
                        Ok(1) => head.push(byte[0]),
                        _ => return,
                    }
                }
                let text = String::from_utf8_lossy(&head).to_string();
                let first = text.lines().next().unwrap_or_default().to_string();
                {
                    let mut log = log.lock().unwrap();
                    log.connects.push(first.clone());
                    log.heads.push(text.clone());
                }
                let target = first
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                if !first.starts_with("CONNECT ") {
                    let _ = client
                        .write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n")
                        .await;
                    return;
                }
                match &*answer {
                    Answer::Refuse(status) => {
                        let _ = client
                            .write_all(
                                format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\n\r\n")
                                    .as_bytes(),
                            )
                            .await;
                    }
                    Answer::Tunnel => {
                        let Ok(mut server) = tokio::net::TcpStream::connect(&target).await else {
                            let _ = client
                                .write_all(b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n")
                                .await;
                            return;
                        };
                        let _ = client
                            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                            .await;
                        let (mut cr, mut cw) = client.split();
                        let (mut sr, mut sw) = server.split();
                        let up = async {
                            let mut buf = [0u8; 4096];
                            loop {
                                match cr.read(&mut buf).await {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => {
                                        log.lock().unwrap().tunnelled.extend_from_slice(&buf[..n]);
                                        if sw.write_all(&buf[..n]).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            let _ = sw.shutdown().await;
                        };
                        let down = async {
                            let _ = tokio::io::copy(&mut sr, &mut cw).await;
                            let _ = cw.shutdown().await;
                        };
                        tokio::join!(up, down);
                    }
                }
            });
        }
    });
    TestProxy { url, log, task }
}

fn lookup(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |name| {
        pairs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.to_string())
    }
}

async fn through(proxy_url: &str, no_proxy: &str, gateway: &str) -> Rig {
    Setup::new("http://unused.invalid", gateway)
        .stand_in(STAND_IN)
        .proxy(UpstreamProxy::through(proxy_url, no_proxy).unwrap())
        .start()
}

async fn chat(rig: &Rig) -> (u16, String) {
    let auth = format!("Bearer {STAND_IN}");
    let response = within(
        15,
        "a request through the router",
        post(
            rig.url(),
            CHAT,
            &[("authorization", &auth)],
            json!({ "model": "glm-5-2" }),
        ),
    )
    .await;
    let status = response.status.as_u16();
    (status, response.text().await)
}

// ---------------------------------------------------------------------------------
// the hop through the proxy
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_gateway_is_reached_through_a_connect_tunnel() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let gateway_authority = gateway.url.trim_start_matches("http://").to_string();
    let proxy = proxy(Answer::Tunnel).await;
    let rig = through(&proxy.url, "", &gateway.url).await;
    let (status, body) = chat(&rig).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(gateway.count(), 1);
    assert_eq!(
        gateway.seen()[0].header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(
        proxy.connects(),
        vec![format!("CONNECT {gateway_authority} HTTP/1.1")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_proxy_sends_the_gateway_connection_direct() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let proxy = proxy(Answer::Tunnel).await;
    for no_proxy in [
        "127.0.0.1",
        "localhost,127.0.0.1",
        "*",
        " 127.0.0.1 , other",
    ] {
        let rig = through(&proxy.url, no_proxy, &gateway.url).await;
        let (status, _) = chat(&rig).await;
        assert_eq!(status, 200, "{no_proxy}");
    }
    assert_eq!(gateway.count(), 4);
    assert!(
        proxy.connects().is_empty(),
        "NO_PROXY was ignored: {:?}",
        proxy.connects()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_proxy_entry_for_another_host_does_not_bypass() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let proxy = proxy(Answer::Tunnel).await;
    let rig = through(
        &proxy.url,
        ".example.com,10.0.0.1,example.org",
        &gateway.url,
    )
    .await;
    assert_eq!(chat(&rig).await.0, 200);
    assert_eq!(proxy.connects().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_credentials_go_to_the_proxy_only() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let proxy = proxy(Answer::Tunnel).await;
    let with_auth = proxy.url.replace("http://", "http://alice:s3cr%40t@");
    let rig = through(&with_auth, "", &gateway.url).await;
    assert_eq!(chat(&rig).await.0, 200);
    let head = proxy.heads()[0].clone();
    // base64("alice:s3cr@t"): the percent escape in the URL is decoded first.
    assert!(
        head.to_ascii_lowercase()
            .contains("proxy-authorization: basic ")
            && head.contains("YWxpY2U6czNjckB0"),
        "{head}"
    );
    let seen = &gateway.seen()[0];
    assert_eq!(seen.header("proxy-authorization"), None);
    assert!(!format!("{:?}", seen.headers).contains("alice"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxy_that_refuses_gives_a_502_that_names_the_proxy_and_never_the_key() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let proxy = proxy(Answer::Refuse("403 Forbidden")).await;
    let rig = Setup::new("http://unused.invalid", &gateway.url)
        .stand_in(STAND_IN)
        .proxy(UpstreamProxy::through(&proxy.url, "").unwrap())
        .trace()
        .start();
    let (status, body) = chat(&rig).await;
    assert_eq!(status, 502, "{body}");
    assert!(body.to_ascii_lowercase().contains("proxy"), "{body}");
    assert!(!body.contains(KEY) && !body.contains(STAND_IN));
    assert_eq!(gateway.count(), 0);
    let traces = rig.traces().join("\n");
    assert!(traces.to_ascii_lowercase().contains("proxy"), "{traces}");
    assert!(!traces.contains(KEY));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxy_that_is_not_there_is_a_502_not_a_hang() {
    let gateway = upstream(|_| async { json_ok() }).await;
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let rig = through(&url, "", &gateway.url).await;
    let (status, _) = chat(&rig).await;
    assert_eq!(status, 502);
    assert_eq!(gateway.count(), 0);
}

// ---------------------------------------------------------------------------------
// TLS runs inside the tunnel, end to end
// ---------------------------------------------------------------------------------

/// A gateway that is not who it says: whatever the router sends through the tunnel is
/// recorded, and nothing it answers is a TLS handshake the router can accept. The router
/// must start a TLS handshake inside the tunnel (so the proxy sees a ClientHello, not an
/// HTTP request), and must not send the request when the handshake fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_https_gateway_through_a_proxy_is_tls_inside_the_tunnel_and_never_plaintext() {
    // The "gateway": a plain TCP server that is not TLS. The router asks for https.
    let imposter = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let authority = imposter.local_addr().unwrap().to_string();
    let received = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = received.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = imposter.accept().await else {
                return;
            };
            let sink = sink.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            sink.lock().unwrap().extend_from_slice(&buf[..n]);
                            // Not a TLS server hello: a plain-text answer.
                            let _ = stream
                                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi")
                                .await;
                        }
                    }
                }
            });
        }
    });
    let proxy = proxy(Answer::Tunnel).await;
    let gateway = format!("https://{authority}");
    let rig = through(&proxy.url, "", &gateway).await;
    let (status, body) = chat(&rig).await;
    server.abort();
    assert_eq!(status, 502, "an unverifiable gateway was served: {body}");
    assert_eq!(
        proxy.connects(),
        vec![format!("CONNECT {authority} HTTP/1.1")]
    );
    let through_the_tunnel = proxy.tunnelled();
    assert!(
        through_the_tunnel.starts_with(&[0x16, 0x03]),
        "the first bytes through the tunnel are not a TLS handshake: {:?}",
        &through_the_tunnel[..through_the_tunnel.len().min(16)]
    );
    let text = String::from_utf8_lossy(&through_the_tunnel);
    assert!(
        !text.contains("POST") && !text.contains(KEY) && !text.contains("Bearer"),
        "{text}"
    );
    assert!(!String::from_utf8_lossy(&received.lock().unwrap()).contains(KEY));
}

// ---------------------------------------------------------------------------------
// reading the environment (kenari-core's rules)
// ---------------------------------------------------------------------------------

#[test]
fn the_environment_is_read_in_the_order_all_https_http_and_in_either_case() {
    type Env<'a> = &'a [(&'a str, &'a str)];
    let cases: &[(Env, Option<&str>)] = &[
        (&[], None),
        (&[("HTTPS_PROXY", "http://a:1")], Some("a:1")),
        (&[("https_proxy", "http://a:1")], Some("a:1")),
        (&[("HTTP_PROXY", "http://b:2")], Some("b:2")),
        (
            &[("HTTP_PROXY", "http://b:2"), ("HTTPS_PROXY", "http://a:1")],
            Some("a:1"),
        ),
        (
            &[("HTTPS_PROXY", "http://a:1"), ("ALL_PROXY", "http://c:3")],
            Some("c:3"),
        ),
        (&[("all_proxy", "http://c:3")], Some("c:3")),
        // A bare host:port is an HTTP proxy.
        (&[("HTTPS_PROXY", "d:4")], Some("d:4")),
        (&[("HTTPS_PROXY", "")], None),
    ];
    for (env, expected) in cases {
        let pairs: &'static [(&str, &str)] = Box::leak(env.to_vec().into_boxed_slice());
        let proxy = UpstreamProxy::from_lookup(&lookup(pairs)).unwrap();
        assert_eq!(proxy.endpoint().as_deref(), *expected, "{env:?}");
    }
}

#[test]
fn no_proxy_is_read_from_either_case_and_matches_like_the_gateway_client() {
    let env: &'static [(&str, &str)] = &[
        ("HTTPS_PROXY", "http://a:1"),
        (
            "no_proxy",
            "localhost, .internal.example, *.corp.example,10.1.2.3, exact.example",
        ),
    ];
    let proxy = UpstreamProxy::from_lookup(&lookup(env)).unwrap();
    for (host, bypass) in [
        ("localhost", true),
        ("LOCALHOST", true),
        ("10.1.2.3", true),
        ("exact.example", true),
        ("sub.exact.example", false),
        ("a.internal.example", true),
        ("internal.example", false),
        ("a.corp.example", true),
        ("kenari.id", false),
        ("127.0.0.1", false),
        ("[::1]", false),
    ] {
        assert_eq!(proxy.bypasses(host), bypass, "{host}");
    }
    let upper: &'static [(&str, &str)] = &[("ALL_PROXY", "http://a:1"), ("NO_PROXY", "*")];
    let proxy = UpstreamProxy::from_lookup(&lookup(upper)).unwrap();
    assert!(proxy.bypasses("anything.example"));
}

#[test]
fn a_proxy_the_router_cannot_use_is_a_start_error_that_names_the_variable_not_the_value() {
    for (name, value) in [
        ("HTTPS_PROXY", "socks5://user:hunter2@proxy.example:1080"),
        ("ALL_PROXY", "socks4a://user:hunter2@proxy.example:1080"),
        ("HTTPS_PROXY", "ftp://user:hunter2@proxy.example"),
        ("HTTPS_PROXY", "http://"),
    ] {
        let pairs: &'static [(&str, &str)] = Box::leak(vec![(name, value)].into_boxed_slice());
        let error = UpstreamProxy::from_lookup(&lookup(pairs)).expect_err(value);
        let text = error.to_string();
        assert!(matches!(error, RouterError::Config(_)), "{text}");
        assert!(text.contains(name), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
    }
}

#[test]
fn an_https_proxy_is_accepted_like_the_gateway_client_accepts_it() {
    // R105: kenari-core's ureq client takes `https://` proxies (TLS to the proxy, CONNECT
    // inside it); the router must start where the core client works.
    type Env<'a> = &'a [(&'a str, &'a str)];
    let cases: &[(Env, &str)] = &[
        (
            &[("HTTPS_PROXY", "https://proxy.example:8443")],
            "proxy.example:8443",
        ),
        (
            &[("https_proxy", "HTTPS://proxy.example")],
            "proxy.example:443",
        ),
        (&[("ALL_PROXY", "https://u:hunter2@[::1]:9")], "[::1]:9"),
        (
            &[("HTTP_PROXY", "https://proxy.example:1/")],
            "proxy.example:1",
        ),
    ];
    for (env, endpoint) in cases {
        let pairs: &'static [(&str, &str)] = Box::leak(env.to_vec().into_boxed_slice());
        let proxy =
            UpstreamProxy::from_lookup(&lookup(pairs)).unwrap_or_else(|e| panic!("{env:?}: {e}"));
        assert_eq!(proxy.endpoint().as_deref(), Some(*endpoint), "{env:?}");
        assert!(!format!("{proxy:?}").contains("hunter2"));
    }
    assert!(UpstreamProxy::through("https://proxy.example:8443", "").is_ok());
}

#[test]
fn through_rejects_what_the_environment_would() {
    assert!(UpstreamProxy::through("socks5://p:1", "").is_err());
    assert!(UpstreamProxy::through("not a url", "").is_err());
    assert!(UpstreamProxy::none().endpoint().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reads_the_process_environment() {
    // The one test in this binary that touches the process environment: `start` itself
    // reads HTTPS_PROXY the way the gateway client does.
    let gateway = upstream(|_| async { json_ok() }).await;
    let gateway_authority = gateway.url.trim_start_matches("http://").to_string();
    let proxy = proxy(Answer::Tunnel).await;
    // Everything else is cleared first and the variable set last: Windows environment names
    // ignore case, so removing `https_proxy` after setting `HTTPS_PROXY` removes it too.
    std::env::remove_var("NO_PROXY");
    std::env::remove_var("no_proxy");
    std::env::remove_var("ALL_PROXY");
    std::env::remove_var("all_proxy");
    std::env::remove_var("HTTP_PROXY");
    std::env::remove_var("http_proxy");
    std::env::remove_var("https_proxy");
    std::env::set_var("HTTPS_PROXY", &proxy.url);
    let spec = kenari_plan::RouterSpec::gateway(gateway.url.clone(), false);
    let (tx, _events) = std::sync::mpsc::sync_channel(16);
    let handle = kenari_router::start(&spec, Some(&api_key()), Some(STAND_IN), &[], &[], tx);
    std::env::remove_var("HTTPS_PROXY");
    let handle = handle.unwrap();
    let auth = format!("Bearer {STAND_IN}");
    let response = post(
        &handle.url,
        CHAT,
        &[("authorization", &auth)],
        json!({ "model": "glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        proxy.connects(),
        vec![format!("CONNECT {gateway_authority} HTTP/1.1")]
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
}
