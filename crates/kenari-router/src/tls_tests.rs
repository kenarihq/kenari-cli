//! R105. An `https://` upstream proxy: TLS to the proxy (verified), `CONNECT` inside it, and
//! the gateway's own TLS inside the tunnel. The proxy and the gateway are real TLS servers
//! here, with certificates from a test CA that the router is told to trust for the proxy hop
//! (`UpstreamProxy::trusting`) and, for the gateway behind it, through a client the test
//! builds (the product trusts the bundled web roots for it).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use kenari_core::credentials::ApiKey;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::*;

const KEY: &str = "kn-secret123456";

/// A test CA and what it signs.
struct Pki {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl Pki {
    fn new(name: &str) -> Pki {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        Pki {
            issuer: CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap(),
        }
    }

    fn ca(&self) -> Vec<u8> {
        self.issuer.der().to_vec()
    }

    /// A TLS server configuration for a certificate naming `san`.
    fn server(&self, san: &str) -> Arc<rustls::ServerConfig> {
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::new(vec![san.to_string()]).unwrap();
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der().to_vec())],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .unwrap();
        Arc::new(config)
    }

    /// A client configuration that trusts only this CA.
    fn client(&self) -> rustls::ClientConfig {
        upstream::web_roots_config(&[self.ca()])
    }
}

/// What a gateway was asked: the URI, the `Authorization` header and the body.
type Asked = (String, Option<String>, Bytes);

/// A gateway that speaks TLS and records what it is asked.
struct Gateway {
    port: u16,
    seen: Arc<Mutex<Vec<Asked>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn gateway(config: Arc<rustls::ServerConfig>) -> Gateway {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Asked>>> = Arc::default();
    let log = Arc::clone(&seen);
    let acceptor = TlsAcceptor::from(config);
    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let service = service_fn(move |request: http::Request<hyper::body::Incoming>| {
                    let log = Arc::clone(&log);
                    async move {
                        let (parts, body) = request.into_parts();
                        let body = body.collect().await.unwrap().to_bytes();
                        let auth = parts
                            .headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        log.lock()
                            .unwrap()
                            .push((parts.uri.to_string(), auth, body));
                        Ok::<_, std::convert::Infallible>(
                            http::Response::builder()
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from_static(br#"{"ok":true}"#)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tls), service)
                    .await;
            });
        }
    });
    Gateway { port, seen, task }
}

/// What an HTTPS proxy answers to `CONNECT`.
#[derive(Clone, Copy)]
enum Answer {
    Tunnel,
    Status(u16),
}

/// A proxy that speaks TLS, then `CONNECT`: it records the heads it is sent and the bytes
/// that follow them (what the gateway's TLS session looks like from inside the proxy's).
struct Proxy {
    port: u16,
    heads: Arc<Mutex<Vec<String>>>,
    tunnelled: Arc<Mutex<Vec<u8>>>,
    handshakes_failed: Arc<Mutex<usize>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn proxy(config: Arc<rustls::ServerConfig>, answer: Answer) -> Proxy {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads: Arc<Mutex<Vec<String>>> = Arc::default();
    let tunnelled: Arc<Mutex<Vec<u8>>> = Arc::default();
    let handshakes_failed: Arc<Mutex<usize>> = Arc::default();
    let (h, t, f) = (
        Arc::clone(&heads),
        Arc::clone(&tunnelled),
        Arc::clone(&handshakes_failed),
    );
    let acceptor = TlsAcceptor::from(config);
    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let (acceptor, h, t, f) = (acceptor.clone(), h.clone(), t.clone(), f.clone());
            tokio::spawn(async move {
                let Ok(mut client) = acceptor.accept(tcp).await else {
                    *f.lock().unwrap() += 1;
                    return;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match client.read(&mut byte).await {
                        Ok(1) => head.push(byte[0]),
                        _ => return,
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let target = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_string();
                h.lock().unwrap().push(head);
                match answer {
                    Answer::Status(code) => {
                        let _ = client
                            .write_all(
                                format!("HTTP/1.1 {code} No\r\ncontent-length: 0\r\n\r\n")
                                    .as_bytes(),
                            )
                            .await;
                        let _ = client.flush().await;
                    }
                    Answer::Tunnel => {
                        let Ok(upstream) = TcpStream::connect(&target).await else {
                            return;
                        };
                        let _ = client
                            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                            .await;
                        let _ = client.flush().await;
                        let (mut client_read, mut client_write) = tokio::io::split(client);
                        let (mut up_read, mut up_write) = upstream.into_split();
                        let to_up = async {
                            let mut buf = [0u8; 4096];
                            while let Ok(n) = client_read.read(&mut buf).await {
                                if n == 0 {
                                    break;
                                }
                                t.lock().unwrap().extend_from_slice(&buf[..n]);
                                if up_write.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        };
                        let to_client = async {
                            let mut buf = [0u8; 4096];
                            while let Ok(n) = up_read.read(&mut buf).await {
                                if n == 0 || client_write.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                                let _ = client_write.flush().await;
                            }
                        };
                        tokio::join!(to_up, to_client);
                    }
                }
            });
        }
    });
    Proxy {
        port,
        heads,
        tunnelled,
        handshakes_failed,
        task,
    }
}

/// A running router whose gateway is `https://127.0.0.1:{gateway_port}` and whose upstream
/// connections go through `proxy`; the gateway behind it is verified against `gateway_ca`.
fn router(
    gateway_port: u16,
    proxy: UpstreamProxy,
    gateway_ca: &Pki,
) -> (RouterHandle, std::sync::mpsc::Receiver<RouterEvent>) {
    let (events, rx) = std::sync::mpsc::sync_channel(64);
    let spec = kenari_plan::RouterSpec {
        native_base: None,
        kenari_base: format!("https://127.0.0.1:{gateway_port}"),
        hooks: "passthrough",
        hooks_config: serde_json::Value::Null,
        caller_auth: kenari_plan::CallerAuth::None,
        trace: true,
    };
    let key = ApiKey::parse(KEY).unwrap();
    let options = StartOptions {
        limits: Limits::default(),
        proxy: proxy.clone(),
    };
    let mut state = build_state(&spec, Some(&key), None, &[], &[], events, options).unwrap();
    state.client = build_client_trusting(
        Duration::from_secs(5),
        Connector::new(proxy),
        gateway_ca.client(),
    );
    (launch(state, Limits::default()).unwrap(), rx)
}

/// One chat request through the router; its status and body.
async fn chat(router: &RouterHandle) -> (u16, String) {
    let addr: SocketAddr = router.url.trim_start_matches("http://").parse().unwrap();
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let body = r#"{"model":"glm-5-2"}"#;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: router\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), stream.read_to_end(&mut answer))
        .await
        .expect("the router answered in time")
        .unwrap();
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text[9..12].parse().unwrap();
    (status, text)
}

fn proxy_url(port: u16) -> String {
    format!("https://127.0.0.1:{port}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_an_https_proxy_is_tls_then_connect_then_the_gateways_tls_inside() {
    let pki = Pki::new("kenari test CA");
    let gateway = gateway(pki.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("127.0.0.1"), Answer::Tunnel).await;
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "")
        .unwrap()
        .trusting(&pki.ca());
    let (router, _events) = router(gateway.port, upstream, &pki);

    let (status, text) = chat(&router).await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains(r#"{"ok":true}"#), "{text}");

    // The gateway got the request, with the key, once.
    let seen = gateway.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].0, "/v1/chat/completions");
    assert_eq!(seen[0].1.as_deref(), Some(&*format!("Bearer {KEY}")));

    // The proxy was asked to CONNECT to the gateway, inside its TLS.
    let heads = proxy.heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 1, "{heads:?}");
    assert!(
        heads[0].starts_with(&format!("CONNECT 127.0.0.1:{} HTTP/1.1\r\n", gateway.port)),
        "{}",
        heads[0]
    );
    assert!(!heads[0].contains("Proxy-Authorization"), "{}", heads[0]);

    // What went through the tunnel is the gateway's TLS session: a handshake first, and
    // neither the request nor the key in the clear, even to the proxy.
    let inside = proxy.tunnelled.lock().unwrap().clone();
    assert!(
        inside.starts_with(&[0x16, 0x03]),
        "{:?}",
        &inside[..8.min(inside.len())]
    );
    let text = String::from_utf8_lossy(&inside);
    assert!(!text.contains(KEY) && !text.contains("POST") && !text.contains("Bearer"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_the_proxy_url_credentials_go_inside_the_tls_as_proxy_authorization() {
    let pki = Pki::new("kenari test CA");
    let gateway = gateway(pki.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("127.0.0.1"), Answer::Tunnel).await;
    let upstream = UpstreamProxy::through(
        &format!("https://alice:s3cret@127.0.0.1:{}", proxy.port),
        "",
    )
    .unwrap()
    .trusting(&pki.ca());
    let (router, _events) = router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 200, "{text}");
    let heads = proxy.heads.lock().unwrap().clone();
    // "alice:s3cret"
    assert!(
        heads[0].contains("Proxy-Authorization: Basic YWxpY2U6czNjcmV0\r\n"),
        "{}",
        heads[0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_a_proxy_whose_certificate_is_not_trusted_is_a_502_and_nothing_is_sent() {
    let pki = Pki::new("kenari test CA");
    let gateway = gateway(pki.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("127.0.0.1"), Answer::Tunnel).await;
    // The router is not told to trust the CA: only the bundled web roots verify the proxy.
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "").unwrap();
    let (router, events) = router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 502, "{text}");
    assert!(text.to_ascii_lowercase().contains("proxy"), "{text}");
    assert!(!text.contains(KEY), "{text}");
    assert!(
        proxy.heads.lock().unwrap().is_empty(),
        "CONNECT went to an unverified proxy"
    );
    assert!(proxy.tunnelled.lock().unwrap().is_empty());
    assert!(gateway.seen.lock().unwrap().is_empty());
    let _ = events;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_a_proxy_certificate_for_another_name_is_refused_even_from_a_trusted_ca() {
    let pki = Pki::new("kenari test CA");
    let gateway = gateway(pki.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("somebody-else.example"), Answer::Tunnel).await;
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "")
        .unwrap()
        .trusting(&pki.ca());
    let (router, _events) = router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 502, "{text}");
    assert!(proxy.heads.lock().unwrap().is_empty());
    assert!(gateway.seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_a_gateway_the_router_does_not_trust_is_refused_through_an_https_proxy_too() {
    let pki = Pki::new("kenari test CA");
    let other = Pki::new("somebody else's CA");
    // The proxy is fine; the gateway behind it presents a certificate nobody the router
    // trusts signed, so no request is sent into the tunnel.
    let gateway = gateway(other.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("127.0.0.1"), Answer::Tunnel).await;
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "")
        .unwrap()
        .trusting(&pki.ca());
    let (router, _events) = router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 502, "{text}");
    assert_eq!(proxy.heads.lock().unwrap().len(), 1);
    assert!(gateway.seen.lock().unwrap().is_empty());
    let inside = String::from_utf8_lossy(&proxy.tunnelled.lock().unwrap()).into_owned();
    assert!(!inside.contains(KEY) && !inside.contains("POST"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_a_refused_tunnel_is_a_502_whose_trace_says_why_and_asks_for_https_credentials() {
    let pki = Pki::new("kenari test CA");
    let gateway = gateway(pki.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("127.0.0.1"), Answer::Status(407)).await;
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "")
        .unwrap()
        .trusting(&pki.ca());
    let (router, events) = router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 502, "{text}");
    assert!(gateway.seen.lock().unwrap().is_empty());
    let traces: String = events
        .try_iter()
        .filter_map(|event| match event {
            RouterEvent::Trace(line) => Some(line),
            _ => None,
        })
        .collect();
    assert!(traces.contains("407"), "{traces}");
    assert!(
        traces.contains("https://user:password@host:port"),
        "{traces}"
    );
    assert!(!traces.contains(KEY));

    let proxy = self::proxy(pki.server("127.0.0.1"), Answer::Status(403)).await;
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "")
        .unwrap()
        .trusting(&pki.ca());
    let (router, events) = self::router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 502, "{text}");
    let traces: String = events
        .try_iter()
        .filter_map(|event| match event {
            RouterEvent::Trace(line) => Some(line),
            _ => None,
        })
        .collect();
    assert!(traces.contains("HTTP 403"), "{traces}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r105_no_proxy_still_sends_a_host_direct_when_the_proxy_is_https() {
    let pki = Pki::new("kenari test CA");
    let gateway = gateway(pki.server("127.0.0.1")).await;
    let proxy = proxy(pki.server("127.0.0.1"), Answer::Tunnel).await;
    let upstream = UpstreamProxy::through(&proxy_url(proxy.port), "127.0.0.1")
        .unwrap()
        .trusting(&pki.ca());
    let (router, _events) = router(gateway.port, upstream, &pki);
    let (status, text) = chat(&router).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(gateway.seen.lock().unwrap().len(), 1);
    assert!(proxy.heads.lock().unwrap().is_empty(), "the proxy was used");
    assert_eq!(*proxy.handshakes_failed.lock().unwrap(), 0);
}
