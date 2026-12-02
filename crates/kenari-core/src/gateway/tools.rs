//! kenari Connect's tools from the shell: `GET /v1/tools` and `tools/call` over `POST /mcp`
//! (DESIGN.md §7, `kenari tools` and `kenari tool`), plus the download of a file a tool
//! result lists under `{gateway}/media/`.
//!
//! The calls go through the same agent as the rest of the [`Client`]: its user agent, its
//! connect timeout, no redirects (the arguments, a file among them, go to the gateway only)
//! and the proxy from the environment. Two limits differ, per request: the list may take a
//! minute, and a tool call or a download half an hour, because the server sets no total
//! limit on a call and keeps an SSE stream alive with heartbeats while a paid answer is made.
//!
//! Errors are [`ToolError`], data and no sentences: the CLI words them from its catalog. Any
//! text of the gateway's that one carries is redacted and capped.

use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use serde_json::{json, Value};

use super::{cause, Client};
use crate::redact::redact_capped;

/// The longest a tool call or a media download may take.
const TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// The longest `GET /v1/tools` may take.
const TOOL_LIST_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest reply read into memory: a tool list, a result, an SSE stream.
const BODY_LIMIT: u64 = 64 * 1024 * 1024;
/// Most characters of a gateway's own reply that reach an error.
const SNIPPET_CAP: usize = 300;
/// The JSON-RPC id of every call. Only the reply that carries it answers the call.
const REQUEST_ID: i64 = 1;

/// Why a tool request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// The gateway could not be reached, or the reply could not be read: the cause.
    Unreachable(String),
    /// HTTP 401: no key, or a key the gateway did not accept.
    Unauthorized,
    /// Another status that is not a success, with the start of the body.
    Status { status: u16, detail: String },
    /// The reply is not what it should be: why.
    BadReply(String),
    /// A JSON-RPC error: its code, when it has one, and its message. -32602 is an unknown tool
    /// or invalid arguments.
    Rpc { code: Option<i64>, message: String },
    /// An SSE stream that ended before the answer came.
    StreamEnded,
    /// A link that is not under `{gateway}/media/`, which is never fetched.
    NotMedia,
    /// A link that holds the API key, raw or percent-encoded, which is never fetched.
    KeyInLink,
}

/// [`cause`], redacted and capped, as the cause of [`ToolError::Unreachable`].
fn unreachable(error: ureq::Error) -> ToolError {
    ToolError::Unreachable(redact_capped(&cause(&error), SNIPPET_CAP))
}

fn snippet(body: &str) -> String {
    redact_capped(body.trim(), SNIPPET_CAP)
}

impl Client {
    /// Send `X-Kenari-Client: <value>` with the tool requests (`[defaults] attribution`,
    /// DESIGN.md §10). `None` sends no such header.
    pub fn with_attribution(mut self, value: Option<String>) -> Client {
        self.attribution = value;
        self
    }

    /// The tool records of `GET /v1/tools` (`data`), as served. Public: no key is sent.
    pub fn tools(&self) -> Result<Vec<Value>, ToolError> {
        let mut request = self
            .agent
            .get(&self.url("/v1/tools"))
            .header("accept", "application/json");
        if let Some(value) = &self.attribution {
            request = request.header("x-kenari-client", value);
        }
        let response = request
            .config()
            .timeout_global(Some(TOOL_LIST_TIMEOUT))
            .build()
            .call()
            .map_err(unreachable)?;
        let status = response.status().as_u16();
        let text = read_text(response.into_body())?;
        if status != 200 {
            return Err(ToolError::Status {
                status,
                detail: snippet(&text),
            });
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| ToolError::BadReply(format!("not JSON: {e}")))?;
        value
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| ToolError::BadReply("no tool list in the reply".to_string()))
    }

    /// `tools/call` of `name` with `arguments` over `POST /mcp`, with the key when the client
    /// has one. The reply is JSON or an SSE stream (heartbeats, progress, then the answer).
    /// `Ok` is the JSON-RPC `result`, an object, which may itself be a failed call (`isError`,
    /// a boolean when present).
    pub fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, ToolError> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": REQUEST_ID,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        });
        let mut request = self
            .agent
            .post(&self.url("/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(key) = &self.key {
            request = request.header("authorization", format!("Bearer {}", key.expose()));
        }
        if let Some(value) = &self.attribution {
            request = request.header("x-kenari-client", value);
        }
        let response = request
            .config()
            .timeout_global(Some(TOOL_CALL_TIMEOUT))
            .build()
            .send(body.to_string())
            .map_err(unreachable)?;
        let status = response.status().as_u16();
        let sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
        if status == 401 {
            return Err(ToolError::Unauthorized);
        }
        if !(200..300).contains(&status) {
            let text = read_text(response.into_body()).unwrap_or_default();
            return Err(ToolError::Status {
                status,
                detail: snippet(&text),
            });
        }
        let message = if sse {
            read_sse(BufReader::new(
                response.into_body().into_reader().take(BODY_LIMIT),
            ))?
        } else {
            let text = read_text(response.into_body())?;
            let message: Value = serde_json::from_str(&text)
                .map_err(|e| ToolError::BadReply(format!("not JSON: {e}")))?;
            if !answers_the_call(&message) {
                return Err(ToolError::BadReply(
                    "the reply does not answer this call".to_string(),
                ));
            }
            message
        };
        if let Some(error) = message.get("error").filter(|e| !e.is_null()) {
            let text = error
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| error.to_string());
            return Err(ToolError::Rpc {
                code: error.get("code").and_then(Value::as_i64),
                message: snippet(&text),
            });
        }
        match message.get("result") {
            Some(result) if result.get("isError").is_some_and(|e| !e.is_boolean()) => {
                Err(ToolError::BadReply("isError is not a boolean".to_string()))
            }
            Some(result) if result.is_object() => Ok(result.clone()),
            Some(_) => Err(ToolError::BadReply(
                "the result is not an object".to_string(),
            )),
            None => Err(ToolError::BadReply("no result in the reply".to_string())),
        }
    }

    /// The link `url`, normalised, when it is under this gateway's `/media/`: the same scheme,
    /// host and port, no user, and a path that starts there.
    fn media_url(&self, url: &str) -> Option<url::Url> {
        let url = url::Url::parse(url).ok()?;
        let origin = url::Url::parse(&self.gateway.origin()).ok()?;
        let ok = url.scheme() == origin.scheme()
            && url.host_str() == origin.host_str()
            && url.port_or_known_default() == origin.port_or_known_default()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path().starts_with("/media/");
        ok.then_some(url)
    }

    /// A file a tool result lists, from a link under `{gateway}/media/` only (anything else
    /// is [`ToolError::NotMedia`] and is not requested). The URL fetched is the parsed one that
    /// passed that check, never the raw text. A link that holds the key is refused before any
    /// request. No key is sent: the link is the capability. The caller reads the body and caps
    /// what it writes.
    pub fn media(&self, url: &str) -> Result<impl Read + 'static, ToolError> {
        let holds_key = |text: &str| {
            self.key.as_ref().is_some_and(|key| {
                text.contains(key.expose()) || percent_decoded(text).contains(key.expose())
            })
        };
        if holds_key(url) {
            return Err(ToolError::KeyInLink);
        }
        let url = self.media_url(url).ok_or(ToolError::NotMedia)?;
        // And the URL as it will be sent, which parsing may have rewritten.
        if holds_key(url.as_str()) {
            return Err(ToolError::KeyInLink);
        }
        let mut request = self.agent.get(url.as_str());
        if let Some(value) = &self.attribution {
            request = request.header("x-kenari-client", value);
        }
        let response = request
            .config()
            .timeout_global(Some(TOOL_CALL_TIMEOUT))
            .build()
            .call()
            .map_err(unreachable)?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(ToolError::Status {
                status,
                detail: String::new(),
            });
        }
        Ok(response.into_body().into_reader())
    }
}

/// `text` with every `%XX` escape decoded (anything that is not valid UTF-8 afterwards is
/// replaced), to look for a key a link carries encoded.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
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

/// Whether a JSON-RPC message is the response to this call: its id is [`REQUEST_ID`], and it
/// has a `result` or an `error` that is not null.
fn answers_the_call(message: &Value) -> bool {
    message.get("id").and_then(Value::as_i64) == Some(REQUEST_ID)
        && (message.get("result").is_some() || message.get("error").is_some_and(|e| !e.is_null()))
}

/// A reply body as text, [`BODY_LIMIT`] at most. A body that cannot be read (reset, timeout,
/// too large) is that error, not an empty text.
fn read_text(body: ureq::Body) -> Result<String, ToolError> {
    body.into_with_config()
        .limit(BODY_LIMIT)
        .read_to_string()
        .map_err(unreachable)
}

/// Reads an SSE stream until the first event that answers this call ([`answers_the_call`]).
/// Comment lines (`: keepalive`), notifications and responses to another id are skipped. A
/// line is decoded lossily, so a byte that is not UTF-8 in an event that is skipped anyway
/// cannot fail a call that has already been charged.
fn read_sse(mut reader: impl BufRead) -> Result<Value, ToolError> {
    let mut data = String::new();
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let n = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| ToolError::Unreachable(redact_capped(&e.to_string(), SNIPPET_CAP)))?;
        let line = String::from_utf8_lossy(&raw);
        let l = line.trim_end_matches(['\n', '\r']);
        if n == 0 || l.is_empty() {
            if !data.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(&data) {
                    if answers_the_call(&v) {
                        return Ok(v);
                    }
                }
                data.clear();
            }
            if n == 0 {
                return Err(ToolError::StreamEnded);
            }
            continue;
        }
        if l.starts_with(':') {
            continue;
        }
        let (field, value) = match l.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (l, ""),
        };
        if field == "data" {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_server::{Recorded, Reply, TestServer};
    use super::super::Timeouts;
    use super::*;
    use crate::credentials::ApiKey;
    use crate::endpoint::Gateway;

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    fn client_for(server: &TestServer, key: Option<&str>) -> Client {
        let gateway = Gateway::parse(&server.origin(), true).unwrap();
        Client::build(
            gateway,
            key.map(|k| ApiKey::parse(k).unwrap()),
            false,
            Timeouts {
                connect: Duration::from_secs(2),
                total: Duration::from_secs(3),
            },
        )
    }

    fn sse(body: &str) -> Reply {
        Reply {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    #[test]
    fn sse_skips_keepalives_and_reads_the_response() {
        let s = ": keepalive\n\n: keepalive\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[]}}\n\n";
        let v = read_sse(s.as_bytes()).unwrap();
        assert_eq!(v["id"], 1);
        assert!(v["result"]["content"].is_array());
    }

    #[test]
    fn sse_handles_crlf_multiline_and_no_trailing_blank() {
        let s = ": keepalive\r\n\r\ndata: {\"id\":1,\r\ndata: \"result\":{\"x\":2}}";
        let v = read_sse(s.as_bytes()).unwrap();
        assert_eq!(v["result"]["x"], 2);
    }

    #[test]
    fn sse_skips_notifications_before_the_response() {
        let s = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\ndata:{\"id\":1,\"error\":{\"message\":\"no\"}}\n\n";
        let v = read_sse(s.as_bytes()).unwrap();
        assert_eq!(v["error"]["message"], "no");
    }

    #[test]
    fn sse_skips_a_response_to_another_id_and_a_null_error() {
        let s = "data: {\"id\":7,\"result\":{\"other\":true}}\n\ndata: {\"id\":1,\"error\":null}\n\ndata: {\"id\":1,\"result\":{\"mine\":true}}\n\n";
        let v = read_sse(s.as_bytes()).unwrap();
        assert_eq!(v["result"]["mine"], true);
    }

    #[test]
    fn a_byte_that_is_not_utf8_in_a_skipped_event_does_not_fail_the_call() {
        let s = b": keep\xffalive\n\ndata: {\"method\":\"notifications/progress\",\"m\":\"\xfe\"}\n\ndata: {\"id\":1,\"result\":{\"ok\":1}}\n\n";
        let v = read_sse(&s[..]).unwrap();
        assert_eq!(v["result"]["ok"], 1);
    }

    #[test]
    fn sse_without_an_answer_is_an_error() {
        assert_eq!(
            read_sse(": keepalive\n\n".as_bytes()).unwrap_err(),
            ToolError::StreamEnded
        );
    }

    #[test]
    fn the_list_is_the_data_array_and_sends_no_key() {
        let server = TestServer::start(|_| {
            Reply::json(
                200,
                r#"{"object":"list","data":[{"name":"kenari_balance"}]}"#,
            )
        });
        let client = client_for(&server, Some(KEY)).with_attribution(Some("kenari/9".into()));
        let tools = client.tools().unwrap();
        assert_eq!(tools[0]["name"], "kenari_balance");
        let seen = &server.recorded()[0];
        assert_eq!(
            (seen.method.as_str(), seen.target.as_str()),
            ("GET", "/v1/tools")
        );
        assert_eq!(seen.header("authorization"), None);
        assert_eq!(seen.header("x-kenari-client"), Some("kenari/9"));
        assert_eq!(
            seen.header("user-agent"),
            Some(super::super::user_agent().as_str())
        );
    }

    #[test]
    fn a_list_that_is_not_one_is_a_bad_reply_and_a_status_is_named() {
        let server = TestServer::start(|_| Reply::json(200, r#"{"data":{}}"#));
        assert!(matches!(
            client_for(&server, None).tools(),
            Err(ToolError::BadReply(_))
        ));
        let server = TestServer::start(|_| Reply::text(503, "down for a moment"));
        assert_eq!(
            client_for(&server, None).tools().unwrap_err(),
            ToolError::Status {
                status: 503,
                detail: "down for a moment".into()
            }
        );
    }

    fn rpc_result(_: &Recorded) -> Reply {
        Reply::json(
            200,
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"hi"}]}}"#,
        )
    }

    #[test]
    fn a_call_posts_json_rpc_with_the_key_and_both_accept_types() {
        let server = TestServer::start(rpc_result);
        let client = client_for(&server, Some(KEY)).with_attribution(Some("kenari/9".into()));
        let result = client
            .call_tool("kenari_web_search", json!({"query": "q"}))
            .unwrap();
        assert_eq!(result["content"][0]["text"], "hi");
        let seen = &server.recorded()[0];
        assert_eq!(
            (seen.method.as_str(), seen.target.as_str()),
            ("POST", "/mcp")
        );
        assert_eq!(
            seen.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(
            seen.header("accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(seen.header("x-kenari-client"), Some("kenari/9"));
        let sent: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(
            sent,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "kenari_web_search", "arguments": {"query": "q"}}})
        );
    }

    #[test]
    fn a_call_without_a_key_sends_none_and_without_attribution_no_header() {
        let server = TestServer::start(rpc_result);
        client_for(&server, None)
            .call_tool("kenari_search_docs", json!({}))
            .unwrap();
        let seen = &server.recorded()[0];
        assert_eq!(seen.header("authorization"), None);
        assert_eq!(seen.header("x-kenari-client"), None);
    }

    #[test]
    fn a_call_reads_an_sse_reply() {
        let server = TestServer::start(|_| {
            sse(": keepalive\n\ndata: {\"method\":\"notifications/progress\"}\n\ndata: {\"id\":1,\"result\":{\"ok\":true}}\n\n")
        });
        let result = client_for(&server, Some(KEY))
            .call_tool("kenari_music", json!({}))
            .unwrap();
        assert_eq!(result["ok"], true);
    }

    #[test]
    fn statuses_and_rpc_errors_are_told_apart() {
        let server = TestServer::start(|_| Reply::text(401, "invalid key"));
        assert_eq!(
            client_for(&server, Some(KEY))
                .call_tool("t", json!({}))
                .unwrap_err(),
            ToolError::Unauthorized
        );
        let echo = format!("boom for {KEY}");
        let server = TestServer::start(move |_| Reply::text(500, &echo));
        let err = client_for(&server, Some(KEY))
            .call_tool("t", json!({}))
            .unwrap_err();
        assert_eq!(
            err,
            ToolError::Status {
                status: 500,
                detail: "boom for kn-****".into()
            }
        );
        let server = TestServer::start(|_| {
            Reply::json(
                200,
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"bad params"}}"#,
            )
        });
        assert_eq!(
            client_for(&server, Some(KEY))
                .call_tool("t", json!({}))
                .unwrap_err(),
            ToolError::Rpc {
                code: Some(-32602),
                message: "bad params".into()
            }
        );
        let server = TestServer::start(|_| Reply::json(200, r#"{"jsonrpc":"2.0","id":1}"#));
        assert!(matches!(
            client_for(&server, Some(KEY)).call_tool("t", json!({})),
            Err(ToolError::BadReply(_))
        ));
    }

    #[test]
    fn only_the_reply_to_this_id_with_an_object_result_is_an_answer() {
        let server = TestServer::start(|_| {
            Reply::json(200, r#"{"jsonrpc":"2.0","id":2,"result":{"content":[]}}"#)
        });
        assert!(matches!(
            client_for(&server, Some(KEY)).call_tool("t", json!({})),
            Err(ToolError::BadReply(_))
        ));
        let server =
            TestServer::start(|_| Reply::json(200, r#"{"jsonrpc":"2.0","id":1,"result":[1]}"#));
        assert!(matches!(
            client_for(&server, Some(KEY)).call_tool("t", json!({})),
            Err(ToolError::BadReply(_))
        ));
        for is_error in ["null", "\"true\"", "1"] {
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":1,"result":{{"content":[],"isError":{is_error}}}}}"#
            );
            let server = TestServer::start(move |_| Reply::json(200, &body));
            assert!(
                matches!(
                    client_for(&server, Some(KEY)).call_tool("t", json!({})),
                    Err(ToolError::BadReply(_))
                ),
                "{is_error}"
            );
        }
        let server = TestServer::start(|_| {
            Reply::json(
                200,
                r#"{"jsonrpc":"2.0","id":1,"error":null,"result":{"content":[]}}"#,
            )
        });
        let result = client_for(&server, Some(KEY))
            .call_tool("t", json!({}))
            .unwrap();
        assert_eq!(result, json!({"content": []}));
    }

    // A call may take far longer than the 10 s every other request is held to: its own limit
    // is set per request.
    #[test]
    fn a_call_longer_than_the_clients_total_timeout_still_succeeds() {
        let server = TestServer::start(|r| {
            let mut reply = rpc_result(r);
            reply.delay = Duration::from_millis(900);
            reply
        });
        let gateway = Gateway::parse(&server.origin(), true).unwrap();
        let client = Client::build(
            gateway,
            None,
            false,
            Timeouts {
                connect: Duration::from_secs(2),
                total: Duration::from_millis(300),
            },
        );
        assert!(matches!(
            client.models(),
            Err(crate::Error::Message(m)) if m.ends_with("timed out")
        ));
        let result = client.call_tool("kenari_search_docs", json!({})).unwrap();
        assert_eq!(result["content"][0]["text"], "hi");
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let target = TestServer::start(rpc_result);
        let location = format!("{}/mcp", target.origin());
        let server = TestServer::start(move |_| {
            let mut r = Reply::text(307, "");
            r.headers.push(("location".into(), location.clone()));
            r
        });
        let err = client_for(&server, Some(KEY))
            .call_tool("t", json!({}))
            .unwrap_err();
        assert!(
            matches!(err, ToolError::Status { status: 307, .. }),
            "{err:?}"
        );
        assert!(target.recorded().is_empty());
    }

    #[test]
    fn only_links_under_the_gateways_media_are_fetched() {
        let server = TestServer::start(|_| Reply::text(200, "BYTES"));
        let client = client_for(&server, Some(KEY));
        let origin = server.origin();
        let mut body = String::new();
        client
            .media(&format!("{origin}/media/tok/a.mp3"))
            .unwrap()
            .read_to_string(&mut body)
            .unwrap();
        assert_eq!(body, "BYTES");
        assert_eq!(server.recorded()[0].header("authorization"), None);
        for url in [
            format!("{origin}/v1/models"),
            format!("{origin}/mediafoo/x"),
            "http://other.invalid/media/x.mp3".to_string(),
            format!("{}/media/x", origin.replace("127.0.0.1", "localhost")),
            "not a url".to_string(),
        ] {
            assert!(
                matches!(client.media(&url), Err(ToolError::NotMedia)),
                "{url}"
            );
        }
        assert_eq!(server.recorded().len(), 1);
    }

    #[test]
    fn a_link_that_holds_the_key_is_never_fetched() {
        let server = TestServer::start(|_| Reply::text(200, "BYTES"));
        let client = client_for(&server, Some(KEY));
        let origin = server.origin();
        let encoded: String = KEY.chars().map(|c| format!("%{:02X}", c as u32)).collect();
        for url in [
            format!("{origin}/media/{KEY}/a.png"),
            format!("{origin}/media/a.png?k={KEY}"),
            format!("{origin}/media/{encoded}/a.png"),
            // A tab inside the key: the raw text does not hold it, the URL the parser makes
            // (which drops tabs and newlines) and would send does.
            format!("{origin}/media/{}\t{}/a.png", &KEY[..10], &KEY[10..]),
        ] {
            assert_eq!(
                client.media(&url).err(),
                Some(ToolError::KeyInLink),
                "{url}"
            );
        }
        assert!(server.recorded().is_empty());
    }

    #[test]
    fn the_url_fetched_is_the_normalised_one_that_passed_the_check() {
        let server = TestServer::start(|_| Reply::text(200, "BYTES"));
        let client = client_for(&server, None);
        let origin = server.origin();
        client.media(&format!("{origin}/media/a/../b.png")).unwrap();
        assert_eq!(server.recorded()[0].target, "/media/b.png");
        assert!(matches!(
            client.media(&format!("{origin}/media/../v1/models")),
            Err(ToolError::NotMedia)
        ));
        assert_eq!(server.recorded().len(), 1);
    }

    #[test]
    fn a_media_status_that_is_not_200_is_an_error() {
        let server = TestServer::start(|_| Reply::text(404, "gone"));
        let client = client_for(&server, None);
        let url = format!("{}/media/x", server.origin());
        assert!(matches!(
            client.media(&url),
            Err(ToolError::Status { status: 404, .. })
        ));
    }
}
