//! Routing, auth, error shapes and script evaluation.

use std::collections::HashSet;
use std::convert::Infallible;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::Router;
use futures_util::stream;
use serde_json::{json, Value};

use crate::accounts::{self, Accounts, Caller, LoginKind, MintError};
use crate::inspect::{inspect, Seen};
use crate::record::{redact_header, redact_json, redact_path, Recorded, Sink};
use crate::wire::{self, Ctx, Rendered, Reply, Usage, Wire};
use crate::{Options, Script};

/// Same cap as the real gateway (docs/errors.md: 413 over 32 MiB).
const MAX_BODY: usize = 32 * 1024 * 1024;

pub struct Shared {
    pub(crate) accounts: Mutex<Accounts>,
    options: Options,
    model_ids: HashSet<String>,
    counter: AtomicU64,
    log: Mutex<Vec<Recorded>>,
    sink: Mutex<Option<Sink>>,
    /// Test levers for the account endpoints: a status every `DELETE /v1/account/keys/:id`
    /// answers with instead of revoking (0: none), and a pause before a mint is handled.
    revoke_failure: AtomicU16,
    mint_delay_ms: AtomicU64,
    /// The body of `GET /v1/account/quota`. A plan-less account unless a test sets one.
    quota: Mutex<Value>,
    /// Scripted `(status, body)` replies for `GET /v1/usage`, consumed in order with the
    /// last entry repeated. Empty means a zero-usage 200.
    usage_replies: Mutex<Vec<(u16, Value)>>,
    usage_delay_ms: AtomicU64,
    usage_queries: Mutex<Vec<String>>,
    /// The levers of kenari Connect's routes (`mcp.rs`).
    pub(crate) tools: crate::mcp::ToolsState,
    /// The payment, plan and pack routes (`pay.rs`) plus the shared saldo balance.
    pub(crate) pay: crate::pay::PayState,
}

impl Shared {
    pub fn new(
        options: Options,
        record_to: Option<PathBuf>,
        accounts: crate::accounts::Config,
    ) -> io::Result<Self> {
        let model_ids = options
            .models_fixture
            .get("data")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let sink = record_to.as_deref().map(Sink::create).transpose()?;
        Ok(Self {
            accounts: Mutex::new(Accounts::new(accounts)),
            options,
            model_ids,
            counter: AtomicU64::new(1),
            log: Mutex::new(Vec::new()),
            sink: Mutex::new(sink),
            revoke_failure: AtomicU16::new(0),
            mint_delay_ms: AtomicU64::new(0),
            quota: Mutex::new(json!({"plan": null, "coupon": null})),
            usage_replies: Mutex::new(Vec::new()),
            usage_delay_ms: AtomicU64::new(0),
            usage_queries: Mutex::new(Vec::new()),
            tools: crate::mcp::ToolsState::new(),
            pay: crate::pay::PayState::new(),
        })
    }

    pub fn set_quota(&self, body: Value) {
        *lock(&self.quota) = body;
    }

    pub fn set_usage_sequence(&self, replies: Vec<(u16, Value)>) {
        *lock(&self.usage_replies) = replies;
    }

    pub fn delay_usage(&self, millis: u64) {
        self.usage_delay_ms.store(millis, Ordering::Relaxed);
    }

    pub fn usage_queries(&self) -> Vec<String> {
        lock(&self.usage_queries).clone()
    }

    pub fn fail_revokes_with(&self, status: Option<u16>) {
        self.revoke_failure
            .store(status.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn delay_mints(&self, millis: u64) {
        self.mint_delay_ms.store(millis, Ordering::Relaxed);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        lock(&self.log).clone()
    }

    pub fn children(&self) -> Vec<crate::ChildKey> {
        lock(&self.accounts).all()
    }

    pub fn revoke_login_key(&self, key: &str) {
        lock(&self.accounts).revoke_login(key);
    }

    pub fn revoke_child(&self, id: &str) -> bool {
        lock(&self.accounts).revoke_child(id)
    }

    pub(crate) fn next_id(&self) -> String {
        format!("fakegw{:010}", self.counter.fetch_add(1, Ordering::Relaxed))
    }

    fn record(&self, rec: Recorded) {
        if let Some(sink) = lock(&self.sink).as_mut() {
            sink.write(&rec);
        }
        lock(&self.log).push(rec);
    }
}

/// A poisoned lock only means a handler panicked; the log itself is still valid.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub async fn serve(listener: tokio::net::TcpListener, state: Arc<Shared>) {
    let app = Router::new().fallback(handler).with_state(state);
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("kenari-fakegw: server stopped: {e}");
    }
}

async fn handler(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                redact_header(k.as_str(), &String::from_utf8_lossy(v.as_bytes())),
            )
        })
        .collect();

    let mut key_id = None;
    let (status, response, body_json) = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(bytes) => {
            let json = serde_json::from_slice::<Value>(&bytes).ok();
            let pause = shared.mint_delay_ms.load(Ordering::Relaxed);
            if pause > 0 && parts.method == Method::POST && parts.uri.path() == "/v1/account/keys" {
                tokio::time::sleep(std::time::Duration::from_millis(pause)).await;
            }
            let usage_pause = shared.usage_delay_ms.load(Ordering::Relaxed);
            if usage_pause > 0 && parts.method == Method::GET && parts.uri.path() == "/v1/usage" {
                tokio::time::sleep(std::time::Duration::from_millis(usage_pause)).await;
            }
            let (status, response) = route(
                &shared,
                &parts.method,
                parts.uri.path(),
                parts.uri.query(),
                &parts.headers,
                json.as_ref(),
                &mut key_id,
            );
            (status, response, json.unwrap_or(Value::Null))
        }
        Err(_) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            plain(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
            Value::Null,
        ),
    };

    // Recorded before the response goes out, so a test that has read the reply can
    // already see the request.
    shared.record(Recorded {
        method: parts.method.as_str().to_owned(),
        path: redact_path(parts.uri.path()),
        headers,
        body_json: redact_json(&body_json),
        status: status.as_u16(),
        key_id,
    });
    response
}

fn route(
    shared: &Shared,
    method: &Method,
    path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Option<&Value>,
    key_id: &mut Option<String>,
) -> (StatusCode, Response) {
    if path == "/v1/account/keys" || path.starts_with("/v1/account/keys/") {
        return account_keys(shared, method, path, headers, body);
    }
    if method == Method::GET && matches!(path, "/v1/account/balance" | "/v1/account/quota") {
        return account_read(shared, path, headers, key_id);
    }
    if let Some(answer) = crate::pay::route(shared, method, path, headers, body, key_id) {
        return answer;
    }
    if method == Method::GET && path == "/v1/usage" {
        return usage_read(shared, query, headers, key_id);
    }
    if let Some(answer) = crate::mcp::route(shared, method, path, headers, body, key_id) {
        return answer;
    }
    let wire = match (method, path) {
        // The catalog is public on the real gateway; clients fetch it before login.
        (&Method::GET, "/v1/models") => {
            return ok_json(&shared.options.models_fixture);
        }
        (&Method::POST, "/v1/chat/completions") => Wire::Chat,
        (&Method::POST, "/v1/responses") => Wire::Responses,
        (&Method::POST, "/v1/messages") => Wire::Messages,
        _ => {
            return error(
                Wire::Chat,
                StatusCode::NOT_FOUND,
                "not_found",
                "no such route on the fake gateway",
            );
        }
    };

    let key = match check_auth(headers) {
        Ok(key) => key,
        Err(why) => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            )
        }
    };
    {
        let mut accounts = lock(&shared.accounts);
        match accounts.classify(&key) {
            Caller::Revoked => {
                return (
                    StatusCode::UNAUTHORIZED,
                    plain(StatusCode::UNAUTHORIZED, "invalid key"),
                )
            }
            Caller::Child { id } => {
                *key_id = Some(id);
                accounts.used(&key, unix_now());
            }
            Caller::Login(_) => {}
        }
    }
    let Some(body) = body else {
        return error(
            wire,
            StatusCode::BAD_REQUEST,
            "bad_request",
            "the request body is not valid JSON",
        );
    };
    let seen = inspect(wire, body);
    let Some(model) = seen.model.clone() else {
        return error(
            wire,
            StatusCode::BAD_REQUEST,
            "bad_request",
            "missing required field `model`",
        );
    };
    if !shared.model_ids.contains(&model) {
        return error(
            wire,
            StatusCode::BAD_REQUEST,
            "model_not_found",
            &format!("model `{model}` does not exist or you cannot use it; pick an id from GET /v1/models"),
        );
    }

    let reply = decide(&shared.options.script, &seen, &model);
    let out_text = match &reply {
        Reply::Text(t) => t.len(),
        Reply::Tool { arguments, .. } => arguments.to_string().len(),
    };
    let ctx = Ctx {
        id: shared.next_id(),
        model,
        created: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        usage: Usage {
            input: tokens(body.to_string().len()),
            output: tokens(out_text),
        },
    };
    let rendered = match wire {
        Wire::Chat => wire::chat::render(&ctx, &reply, seen.stream),
        Wire::Responses => wire::responses::render(&ctx, &reply, seen.stream),
        Wire::Messages => wire::messages::render(&ctx, &reply, seen.stream),
    };
    let request_id = format!("req_{}", ctx.id);
    let mut response = match rendered {
        Rendered::Json(v) => ok_json(&v).1,
        Rendered::Sse(frames) => sse(frames.iter().map(|f| f.encode()).collect()),
    };
    if let Ok(v) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("request-id", v);
    }
    (StatusCode::OK, response)
}

/// Rough 4-bytes-per-token estimate; fixed so tests can assert on it.
fn tokens(bytes: usize) -> u64 {
    (bytes as u64).div_ceil(4).max(1)
}

fn decide(script: &Script, seen: &Seen, model: &str) -> Reply {
    match script {
        Script::Text(t) => Reply::Text(t.clone()),
        Script::Echo => Reply::Text(format!(
            "model={model} image={} tools={}",
            seen.has_image, seen.tools
        )),
        Script::ToolCall { name, arguments } => {
            if let Some(result) = &seen.tool_result {
                Reply::Text(format!("tool result received: {result}"))
            } else if seen.tools == 0 {
                Reply::Text("no tools were declared, so no tool call was made".to_owned())
            } else {
                Reply::Tool {
                    name: name.clone(),
                    arguments: arguments.clone(),
                }
            }
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// `GET /v1/account/balance` and `/v1/account/quota`: what `kenari whoami` and `kenari
/// doctor` use to find out whether a key is still accepted. Any live key may read them.
fn account_read(
    shared: &Shared,
    path: &str,
    headers: &HeaderMap,
    key_id: &mut Option<String>,
) -> (StatusCode, Response) {
    let key = match check_auth(headers) {
        Ok(key) => key,
        Err(why) => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            )
        }
    };
    match lock(&shared.accounts).classify(&key) {
        Caller::Revoked => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, "invalid key"),
            )
        }
        Caller::Child { id } => *key_id = Some(id),
        Caller::Login(_) => {}
    }
    if path.ends_with("/balance") {
        let balance = *lock(&shared.pay.balance_micro_idr);
        ok_json(&json!({
            "balance_micro_idr": balance,
            "reserved_micro_idr": 0,
            "available_micro_idr": balance,
            "currency": "IDR",
        }))
    } else {
        ok_json(&lock(&shared.quota).clone())
    }
}

/// `GET /v1/usage?start=<unix>&end=<unix>&api_key_id=<id>`.
fn usage_read(
    shared: &Shared,
    query: Option<&str>,
    headers: &HeaderMap,
    key_id: &mut Option<String>,
) -> (StatusCode, Response) {
    let key = match check_auth(headers) {
        Ok(key) => key,
        Err(why) => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            )
        }
    };
    match lock(&shared.accounts).classify(&key) {
        Caller::Revoked => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, "invalid key"),
            )
        }
        Caller::Child { id } => *key_id = Some(id),
        Caller::Login(_) => {}
    }
    lock(&shared.usage_queries).push(redact_path(query.unwrap_or("")));
    let (status_u16, body) = {
        let mut seq = lock(&shared.usage_replies);
        if seq.is_empty() {
            (
                200,
                json!({
                    "total": {
                        "requests": 0,
                        "prompt_tokens": 0,
                        "completion_tokens": 0,
                        "cost_micro_idr": 0,
                    }
                }),
            )
        } else if seq.len() == 1 {
            seq[0].clone()
        } else {
            seq.remove(0)
        }
    };
    let status = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let (_, mut response) = ok_json(&body);
    *response.status_mut() = status;
    (status, response)
}

/// The id the fake gives the key that calls it, as the real server's list reports
/// `api_key_id`: stable per key, never the key itself.
pub fn caller_key_id(key: &str) -> String {
    let tail: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .skip(2)
        .take(8)
        .collect();
    format!("key_login_{tail}")
}

/// `/v1/account/keys` and `/v1/account/keys/:id`.
fn account_keys(
    shared: &Shared,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    body: Option<&Value>,
) -> (StatusCode, Response) {
    let id = path.strip_prefix("/v1/account/keys/");
    let allowed = match (method, id) {
        (&Method::POST | &Method::GET, None) => true,
        (&Method::DELETE, Some(id)) => !id.is_empty() && !id.contains('/'),
        _ => false,
    };
    if !allowed {
        return error(
            Wire::Chat,
            StatusCode::NOT_FOUND,
            "not_found",
            "no such route on the fake gateway",
        );
    }
    let key = match check_auth(headers) {
        Ok(key) => key,
        Err(why) => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            )
        }
    };
    let mut accounts = lock(&shared.accounts);
    match accounts.classify(&key) {
        Caller::Revoked => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, "invalid key"),
            )
        }
        Caller::Child { .. } | Caller::Login(LoginKind::Dashboard) => {
            return error(
                Wire::Chat,
                StatusCode::FORBIDDEN,
                "cli_login_key_required",
                "only the key from kenari login can manage per-tool keys",
            )
        }
        Caller::Login(LoginKind::CliLogin) => {}
    }
    let now = unix_now();
    match (method, id) {
        (&Method::POST, None) => {
            let tool = body.and_then(|b| b.get("tool")).and_then(Value::as_str);
            let host = body.and_then(|b| b.get("host")).and_then(Value::as_str);
            let (Some(tool), Some(host)) = (tool, host) else {
                return error(
                    Wire::Chat,
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "body must be JSON with string fields tool and host",
                );
            };
            if !accounts::valid_tool(tool) {
                return error(
                    Wire::Chat,
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "tool must be 1 to 40 characters of a-z, 0-9, dot and dash",
                );
            }
            if !accounts::valid_host(host) {
                return error(
                    Wire::Chat,
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "host must be 1 to 64 characters of A-Z, a-z, 0-9, dot, underscore and dash",
                );
            }
            match accounts.mint(&key, tool, host, now) {
                Ok(child) => {
                    let (_, mut response) = ok_json(&json!({
                        "id": child.id,
                        "key": child.key,
                        "prefix": child.prefix,
                        "label": child.label,
                        "created_at": child.created_at,
                    }));
                    *response.status_mut() = StatusCode::CREATED;
                    (StatusCode::CREATED, response)
                }
                Err(MintError::Cap) => error(
                    Wire::Chat,
                    StatusCode::CONFLICT,
                    "child_key_cap",
                    "this login key already has the maximum number of per-tool keys, revoke one first",
                ),
                Err(MintError::RateLimited) => error(
                    Wire::Chat,
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limited",
                    "too many requests",
                ),
            }
        }
        (&Method::GET, None) => {
            let data: Vec<Value> = accounts
                .list(&key)
                .into_iter()
                .map(|c| {
                    json!({
                        "id": c.id, "prefix": c.prefix, "label": c.label,
                        "created_at": c.created_at, "last_used_at": c.last_used_at,
                    })
                })
                .collect();
            ok_json(&json!({"object": "list", "api_key_id": caller_key_id(&key), "data": data}))
        }
        (&Method::DELETE, Some(id)) => {
            let injected = shared.revoke_failure.load(Ordering::Relaxed);
            if injected != 0 {
                return error(
                    Wire::Chat,
                    StatusCode::from_u16(injected).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    "server_error",
                    "injected failure",
                );
            }
            if accounts.revoke(&key, id) {
                ok_json(&json!({"id": id, "revoked": true}))
            } else {
                error(
                    Wire::Chat,
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "key not found",
                )
            }
        }
        _ => unreachable!("filtered above"),
    }
}

/// `Err` carries the plain-text body the real gateway sends with its 401. `Ok` is the key.
pub(crate) fn check_auth(headers: &HeaderMap) -> Result<String, &'static str> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            let (scheme, token) = v.split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("bearer")
                .then_some(token.trim())
        });
    let api_key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);

    let supplied = bearer.or(api_key);
    match supplied {
        None => {
            // An Authorization header in some other scheme is "present but wrong".
            if headers.contains_key(header::AUTHORIZATION) {
                Err("invalid key")
            } else {
                Err("missing authorization")
            }
        }
        Some(key) if key.len() > 3 && key.starts_with("kn-") => Ok(key.to_string()),
        // Bearer wins when both are sent; a bad Bearer must not be rescued by x-api-key.
        Some(_) => Err("invalid key"),
    }
}

pub(crate) fn ok_json(v: &Value) -> (StatusCode, Response) {
    let mut r = Response::new(Body::from(v.to_string()));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (StatusCode::OK, r)
}

pub(crate) fn plain(status: StatusCode, text: &'static str) -> Response {
    let mut r = Response::new(Body::from(text));
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r
}

/// Error body in the format of the API that was called (docs/errors.md).
fn error(wire: Wire, status: StatusCode, code: &str, message: &str) -> (StatusCode, Response) {
    let body = match wire {
        Wire::Messages => {
            let kind = match code {
                "model_not_found" | "not_found" => "not_found_error",
                _ => "invalid_request_error",
            };
            json!({"type": "error", "error": {"type": kind, "message": message}})
        }
        _ => json!({"error": {"message": message, "type": code, "param": null, "code": code}}),
    };
    let mut r = ok_json(&body).1;
    *r.status_mut() = status;
    (status, r)
}

pub(crate) fn sse(frames: Vec<String>) -> Response {
    // One body chunk per frame, so clients are exercised against real chunk boundaries.
    let body = Body::from_stream(stream::iter(
        frames
            .into_iter()
            .map(|f| Ok::<_, Infallible>(Bytes::from(f))),
    ));
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}
