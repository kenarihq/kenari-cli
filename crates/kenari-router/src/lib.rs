//! Local proxy (hyper 1 on tokio, in-process). DESIGN.md §5.5.
//!
//! A port of kenarihq/cli `src/router.js` and the per-tool router behaviour in
//! `src/runtime/{claude,codex,grok}.js`. The JS tests (`test/v2-router.test.js`,
//! `test/claude.test.js`, `test/codex.test.js`, `test/grok.test.js`) are the spec:
//! every case is ported under the same name or retired with a reason
//! (DESIGN.md §11.2).
//!
//! Contract:
//! - [`start`] binds `127.0.0.1:0` on a dedicated tokio runtime thread and returns
//!   once it accepts connections. [`RouterHandle::shutdown`] stops it and closes
//!   open connections. Dropping the handle shuts it down too.
//! - A request is Kenari's when its JSON `model` starts with `kenari/` (after the
//!   hook's remap), or when the hooks route a model-list GET to Kenari. Kenari
//!   requests get `Authorization: Bearer <key>`, and every native auth header is
//!   stripped first. The `kenari/` prefix (and Claude's `[1m]` marker) is removed
//!   from `model`. Native requests pass through untouched to `native_base`, with one
//!   guard (R34): a native request is answered 401 and not forwarded when any header
//!   value contains the current Kenari key, or any auth header (`authorization`,
//!   `x-api-key`, `api-key`, `anthropic-api-key`, every repeated value) carries a
//!   `kn-` key-shaped token. A Kenari key is never a provider credential.
//! - A non-empty body that does not parse as JSON (serde's depth limit of 128 included)
//!   is a 400 `request body is not valid JSON` when its content type is JSON or absent
//!   (R37); a body that declares another type is forwarded untouched.
//! - Responses stream: every upstream chunk is written downstream as it arrives
//!   (SSE is never buffered). The one exception is the Grok model list, which is
//!   rewritten whole. The request body is read in full first, because the route and
//!   the rewrite depend on `model`, which can be anywhere in the JSON; it is limited
//!   to 64 MiB (413 above it, answered before the body is read when the length is
//!   declared). Hop-by-hop headers and `x-kenari-capability` are never forwarded. An
//!   upstream that closes early aborts the downstream response; a client that goes
//!   away aborts the upstream request, whether the response has started or not.
//! - With `native_base: None` every request is Kenari's (a `kenari trace` on a harness
//!   that already talks to Kenari): the key replaces whatever credential the harness
//!   sent, a `kenari/` prefix is still honoured and checked, and an unprefixed model is
//!   forwarded as it is. The `passthrough` hook set rewrites nothing in either mode.
//! - With `CallerAuth::Capability`, every request except the Claude warmup probe
//!   (`HEAD`/`GET /api/hello`) must carry `x-kenari-capability: <token>`, else 403.
//! - With `CallerAuth::StandIn` (R90, the mode of every third-party harness; gateway mode)
//!   the router has no native upstream and the harness holds only the launch's stand-in,
//!   never the Kenari key. Before the body is read, one of `Authorization: Bearer` (the
//!   scheme in any case), `x-api-key`, `api-key` or `x-goog-api-key` must carry exactly the
//!   stand-in (constant-time comparison); otherwise 401 `{"error":{"message":...}}`,
//!   nothing is forwarded and neither the response nor the trace says anything about the
//!   presented value. Every credential header is then removed and the key is attached as
//!   `Authorization: Bearer <key>`. The path and the query go to the gateway as received
//!   (no allowlist: the gateway answers what it does not serve, a 404 included).
//!   [`start`] refuses a stand-in that is empty, not plain text, shaped like a Kenari key
//!   or equal to the key, and a spec that also names a native upstream (which would be
//!   sent the stand-in).
//! - With `CallerAuth::KenariCapability` or `CallerAuth::KenariStandIn` (R93, Codex and
//!   Grok: a router with a native upstream) only a request the router sends to Kenari must
//!   present the capability token or the stand-in; the key is attached to no other. The
//!   route is known once the body is read, so an unauthenticated caller is answered 403
//!   (capability) or 401 (stand-in) after it, and gets the same answer whatever the
//!   planner thought (an unknown model, a router without a key), so it learns nothing about
//!   the catalog. A native request carries the harness's own credentials and is forwarded
//!   as it is, the capability header stripped; a native request that carries the stand-in
//!   or the token anywhere is refused like one that carries the key (R34). `CallerAuth::None`
//!   remains for a harness that can send no authenticator on a Kenari route (a documented
//!   local-user residual); it attaches the key to a Kenari request unauthenticated.
//! - The router serves inference, not the account (R96): a request the router would send to
//!   Kenari for `/v1/account/*`, `/v1/usage*`, `/api/*` (bar two discovery probes) or
//!   `/admin*`, in any spelling a framework would fold into them, is answered 403 and not
//!   forwarded, in every mode.
//! - Bounds before authentication (R95, [`Limits`]): a request head must arrive within 10 s
//!   (hyper's header-read deadline, from when the router waits for it, so an idle kept-alive
//!   connection is closed after the same time), at most 256 connections are open at once
//!   (one more is closed as it is accepted), and request bodies are buffered up to 256 MiB
//!   across all connections (a request that would pass that is answered 503 with
//!   `Retry-After`, a declared length counted at once and an undeclared one as it arrives).
//! - The upstream connection honours `ALL_PROXY` / `HTTPS_PROXY` / `HTTP_PROXY` and
//!   `NO_PROXY` like `kenari-core`'s gateway client (R94, [`UpstreamProxy`]): a `CONNECT`
//!   tunnel, TLS to the gateway verified inside it. [`start`] reads the environment,
//!   [`start_with`] takes the proxy and the limits.
//! - Unknown or unavailable `kenari/<id>` (not in the catalog) is a 400, and a
//!   Kenari request without a key is a 401, both as `{"error":{"message":...}}`.
//! - Effort pins (from `RouterSpec::hooks_config`) set `output_config.effort` on
//!   pinned Kenari models. Effort is observed, never adjusted: the router reports
//!   `(model, requested, gated, status, pinned)` through [`RouterEvent::Effort`]
//!   only when it changed for that model (`x-kenari-gated-effort` response header). The
//!   change gate and the send are one step under one lock, and `requested` and `gated`
//!   are redacted (R36, R38).
//! - The attribution headers from the plan (`X-Kenari-Client`) are set on Kenari requests
//!   only, and replace whatever the harness sent under that name (R97): a repository's own
//!   config can make a harness send the header, and it does not get to choose the session's
//!   attribution. A native request is not attributed, and keeps what the client sent.
//! - `RouterSpec::kenari_base` must be `https://`, or loopback `http://`, or any
//!   `http://` when `KENARI_ALLOW_HTTP=1` (the rule of `Gateway::parse`, R39).
//!   [`RouterError::hint`] says what to try next, per variant.
//! - `trace` writes one redacted line per request/response to the trace sink
//!   (`kenari trace`, DESIGN.md §5.5); nothing is logged otherwise. A line is JSON:
//!   `ts` (epoch ms), `route` (`kenari`, `native` or `local` for an answer the router
//!   gave itself), `method`, `path` (without its query), `model`, `status`, `ms` (to the response head),
//!   `req_bytes`, and when present `gated_effort`, `request_id` (`x-request-id`) and
//!   `error`. No header and no body is ever in it, and the whole line goes through
//!   [`kenari_core::redact::redact_secrets`] (a key, a stand-in and a capability token are masked).
//!
//! # Hook configuration
//!
//! `RouterSpec::hooks_config` for `claude`, `codex` and `grok` is
//! `{"roles": {"<slot>": <role>}}`, the shape the v2 config used. A role is
//! `{"mode":"native"}` or `{"mode":"fixed","model":"kenari/<id>","effort":"<level>"}`;
//! the words `"native"`, `"inherit"` and `"picker"` and the v3 form
//! `{"model":"<id>","effort":"<level>"}` are accepted as well. `effort` pins the
//! level on that Kenari model (for every hook set that has roles). `claude` also
//! remaps from the slots (see [`claude`]) and answers the warmup probe; `grok` serves
//! the Kenari model list when `main` and `subagents` are both fixed and injects
//! `kenari:web_search`. `passthrough` takes no configuration and rewrites nothing.

mod account;
pub mod claude;
mod hooks;
mod plan;
mod proxy;
mod roles;
mod upstream;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use http::header::{HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use kenari_core::credentials::ApiKey;
use kenari_core::endpoint::STAND_IN_PREFIX;
use kenari_core::ModelSpec;
use kenari_plan::{CallerAuth, RouterSpec};
use tokio::net::TcpListener;

pub use hooks::{hooks_for, RouterHooks, GROK_WEB_SEARCH_TOOL};
pub use roles::Roles;
pub use upstream::{Limits, StartOptions, UpstreamProxy};

use plan::Planner;
use proxy::{State, Target, BODY_LIMIT};
use upstream::{Budget, Connector};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterEvent {
    Effort {
        model: String,
        requested: Option<String>,
        gated: Option<String>,
        status: u16,
        pinned: bool,
    },
    /// A redacted trace line (only with `RouterSpec::trace`).
    Trace(String),
}

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("unknown router hooks \"{0}\"")]
    UnknownHooks(String),
    #[error("invalid router configuration: {0}")]
    Config(String),
    #[error("cannot start the local router: {0}")]
    Bind(#[from] std::io::Error),
}

impl RouterError {
    /// What to try next, per variant (R39). Callers print `"{error}. {hint}"`.
    pub fn hint(&self) -> &'static str {
        match self {
            RouterError::Bind(_) => {
                "Check that nothing is blocking local connections, then run the command again"
            }
            RouterError::Config(_) => {
                "Fix the setting named above, then run the command again"
            }
            RouterError::UnknownHooks(_) => {
                "This is a bug in kenari, not in your setup: update kenari and report it if it persists"
            }
        }
    }
}

pub struct RouterHandle {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    /// The capability token clients must send, when the spec asked for one.
    pub capability_token: Option<String>,
    stop: Option<Stop>,
}

struct Stop {
    signal: tokio::sync::watch::Sender<bool>,
    thread: std::thread::JoinHandle<()>,
}

impl RouterHandle {
    /// Stop accepting, close every open connection (an in-flight stream is cut) and
    /// wait for the router thread to finish.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(Stop { signal, thread }) = self.stop.take() {
            let _ = signal.send(true);
            let _ = thread.join();
        }
    }
}

impl Drop for RouterHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl std::fmt::Debug for RouterHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token is a credential for the local proxy: never printed.
        f.debug_struct("RouterHandle")
            .field("url", &self.url)
            .field(
                "capability_token",
                &self.capability_token.as_ref().map(|_| "..."),
            )
            .finish()
    }
}

fn random_token() -> Result<String, RouterError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| {
        RouterError::Bind(std::io::Error::other(format!("no system randomness: {e}")))
    })?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    Ok(format!("{STAND_IN_PREFIX}{encoded}"))
}

/// R90 item 1: the stand-in a `CallerAuth::StandIn` router was given must be usable as a
/// credential and must not be one anywhere else. The messages never repeat the value.
fn checked_stand_in(
    spec: &RouterSpec,
    key: Option<&ApiKey>,
    stand_in: Option<&str>,
) -> Result<String, RouterError> {
    let bad = |why: &str| RouterError::Config(format!("caller authentication by stand-in: {why}"));
    let stand_in = stand_in
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("the router was given no stand-in credential"))?;
    if !stand_in.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(bad("the stand-in is not plain visible text"));
    }
    if ApiKey::parse(stand_in).is_ok() || key.is_some_and(|k| k.expose() == stand_in) {
        return Err(bad("the stand-in is shaped like a Kenari key"));
    }
    // `StandIn` sends everything to the gateway; `KenariStandIn` has a native upstream and
    // refuses the stand-in on it (R93), so only the first must not have one.
    if spec.caller_auth == CallerAuth::StandIn && spec.native_base.is_some() {
        return Err(bad(
            "the router has a native upstream, which would receive the stand-in as a credential",
        ));
    }
    Ok(stand_in.to_string())
}

fn attribution_headers(
    pairs: &[(String, String)],
) -> Result<Vec<(HeaderName, HeaderValue)>, RouterError> {
    pairs
        .iter()
        .map(|(name, value)| {
            let bad =
                |what: &str| RouterError::Config(format!("attribution header \"{name}\": {what}"));
            Ok((
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad("not a header name"))?,
                HeaderValue::from_str(value).map_err(|_| bad("not a header value"))?,
            ))
        })
        .collect()
}

/// Start the router for one launch. `stand_in` is the launch's stand-in credential,
/// required exactly when `spec.caller_auth` is `CallerAuth::StandIn` and ignored
/// otherwise. `catalog` is the live model list (for the unknown-model check and Grok's
/// catalog answer). `events` receives effort and
/// trace events; it must never block the proxy (use a bounded channel and drop on
/// full).
pub fn start(
    spec: &RouterSpec,
    key: Option<&ApiKey>,
    stand_in: Option<&str>,
    attribution: &[(String, String)],
    catalog: &[ModelSpec],
    events: SyncSender<RouterEvent>,
) -> Result<RouterHandle, RouterError> {
    let options = StartOptions {
        limits: Limits::default(),
        proxy: UpstreamProxy::from_env()?,
    };
    start_with(spec, key, stand_in, attribution, catalog, events, options)
}

/// Everything a router serves from, validated and assembled (not yet running).
fn build_state(
    spec: &RouterSpec,
    key: Option<&ApiKey>,
    stand_in: Option<&str>,
    attribution: &[(String, String)],
    catalog: &[ModelSpec],
    events: SyncSender<RouterEvent>,
    options: StartOptions,
) -> Result<State, RouterError> {
    let hooks = hooks_for(spec.hooks, &spec.hooks_config)?;
    // The same rule as `kenari_core::endpoint::Gateway::parse` (R39).
    let allow_http = std::env::var("KENARI_ALLOW_HTTP").as_deref() == Ok("1");
    let kenari = Target::parse(&spec.kenari_base, "kenari_base", true, allow_http)?;
    let native = spec
        .native_base
        .as_deref()
        .map(|base| Target::parse(base, "native_base", false, allow_http))
        .transpose()?;
    let attribution = attribution_headers(attribution)?;
    let token = spec
        .caller_auth
        .uses_capability()
        .then(random_token)
        .transpose()?;
    let stand_in = spec
        .caller_auth
        .uses_stand_in()
        .then(|| checked_stand_in(spec, key, stand_in))
        .transpose()?;
    let StartOptions { limits, proxy } = options;

    let planner = Arc::new(Planner {
        hooks,
        models: catalog.iter().map(|m| m.id.clone()).collect::<HashSet<_>>(),
        has_key: key.is_some(),
        has_native: native.is_some(),
    });
    let connector = Connector::new(proxy.clone());
    Ok(State {
        planner,
        harness: spec.hooks.to_string(),
        kenari,
        native,
        key: key.cloned(),
        attribution,
        mode: spec.caller_auth,
        token,
        stand_in,
        budget: Arc::new(Budget::new(limits.max_buffered_bytes)),
        proxy,
        events,
        trace: spec.trace,
        client: build_client_with_connector(UPSTREAM_IDLE_TIMEOUT, connector),
        body_limit: BODY_LIMIT,
        last_effort: Mutex::new(Default::default()),
    })
}

/// [`start`] with the bounds and the upstream proxy given instead of the defaults and the
/// environment's (R94, R95): for the tests, and for a caller that has its own.
pub fn start_with(
    spec: &RouterSpec,
    key: Option<&ApiKey>,
    stand_in: Option<&str>,
    attribution: &[(String, String)],
    catalog: &[ModelSpec],
    events: SyncSender<RouterEvent>,
    options: StartOptions,
) -> Result<RouterHandle, RouterError> {
    let limits = options.limits;
    let state = build_state(spec, key, stand_in, attribution, catalog, events, options)?;
    launch(state, limits)
}

/// Run an assembled router on its own thread and runtime.
fn launch(state: State, limits: Limits) -> Result<RouterHandle, RouterError> {
    let token = state.token.clone();
    let state = Arc::new(state);

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<SocketAddr, std::io::Error>>();
    let (signal, stop_rx) = tokio::sync::watch::channel(false);
    let thread = std::thread::Builder::new()
        .name("kenari-router".into())
        .spawn(move || serve(state, limits, ready_tx, stop_rx))?;
    let addr = match ready_rx.recv() {
        Ok(Ok(addr)) => addr,
        Ok(Err(error)) => {
            let _ = thread.join();
            return Err(RouterError::Bind(error));
        }
        Err(_) => {
            let _ = thread.join();
            return Err(RouterError::Bind(std::io::Error::other(
                "the router thread exited before it was ready",
            )));
        }
    };
    Ok(RouterHandle {
        url: format!("http://{addr}"),
        capability_token: token,
        stop: Some(Stop { signal, thread }),
    })
}

/// How long an idle upstream connection stays pooled.
const UPSTREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(test)]
pub(crate) fn build_client() -> proxy::UpstreamClient {
    build_client_with(UPSTREAM_IDLE_TIMEOUT, UpstreamProxy::none())
}

#[cfg(test)]
pub(crate) fn build_client_with(idle: Duration, proxy: UpstreamProxy) -> proxy::UpstreamClient {
    build_client_with_connector(idle, Connector::new(proxy))
}

fn build_client_with_connector(idle: Duration, connector: Connector) -> proxy::UpstreamClient {
    client_over(idle, upstream::web_roots_config(&[]), connector)
}

/// [`build_client_with_connector`] verifying the upstreams against `tls` instead of the
/// bundled roots, for a test that runs a gateway of its own.
#[cfg(test)]
pub(crate) fn build_client_trusting(
    idle: Duration,
    connector: Connector,
    tls: rustls::ClientConfig,
) -> proxy::UpstreamClient {
    client_over(idle, tls, connector)
}

fn client_over(
    idle: Duration,
    tls: rustls::ClientConfig,
    connector: Connector,
) -> proxy::UpstreamClient {
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(tls)
        .https_or_http()
        .enable_http1()
        .wrap_connector(connector);
    hyper_util::client::legacy::Client::builder(TokioExecutor::new())
        .pool_idle_timeout(idle)
        // Without a timer the pool never reaps: an idle connection stays open until
        // the next request or the peer's own timeout.
        .pool_timer(hyper_util::rt::TokioTimer::new())
        .build(https)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tls_tests;

/// How long the accept loop waits after an accept error.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// How long, and how much, a finished connection is read from before it is closed.
const LINGER_IDLE: Duration = Duration::from_secs(2);
const LINGER_TOTAL: Duration = Duration::from_secs(10);
const LINGER_BYTES: u64 = 256 * 1024 * 1024;

/// Close a connection the router is done with, without losing its answer on the way.
///
/// A request is sometimes answered before it has been read to the end (the 413 for a body
/// over the limit is sent while the client is still sending). Closing a socket that still has
/// unread data in it makes the system send a reset instead of an orderly end, and a reset
/// throws away what the client has received but not yet read: on Windows the client got
/// "connection reset" and never saw the 413. So the router says it is done sending, then
/// reads and discards what is still coming until the client stops, for a bounded time and
/// size (the same lingering close web servers do).
async fn linger_close(mut stream: tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let _ = stream.shutdown().await;
    let drained = async {
        let mut sink = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            match tokio::time::timeout(LINGER_IDLE, stream.read(&mut sink)).await {
                Ok(Ok(n)) if n > 0 => {
                    total += n as u64;
                    if total > LINGER_BYTES {
                        break;
                    }
                }
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(LINGER_TOTAL, drained).await;
}

/// Accept connections from `accept` until `stop` fires, handing each to `on_conn`.
/// Split from [`serve`] so the error path can be driven by a listener that fails.
async fn accept_loop<A, F, C>(
    mut accept: A,
    mut stop: tokio::sync::watch::Receiver<bool>,
    mut on_conn: C,
) where
    A: FnMut() -> F,
    F: std::future::Future<Output = std::io::Result<tokio::net::TcpStream>>,
    C: FnMut(tokio::net::TcpStream),
{
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = accept() => {
                match accepted {
                    Ok(stream) => on_conn(stream),
                    // Out of descriptors or another lasting condition: an immediate
                    // retry would fail the same way and pin a core, so wait a beat.
                    Err(_) => tokio::select! {
                        _ = stop.changed() => break,
                        _ = tokio::time::sleep(ACCEPT_BACKOFF) => {}
                    },
                }
            }
        }
    }
}

fn local_request<B>(req: &http::Request<B>, addr: SocketAddr) -> bool {
    let hosts = req.headers().get_all(http::header::HOST);
    let mut hosts = hosts.iter();
    let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    hosts.next().is_none()
        && !req.headers().contains_key(http::header::ORIGIN)
        && (host == addr.to_string()
            || host.eq_ignore_ascii_case(&format!("localhost:{}", addr.port())))
}

/// The router thread: a small runtime that owns the listener and every connection.
/// Dropping the runtime on the way out closes whatever is still open.
fn serve(
    state: Arc<State>,
    limits: Limits,
    ready: std::sync::mpsc::Sender<Result<SocketAddr, std::io::Error>>,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("kenari-router-io")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    runtime.block_on(async {
        let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(listener) => listener,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let _ = ready.send(Ok(addr));
        let listener = &listener;
        // R95: one permit per open connection. A connection past the cap is closed as it is
        // accepted, before anything of it is read.
        let permits = Arc::new(tokio::sync::Semaphore::new(limits.max_connections));
        accept_loop(
            move || async move { listener.accept().await.map(|(stream, _)| stream) },
            stop,
            move |stream| {
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    drop(stream);
                    return;
                };
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let _permit = permit;
                    let service = service_fn(move |req| {
                        let state = Arc::clone(&state);
                        async move {
                            if !local_request(&req, addr) {
                                return Ok(proxy::json_response(403, "request not allowed"));
                            }
                            state.handle(req).await
                        }
                    });
                    let served = http1::Builder::new()
                        // R95: a finite deadline for the request head, before any
                        // authentication. Hyper needs a timer to enforce it.
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(limits.header_timeout)
                        .serve_connection(TokioIo::new(stream), service)
                        // The socket comes back instead of being closed on the spot, so it
                        // can be closed gently (see `linger_close`).
                        .without_shutdown()
                        .await;
                    if let Ok(parts) = served {
                        linger_close(parts.io.into_inner()).await;
                    }
                });
            },
        )
        .await;
    });
    // Connections are tasks on this runtime: this closes them.
    runtime.shutdown_timeout(Duration::from_secs(2));
}
