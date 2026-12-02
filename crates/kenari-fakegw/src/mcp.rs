//! kenari Connect on the fake gateway: `GET /v1/tools`, `tools/call` over `POST /mcp`, and the
//! `GET /media/...` links a result lists. What `kenari tools` and `kenari tool` talk to.
//!
//! What it mimics from the real server:
//! - `GET /v1/tools` is public and serves the tool records (`fixtures/tools.json`, a copy of
//!   the live list, or what a test set with [`crate::Handle::set_tools`]).
//! - `POST /mcp` needs `Accept` to name both `application/json` and `text/event-stream`
//!   (406 otherwise). The public tools (docs, models, model changes) answer without a key;
//!   every other one answers a missing or revoked key with a plain-text 401.
//! - A result is JSON, or an SSE stream for the tools that make a file: a heartbeat, a
//!   progress notification, then the response.
//! - A file is listed in `_meta["kenari.id/files"]` with a link under `{origin}/media/`,
//!   which answers without a key.
//! - A refusal is an `isError` result whose `_meta["kenari.id/error"].code` says why.

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};

use crate::accounts::Caller;
use crate::server::{check_auth, lock, ok_json, plain, sse, Shared};

/// The tool records the fake gateway serves unless a test sets others.
pub const TOOLS_FIXTURE: &str = include_str!("../fixtures/tools.json");

/// The tools that answer without a key.
const PUBLIC: &[&str] = &[
    "kenari_search_docs",
    "kenari_list_models",
    "kenari_model_get",
    "kenari_model_changes",
];

/// The tools that make a file: `(tool, file name, media type)`.
const MEDIA: &[(&str, &str, &str)] = &[
    ("kenari_image_generate", "image-1.png", "image/png"),
    ("kenari_image_edit", "image-1.png", "image/png"),
    ("kenari_speech", "speech.mp3", "audio/mpeg"),
    ("kenari_music", "song.mp3", "audio/mpeg"),
    ("kenari_video_generate", "video.mp4", "video/mp4"),
    ("kenari_video_extend", "video.mp4", "video/mp4"),
];

/// What `GET /media/...` answers with: these bytes, then the path.
pub const MEDIA_BYTES: &str = "fake media ";

/// The kenari Connect routes, or `None` for a path that is not one of them.
pub(crate) fn route(
    shared: &Shared,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    body: Option<&Value>,
    key_id: &mut Option<String>,
) -> Option<(StatusCode, Response)> {
    match (method, path) {
        (&Method::GET, "/v1/tools") => Some(ok_json(&lock(&shared.tools.list).clone())),
        (&Method::GET, p) if p.starts_with("/media/") => Some(media(shared, p)),
        (&Method::POST, "/mcp") => Some(call(shared, headers, body, key_id)),
        _ => None,
    }
}

fn media(shared: &Shared, path: &str) -> (StatusCode, Response) {
    let failure = *lock(&shared.tools.media_failure);
    if let Some(status) = failure {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return (status, plain(status, "injected failure"));
    }
    let mut response = Response::new(Body::from(format!("{MEDIA_BYTES}{path}")));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    (StatusCode::OK, response)
}

fn rpc_error(code: i64, message: &str) -> (StatusCode, Response) {
    ok_json(&json!({"jsonrpc": "2.0", "id": 1, "error": {"code": code, "message": message}}))
}

fn call(
    shared: &Shared,
    headers: &HeaderMap,
    body: Option<&Value>,
    key_id: &mut Option<String>,
) -> (StatusCode, Response) {
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !(accept.contains("application/json") && accept.contains("text/event-stream")) {
        return (
            StatusCode::NOT_ACCEPTABLE,
            plain(
                StatusCode::NOT_ACCEPTABLE,
                "the client must accept both application/json and text/event-stream",
            ),
        );
    }
    let Some(body) = body else {
        return rpc_error(-32700, "parse error");
    };
    if body.get("method").and_then(Value::as_str) != Some("tools/call") {
        return rpc_error(-32601, "method not found");
    }
    let name = body
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let known = lock(&shared.tools.list)
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|tools| tools.iter().any(|t| t["name"] == name));
    if !known {
        return rpc_error(-32602, &format!("unknown tool: {name}"));
    }
    let public = PUBLIC.contains(&name);
    match check_auth(headers) {
        Ok(key) => match lock(&shared.accounts).classify(&key) {
            Caller::Revoked => {
                return (
                    StatusCode::UNAUTHORIZED,
                    plain(StatusCode::UNAUTHORIZED, "invalid key"),
                )
            }
            Caller::Child { id } => *key_id = Some(id),
            Caller::Login(_) => {}
        },
        Err(why) if !public => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            )
        }
        Err(_) => {}
    }

    let arguments = body
        .pointer("/params/arguments")
        .cloned()
        .unwrap_or(Value::Null);
    let origin = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|host| format!("http://{host}"))
        .unwrap_or_default();
    let refusal = lock(&shared.tools.refusal).clone();
    let result = match (lock(&shared.tools.result).clone(), refusal) {
        (Some(result), _) => result,
        (None, Some(code)) if !public => refused(&code),
        _ => answer(shared, name, &arguments, &origin),
    };
    let streamed = lock(&shared.tools.sse).unwrap_or_else(|| {
        result
            .pointer("/_meta/kenari.id~1files")
            .and_then(Value::as_array)
            .is_some_and(|files| !files.is_empty())
    });
    let response = json!({"jsonrpc": "2.0", "id": 1, "result": result});
    if !streamed {
        return ok_json(&response);
    }
    let progress = json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {"progressToken": 1, "progress": 1, "message": "working"},
    });
    (
        StatusCode::OK,
        sse(vec![
            ": keepalive\n\n".to_string(),
            format!("event: message\ndata: {progress}\n\n"),
            ": keepalive\n\n".to_string(),
            format!("event: message\ndata: {response}\n\n"),
        ]),
    )
}

/// The `isError` result the real server gives a call it refuses for `code`.
fn refused(code: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("the call was refused ({code})")}],
        "isError": true,
        "_meta": {"kenari.id/error": {"code": code}, "kenari.id/request_id": "req_fake"},
    })
}

/// The result of a call nobody scripted: a file for the tools that make one, the balance the
/// account routes report, and an echo of the arguments for the rest.
fn answer(shared: &Shared, name: &str, arguments: &Value, origin: &str) -> Value {
    if let Some((_, file, mime)) = MEDIA.iter().find(|(tool, _, _)| *tool == name) {
        let url = format!("{origin}/media/{}/{file}", shared.next_id());
        let mut content = vec![json!({"type": "text", "text": format!("Ready: {url}")})];
        if mime.starts_with("image/") {
            // A small preview beside the full file, as the real server sends one.
            content
                .push(json!({"type": "image", "mimeType": "image/jpeg", "data": "cHJldmlldw=="}));
        }
        return json!({
            "content": content,
            "_meta": {"kenari.id/files": [
                {"url": url, "name": file, "mime": mime, "expires_at": 1_900_000_000},
            ]},
        });
    }
    let text = if name == "kenari_balance" {
        "Balance: Rp 50.000".to_string()
    } else {
        let mut echo = arguments.to_string();
        if let Some((at, _)) = echo.char_indices().nth(200) {
            echo.truncate(at);
        }
        format!("{name} {echo}")
    };
    json!({"content": [{"type": "text", "text": text}]})
}

/// The levers of the routes above, set through [`crate::Handle`].
pub(crate) struct ToolsState {
    /// The body of `GET /v1/tools`.
    pub list: std::sync::Mutex<Value>,
    /// The result every call answers with instead of its own.
    pub result: std::sync::Mutex<Option<Value>>,
    /// The error code every call that needs a key is refused with.
    pub refusal: std::sync::Mutex<Option<String>>,
    /// SSE (`true`) or JSON (`false`) for every reply. `None`: SSE for a result that lists
    /// a file, JSON for the rest.
    pub sse: std::sync::Mutex<Option<bool>>,
    /// A status every media link answers with instead of its bytes.
    pub media_failure: std::sync::Mutex<Option<u16>>,
}

impl ToolsState {
    pub fn new() -> ToolsState {
        ToolsState {
            list: std::sync::Mutex::new(
                serde_json::from_str(TOOLS_FIXTURE).expect("the tools fixture is JSON"),
            ),
            result: std::sync::Mutex::new(None),
            refusal: std::sync::Mutex::new(None),
            sse: std::sync::Mutex::new(None),
            media_failure: std::sync::Mutex::new(None),
        }
    }
}
