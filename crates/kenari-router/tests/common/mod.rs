//! Fake upstreams and a small HTTP client for the router tests. The router is driven
//! only through its public API (`kenari_router::start`); the two "upstreams" are
//! hyper servers in the test's own runtime, standing in for the native provider and
//! for Kenari. No dependency on kenari-fakegw.

#![allow(dead_code)]

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use kenari_core::credentials::ApiKey;
use kenari_core::ModelSpec;
use kenari_plan::RouterSpec;
use kenari_router::{RouterEvent, RouterHandle};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type Body = BoxBody<Bytes, BoxError>;

pub const KEY: &str = "kn-secret123456";

pub fn api_key() -> ApiKey {
    ApiKey::parse(KEY).unwrap()
}

pub fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into())
        .map_err(|never: Infallible| -> BoxError { match never {} })
        .boxed()
}

pub fn json_ok() -> Response<Body> {
    Response::builder()
        .header("content-type", "application/json")
        .body(full(r#"{"ok":true}"#))
        .unwrap()
}

/// A body fed from a channel: what the upstream writes is what the router sees, when
/// the test says so. An `Err` item aborts the response mid-stream.
pub struct ChanBody {
    rx: mpsc::Receiver<Result<Bytes, BoxError>>,
}

impl hyper::body::Body for ChanBody {
    type Data = Bytes;
    type Error = BoxError;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        self.rx
            .poll_recv(cx)
            .map(|item| item.map(|r| r.map(Frame::data)))
    }
}

pub fn chan_body() -> (mpsc::Sender<Result<Bytes, BoxError>>, Body) {
    let (tx, rx) = mpsc::channel(16);
    (tx, ChanBody { rx }.boxed())
}

/// One request an upstream received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: Method,
    pub uri: String,
    pub headers: HeaderMap,
    pub raw: Bytes,
}

impl Seen {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.raw)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {:?}", self.raw))
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

pub type Log = Arc<Mutex<Vec<Seen>>>;

pub struct Upstream {
    pub url: String,
    pub seen: Log,
    task: tokio::task::JoinHandle<()>,
}

impl Upstream {
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Fut = Pin<Box<dyn Future<Output = Response<Body>> + Send>>;

/// An upstream that records every request (headers and full body) and answers with
/// `handler`. The request is read before the handler runs, so `handler` sees the
/// recorded `Seen`.
pub async fn upstream<F, Fut2>(handler: F) -> Upstream
where
    F: Fn(Seen) -> Fut2 + Send + Sync + 'static,
    Fut2: Future<Output = Response<Body>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Log = Arc::default();
    let handler = Arc::new(handler);
    let log = seen.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let service = service_fn(move |req: Request<Incoming>| {
                    let handler = handler.clone();
                    let log = log.clone();
                    async move {
                        let (parts, body) = req.into_parts();
                        let raw = body
                            .collect()
                            .await
                            .map(|c| c.to_bytes())
                            .unwrap_or_default();
                        let seen = Seen {
                            method: parts.method,
                            uri: parts.uri.to_string(),
                            headers: parts.headers,
                            raw,
                        };
                        log.lock().unwrap().push(seen.clone());
                        let response: Fut = Box::pin(handler(seen));
                        Ok::<_, Infallible>(response.await)
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    Upstream {
        url: format!("http://{addr}"),
        seen,
        task,
    }
}

/// An upstream that answers every connection with fixed raw bytes, then closes. For
/// responses hyper's own server would refuse to produce (a short body).
pub async fn raw_upstream(response: &'static [u8]) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                // Read the request head, then answer and hang up.
                let mut got = Vec::new();
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = stream.write_all(response).await;
                // Hang up a beat later, so the router has flushed what it was sent
                // before it learns the body is short.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (url, task)
}

// ---------------------------------------------------------------------------------
// The router under test
// ---------------------------------------------------------------------------------

pub struct Rig {
    pub router: RouterHandle,
    pub events: Receiver<RouterEvent>,
}

pub struct Setup {
    pub native: Option<String>,
    pub kenari: String,
    pub hooks: &'static str,
    pub config: Value,
    pub key: Option<ApiKey>,
    pub models: Vec<&'static str>,
    pub capability: bool,
    /// An explicit `CallerAuth`, for the modes `capability` and `stand_in` do not pick.
    pub auth: Option<kenari_plan::CallerAuth>,
    /// The launch's stand-in: callers must present it (`CallerAuth::StandIn`).
    pub stand_in: Option<String>,
    /// The spec asks for `CallerAuth::StandIn` but `start` is given no stand-in.
    pub stand_in_value_withheld: bool,
    pub trace: bool,
    pub attribution: Vec<(String, String)>,
    pub channel: usize,
    pub limits: kenari_router::Limits,
    pub proxy: kenari_router::UpstreamProxy,
}

impl Setup {
    pub fn new(native: &str, kenari: &str) -> Setup {
        Setup {
            native: Some(native.to_string()),
            kenari: kenari.to_string(),
            hooks: "passthrough",
            config: Value::Null,
            key: Some(api_key()),
            models: vec!["glm-5-2", "gpt-5-6-luna"],
            capability: false,
            auth: None,
            stand_in: None,
            stand_in_value_withheld: false,
            trace: false,
            attribution: Vec::new(),
            channel: 256,
            limits: kenari_router::Limits::default(),
            // Never the developer's shell: a test that wants a proxy says so.
            proxy: kenari_router::UpstreamProxy::none(),
        }
    }
    pub fn limits(mut self, limits: kenari_router::Limits) -> Setup {
        self.limits = limits;
        self
    }
    pub fn proxy(mut self, proxy: kenari_router::UpstreamProxy) -> Setup {
        self.proxy = proxy;
        self
    }
    pub fn hooks(mut self, hooks: &'static str, config: Value) -> Setup {
        self.hooks = hooks;
        self.config = config;
        self
    }
    pub fn models(mut self, models: &[&'static str]) -> Setup {
        self.models = models.to_vec();
        self
    }
    pub fn no_key(mut self) -> Setup {
        self.key = None;
        self
    }
    pub fn capability(mut self) -> Setup {
        self.capability = true;
        self
    }
    /// Pick the `CallerAuth` (R93): the stand-in, when the mode wants one, is given with
    /// [`Setup::with_stand_in`], which leaves the native upstream alone.
    pub fn auth(mut self, auth: kenari_plan::CallerAuth) -> Setup {
        self.auth = Some(auth);
        self
    }
    /// The stand-in handed to `start`, for a mode that is not gateway mode.
    pub fn with_stand_in(mut self, stand_in: &str) -> Setup {
        self.stand_in = Some(stand_in.to_string());
        self
    }
    /// Gateway mode: no native upstream, callers authenticate with `stand_in`.
    pub fn stand_in(mut self, stand_in: &str) -> Setup {
        self.stand_in = Some(stand_in.to_string());
        self.native = None;
        self
    }
    pub fn trace(mut self) -> Setup {
        self.trace = true;
        self
    }
    pub fn attribution(mut self, name: &str, value: &str) -> Setup {
        self.attribution.push((name.into(), value.into()));
        self
    }
    pub fn channel(mut self, capacity: usize) -> Setup {
        self.channel = capacity;
        self
    }
    pub fn no_native(mut self) -> Setup {
        self.native = None;
        self
    }

    /// The router runs on its own thread and runtime, as it does in the product.
    pub fn start(self) -> Rig {
        self.try_start().unwrap()
    }

    pub fn try_start(self) -> Result<Rig, kenari_router::RouterError> {
        let spec = RouterSpec {
            native_base: self.native,
            kenari_base: self.kenari,
            hooks: self.hooks,
            hooks_config: self.config,
            caller_auth: if let Some(auth) = self.auth {
                auth
            } else if self.capability {
                kenari_plan::CallerAuth::Capability
            } else if self.stand_in.is_some() {
                kenari_plan::CallerAuth::StandIn
            } else {
                kenari_plan::CallerAuth::None
            },
            trace: self.trace,
        };
        let catalog: Vec<ModelSpec> = self
            .models
            .iter()
            .map(|id| serde_json::from_value(json!({ "id": id })).unwrap())
            .collect();
        let (tx, events) = sync_channel(self.channel);
        let router = kenari_router::start_with(
            &spec,
            self.key.as_ref(),
            if self.stand_in_value_withheld {
                None
            } else {
                self.stand_in.as_deref()
            },
            &self.attribution,
            &catalog,
            tx,
            kenari_router::StartOptions {
                limits: self.limits,
                proxy: self.proxy,
            },
        )?;
        Ok(Rig { router, events })
    }
}

impl Rig {
    pub fn url(&self) -> &str {
        &self.router.url
    }

    pub fn host(&self) -> &str {
        self.url().trim_start_matches("http://")
    }

    /// Effort events seen so far, after letting the proxy finish what it was doing.
    pub fn efforts(&self) -> Vec<RouterEvent> {
        self.drain()
            .into_iter()
            .filter(|e| matches!(e, RouterEvent::Effort { .. }))
            .collect()
    }

    pub fn traces(&self) -> Vec<String> {
        self.drain()
            .into_iter()
            .filter_map(|e| match e {
                RouterEvent::Trace(line) => Some(line),
                _ => None,
            })
            .collect()
    }

    fn drain(&self) -> Vec<RouterEvent> {
        // Events are sent before the response body finishes, so by the time a test
        // has read the response they are already queued.
        self.events.try_iter().collect()
    }
}

// ---------------------------------------------------------------------------------
// A client
// ---------------------------------------------------------------------------------

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Incoming,
    conn: tokio::task::JoinHandle<()>,
}

impl Resp {
    pub async fn bytes(self) -> Result<Bytes, hyper::Error> {
        Ok(self.body.collect().await?.to_bytes())
    }
    pub async fn text(self) -> String {
        String::from_utf8(self.bytes().await.unwrap().to_vec()).unwrap()
    }
    pub async fn json(self) -> Value {
        serde_json::from_slice(&self.bytes().await.unwrap()).unwrap()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
    /// Hang up: the socket is closed, whatever the response still had to send.
    pub async fn hang_up(self) {
        self.conn.abort();
        let _ = self.conn.await;
    }
}

pub async fn connect(
    url: &str,
) -> (
    hyper::client::conn::http1::SendRequest<Body>,
    tokio::task::JoinHandle<()>,
) {
    let addr: SocketAddr = url.trim_start_matches("http://").parse().unwrap();
    let stream = TcpStream::connect(addr).await.unwrap();
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    let task = tokio::spawn(async move {
        let _ = conn.await;
    });
    (sender, task)
}

pub async fn send(
    url: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Resp {
    let (mut sender, conn) = connect(url).await;
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", url.trim_start_matches("http://"));
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = sender
        .send_request(builder.body(body).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    Resp {
        status: parts.status,
        headers: parts.headers,
        body,
        conn,
    }
}

pub async fn post_raw(url: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Resp {
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    send(url, Method::POST, path, &all, full(body.to_string())).await
}

pub async fn post(url: &str, path: &str, headers: &[(&str, &str)], body: Value) -> Resp {
    post_raw(url, path, headers, &body.to_string()).await
}

pub async fn get(url: &str, path: &str, headers: &[(&str, &str)]) -> Resp {
    send(url, Method::GET, path, headers, full("")).await
}

/// Fail a test that hangs instead of hanging the run.
pub async fn within<T>(secs: u64, what: &str, fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(secs), fut)
        .await
        .unwrap_or_else(|_| panic!("timed out after {secs}s: {what}"))
}

/// A request written by hand on a raw socket, for what hyper's client will not do:
/// declare a length and never send it, or vanish half way.
pub async fn raw_connect(url: &str) -> TcpStream {
    let addr: SocketAddr = url.trim_start_matches("http://").parse().unwrap();
    TcpStream::connect(addr).await.unwrap()
}

/// Poll `cond` until it holds or panic.
pub async fn eventually(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    within(secs, what, async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}
