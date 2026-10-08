//! The request handler: auth and capability checks, body limit, forwarding, response
//! streaming, effort observation and trace lines. A port of the `http.createServer`
//! callback in `router.js`.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::header::{self, HeaderName, HeaderValue};
use http::uri::{Authority, Scheme};
use http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use kenari_core::credentials::ApiKey;
use serde_json::{json, Value};

use crate::plan::{prefix_kenari_catalog, Forward, Planner, Reject};
use crate::{RouterError, RouterEvent};

pub(crate) type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type RespBody = BoxBody<Bytes, BoxError>;
pub(crate) type UpstreamClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// Request bodies above this are refused with 413 (`bodyLimit` in the Node CLI).
pub(crate) const BODY_LIMIT: usize = 64 * 1024 * 1024;
/// A planned body above this is parsed and rewritten off the async workers.
const BLOCKING_PLAN_BYTES: usize = 1024 * 1024;
const CAPABILITY_HEADER: &str = "x-kenari-capability";

/// Never forwarded to either upstream. `host` and `content-length` are rebuilt, the
/// rest is hop-by-hop. `accept-encoding` goes so a body the router rewrites (the
/// catalog) is never compressed. `expect` is answered by the router's own server.
const REQUEST_STRIP: &[&str] = &[
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "accept-encoding",
    "proxy-authorization",
    "proxy-authenticate",
    "te",
    "trailer",
    "upgrade",
    "keep-alive",
    "proxy-connection",
    "expect",
    CAPABILITY_HEADER,
];
const RESPONSE_STRIP: &[&str] = &[
    "connection",
    "content-length",
    "transfer-encoding",
    "proxy-authenticate",
    "te",
    "trailer",
    "upgrade",
    "keep-alive",
    "proxy-connection",
];
/// Whatever the harness authenticates to its own provider with. Gone on Kenari's route.
const NATIVE_AUTH_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "api-key",
    "anthropic-api-key",
    "x-goog-api-key",
];
/// The headers a launch's stand-in is accepted in (R90): `Authorization: Bearer`, then
/// the three API-key names the SDKs use.
const STAND_IN_KEY_HEADERS: &[&str] = &["x-api-key", "api-key", "x-goog-api-key"];

/// Where one side of the router sends requests.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    scheme: Scheme,
    authority: Authority,
    /// No trailing slash; may be empty.
    base_path: String,
}

impl Target {
    /// `secret` is true for the gateway, which gets the Kenari key: plain HTTP is
    /// accepted for loopback only (a local dev gateway and the tests), or anywhere with
    /// `allow_http`, which is `KENARI_ALLOW_HTTP=1` and the same rule as
    /// `kenari_core::endpoint::Gateway::parse` (R39).
    pub fn parse(
        raw: &str,
        what: &str,
        secret: bool,
        allow_http: bool,
    ) -> Result<Target, RouterError> {
        let bad = |why: &str| RouterError::Config(format!("{what} \"{raw}\": {why}"));
        let uri: Uri = raw.parse().map_err(|_| bad("not a URL"))?;
        let scheme = uri
            .scheme()
            .cloned()
            .ok_or_else(|| bad("missing http:// or https://"))?;
        if scheme != Scheme::HTTP && scheme != Scheme::HTTPS {
            return Err(bad("only http and https are supported"));
        }
        let authority = uri
            .authority()
            .cloned()
            .ok_or_else(|| bad("missing host"))?;
        if uri.query().is_some() {
            return Err(bad("must not have a query"));
        }
        if secret && scheme == Scheme::HTTP && !allow_http && !is_loopback(authority.host()) {
            return Err(bad(
                "the Kenari key would travel unencrypted; use https. Set KENARI_ALLOW_HTTP=1 only for local development",
            ));
        }
        Ok(Target {
            scheme,
            authority,
            base_path: uri.path().trim_end_matches('/').to_string(),
        })
    }

    fn uri(&self, request_path: &str) -> Result<Uri, http::Error> {
        Uri::builder()
            .scheme(self.scheme.clone())
            .authority(self.authority.clone())
            .path_and_query(format!("{}{}", self.base_path, request_path))
            .build()
    }
}

fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The last effort record per model: `(requested, gated, status)`.
type EffortKey = (Option<String>, Option<String>, u16);

pub(crate) struct State {
    pub planner: Arc<Planner>,
    /// The hook set's id (`claude`, `codex`, `grok`, `passthrough`): what messages call
    /// the harness this router serves.
    pub harness: String,
    pub kenari: Target,
    pub native: Option<Target>,
    pub key: Option<ApiKey>,
    pub attribution: Vec<(HeaderName, HeaderValue)>,
    pub token: Option<String>,
    /// The launch's stand-in, when callers must present it (`CallerAuth::StandIn`).
    pub stand_in: Option<String>,
    pub events: SyncSender<RouterEvent>,
    pub trace: bool,
    pub client: UpstreamClient,
    pub body_limit: usize,
    /// Keyed by model, not one shared key. Claude Code alternates slots inside a
    /// session, sonnet for the work and haiku for background tasks, so a single key
    /// would see every alternation as a change and report on every request for the
    /// whole session.
    pub last_effort: Mutex<HashMap<String, EffortKey>>,
}

/// What a trace line says about the request, filled in as the request is handled.
struct Ctx {
    started: Instant,
    method: Method,
    path: String,
    req_bytes: usize,
    model: Option<String>,
}

pub(crate) fn json_response(status: u16, message: &str) -> Response<RespBody> {
    let body = format!("{}\n", json!({ "error": { "message": message } }));
    let mut response = Response::new(full(Bytes::from(body)));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn full(bytes: Bytes) -> RespBody {
    Full::new(bytes)
        .map_err(|never: Infallible| -> BoxError { match never {} })
        .boxed()
}

fn empty() -> RespBody {
    full(Bytes::new())
}

/// Constant-time in the length of `secret`, so a local process cannot recover it one byte
/// at a time from how long a refusal takes: every byte of the secret is compared, the
/// lengths are folded into the same difference, and nothing returns early.
fn secret_eq(given: &[u8], secret: &[u8]) -> bool {
    let mut diff = given.len() ^ secret.len();
    for (i, byte) in secret.iter().enumerate() {
        diff |= usize::from(given.get(i).copied().unwrap_or(0) ^ byte);
    }
    std::hint::black_box(diff) == 0
}

fn token_matches(given: Option<&HeaderValue>, token: &str) -> bool {
    given.is_some_and(|given| secret_eq(given.as_bytes(), token.as_bytes()))
}

/// The token of an `Authorization: Bearer <token>` value, the scheme in any case.
fn bearer_token(value: &HeaderValue) -> Option<&[u8]> {
    let bytes = value.as_bytes();
    let space = bytes.iter().position(|b| *b == b' ')?;
    if !bytes[..space].eq_ignore_ascii_case(b"bearer") {
        return None;
    }
    let rest = &bytes[space..];
    let start = rest.iter().position(|b| *b != b' ').unwrap_or(rest.len());
    Some(&rest[start..])
}

/// Whether one of the four credential headers carries exactly `stand_in` (R90). Every
/// value of every header is compared, with `|=` and no early exit.
fn presents_stand_in(headers: &HeaderMap, stand_in: &str) -> bool {
    let secret = stand_in.as_bytes();
    let mut found = false;
    for value in headers.get_all(header::AUTHORIZATION) {
        found |= bearer_token(value).is_some_and(|token| secret_eq(token, secret));
    }
    for name in STAND_IN_KEY_HEADERS {
        for value in headers.get_all(*name) {
            found |= secret_eq(value.as_bytes(), secret);
        }
    }
    found
}

/// `headers` minus `strip` and whatever its own `Connection` header names.
fn safe_headers(headers: &HeaderMap, strip: &[&str]) -> HeaderMap {
    let mut dynamic: Vec<String> = Vec::new();
    for value in headers.get_all(header::CONNECTION) {
        if let Ok(text) = value.to_str() {
            dynamic.extend(
                text.split(',')
                    .map(|token| token.trim().to_ascii_lowercase())
                    .filter(|token| !token.is_empty()),
            );
        }
    }
    let mut out = HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        let lower = name.as_str();
        if strip.contains(&lower) || dynamic.iter().any(|token| token == lower) {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    out
}

fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// Whether `value` holds a token shaped like a Kenari key (`kn-` and 8 or more key
/// characters). A token is a run of key characters, so `kn-` inside a longer provider
/// credential (`sk-proj-ab_kn-...`) is part of that credential and not a match.
fn has_key_shaped_token(value: &[u8]) -> bool {
    value
        .split(|byte| !is_key_byte(*byte))
        .filter(|token| token.starts_with(b"kn-"))
        .any(|token| std::str::from_utf8(token).is_ok_and(|token| ApiKey::parse(token).is_ok()))
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

impl State {
    fn emit(&self, event: RouterEvent) {
        // Never block the proxy: a full or closed channel drops the event.
        let _ = self.events.try_send(event);
    }

    /// One redacted line per request, when the plan asked for `kenari trace`. Bodies
    /// and credentials are never in it; the whole line is redacted again on the way
    /// out, so a key-shaped string in a path or an error cannot get through either.
    fn trace(&self, ctx: &Ctx, route: &str, status: u16, extra: Value) {
        if !self.trace {
            return;
        }
        let mut line = json!({
            "ts": now_ms() as u64,
            "route": route,
            "method": ctx.method.as_str(),
            // Without the query (R40): a credential in `?api_key=` is not ours to keep.
            "path": ctx.path.split('?').next().unwrap_or("/"),
            "model": ctx.model,
            "status": status,
            "ms": ctx.started.elapsed().as_millis() as u64,
            "req_bytes": ctx.req_bytes,
        });
        if let (Some(map), Value::Object(extra)) = (line.as_object_mut(), extra) {
            map.extend(extra);
        }
        self.emit(RouterEvent::Trace(kenari_core::redact::redact(
            &line.to_string(),
        )));
    }

    /// R34. On a native route nothing the router forwards may carry a Kenari
    /// credential: the current key anywhere in any header, or a `kn-` key-shaped token
    /// in a header the harness authenticates with (repeated values included). A harness
    /// logged in with a Kenari key as if it were its provider's would otherwise send it
    /// to OpenAI, Anthropic or xAI.
    fn kenari_credential_on_native_route(&self, headers: &HeaderMap) -> bool {
        if let Some(key) = &self.key {
            let key = key.expose().as_bytes();
            if headers
                .values()
                .any(|value| contains_bytes(value.as_bytes(), key))
            {
                return true;
            }
        }
        NATIVE_AUTH_HEADERS.iter().any(|name| {
            headers
                .get_all(*name)
                .iter()
                .any(|value| has_key_shaped_token(value.as_bytes()))
        })
    }

    fn native_credential_refusal(&self) -> String {
        let (name, configure) = match self.harness.as_str() {
            "passthrough" | "" => ("the harness", "<harness>"),
            id => (id, id),
        };
        format!(
            "A Kenari key was sent on a native route and was not forwarded. Log {name} in with its own provider credential, or route that slot to Kenari (kenari configure {configure})"
        )
    }

    /// The 502 for an upstream that could not be reached. The transport detail stays in
    /// the trace; the body says where to look.
    fn upstream_failure(&self, who: &str, target: &Target) -> Response<RespBody> {
        let harness = match self.harness.as_str() {
            "passthrough" | "" => "<harness>",
            id => id,
        };
        json_response(
            502,
            &format!(
                "{who} upstream error. Check proxies or firewalls between this machine and {host} (the router ignores proxy settings); kenari run {harness} --trace records the cause",
                host = target.authority.host()
            ),
        )
    }

    fn reject(&self, ctx: &Ctx, status: u16, message: &str) -> Response<RespBody> {
        self.trace(ctx, "local", status, json!({ "error": message }));
        let mut response = json_response(status, message);
        if status == 413 {
            // The client may still be sending. Close, so the next request is not
            // read from the middle of the body we refused.
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
        }
        response
    }

    pub async fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
    ) -> Result<Response<RespBody>, Infallible> {
        Ok(self.route(req).await)
    }

    async fn route(&self, req: Request<Incoming>) -> Response<RespBody> {
        let (parts, body) = req.into_parts();
        let path = parts
            .uri
            .path_and_query()
            .map(|p| p.as_str())
            .filter(|p| p.starts_with('/'))
            .unwrap_or("/")
            .to_string();
        let mut ctx = Ctx {
            started: Instant::now(),
            method: parts.method.clone(),
            path,
            req_bytes: 0,
            model: None,
        };
        let path_only = ctx.path.split('?').next().unwrap_or("/");

        // Warmup probe. Claude Code HEAD/GETs this before inference and may omit the
        // capability header; answering here keeps a stand-in session from 401ing on
        // boot.
        if self.planner.hooks.answers_warmup_probe()
            && path_only == "/api/hello"
            && (parts.method == Method::HEAD || parts.method == Method::GET)
        {
            self.trace(&ctx, "local", 200, json!({}));
            let mut response = Response::new(empty());
            *response.status_mut() = StatusCode::OK;
            return response;
        }
        if let Some(token) = &self.token {
            if !token_matches(parts.headers.get(CAPABILITY_HEADER), token) {
                return self.reject(&ctx, 403, "invalid router capability");
            }
        }

        // R90: before the body is read or parsed, so a caller that is not this launch's
        // harness learns nothing and costs nothing, and nothing it sent goes upstream.
        if let Some(stand_in) = &self.stand_in {
            if !presents_stand_in(&parts.headers, stand_in) {
                return self.reject(
                    &ctx,
                    401,
                    "This request did not carry the credential kenari gave the tool for this run, so it was not forwarded. Start the tool with kenari (kenari run <harness>)",
                );
            }
        }

        let raw = match self.read_body(&parts.headers, body).await {
            Ok(raw) => raw,
            Err(Reject { status, message }) => return self.reject(&ctx, status, &message),
        };
        ctx.req_bytes = raw.len();

        let forward = match self
            .plan(&parts.method, &ctx.path, &parts.headers, raw)
            .await
        {
            Ok(forward) => forward,
            Err(Reject { status, message }) => return self.reject(&ctx, status, &message),
        };
        ctx.model = forward.model.clone();
        if !forward.kenari && self.kenari_credential_on_native_route(&parts.headers) {
            return self.reject(&ctx, 401, &self.native_credential_refusal());
        }
        let who = if forward.kenari { "Kenari" } else { "native" };
        let route = if forward.kenari { "kenari" } else { "native" };

        let target = match (forward.kenari, &self.native) {
            (false, Some(native)) => native,
            _ => &self.kenari,
        };
        let Ok(uri) = target.uri(&ctx.path) else {
            return self.reject(&ctx, 400, "invalid request path");
        };
        let mut headers = safe_headers(&parts.headers, REQUEST_STRIP);
        if forward.kenari {
            for name in NATIVE_AUTH_HEADERS {
                headers.remove(*name);
            }
            if let Some(key) = &self.key {
                if let Ok(mut value) = HeaderValue::from_str(&format!("Bearer {}", key.expose())) {
                    value.set_sensitive(true);
                    headers.insert(header::AUTHORIZATION, value);
                }
            }
            // R90 item 3: added when the request does not carry the header already, so a
            // harness's own, more specific value is kept and the header is never doubled.
            for (name, value) in &self.attribution {
                if !headers.contains_key(name) {
                    headers.insert(name.clone(), value.clone());
                }
            }
        }
        if let Ok(host) = HeaderValue::from_str(target.authority.as_str()) {
            headers.insert(header::HOST, host);
        }

        let mut upstream_req = Request::new(Full::new(forward.payload.clone()));
        *upstream_req.method_mut() = parts.method.clone();
        *upstream_req.uri_mut() = uri;
        *upstream_req.headers_mut() = headers;

        // Dropping this future (the client went away) drops the upstream request.
        let upstream = match self.client.request(upstream_req).await {
            Ok(response) => response,
            Err(error) => {
                let detail = format!("{error}");
                self.trace(
                    &ctx,
                    route,
                    502,
                    json!({ "error": format!("{who} upstream error: {detail}") }),
                );
                return self.upstream_failure(who, target);
            }
        };
        let (head, upstream_body) = upstream.into_parts();
        let status = head.status.as_u16();

        if forward.kenari && !forward.catalog_list {
            if let Some(model) = &forward.model {
                self.record_effort(&head.headers, status, model, &forward);
            }
        }
        let mut extra = serde_json::Map::new();
        for (field, name) in [
            ("gated_effort", "x-kenari-gated-effort"),
            ("request_id", "x-request-id"),
        ] {
            if let Some(value) = head.headers.get(name).and_then(|v| v.to_str().ok()) {
                extra.insert(field.into(), Value::String(value.to_string()));
            }
        }
        self.trace(&ctx, route, status, Value::Object(extra));

        let headers = safe_headers(&head.headers, RESPONSE_STRIP);
        let body: RespBody = if forward.catalog_list {
            match Limited::new(upstream_body, BODY_LIMIT).collect().await {
                Ok(collected) => full(prefix_kenari_catalog(collected.to_bytes())),
                Err(_) => return self.upstream_failure(who, target),
            }
        } else {
            // A body error (the upstream closed early) reaches hyper's server, which
            // aborts the downstream response instead of ending it cleanly.
            upstream_body
                .map_err(|e| -> BoxError { Box::new(e) })
                .boxed()
        };
        let mut response = Response::new(body);
        *response.status_mut() = head.status;
        *response.headers_mut() = headers;
        response
    }

    async fn read_body(&self, headers: &HeaderMap, body: Incoming) -> Result<Bytes, Reject> {
        let declared = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|len| len > self.body_limit as u64) {
            return Err(Reject {
                status: 413,
                message: "request body too large".into(),
            });
        }
        match Limited::new(body, self.body_limit).collect().await {
            Ok(collected) => Ok(collected.to_bytes()),
            Err(error) if error.downcast_ref::<LengthLimitError>().is_some() => Err(Reject {
                status: 413,
                message: "request body too large".into(),
            }),
            Err(_) => Err(Reject {
                status: 400,
                message: "invalid request body".into(),
            }),
        }
    }

    async fn plan(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        raw: Bytes,
    ) -> Result<Forward, Reject> {
        if raw.len() < BLOCKING_PLAN_BYTES {
            return self.planner.plan(method, path, headers, raw);
        }
        let planner = Arc::clone(&self.planner);
        let (method, path, headers) = (method.clone(), path.to_string(), headers.clone());
        tokio::task::spawn_blocking(move || planner.plan(&method, &path, &headers, raw))
            .await
            .unwrap_or_else(|_| {
                Err(Reject {
                    status: 500,
                    message: "router failed to read the request".into(),
                })
            })
    }

    /// Observe only. The gateway owns clamping and stripping and has a tested matrix
    /// for it; a router that adjusted the level here would make this record a lie.
    fn record_effort(&self, headers: &HeaderMap, status: u16, model: &str, forward: &Forward) {
        // `requested` is what the upstream actually received, so a pin reports the
        // pinned level rather than what the session happened to send. The flag keeps
        // the two distinguishable, because a status line that silently disagreed with
        // the client is the confusion this whole feature exists to remove.
        // Both are shown by `kenari status`, and either is text a client or an upstream
        // chose, so they are redacted here (R36). The forwarded request is not touched.
        let requested = forward.asked.as_deref().map(kenari_core::redact::redact);
        let gated = headers
            .get("x-kenari-gated-effort")
            .and_then(|v| v.to_str().ok())
            .map(kenari_core::redact::redact);
        // The record is built only when something actually changed, so an unchanged
        // response on a proxy that sees every request of a session costs a lookup.
        //
        // The gate and the publication are one step (R38): the event is sent while the
        // lock is held. `try_send` never blocks, so this cannot stall another worker,
        // and two workers can no longer publish in the opposite order to the gate.
        let key = (requested.clone(), gated.clone(), status);
        let mut last = self
            .last_effort
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.get(model) == Some(&key) {
            return;
        }
        last.insert(model.to_string(), key);
        #[cfg(test)]
        BEFORE_EMIT.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        self.emit(RouterEvent::Effort {
            model: model.to_string(),
            requested,
            gated,
            status,
            pinned: forward.pinned.is_some(),
        });
    }
}

#[cfg(test)]
thread_local! {
    /// Runs between the change gate and the publication of an effort event, so a test
    /// can park one worker exactly there (R38).
    static BEFORE_EMIT: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests;
