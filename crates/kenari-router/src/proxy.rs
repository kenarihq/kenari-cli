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
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use kenari_core::credentials::ApiKey;
use kenari_plan::CallerAuth;
use serde_json::{json, Value};

use crate::account::is_account_path;
use crate::plan::{prefix_kenari_catalog, Forward, Planner, Reject};
use crate::upstream::{Budget, Connector, Reservation};
use crate::{RouterError, RouterEvent};

pub(crate) type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type RespBody = BoxBody<Bytes, BoxError>;
pub(crate) type UpstreamClient = Client<HttpsConnector<Connector>, Full<Bytes>>;

/// Request bodies above this are refused with 413 (`bodyLimit` in the Node CLI).
pub(crate) const BODY_LIMIT: usize = 64 * 1024 * 1024;
/// A planned body above this is parsed and rewritten off the async workers.
pub(crate) const BLOCKING_PLAN_BYTES: usize = 1024 * 1024;
const CAPABILITY_HEADER: &str = kenari_plan::CAPABILITY_HEADER;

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
/// R96: what a caller is told when it asks the router for an account or key path.
const ACCOUNT_REFUSAL: &str = "The kenari router serves model requests, not the account or its keys, so this request was not forwarded. See the account with kenari whoami, or manage it at kenari.id";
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

    /// The path (and query) the gateway is asked for: this target's base path, then the
    /// request's. The one place it is built, so the account guard (R103) and the request
    /// cannot disagree about what is requested.
    fn effective_path(&self, request_path: &str) -> String {
        format!("{}{}", self.base_path, request_path)
    }

    fn uri(&self, request_path: &str) -> Result<Uri, http::Error> {
        Uri::builder()
            .scheme(self.scheme.clone())
            .authority(self.authority.clone())
            .path_and_query(self.effective_path(request_path))
            .build()
    }

    /// R103: whether the gateway would be asked for an account or key-management path.
    fn requests_account_path(&self, request_path: &str) -> bool {
        is_account_path(&self.effective_path(request_path))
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
    /// Who may use the router, and what they present (R93).
    pub mode: CallerAuth,
    /// The capability token callers present, in the modes that issue one.
    pub token: Option<String>,
    /// The launch's stand-in, in the modes where callers present it.
    pub stand_in: Option<String>,
    /// Request-body bytes held across connections (R95).
    pub budget: Arc<Budget>,
    /// Where the upstream connections go (R94), for the messages.
    pub proxy: crate::upstream::UpstreamProxy,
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

/// An error and its causes on one line, for the trace: the hyper client's own message is
/// only "client error (Connect)" and the cause is what says what happened.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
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
    /// out, so a key, a stand-in or a capability token in a path, a model name or an error
    /// cannot get through either.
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
        // The stand-in and the capability token are credentials of this session even though
        // they are not shaped like a key (docs/m5-spec.md D2).
        self.emit(RouterEvent::Trace(kenari_core::redact::redact_secrets(
            &line.to_string(),
        )));
    }

    /// R34. On a native route nothing the router forwards may carry a Kenari
    /// credential: the current key anywhere in any header, or a `kn-` key-shaped token
    /// in a header the harness authenticates with (repeated values included). A harness
    /// logged in with a Kenari key as if it were its provider's would otherwise send it
    /// to OpenAI, Anthropic or xAI.
    fn kenari_credential_on_native_route(&self, headers: &HeaderMap) -> bool {
        // The key, and (R93) the stand-in and the capability token: each is a Kenari
        // credential, and none of them is ever forwarded to a provider. The capability
        // header is stripped on every route, so it is the one place the token may be.
        let secrets: Vec<&[u8]> = [
            self.key.as_ref().map(|k| k.expose()),
            self.stand_in.as_deref(),
            self.token.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|secret| !secret.is_empty())
        .map(str::as_bytes)
        .collect();
        if headers.iter().any(|(name, value)| {
            name.as_str() != CAPABILITY_HEADER
                && secrets
                    .iter()
                    .any(|secret| contains_bytes(value.as_bytes(), secret))
        }) {
            return true;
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
        let host = target.authority.host();
        let route = match self.proxy.endpoint() {
            Some(proxy) if !self.proxy.bypasses(host) => format!(
                "Check the proxy {proxy} (HTTPS_PROXY / ALL_PROXY, like the rest of kenari) and the firewalls between this machine and {host}"
            ),
            _ => format!("Check proxies or firewalls between this machine and {host}"),
        };
        json_response(
            502,
            &format!("{who} upstream error. {route}; kenari trace {harness} records the cause"),
        )
    }

    fn reject(&self, ctx: &Ctx, status: u16, message: &str) -> Response<RespBody> {
        self.trace(ctx, "local", status, json!({ "error": message }));
        let mut response = json_response(status, message);
        if status == 413 || status == 503 {
            // The client may still be sending. Close, so the next request is not
            // read from the middle of the body we refused.
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
        }
        if status == 503 {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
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

        // R93. Who is asking, decided before anything of the request is read. For a router
        // whose every request is Kenari's (`Capability`, `StandIn`) a caller that fails
        // here learns nothing and costs nothing, and nothing it sent goes upstream. For a
        // router with a native upstream that checks Kenari requests only
        // (`Kenari*`), the route is not known until the body has been read, so the verdict
        // is kept and applied once it is.
        let authenticated = self.authenticates(&parts.headers);
        if matches!(self.mode, CallerAuth::Capability | CallerAuth::StandIn) && !authenticated {
            return self.refuse_caller(&ctx);
        }

        // Grok Build's `GET /v1/api-key` probe, on a router whose every slot is Kenari's. It
        // names no model, so the planner would send it to the native upstream. An
        // authenticated caller is told 200 here, with nothing of the account in it; any
        // other caller is refused like a Kenari request would be. Neither is forwarded,
        // and the key is never involved.
        if self.planner.hooks.answers_api_key_probe()
            && path_only == "/v1/api-key"
            && parts.method == Method::GET
        {
            if !authenticated {
                return self.refuse_caller(&ctx);
            }
            self.trace(&ctx, "local", 200, json!({}));
            let mut response = Response::new(full(Bytes::from_static(b"{}\n")));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            return response;
        }

        // R96, R103: a router with no native upstream sends everything to the gateway, so an
        // account path can be refused before the body is read. The path checked is the one
        // the gateway would be asked for, its base path included.
        if self.native.is_none() && self.kenari.requests_account_path(&ctx.path) {
            return self.reject(&ctx, 403, ACCOUNT_REFUSAL);
        }

        // R95. Taken from the aggregate budget while the body is read, given back when this
        // request is done with it.
        let mut reservation = self.budget.reservation();
        let raw = match self.read_body(&parts.headers, body, &mut reservation).await {
            Ok(raw) => raw,
            Err(Reject { status, message }) => {
                return if status != 413 && status != 503 && !authenticated {
                    self.refuse_caller(&ctx)
                } else {
                    self.reject(&ctx, status, &message)
                }
            }
        };
        ctx.req_bytes = raw.len();

        // The reservation goes with the body into planning (R104), and comes back with the
        // plan; held for the rest of the request, which still holds the payload.
        let (planned, reservation) = self
            .plan(&parts.method, &ctx.path, &parts.headers, raw, reservation)
            .await;
        let _reservation = reservation;
        let forward = match planned {
            Ok(forward) => forward,
            // An unauthenticated caller is not told which models exist, or whether the
            // router has a key: the same refusal whatever the planner thought.
            Err(_) if !authenticated => return self.refuse_caller(&ctx),
            Err(Reject { status, message }) => return self.reject(&ctx, status, &message),
        };
        ctx.model = forward.model.clone();
        if forward.kenari && !authenticated {
            return self.refuse_caller(&ctx);
        }
        if forward.kenari && self.kenari.requests_account_path(&ctx.path) {
            return self.reject(&ctx, 403, ACCOUNT_REFUSAL);
        }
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
            // R97: the attribution is the router's. `insert` drops every value the harness
            // sent under that name, so a repository config that makes a harness send
            // `X-Kenari-Client` cannot choose what Kenari sees, and the header is never
            // doubled.
            for (name, value) in &self.attribution {
                headers.insert(name.clone(), value.clone());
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
                let detail = error_chain(&error);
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

    /// Whether the request carries what this router's mode wants of a caller (R93).
    /// `None` wants nothing. The capability header is compared in constant time, and so is
    /// the stand-in, in each of the four headers it is accepted in.
    fn authenticates(&self, headers: &HeaderMap) -> bool {
        match self.mode {
            CallerAuth::None => true,
            CallerAuth::Capability | CallerAuth::KenariCapability => self
                .token
                .as_deref()
                .is_some_and(|token| token_matches(headers.get(CAPABILITY_HEADER), token)),
            CallerAuth::StandIn | CallerAuth::KenariStandIn => self
                .stand_in
                .as_deref()
                .is_some_and(|stand_in| presents_stand_in(headers, stand_in)),
        }
    }

    /// The answer to a caller that did not authenticate: nothing about what it presented.
    fn refuse_caller(&self, ctx: &Ctx) -> Response<RespBody> {
        match self.mode {
            CallerAuth::Capability | CallerAuth::KenariCapability => {
                self.reject(ctx, 403, "invalid router capability")
            }
            _ => self.reject(
                ctx,
                401,
                "This request did not carry the credential kenari gave the tool for this run, so it was not forwarded. Start the tool with kenari (kenari run <harness>)",
            ),
        }
    }

    /// The request body, counted against the aggregate budget (R95): a declared length is
    /// taken up front, a body without one as each piece arrives. Either way a request that
    /// would pass the budget is answered 503 and the rest of its body is not read.
    async fn read_body(
        &self,
        headers: &HeaderMap,
        mut body: Incoming,
        reservation: &mut Reservation,
    ) -> Result<Bytes, Reject> {
        let too_large = || Reject {
            status: 413,
            message: "request body too large".into(),
        };
        let busy = || {
            Reject {
            status: 503,
            message: "The kenari router is holding as much request data as it allows. Try again in a moment".into(),
        }
        };
        let declared = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|len| len > self.body_limit as u64) {
            return Err(too_large());
        }
        if let Some(len) = declared {
            if !reservation.grow(len as usize) {
                return Err(busy());
            }
        }
        let mut buffered: Vec<u8> = Vec::new();
        while let Some(frame) = body.frame().await {
            let Ok(frame) = frame else {
                return Err(Reject {
                    status: 400,
                    message: "invalid request body".into(),
                });
            };
            let Ok(data) = frame.into_data() else {
                continue;
            };
            if buffered.len() + data.len() > self.body_limit {
                return Err(too_large());
            }
            // A declared length was taken whole; a body without one is taken piece by piece.
            if declared.is_none() && !reservation.grow(data.len()) {
                return Err(busy());
            }
            buffered.extend_from_slice(&data);
        }
        Ok(Bytes::from(buffered))
    }

    /// Plan a request. A large body is planned on a blocking thread, which owns the body
    /// until it is done with it; the reservation that counts the body moves there with it
    /// (R104), so a request dropped meanwhile (the client went away) cannot give the bytes
    /// back to the budget before the thread has dropped them. The reservation is returned
    /// with the plan, for the request to hold while it still holds the payload.
    pub(crate) async fn plan(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        raw: Bytes,
        reservation: Reservation,
    ) -> (Result<Forward, Reject>, Reservation) {
        if raw.len() < BLOCKING_PLAN_BYTES {
            return (self.planner.plan(method, path, headers, raw), reservation);
        }
        let planner = Arc::clone(&self.planner);
        let (method, path, headers) = (method.clone(), path.to_string(), headers.clone());
        // The result comes first in the pair so that, if nobody is left to receive it, it
        // (the payload that may be the body itself) is dropped before the reservation.
        let planned = tokio::task::spawn_blocking(move || {
            (planner.plan(&method, &path, &headers, raw), reservation)
        })
        .await;
        match planned {
            Ok(pair) => pair,
            // The thread panicked: its reservation went with it, and the body.
            Err(_) => (
                Err(Reject {
                    status: 500,
                    message: "router failed to read the request".into(),
                }),
                self.budget.reservation(),
            ),
        }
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
