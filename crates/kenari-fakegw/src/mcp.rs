//! kenari Connect on the fake gateway: `GET /v1/tools`, `tools/call` over `POST /mcp`, and the
//! `GET /media/...` links a result lists. What `kenari tools` and `kenari tool` talk to.
//!
//! What it mimics from the real server (kenari `engine/src/mcp/mod.rs`, `cards.rs`,
//! `registry.rs`):
//! - `GET /v1/tools` is public and serves the tool records (`fixtures/tools.json`, a copy of
//!   the live list).
//! - `POST /mcp` needs `Accept` to name both `application/json` and `text/event-stream`
//!   (406 otherwise). A bearer that is not a `kn-` key is a 401 on any tool. The public tools
//!   (docs, models, model changes; `auth: false` in the registry) answer without a key; any
//!   other one called with no key is a 401 with an `invalid_token` JSON body and
//!   `WWW-Authenticate`, and with a `kn-` key the gateway does
//!   not accept, the `isError` result with the code `invalid_api_key` (`needs_key`).
//! - The `/v1` tools answer as an SSE stream (`sse_answer`): `: keepalive` comments, a
//!   `notifications/progress` event per beat when the call carries a `progressToken`, then one
//!   `data:` event with the JSON-RPC response. The read tools answer JSON.
//! - A file is listed as `{url, name, mime, expires_at}` in `_meta["kenari.id/files"]`
//!   (`file_entry`), with a link under `{origin}/media/` that answers without a key.
//! - A refusal is an `isError` result with `_meta["kenari.id/error"] = {code}` and nothing
//!   else (`coded_error`).
//! - An unknown tool is the JSON-RPC error -32602 `unknown tool: <name>`.

use std::sync::{Mutex, OnceLock};

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};

use crate::accounts::Caller;
use crate::server::{check_auth, lock, ok_json, plain, sse, Shared};

/// The tool records the fake gateway serves: a copy of the live list.
pub const TOOLS_FIXTURE: &str = include_str!("../fixtures/tools.json");

fn tools_list() -> &'static Value {
    static LIST: OnceLock<Value> = OnceLock::new();
    LIST.get_or_init(|| serde_json::from_str(TOOLS_FIXTURE).expect("the tools fixture is JSON"))
}

/// The tools that answer without a key (`auth: false`).
const PUBLIC: &[&str] = &[
    "kenari_search_docs",
    "kenari_list_models",
    "kenari_model_get",
    "kenari_model_changes",
];

/// The read tools (`Kind::Read`), which answer JSON. Every other tool is a `/v1` tool and
/// answers SSE to a client that accepts it.
const READ: &[&str] = &[
    "kenari_search_docs",
    "kenari_list_models",
    "kenari_balance",
    "kenari_usage",
    "kenari_quota",
    "kenari_workspace_members",
    "kenari_workspace_seats",
    "kenari_workspace_invites",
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

/// The levers of the routes above, set through [`crate::Handle`].
pub(crate) struct ToolsState {
    /// The result every call answers with instead of its own.
    pub result: Mutex<Option<Value>>,
    /// The error code every call of a tool that needs a key is refused with.
    pub refusal: Mutex<Option<String>>,
    /// SSE (`true`) or JSON (`false`) for every reply. `None`: as the real server answers.
    pub sse: Mutex<Option<bool>>,
    /// A status every media link answers with instead of its bytes.
    pub media_failure: Mutex<Option<u16>>,
}

impl ToolsState {
    pub fn new() -> ToolsState {
        ToolsState {
            result: Mutex::new(None),
            refusal: Mutex::new(None),
            sse: Mutex::new(None),
            media_failure: Mutex::new(None),
        }
    }
}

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
        (&Method::GET, "/v1/tools") => Some(ok_json(tools_list())),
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

fn rpc_error(id: &Value, code: i64, message: &str) -> (StatusCode, Response) {
    ok_json(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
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
    // The credential first: a bearer that is not a key is a 401 on any method.
    let key = match check_auth(headers) {
        Ok(key) => Some(key),
        Err("missing authorization") => None,
        Err(why) => {
            return (
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            )
        }
    };
    let Some(body) = body else {
        return rpc_error(&Value::Null, -32700, "parse error");
    };
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    if body.get("method").and_then(Value::as_str) != Some("tools/call") {
        return rpc_error(&id, -32601, "method not found");
    }
    let name = body
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let public = PUBLIC.contains(&name);
    let accepted = match &key {
        None if !public => return needs_sign_in(),
        None => false,
        Some(key) => match lock(&shared.accounts).classify(key) {
            Caller::Revoked => false,
            Caller::Child { id } => {
                *key_id = Some(id);
                true
            }
            Caller::Login(_) => true,
        },
    };
    let known = tools_list()
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|tools| tools.iter().any(|t| t["name"] == name));
    if !known {
        return rpc_error(&id, -32602, &format!("unknown tool: {name}"));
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
        _ if !public && !accepted => coded_error(NEEDS_KEY, "invalid_api_key"),
        (None, Some(code)) if !public => {
            coded_error(&format!("the call was refused ({code})"), &code)
        }
        _ => answer(shared, name, &arguments, &origin),
    };
    let streamed = lock(&shared.tools.sse).unwrap_or(!READ.contains(&name));
    let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
    if !streamed {
        return ok_json(&response);
    }
    let mut frames = vec![": keepalive\n\n".to_string()];
    if let Some(token) = body.pointer("/params/_meta/progressToken") {
        let progress = json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {"progressToken": token, "progress": 1},
        });
        frames.push(format!("data: {progress}\n\n"));
    }
    frames.push(format!("data: {response}\n\n"));
    (StatusCode::OK, sse(frames))
}

/// The transport 401 of a tool that needs a key, called with none: the real server's JSON body
/// and its `WWW-Authenticate` header (`auth::unauthorized`).
fn needs_sign_in() -> (StatusCode, Response) {
    let (_, mut response) = ok_json(&json!({
        "error": "invalid_token",
        "error_description": "This tool needs a kenari API key or a connection.",
    }));
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(
            "Bearer resource_metadata=\"https://kenari.id/.well-known/oauth-protected-resource/mcp\"",
        ),
    );
    (StatusCode::UNAUTHORIZED, response)
}

/// The real server's words for a `kn-` key it does not accept (`NEEDS_KEY`).
const NEEDS_KEY: &str = "This tool needs a kenari account, and the API key sent was not accepted (it is wrong, revoked or expired).";

/// A refusal whose code is known: the text, and the code in `_meta` (`coded_error`).
fn coded_error(text: &str, code: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": true,
        "_meta": {"kenari.id/error": {"code": code}},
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

#[cfg(test)]
mod tests;
