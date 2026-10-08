//! How the router reaches its upstreams: the bounds it puts on callers (R95) and the
//! proxy its own connections go through (R94).
//!
//! The upstream proxy follows `kenari-core`'s gateway client (ureq): the first of
//! `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (either case) that is set and not empty is the
//! proxy, `NO_PROXY` (or `no_proxy`) names the hosts that go direct, and the connection is
//! a `CONNECT` tunnel, so TLS to the gateway is the router's own handshake inside it and
//! the proxy sees ciphertext only. There is no implicit loopback exemption, as in the
//! gateway client: a gateway on `127.0.0.1` is reached through the proxy unless
//! `NO_PROXY` says otherwise. A proxy the router cannot use (a SOCKS or an `https://`
//! one) is a start error naming the variable, never its value, which may hold credentials.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use http::Uri;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::proxy::BoxError;
use crate::RouterError;

/// Bounds on what a caller that has not authenticated, or is slow, may hold (R95).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long a connection may take to deliver one request head, counted from when the
    /// router starts waiting for it: a connection that sends nothing, or drips its head,
    /// is closed. Hyper starts the clock again for the next request of a kept-alive
    /// connection, so an idle one is closed after the same time (a client reconnects).
    pub header_timeout: Duration,
    /// Connections open at once. One past this is closed as it is accepted.
    pub max_connections: usize,
    /// Request-body bytes buffered across all connections at once. A request that would
    /// take the total past this is answered 503 and its body is not read.
    pub max_buffered_bytes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            header_timeout: Duration::from_secs(10),
            max_connections: 256,
            max_buffered_bytes: 256 * 1024 * 1024,
        }
    }
}

/// Everything beyond the plan that shapes a router: its bounds and its upstream proxy.
#[derive(Debug, Clone)]
pub struct StartOptions {
    pub limits: Limits,
    pub proxy: UpstreamProxy,
}

impl StartOptions {
    /// The defaults and the process environment's proxy: what [`crate::start`] uses.
    pub fn from_env() -> Result<StartOptions, RouterError> {
        Ok(StartOptions {
            limits: Limits::default(),
            proxy: UpstreamProxy::from_env()?,
        })
    }
}

/// The aggregate budget for buffered request bodies (R95).
#[derive(Debug)]
pub(crate) struct Budget {
    used: std::sync::atomic::AtomicUsize,
    cap: usize,
}

impl Budget {
    pub fn new(cap: usize) -> Budget {
        Budget {
            used: std::sync::atomic::AtomicUsize::new(0),
            cap,
        }
    }

    pub fn reservation(self: &Arc<Self>) -> Reservation {
        Reservation {
            budget: Arc::clone(self),
            held: 0,
        }
    }

    #[cfg(test)]
    pub fn used(&self) -> usize {
        self.used.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Bytes taken from a [`Budget`] by one request; given back when it is dropped. It owns
/// its share of the budget, so it can travel with the body it counts, into a blocking
/// thread that outlives the request (R104).
#[derive(Debug)]
pub(crate) struct Reservation {
    budget: Arc<Budget>,
    held: usize,
}

impl Reservation {
    /// Take `n` more bytes, or none and `false` when that would pass the cap.
    pub fn grow(&mut self, n: usize) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        let mut current = self.budget.used.load(SeqCst);
        loop {
            let Some(next) = current
                .checked_add(n)
                .filter(|next| *next <= self.budget.cap)
            else {
                return false;
            };
            match self
                .budget
                .used
                .compare_exchange_weak(current, next, SeqCst, SeqCst)
            {
                Ok(_) => {
                    self.held += n;
                    return true;
                }
                Err(seen) => current = seen,
            }
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget
            .used
            .fetch_sub(self.held, std::sync::atomic::Ordering::SeqCst);
    }
}

/// One `NO_PROXY` entry, with the forms the gateway client's matcher knows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Bypass {
    All,
    Exact(String),
    /// `.example.com` and `*.example.com`: a host that ends with it.
    Suffix(String),
    /// `10.1.*` and `example.`: a host that starts with it.
    Prefix(String),
}

impl Bypass {
    fn parse(entry: &str) -> Option<Bypass> {
        let entry = entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            return None;
        }
        Some(if entry == "*" {
            Bypass::All
        } else if let Some(rest) = entry.strip_prefix('*') {
            Bypass::Suffix(rest.to_string())
        } else if entry.starts_with('.') {
            Bypass::Suffix(entry)
        } else if let Some(rest) = entry.strip_suffix('*') {
            Bypass::Prefix(rest.to_string())
        } else if entry.ends_with('.') {
            Bypass::Prefix(entry)
        } else {
            Bypass::Exact(entry.trim_matches(['[', ']']).to_string())
        })
    }

    fn matches(&self, host: &str) -> bool {
        match self {
            Bypass::All => true,
            Bypass::Exact(pattern) => pattern == host,
            Bypass::Suffix(suffix) => host.ends_with(suffix.as_str()),
            Bypass::Prefix(prefix) => host.starts_with(prefix.as_str()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Endpoint {
    /// `host` or `[v6]`, as it goes on the wire.
    host: String,
    port: u16,
    /// The value of `Proxy-Authorization`, when the URL carried credentials.
    authorization: Option<String>,
}

impl Endpoint {
    fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Credentials are never printed.
        write!(f, "Endpoint({})", self.authority())
    }
}

/// Where the router's upstream connections go (R94).
#[derive(Debug, Clone, Default)]
pub struct UpstreamProxy {
    endpoint: Option<Endpoint>,
    bypass: Vec<Bypass>,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `http://user:pass@host:port/` (the scheme optional) as an endpoint. The error says what
/// is wrong with the value without repeating any of it.
fn parse_endpoint(value: &str) -> Result<Endpoint, &'static str> {
    let value = value.trim();
    let (scheme, rest) = match value.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("http".to_string(), value),
    };
    match scheme.as_str() {
        "http" => {}
        "https" => return Err("is an https:// proxy, which the router cannot use"),
        "socks" | "socks4" | "socks4a" | "socks5" | "socks5h" => {
            return Err("is a SOCKS proxy, which the router cannot use")
        }
        _ => return Err("does not name an http:// proxy"),
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (Some(userinfo), hostport),
        None => (None, authority),
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (inside, after) = v6.split_once(']').ok_or("is not a proxy address")?;
        let port = match after.strip_prefix(':') {
            Some(port) => Some(port),
            None if after.is_empty() => None,
            None => return Err("is not a proxy address"),
        };
        (format!("[{inside}]"), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((host, port)) => (host.to_string(), Some(port)),
            None => (hostport.to_string(), None),
        }
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err("is not a proxy address");
    }
    let port = match port {
        Some(port) => port.parse::<u16>().map_err(|_| "has no valid port")?,
        None => 80,
    };
    let authorization = userinfo.map(|userinfo| {
        let (user, pass) = match userinfo.split_once(':') {
            Some((user, pass)) => (percent_decode(user), percent_decode(pass)),
            None => (percent_decode(userinfo), String::new()),
        };
        format!("Basic {}", STANDARD.encode(format!("{user}:{pass}")))
    });
    Ok(Endpoint {
        host,
        port,
        authorization,
    })
}

impl UpstreamProxy {
    /// No proxy: every connection is direct.
    pub fn none() -> UpstreamProxy {
        UpstreamProxy::default()
    }

    /// The proxy of the process environment, read the way the gateway client reads it.
    pub fn from_env() -> Result<UpstreamProxy, RouterError> {
        UpstreamProxy::from_lookup(&|name| std::env::var(name).ok())
    }

    /// [`UpstreamProxy::from_env`] over any lookup, so a test needs no process variable.
    pub fn from_lookup(
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<UpstreamProxy, RouterError> {
        const PROXY_VARS: [&str; 6] = [
            "ALL_PROXY",
            "all_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ];
        let bypass = ["NO_PROXY", "no_proxy"]
            .iter()
            .find_map(|name| lookup(name))
            .map(|list| list.split(',').filter_map(Bypass::parse).collect())
            .unwrap_or_default();
        for name in PROXY_VARS {
            let Some(value) = lookup(name).filter(|v| !v.trim().is_empty()) else {
                continue;
            };
            let endpoint = parse_endpoint(&value).map_err(|why| {
                RouterError::Config(format!(
                    "{name} {why}. Set it to http://host:port, or unset it for kenari"
                ))
            })?;
            return Ok(UpstreamProxy {
                endpoint: Some(endpoint),
                bypass,
            });
        }
        Ok(UpstreamProxy {
            endpoint: None,
            bypass,
        })
    }

    /// A proxy given directly, with a `NO_PROXY` list, for tests and embedders.
    pub fn through(proxy: &str, no_proxy: &str) -> Result<UpstreamProxy, RouterError> {
        let endpoint = parse_endpoint(proxy).map_err(|why| {
            RouterError::Config(format!("the upstream proxy {why}. Use http://host:port"))
        })?;
        Ok(UpstreamProxy {
            endpoint: Some(endpoint),
            bypass: no_proxy.split(',').filter_map(Bypass::parse).collect(),
        })
    }

    /// `host:port` of the proxy, for messages and tests. Never its credentials.
    pub fn endpoint(&self) -> Option<String> {
        self.endpoint.as_ref().map(Endpoint::authority)
    }

    /// Whether a connection to `host` goes direct although a proxy is set.
    pub fn bypasses(&self, host: &str) -> bool {
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        self.bypass.iter().any(|entry| entry.matches(&host))
    }

    fn route_for(&self, host: &str) -> Option<&Endpoint> {
        self.endpoint.as_ref().filter(|_| !self.bypasses(host))
    }
}

/// The connector under the router's TLS layer: direct, or a `CONNECT` tunnel through the
/// proxy. Whatever it returns is a byte stream to the target, and the TLS layer above it
/// does the handshake with the target's certificate, so the proxy never sees plaintext.
#[derive(Clone)]
pub(crate) struct Connector {
    http: HttpConnector,
    proxy: Arc<UpstreamProxy>,
}

/// The longest `CONNECT` answer head the router reads.
const MAX_CONNECT_HEAD: usize = 16 * 1024;
/// How long the tunnel may take to be set up, the proxy's own connect included.
const TUNNEL_TIMEOUT: Duration = Duration::from_secs(30);

impl Connector {
    pub fn new(proxy: UpstreamProxy) -> Connector {
        let mut http = HttpConnector::new();
        // The TLS layer above asks for https:// URIs.
        http.enforce_http(false);
        Connector {
            http,
            proxy: Arc::new(proxy),
        }
    }
}

type Connecting = Pin<Box<dyn Future<Output = Result<TokioIo<TcpStream>, BoxError>> + Send>>;

impl tower_service::Service<Uri> for Connector {
    type Response = TokioIo<TcpStream>;
    type Error = BoxError;
    type Future = Connecting;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, target: Uri) -> Self::Future {
        let route = target
            .host()
            .and_then(|host| self.proxy.route_for(host))
            .cloned();
        let mut http = self.http.clone();
        match route {
            None => {
                let connecting = http.call(target);
                Box::pin(async move { connecting.await.map_err(Into::into) })
            }
            Some(endpoint) => Box::pin(async move {
                match tokio::time::timeout(TUNNEL_TIMEOUT, tunnel(&mut http, &endpoint, &target))
                    .await
                {
                    Ok(result) => result,
                    Err(_) => Err(format!(
                        "the proxy {} did not open the tunnel within {} seconds",
                        endpoint.authority(),
                        TUNNEL_TIMEOUT.as_secs()
                    )
                    .into()),
                }
            }),
        }
    }
}

use tower_service::Service as _;

/// `CONNECT target` through `endpoint`, then the stream is the target's.
async fn tunnel(
    http: &mut HttpConnector,
    endpoint: &Endpoint,
    target: &Uri,
) -> Result<TokioIo<TcpStream>, BoxError> {
    let proxy_uri: Uri = format!("http://{}/", endpoint.authority()).parse()?;
    let via = endpoint.authority();
    let host = target.host().ok_or("the upstream URL has no host")?;
    let port = target.port_u16().unwrap_or(match target.scheme_str() {
        Some("http") => 80,
        _ => 443,
    });
    let stream = http
        .call(proxy_uri)
        .await
        .map_err(|e| format!("cannot reach the proxy {via}: {e}"))?;
    let mut stream = stream.into_inner();
    let mut request = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(authorization) = &endpoint.authorization {
        request.push_str(&format!("Proxy-Authorization: {authorization}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("cannot send CONNECT to the proxy {via}: {e}"))?;
    // The head, a byte at a time so nothing of the tunnel behind it is consumed.
    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_CONNECT_HEAD {
            return Err(format!("the proxy {via} sent an oversized answer to CONNECT").into());
        }
        match stream.read(&mut byte).await {
            Ok(1) => head.push(byte[0]),
            Ok(_) => return Err(format!("the proxy {via} closed the connection on CONNECT").into()),
            Err(e) => return Err(format!("the proxy {via} failed on CONNECT: {e}").into()),
        }
    }
    let status_line = String::from_utf8_lossy(&head);
    let status_line = status_line.lines().next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok());
    match status {
        Some(code) if (200..300).contains(&code) => Ok(TokioIo::new(stream)),
        Some(407) => Err(format!(
            "the proxy {via} wants credentials for the tunnel (407). Put them in the proxy URL: http://user:password@host:port"
        )
        .into()),
        Some(code) => {
            Err(format!("the proxy {via} refused the tunnel to {host}:{port} (HTTP {code})").into())
        }
        None => Err(format!("the proxy {via} did not answer CONNECT with HTTP").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_is_shared_and_given_back_on_drop() {
        let budget = Arc::new(Budget::new(100));
        let mut a = budget.reservation();
        let mut b = budget.reservation();
        assert!(a.grow(60));
        assert!(!b.grow(50), "60 + 50 passes the cap of 100");
        assert!(b.grow(40));
        assert_eq!(budget.used(), 100);
        assert!(!a.grow(1));
        drop(a);
        assert_eq!(budget.used(), 40);
        assert!(b.grow(60));
        drop(b);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_grow_that_overflows_is_refused() {
        let budget = Arc::new(Budget::new(usize::MAX));
        let mut a = budget.reservation();
        assert!(a.grow(usize::MAX));
        assert!(!a.grow(1));
    }

    #[test]
    fn proxy_urls_parse_and_never_echo_their_credentials() {
        let e = parse_endpoint("http://alice:s3cr%40t@proxy.example:3128/path").unwrap();
        assert_eq!(e.authority(), "proxy.example:3128");
        assert_eq!(e.authorization.as_deref(), Some("Basic YWxpY2U6czNjckB0"));
        assert!(!format!("{e:?}").contains("alice"));
        assert_eq!(parse_endpoint("proxy.example").unwrap().port, 80);
        assert_eq!(
            parse_endpoint("[::1]:8080").unwrap().authority(),
            "[::1]:8080"
        );
        assert!(parse_endpoint("socks5://p:1").is_err());
        assert!(parse_endpoint("https://p:1").is_err());
        assert!(parse_endpoint("http://p:notaport").is_err());
        assert!(parse_endpoint("http://").is_err());
    }
}
