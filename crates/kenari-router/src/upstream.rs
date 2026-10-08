//! How the router reaches its upstreams: the bounds it puts on callers (R95) and the
//! proxy its own connections go through (R94).
//!
//! The upstream proxy follows `kenari-core`'s gateway client (ureq): the first of
//! `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (either case) that is set and not empty is the
//! proxy, `NO_PROXY` (or `no_proxy`) names the hosts that go direct, and the connection is
//! a `CONNECT` tunnel, so TLS to the gateway is the router's own handshake inside it and
//! the proxy sees ciphertext only. There is no implicit loopback exemption, as in the
//! gateway client: a gateway on `127.0.0.1` is reached through the proxy unless
//! `NO_PROXY` says otherwise. An `https://` proxy is TLS to the proxy first, verified
//! against the bundled web roots as the gateway client verifies it, with `CONNECT` inside
//! that and the gateway's own TLS inside the tunnel (R105). A proxy the router cannot use
//! (a SOCKS one) is a start error naming the variable, never its value, which may hold
//! credentials.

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
    /// `https://`: the connection to the proxy is TLS, and `CONNECT` goes inside it.
    tls: bool,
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
    /// DER certificates trusted, besides the bundled web roots, for the TLS connection to an
    /// `https://` proxy and for that connection only (R105). Empty for every launch of the
    /// product: the gateway client of `kenari-core` trusts the bundled roots alone, and the
    /// router matches it. For tests and embedders.
    proxy_roots: Vec<Vec<u8>>,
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
    let tls = match scheme.as_str() {
        "http" => false,
        "https" => true,
        "socks" | "socks4" | "socks4a" | "socks5" | "socks5h" => {
            return Err("is a SOCKS proxy, which the router cannot use")
        }
        _ => return Err("does not name an http:// or https:// proxy"),
    };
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
        None if tls => 443,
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
        tls,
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
                    "{name} {why}. Set it to http://host:port or https://host:port, or unset it for kenari"
                ))
            })?;
            return Ok(UpstreamProxy {
                endpoint: Some(endpoint),
                bypass,
                proxy_roots: Vec::new(),
            });
        }
        Ok(UpstreamProxy {
            endpoint: None,
            bypass,
            proxy_roots: Vec::new(),
        })
    }

    /// A proxy given directly, with a `NO_PROXY` list, for tests and embedders.
    pub fn through(proxy: &str, no_proxy: &str) -> Result<UpstreamProxy, RouterError> {
        let endpoint = parse_endpoint(proxy).map_err(|why| {
            RouterError::Config(format!(
                "the upstream proxy {why}. Use http://host:port or https://host:port"
            ))
        })?;
        Ok(UpstreamProxy {
            endpoint: Some(endpoint),
            bypass: no_proxy.split(',').filter_map(Bypass::parse).collect(),
            proxy_roots: Vec::new(),
        })
    }

    /// Also trust this DER certificate (a CA, or the proxy's own) for the TLS connection to
    /// an `https://` proxy (R105). It applies to that hop only: the gateway behind the
    /// tunnel is verified against the bundled web roots, as ever.
    pub fn trusting(mut self, certificate_der: &[u8]) -> UpstreamProxy {
        self.proxy_roots.push(certificate_der.to_vec());
        self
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
/// Through an `https://` proxy the stream is itself TLS to the proxy, the gateway's TLS
/// running inside it.
#[derive(Clone)]
pub(crate) struct Connector {
    http: HttpConnector,
    proxy: Arc<UpstreamProxy>,
    /// How the connection to an `https://` proxy is verified.
    proxy_tls: Option<Arc<rustls::ClientConfig>>,
}

/// The longest `CONNECT` answer head the router reads.
const MAX_CONNECT_HEAD: usize = 16 * 1024;
/// How long the tunnel may take to be set up, the proxy's own connect and TLS included.
const TUNNEL_TIMEOUT: Duration = Duration::from_secs(30);

impl Connector {
    pub fn new(proxy: UpstreamProxy) -> Connector {
        let mut http = HttpConnector::new();
        // The TLS layer above asks for https:// URIs.
        http.enforce_http(false);
        let proxy_tls = proxy
            .endpoint
            .as_ref()
            .filter(|endpoint| endpoint.tls)
            .map(|_| Arc::new(web_roots_config(&proxy.proxy_roots)));
        Connector {
            http,
            proxy: Arc::new(proxy),
            proxy_tls,
        }
    }
}

/// A TLS client configuration that trusts the bundled web roots, which is what
/// `kenari-core`'s gateway client verifies a server against, and any roots the embedder
/// added. The router's upstreams use it with none added; the connection to an `https://`
/// proxy with the embedder's.
pub(crate) fn web_roots_config(extra: &[Vec<u8>]) -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    for der in extra {
        // A certificate that does not parse is left out: the proxy it was meant for then
        // fails verification, loudly, where it is used.
        let _ = roots.add(rustls::pki_types::CertificateDer::from(der.clone()));
    }
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

/// The stream to a target: the TCP connection, or the TLS session inside which a proxy
/// reached over `https://` carries it.
pub(crate) enum Tunnel {
    Tcp(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl tokio::io::AsyncRead for Tunnel {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Tunnel::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
            Tunnel::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl tokio::io::AsyncWrite for Tunnel {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Tunnel::Tcp(stream) => Pin::new(stream).poll_write(cx, data),
            Tunnel::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, data),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Tunnel::Tcp(stream) => Pin::new(stream).poll_flush(cx),
            Tunnel::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Tunnel::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
            Tunnel::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Tunnel::Tcp(stream) => Pin::new(stream).poll_write_vectored(cx, bufs),
            Tunnel::Tls(stream) => Pin::new(stream.as_mut()).poll_write_vectored(cx, bufs),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Tunnel::Tcp(stream) => stream.is_write_vectored(),
            Tunnel::Tls(stream) => stream.is_write_vectored(),
        }
    }
}

/// What the connector hands the TLS layer above it.
pub(crate) struct Conn(TokioIo<Tunnel>);

impl hyper::rt::Read for Conn {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for Conn {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }
}

impl hyper_util::client::legacy::connect::Connection for Conn {
    fn connected(&self) -> hyper_util::client::legacy::connect::Connected {
        hyper_util::client::legacy::connect::Connected::new()
    }
}

type Connecting = Pin<Box<dyn Future<Output = Result<Conn, BoxError>> + Send>>;

impl tower_service::Service<Uri> for Connector {
    type Response = Conn;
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
        let proxy_tls = self.proxy_tls.clone();
        match route {
            None => {
                let connecting = http.call(target);
                Box::pin(async move {
                    let stream = connecting.await?;
                    Ok(Conn(TokioIo::new(Tunnel::Tcp(stream.into_inner()))))
                })
            }
            Some(endpoint) => Box::pin(async move {
                match tokio::time::timeout(
                    TUNNEL_TIMEOUT,
                    tunnel(&mut http, proxy_tls.as_ref(), &endpoint, &target),
                )
                .await
                {
                    Ok(result) => result.map(|stream| Conn(TokioIo::new(stream))),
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

/// `CONNECT target` through `endpoint` (over TLS to it when it is an `https://` proxy),
/// then the stream is the target's.
async fn tunnel(
    http: &mut HttpConnector,
    proxy_tls: Option<&Arc<rustls::ClientConfig>>,
    endpoint: &Endpoint,
    target: &Uri,
) -> Result<Tunnel, BoxError> {
    let proxy_uri: Uri = format!("http://{}/", endpoint.authority()).parse()?;
    let via = endpoint.authority();
    let host = target.host().ok_or("the upstream URL has no host")?;
    let port = target.port_u16().unwrap_or(match target.scheme_str() {
        Some("http") => 80,
        _ => 443,
    });
    let tcp = http
        .call(proxy_uri)
        .await
        .map_err(|e| format!("cannot reach the proxy {via}: {e}"))?
        .into_inner();
    let mut stream = match (endpoint.tls, proxy_tls) {
        (true, Some(config)) => {
            // The proxy is verified as a server: its certificate must chain to a trusted
            // root and name the host the proxy URL names.
            let name = rustls::pki_types::ServerName::try_from(
                endpoint.host.trim_matches(['[', ']']).to_string(),
            )
            .map_err(|_| format!("the proxy {via} has no name TLS can verify"))?;
            let tls = tokio_rustls::TlsConnector::from(Arc::clone(config))
                .connect(name, tcp)
                .await
                .map_err(|e| format!("cannot establish TLS with the proxy {via}: {e}"))?;
            Tunnel::Tls(Box::new(tls))
        }
        _ => Tunnel::Tcp(tcp),
    };
    let mut request = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(authorization) = &endpoint.authorization {
        request.push_str(&format!("Proxy-Authorization: {authorization}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("cannot send CONNECT to the proxy {via}: {e}"))?;
    stream
        .flush()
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
        Some(code) if (200..300).contains(&code) => Ok(stream),
        Some(407) => {
            let scheme = if endpoint.tls { "https" } else { "http" };
            Err(format!(
                "the proxy {via} wants credentials for the tunnel (407). Put them in the proxy URL: {scheme}://user:password@host:port"
            )
            .into())
        }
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
        let tls = parse_endpoint("https://p.example").unwrap();
        assert_eq!((tls.authority().as_str(), tls.tls), ("p.example:443", true));
        assert!(!parse_endpoint("http://p.example").unwrap().tls);
        assert!(parse_endpoint("http://p:notaport").is_err());
        assert!(parse_endpoint("http://").is_err());
    }
}
