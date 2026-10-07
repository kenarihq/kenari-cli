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
//! - With `capability_token`, every request except the Claude warmup probe
//!   (`HEAD`/`GET /api/hello`) must carry `x-kenari-capability: <token>`, else 403.
//! - Unknown or unavailable `kenari/<id>` (not in the catalog) is a 400, and a
//!   Kenari request without a key is a 401, both as `{"error":{"message":...}}`.
//! - Effort pins (from `RouterSpec::hooks_config`) set `output_config.effort` on
//!   pinned Kenari models. Effort is observed, never adjusted: the router reports
//!   `(model, requested, gated, status, pinned)` through [`RouterEvent::Effort`]
//!   only when it changed for that model (`x-kenari-gated-effort` response header). The
//!   change gate and the send are one step under one lock, and `requested` and `gated`
//!   are redacted (R36, R38).
//! - The attribution header from the plan (`X-Kenari-Client`) is added to Kenari
//!   requests only.
//! - `RouterSpec::kenari_base` must be `https://`, or loopback `http://`, or any
//!   `http://` when `KENARI_ALLOW_HTTP=1` (the rule of `Gateway::parse`, R39).
//!   [`RouterError::hint`] says what to try next, per variant.
//! - `trace` writes one redacted line per request/response to the trace sink
//!   (`kenari trace`, DESIGN.md §5.5); nothing is logged otherwise. A line is JSON:
//!   `ts` (epoch ms), `route` (`kenari`, `native` or `local` for an answer the router
//!   gave itself), `method`, `path` (without its query), `model`, `status`, `ms` (to the response head),
//!   `req_bytes`, and when present `gated_effort`, `request_id` (`x-request-id`) and
//!   `error`. No header and no body is ever in it, and the whole line goes through
//!   [`kenari_core::redact::redact`].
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

pub mod claude;
mod hooks;
mod plan;
mod proxy;
mod roles;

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
use kenari_core::ModelSpec;
use kenari_plan::RouterSpec;
use tokio::net::TcpListener;

pub use hooks::{hooks_for, RouterHooks, GROK_WEB_SEARCH_TOOL};
pub use roles::Roles;

use plan::Planner;
use proxy::{State, Target, BODY_LIMIT};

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
    Ok(URL_SAFE_NO_PAD.encode(bytes))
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

/// Start the router for one launch. `catalog` is the live model list (for the
/// unknown-model check and Grok's catalog answer). `events` receives effort and
/// trace events; it must never block the proxy (use a bounded channel and drop on
/// full).
pub fn start(
    spec: &RouterSpec,
    key: Option<&ApiKey>,
    attribution: &[(String, String)],
    catalog: &[ModelSpec],
    events: SyncSender<RouterEvent>,
) -> Result<RouterHandle, RouterError> {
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
    let token = spec.capability_token.then(random_token).transpose()?;

    let planner = Arc::new(Planner {
        hooks,
        models: catalog.iter().map(|m| m.id.clone()).collect::<HashSet<_>>(),
        has_key: key.is_some(),
        has_native: native.is_some(),
    });
    let state = Arc::new(State {
        planner,
        harness: spec.hooks.to_string(),
        kenari,
        native,
        key: key.cloned(),
        attribution,
        token: token.clone(),
        events,
        trace: spec.trace,
        client: build_client(),
        body_limit: BODY_LIMIT,
        last_effort: Mutex::new(Default::default()),
    });

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<SocketAddr, std::io::Error>>();
    let (signal, stop_rx) = tokio::sync::watch::channel(false);
    let thread = std::thread::Builder::new()
        .name("kenari-router".into())
        .spawn(move || serve(state, ready_tx, stop_rx))?;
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

fn build_client() -> proxy::UpstreamClient {
    build_client_with(UPSTREAM_IDLE_TIMEOUT)
}

fn build_client_with(idle: Duration) -> proxy::UpstreamClient {
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_webpki_roots()
        .https_or_http()
        .enable_http1()
        .build();
    hyper_util::client::legacy::Client::builder(TokioExecutor::new())
        .pool_idle_timeout(idle)
        // Without a timer the pool never reaps: an idle connection stays open until
        // the next request or the peer's own timeout.
        .pool_timer(hyper_util::rt::TokioTimer::new())
        .build(https)
}

#[cfg(test)]
mod tests;

/// How long the accept loop waits after an accept error.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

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

/// The router thread: a small runtime that owns the listener and every connection.
/// Dropping the runtime on the way out closes whatever is still open.
fn serve(
    state: Arc<State>,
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
        match listener.local_addr() {
            Ok(addr) => {
                let _ = ready.send(Ok(addr));
            }
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        }
        let listener = &listener;
        accept_loop(
            move || async move { listener.accept().await.map(|(stream, _)| stream) },
            stop,
            move |stream| {
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let service = service_fn(move |req| Arc::clone(&state).handle(req));
                    let _ = http1::Builder::new()
                        .header_read_timeout(None)
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            },
        )
        .await;
    });
    // Connections are tasks on this runtime: this closes them.
    runtime.shutdown_timeout(Duration::from_secs(2));
}
