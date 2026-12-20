//! Drives every route with raw HTTP over a plain `TcpStream` and parses the SSE by
//! hand, so the tests see exactly the bytes a real client would, with no HTTP client
//! library smoothing anything over.

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::{json, Value};

use crate::{FakeGateway, Handle, Options, Script};

pub(crate) const KEY: &str = "kn-test-key";

fn fixture() -> Value {
    json!({"object": "list", "data": [
        {"id": "glm-5", "object": "model"},
        {"id": "claude-sonnet-x", "object": "model"},
    ]})
}

pub(crate) fn gateway(script: Script) -> Handle {
    FakeGateway::start(Options {
        models_fixture: fixture(),
        script,
    })
}

pub(crate) struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }

    /// `(event name, data)` per frame.
    pub fn sse(&self) -> Vec<(Option<String>, String)> {
        self.body
            .split("\n\n")
            .filter(|f| !f.trim().is_empty())
            .map(|frame| {
                let mut event = None;
                let mut data = Vec::new();
                for line in frame.lines() {
                    if let Some(e) = line.strip_prefix("event: ") {
                        event = Some(e.to_owned());
                    } else if let Some(d) = line.strip_prefix("data: ") {
                        data.push(d.to_owned());
                    }
                }
                (event, data.join("\n"))
            })
            .collect()
    }

    fn sse_json(&self) -> Vec<(String, Value)> {
        self.sse()
            .into_iter()
            .map(|(e, d)| (e.unwrap_or_default(), serde_json::from_str(&d).unwrap()))
            .collect()
    }
}

fn dechunk(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    loop {
        let Some((size_line, after)) = rest.split_once("\r\n") else {
            return out;
        };
        let size = usize::from_str_radix(size_line.trim(), 16).expect("chunk size");
        if size == 0 {
            return out;
        }
        out.push_str(&after[..size]);
        rest = &after[size + 2..];
    }
}

pub(crate) fn request(
    gw: &Handle,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", gw.port())).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(body.unwrap_or(""));
    s.write_all(req.as_bytes()).unwrap();

    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let raw = String::from_utf8(raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").expect("http head");
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    Resp {
        status,
        headers,
        body: if chunked {
            dechunk(body)
        } else {
            body.to_owned()
        },
    }
}

fn post(gw: &Handle, path: &str, body: &Value) -> Resp {
    let auth = format!("Bearer {KEY}");
    request(
        gw,
        "POST",
        path,
        &[("Authorization", &auth)],
        Some(&body.to_string()),
    )
}

fn post_messages(gw: &Handle, body: &Value) -> Resp {
    request(
        gw,
        "POST",
        "/v1/messages",
        &[("x-api-key", KEY)],
        Some(&body.to_string()),
    )
}

fn tool_script() -> Script {
    Script::ToolCall {
        name: "read_file".into(),
        arguments: json!({"path": "src/main.rs", "note": "héllo ☺️"}),
    }
}

fn tools() -> Value {
    json!([{"type": "function", "function": {"name": "read_file", "parameters": {"type": "object"}}}])
}

// ---------------------------------------------------------------- models and auth

#[test]
fn models_is_public_and_served_verbatim() {
    let gw = gateway(Script::Echo);
    let r = request(&gw, "GET", "/v1/models", &[], None);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("application/json"));
    assert_eq!(r.json(), fixture());
}

#[test]
fn url_has_no_trailing_slash_and_no_v1() {
    let gw = gateway(Script::Echo);
    assert_eq!(gw.url(), format!("http://127.0.0.1:{}", gw.port()));
}

#[test]
fn missing_key_is_a_plain_text_401_on_every_chat_route() {
    // The real gateway answers 401 with plain text, not JSON (docs/errors.md).
    let gw = gateway(Script::Echo);
    for path in ["/v1/chat/completions", "/v1/responses", "/v1/messages"] {
        let r = request(&gw, "POST", path, &[], Some(r#"{"model":"glm-5"}"#));
        assert_eq!(r.status, 401, "{path}");
        assert_eq!(r.body, "missing authorization", "{path}");
        assert!(r.header("content-type").unwrap().starts_with("text/plain"));
    }
}

#[test]
fn keys_without_the_kn_prefix_are_rejected() {
    let gw = gateway(Script::Echo);
    let body = r#"{"model":"glm-5"}"#;
    let bad = [
        ("Authorization", "Bearer sk-abc"),
        ("Authorization", "Bearer kn-"),
        ("Authorization", "Bearer "),
        ("x-api-key", "sk-abc"),
        ("Authorization", "Basic a24tYWJj"),
    ];
    for (k, v) in bad {
        let r = request(&gw, "POST", "/v1/chat/completions", &[(k, v)], Some(body));
        assert_eq!(
            (r.status, r.body.as_str()),
            (401, "invalid key"),
            "{k}: {v}"
        );
    }
}

#[test]
fn a_bad_bearer_is_not_rescued_by_a_good_x_api_key() {
    let gw = gateway(Script::Echo);
    let r = request(
        &gw,
        "POST",
        "/v1/chat/completions",
        &[("Authorization", "Bearer nope"), ("x-api-key", KEY)],
        Some(r#"{"model":"glm-5"}"#),
    );
    assert_eq!(r.status, 401);
}

#[test]
fn both_auth_styles_work_on_every_chat_route() {
    let gw = gateway(Script::Echo);
    for path in ["/v1/chat/completions", "/v1/responses", "/v1/messages"] {
        for (k, v) in [
            ("Authorization", "Bearer kn-abc"),
            ("authorization", "bearer kn-abc"),
            ("x-api-key", "kn-abc"),
        ] {
            let r = request(&gw, "POST", path, &[(k, v)], Some(r#"{"model":"glm-5"}"#));
            assert_eq!(r.status, 200, "{path} {k}");
        }
    }
}

// ------------------------------------------------------------------------- errors

#[test]
fn unknown_model_is_400_model_not_found_in_openai_shape() {
    let gw = gateway(Script::Echo);
    for path in ["/v1/chat/completions", "/v1/responses"] {
        let r = post(&gw, path, &json!({"model": "gpt-nope", "stream": true}));
        assert_eq!(r.status, 400, "{path}");
        let e = &r.json()["error"];
        assert_eq!(e["code"], "model_not_found");
        assert_eq!(e["type"], "model_not_found");
        assert_eq!(e["param"], Value::Null);
        assert!(e["message"].as_str().unwrap().contains("gpt-nope"));
        assert!(e["message"].as_str().unwrap().contains("GET /v1/models"));
    }
}

#[test]
fn unknown_model_on_messages_uses_the_anthropic_shape() {
    let gw = gateway(Script::Echo);
    let r = post_messages(
        &gw,
        &json!({"model": "gpt-nope", "max_tokens": 8, "messages": []}),
    );
    assert_eq!(r.status, 400);
    let v = r.json();
    assert_eq!(v["type"], "error");
    assert_eq!(v["error"]["type"], "not_found_error");
    assert!(
        v["error"].get("code").is_none(),
        "Messages errors have no `code`"
    );
}

#[test]
fn missing_model_and_bad_json_are_400_bad_request() {
    let gw = gateway(Script::Echo);
    let r = post(&gw, "/v1/chat/completions", &json!({"messages": []}));
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"]["code"], "bad_request");

    let auth = format!("Bearer {KEY}");
    let r = request(
        &gw,
        "POST",
        "/v1/messages",
        &[("Authorization", &auth)],
        Some("{not json"),
    );
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"]["type"], "invalid_request_error");
}

#[test]
fn unknown_route_is_404_json() {
    let gw = gateway(Script::Echo);
    let r = request(&gw, "POST", "/v1/nope", &[], None);
    assert_eq!(r.status, 404);
    assert_eq!(r.json()["error"]["code"], "not_found");
}

// -------------------------------------------------------------------- Chat format

#[test]
fn chat_text_non_streaming() {
    let gw = gateway(Script::Text("pong".into()));
    let r = post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "messages": [{"role": "user", "content": "ping"}]}),
    );
    assert_eq!(r.status, 200);
    assert!(r.header("request-id").is_some());
    let v = r.json();
    assert_eq!(v["object"], "chat.completion");
    assert_eq!(v["model"], "glm-5");
    assert_eq!(
        v["choices"][0]["message"],
        json!({"role": "assistant", "content": "pong"})
    );
    assert_eq!(v["choices"][0]["finish_reason"], "stop");
    let u = &v["usage"];
    assert_eq!(
        u["total_tokens"].as_u64().unwrap(),
        u["prompt_tokens"].as_u64().unwrap() + u["completion_tokens"].as_u64().unwrap()
    );
}

#[test]
fn chat_text_stream_matches_documented_shape() {
    let gw = gateway(Script::Text("1, 2, 3 and then some more words".into()));
    let r = post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "stream": true, "messages": []}),
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("text/event-stream"));
    assert_eq!(r.header("cache-control"), Some("no-cache, no-transform"));
    assert_eq!(r.header("x-accel-buffering"), Some("no"));

    let frames = r.sse();
    assert!(
        frames.iter().all(|(event, _)| event.is_none()),
        "Chat frames are data-only"
    );
    assert_eq!(frames.last().unwrap().1, "[DONE]");

    let chunks: Vec<Value> = frames[..frames.len() - 1]
        .iter()
        .map(|(_, d)| serde_json::from_str(d).unwrap())
        .collect();
    assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
    assert!(chunks
        .iter()
        .all(|c| c["object"] == "chat.completion.chunk" && c["id"] == chunks[0]["id"]));
    let text: String = chunks
        .iter()
        .filter_map(|c| c["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(text, "1, 2, 3 and then some more words");
    assert!(chunks.len() > 3, "text is delivered in several deltas");

    let last = chunks.last().unwrap();
    assert_eq!(last["choices"][0]["delta"], json!({}));
    assert_eq!(last["choices"][0]["finish_reason"], "stop");
    assert!(last["usage"]["completion_tokens"].as_u64().unwrap() > 0);
    // usage rides only on the last chunk, never on its own chunk with empty `choices`
    assert!(chunks[..chunks.len() - 1]
        .iter()
        .all(|c| c.get("usage").is_none()));
}

#[test]
fn chat_tool_call_then_follow_up_text() {
    let gw = gateway(tool_script());
    let first = json!({"model": "glm-5", "stream": true, "tools": tools(),
                       "messages": [{"role": "user", "content": "read it"}]});
    let r = post(&gw, "/v1/chat/completions", &first);
    let chunks: Vec<Value> = r
        .sse()
        .iter()
        .filter(|(_, d)| d != "[DONE]")
        .map(|(_, d)| serde_json::from_str(d).unwrap())
        .collect();

    let opening = &chunks[1]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(opening["index"], 0);
    assert_eq!(opening["type"], "function");
    assert_eq!(opening["function"]["name"], "read_file");
    assert_eq!(opening["function"]["arguments"], "");
    let call_id = opening["id"].as_str().unwrap().to_owned();

    let args: String = chunks[2..]
        .iter()
        .filter_map(|c| c["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"].as_str())
        .collect();
    let args: Value = serde_json::from_str(&args).unwrap();
    assert_eq!(args, json!({"path": "src/main.rs", "note": "héllo ☺️"}));
    assert_eq!(
        chunks.last().unwrap()["choices"][0]["finish_reason"],
        "tool_calls"
    );

    // The follow-up carries the tool result as its last turn.
    let second = json!({"model": "glm-5", "tools": tools(), "messages": [
        {"role": "user", "content": "read it"},
        {"role": "assistant", "content": null, "tool_calls": [{"id": call_id, "type": "function",
            "function": {"name": "read_file", "arguments": "{}"}}]},
        {"role": "tool", "tool_call_id": call_id, "content": "fn main() {}"}]});
    let v = post(&gw, "/v1/chat/completions", &second).json();
    assert_eq!(v["choices"][0]["finish_reason"], "stop");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "tool result received: fn main() {}"
    );
}

#[test]
fn chat_tool_call_non_streaming() {
    let gw = gateway(tool_script());
    let v = post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "tools": tools(), "messages": []}),
    )
    .json();
    let c = &v["choices"][0];
    assert_eq!(c["finish_reason"], "tool_calls");
    assert_eq!(c["message"]["content"], Value::Null);
    let call = &c["message"]["tool_calls"][0];
    assert_eq!(call["function"]["name"], "read_file");
    // OpenAI carries arguments as a JSON *string*.
    let args: Value =
        serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(args["path"], "src/main.rs");
}

#[test]
fn tool_script_without_declared_tools_answers_text() {
    // Harnesses send tool-less side requests (titles, summaries); a tool call there
    // would break them.
    let gw = gateway(tool_script());
    let v = post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "messages": []}),
    )
    .json();
    assert_eq!(v["choices"][0]["finish_reason"], "stop");
}

#[test]
fn a_new_user_turn_after_an_old_tool_result_gets_a_fresh_tool_call() {
    let gw = gateway(tool_script());
    let body = json!({"model": "glm-5", "tools": tools(), "messages": [
        {"role": "tool", "tool_call_id": "c", "content": "old"},
        {"role": "user", "content": "again"}]});
    let v = post(&gw, "/v1/chat/completions", &body).json();
    assert_eq!(v["choices"][0]["finish_reason"], "tool_calls");
}

// --------------------------------------------------------------- Responses format

#[test]
fn responses_text_non_streaming_has_the_fields_sdks_require() {
    let gw = gateway(Script::Text("pong".into()));
    let v = post(
        &gw,
        "/v1/responses",
        &json!({"model": "glm-5", "input": "ping"}),
    )
    .json();
    assert_eq!(v["object"], "response");
    assert_eq!(v["status"], "completed");
    for required in [
        "id",
        "created_at",
        "model",
        "output",
        "parallel_tool_calls",
        "tool_choice",
        "tools",
        "usage",
    ] {
        assert!(v.get(required).is_some(), "missing {required}");
    }
    let item = &v["output"][0];
    assert_eq!(item["type"], "message");
    assert_eq!(
        item["content"][0],
        json!({"type": "output_text", "text": "pong", "annotations": []})
    );
    assert_eq!(v["usage"]["input_tokens_details"]["cached_tokens"], 0);
}

#[test]
fn responses_text_stream_event_names_and_sequence() {
    let gw = gateway(Script::Text("hello there, friend".into()));
    let r = post(
        &gw,
        "/v1/responses",
        &json!({"model": "glm-5", "stream": true, "input": "hi"}),
    );
    assert_eq!(r.header("content-type"), Some("text/event-stream"));
    let events = r.sse_json();

    let names: Vec<&str> = events.iter().map(|(e, _)| e.as_str()).collect();
    assert_eq!(names.first(), Some(&"response.created"));
    assert_eq!(names[1], "response.output_item.added");
    assert_eq!(names[names.len() - 2], "response.output_item.done");
    assert_eq!(names.last(), Some(&"response.completed"));
    // the gateway never sends these (docs/streaming.md)
    for absent in [
        "response.in_progress",
        "response.content_part.added",
        "response.output_text.done",
    ] {
        assert!(!names.contains(&absent), "{absent} must not be sent");
    }

    for (i, (event, data)) in events.iter().enumerate() {
        assert_eq!(data["type"], event.as_str());
        assert_eq!(data["sequence_number"], i);
    }
    let text: String = events
        .iter()
        .filter(|(e, _)| e == "response.output_text.delta")
        .map(|(_, d)| d["delta"].as_str().unwrap())
        .collect();
    assert_eq!(text, "hello there, friend");

    assert_eq!(events[0].1["response"]["status"], "in_progress");
    let done = &events.last().unwrap().1["response"];
    assert_eq!(done["status"], "completed");
    assert_eq!(
        done["output"][0]["content"][0]["text"],
        "hello there, friend"
    );
    assert!(done["usage"]["output_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn responses_tool_call_stream_then_follow_up() {
    let gw = gateway(tool_script());
    let tools =
        json!([{"type": "function", "name": "read_file", "parameters": {"type": "object"}}]);
    let r = post(
        &gw,
        "/v1/responses",
        &json!({"model": "glm-5", "stream": true, "tools": tools, "input": "go"}),
    );
    let events = r.sse_json();

    assert_eq!(events[1].1["item"]["type"], "function_call");
    assert_eq!(events[1].1["item"]["name"], "read_file");
    let args: String = events
        .iter()
        .filter(|(e, _)| e == "response.function_call_arguments.delta")
        .map(|(_, d)| d["delta"].as_str().unwrap())
        .collect();
    let done = events
        .iter()
        .find(|(e, _)| e == "response.function_call_arguments.done")
        .unwrap();
    assert_eq!(done.1["arguments"], args.as_str());
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap()["path"],
        "src/main.rs"
    );
    let item_done = events
        .iter()
        .find(|(e, _)| e == "response.output_item.done")
        .unwrap();
    let call_id = item_done.1["item"]["call_id"].as_str().unwrap();

    let follow = json!({"model": "glm-5", "tools": tools, "input": [
        {"role": "user", "content": "go"},
        {"type": "function_call", "call_id": call_id, "name": "read_file", "arguments": args},
        {"type": "function_call_output", "call_id": call_id, "output": "contents"}]});
    let v = post(&gw, "/v1/responses", &follow).json();
    assert_eq!(
        v["output"][0]["content"][0]["text"],
        "tool result received: contents"
    );
}

// ---------------------------------------------------------------- Messages format

#[test]
fn messages_text_non_streaming() {
    let gw = gateway(Script::Text("pong".into()));
    let v = post_messages(
        &gw,
        &json!({"model": "claude-sonnet-x", "max_tokens": 16,
        "messages": [{"role": "user", "content": "ping"}]}),
    )
    .json();
    assert_eq!(v["type"], "message");
    assert_eq!(v["role"], "assistant");
    assert_eq!(v["content"], json!([{"type": "text", "text": "pong"}]));
    assert_eq!(v["stop_reason"], "end_turn");
    assert_eq!(v["stop_sequence"], Value::Null);
    assert!(v["usage"]["input_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn messages_text_stream_event_order() {
    let gw = gateway(Script::Text("one two three four".into()));
    let r = post_messages(
        &gw,
        &json!({"model": "claude-sonnet-x", "max_tokens": 16, "stream": true, "messages": []}),
    );
    let events = r.sse_json();
    let names: Vec<&str> = events.iter().map(|(e, _)| e.as_str()).collect();

    assert_eq!(
        &names[..4],
        [
            "message_start",
            "ping",
            "content_block_start",
            "content_block_delta"
        ]
    );
    assert_eq!(
        &names[names.len() - 3..],
        ["content_block_stop", "message_delta", "message_stop"]
    );
    for (event, data) in &events {
        assert_eq!(
            data["type"],
            event.as_str(),
            "data.type mirrors the event name"
        );
    }
    assert_eq!(events[0].1["message"]["usage"]["output_tokens"], 0);
    assert_eq!(events[0].1["message"]["stop_reason"], Value::Null);
    let text: String = events
        .iter()
        .filter(|(e, _)| e == "content_block_delta")
        .map(|(_, d)| d["delta"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "one two three four");
    let delta = &events[events.len() - 2].1;
    assert_eq!(delta["delta"]["stop_reason"], "end_turn");
    assert!(delta["usage"]["output_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn messages_tool_use_stream_then_follow_up() {
    let gw = gateway(tool_script());
    let tools = json!([{"name": "read_file", "input_schema": {"type": "object"}}]);
    let r = post_messages(
        &gw,
        &json!({"model": "claude-sonnet-x", "max_tokens": 16, "stream": true,
        "tools": tools, "messages": [{"role": "user", "content": "go"}]}),
    );
    let events = r.sse_json();

    let start = &events
        .iter()
        .find(|(e, _)| e == "content_block_start")
        .unwrap()
        .1["content_block"];
    assert_eq!(start["type"], "tool_use");
    assert_eq!(start["name"], "read_file");
    assert_eq!(
        start["input"],
        json!({}),
        "input starts empty; the deltas carry the real one"
    );
    let tool_use_id = start["id"].as_str().unwrap();
    let json_text: String = events
        .iter()
        .filter(|(e, _)| e == "content_block_delta")
        .map(|(_, d)| {
            assert_eq!(d["delta"]["type"], "input_json_delta");
            d["delta"]["partial_json"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        serde_json::from_str::<Value>(&json_text).unwrap()["path"],
        "src/main.rs"
    );
    assert_eq!(
        events[events.len() - 2].1["delta"]["stop_reason"],
        "tool_use"
    );

    let follow = json!({"model": "claude-sonnet-x", "max_tokens": 16, "tools": tools, "messages": [
        {"role": "user", "content": "go"},
        {"role": "assistant", "content": [{"type": "tool_use", "id": tool_use_id, "name": "read_file", "input": {}}]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool_use_id, "content": "contents"}]}]});
    let v = post_messages(&gw, &follow).json();
    assert_eq!(v["stop_reason"], "end_turn");
    assert_eq!(v["content"][0]["text"], "tool result received: contents");
}

#[test]
fn messages_tool_use_non_streaming_input_is_an_object() {
    let gw = gateway(tool_script());
    let v = post_messages(
        &gw,
        &json!({"model": "claude-sonnet-x", "max_tokens": 16,
        "tools": [{"name": "read_file"}], "messages": []}),
    )
    .json();
    assert_eq!(v["stop_reason"], "tool_use");
    assert_eq!(v["content"][0]["type"], "tool_use");
    assert_eq!(v["content"][0]["input"]["path"], "src/main.rs");
}

// ----------------------------------------------------------------------- Echo

#[test]
fn echo_reports_model_image_and_tool_count_on_every_wire() {
    let gw = gateway(Script::Echo);
    let png = "data:image/png;base64,iVBORw0KGgo=";

    let chat = |image: bool| {
        let mut content = vec![json!({"type": "text", "text": "what is this"})];
        if image {
            content.push(json!({"type": "image_url", "image_url": {"url": png}}));
        }
        let v = post(
            &gw,
            "/v1/chat/completions",
            &json!({"model": "glm-5", "tools": [{}, {}],
            "messages": [{"role": "user", "content": content}]}),
        )
        .json();
        v["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(chat(true), "model=glm-5 image=true tools=2");
    assert_eq!(chat(false), "model=glm-5 image=false tools=2");

    let v = post(
        &gw,
        "/v1/responses",
        &json!({"model": "glm-5", "input": [
        {"role": "user", "content": [{"type": "input_image", "image_url": png}]}]}),
    )
    .json();
    assert_eq!(
        v["output"][0]["content"][0]["text"],
        "model=glm-5 image=true tools=0"
    );

    let v = post_messages(
        &gw,
        &json!({"model": "claude-sonnet-x", "max_tokens": 8, "tools": [{}],
        "messages": [{"role": "user", "content": [{"type": "image",
            "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}}]}]}),
    )
    .json();
    assert_eq!(
        v["content"][0]["text"],
        "model=claude-sonnet-x image=true tools=1"
    );
}

#[test]
fn echo_streams_too() {
    let gw = gateway(Script::Echo);
    let r = post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "stream": true, "messages": []}),
    );
    let text: String = r
        .sse()
        .iter()
        .filter(|(_, d)| d != "[DONE]")
        .filter_map(|(_, d)| {
            serde_json::from_str::<Value>(d).unwrap()["choices"][0]["delta"]["content"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(text, "model=glm-5 image=false tools=0");
}

// ------------------------------------------------------------------- recording

#[test]
fn requests_records_method_path_headers_body_and_status_in_order() {
    let gw = gateway(Script::Text("x".into()));
    request(
        &gw,
        "GET",
        "/v1/models?probe=1",
        &[("User-Agent", "canary/1")],
        None,
    );
    post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "messages": []}),
    );
    request(
        &gw,
        "POST",
        "/v1/messages",
        &[],
        Some(r#"{"model":"glm-5"}"#),
    );
    post(&gw, "/v1/responses", &json!({"model": "nope"}));

    let rec = gw.requests();
    assert_eq!(rec.len(), 4);
    assert_eq!(
        (rec[0].method.as_str(), rec[0].path.as_str(), rec[0].status),
        ("GET", "/v1/models", 200)
    );
    assert_eq!(rec[0].header("USER-AGENT"), Some("canary/1"));
    assert_eq!(rec[0].body_json, Value::Null);

    assert_eq!(rec[1].path, "/v1/chat/completions");
    // R5: the credential is never recorded; the status says it was accepted.
    assert_eq!(rec[1].header("authorization"), Some("kn-****"));
    assert_eq!(rec[1].body_json["model"], "glm-5");
    assert_eq!(rec[1].status, 200);

    // rejected requests are recorded too: the canary asserts on what a harness sent
    assert_eq!((rec[2].path.as_str(), rec[2].status), ("/v1/messages", 401));
    assert_eq!(rec[2].body_json["model"], "glm-5");
    assert_eq!(rec[3].status, 400);
}

#[test]
fn a_request_is_visible_as_soon_as_its_reply_has_been_read() {
    let gw = gateway(Script::Text("x".into()));
    for i in 1..=5 {
        post(
            &gw,
            "/v1/chat/completions",
            &json!({"model": "glm-5", "stream": true, "messages": []}),
        );
        assert_eq!(gw.requests().len(), i);
    }
}

#[test]
fn record_file_gets_one_json_line_per_request_and_is_truncated_at_start() {
    let dir = std::env::temp_dir().join(format!("kenari-fakegw-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.jsonl");
    std::fs::write(&path, "stale line\n").unwrap();

    let gw = FakeGateway::builder(Options {
        models_fixture: fixture(),
        script: Script::Echo,
    })
    .record_to(&path)
    .spawn()
    .unwrap();
    request(&gw, "GET", "/v1/models", &[], None);
    post(
        &gw,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "messages": []}),
    );

    // flushed per request: readable while the gateway is still running
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<crate::Recorded> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines, gw.requests());
    assert_eq!(lines.len(), 2);
    gw.shutdown();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn record_file_in_a_missing_directory_fails_with_the_path_in_the_message() {
    let err = FakeGateway::builder(Options {
        models_fixture: fixture(),
        script: Script::Echo,
    })
    .record_to("/nonexistent-kenari-dir/out.jsonl")
    .spawn()
    .err()
    .expect("must fail");
    assert!(
        err.to_string()
            .contains("/nonexistent-kenari-dir/out.jsonl"),
        "{err}"
    );
}

// ------------------------------------------------------------------- lifecycle

#[test]
fn shutdown_stops_listening_and_instances_are_independent() {
    let a = gateway(Script::Text("a".into()));
    let b = gateway(Script::Text("b".into()));
    assert_ne!(a.port(), b.port());
    post(
        &a,
        "/v1/chat/completions",
        &json!({"model": "glm-5", "messages": []}),
    );
    assert_eq!((a.requests().len(), b.requests().len()), (1, 0));

    let port = a.port();
    a.shutdown();
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(request(&b, "GET", "/v1/models", &[], None).status, 200);
}

#[test]
fn shutdown_does_not_hang_on_an_idle_keep_alive_connection() {
    let gw = gateway(Script::Echo);
    let mut idle = TcpStream::connect(("127.0.0.1", gw.port())).unwrap();
    idle.write_all(b"GET /v1/models HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let mut buf = [0u8; 64];
    let _ = idle.read(&mut buf).unwrap();
    gw.shutdown();
}

#[test]
fn explicit_port_is_honoured_and_a_taken_port_is_an_error() {
    let a = gateway(Script::Echo);
    let err = FakeGateway::builder(Options {
        models_fixture: fixture(),
        script: Script::Echo,
    })
    .port(a.port())
    .spawn()
    .err()
    .expect("port is taken");
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
}

#[test]
fn credentials_are_redacted_in_the_log_and_the_record_file_but_the_request_is_judged_on_the_real_one(
) {
    let dir = std::env::temp_dir().join(format!("kenari-fakegw-redact-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.jsonl");
    let real = "kn-0123456789abcdef0123456789abcdef";
    let gw = FakeGateway::builder(Options {
        models_fixture: fixture(),
        script: Script::Echo,
    })
    .record_to(&path)
    .spawn()
    .unwrap();
    let body = r#"{"model":"glm-5","messages":[]}"#;
    // Bearer, x-api-key, and a key in a header nobody thinks of as a secret.
    let ok = request(
        &gw,
        "POST",
        "/v1/chat/completions",
        &[
            ("Authorization", &format!("Bearer {real}")),
            ("x-api-key", real),
            ("x-forwarded-note", &format!("seen {real} here")),
        ],
        Some(body),
    );
    assert_eq!(ok.status, 200, "accepted on the real key");
    let bad = request(
        &gw,
        "POST",
        "/v1/chat/completions",
        &[("Authorization", "Bearer sk-not-ours-0123456789")],
        Some(body),
    );
    assert_eq!(bad.status, 401, "still judged on what was sent");

    let rec = gw.requests();
    assert_eq!(
        rec[0].header("authorization"),
        Some("kn-****"),
        "R27: the whole value, scheme word included"
    );
    assert_eq!(rec[0].header("x-api-key"), Some("kn-****"));
    assert_eq!(rec[0].header("x-forwarded-note"), Some("seen kn-**** here"));
    assert_eq!(rec[1].header("authorization"), Some("kn-****"));
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(
        !file.contains(real) && !file.contains("sk-not-ours"),
        "{file}"
    );
    assert!(!format!("{rec:?}").contains(real));
    gw.shutdown();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// N2 / R27: a credential header is hidden whole, so a key-shaped scheme word or a
/// trailing token cannot survive. A key anywhere in the path or the JSON body is hidden
/// too, in the memory log and in the JSONL file.
#[test]
fn the_whole_credential_header_and_any_key_in_path_or_body_never_reach_the_log() {
    let dir = std::env::temp_dir().join(format!("kenari-fakegw-n2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.jsonl");
    let real = "kn-abcdefgh12345678";
    let gw = FakeGateway::builder(Options {
        models_fixture: fixture(),
        script: Script::Echo,
    })
    .record_to(&path)
    .spawn()
    .unwrap();
    let body = json!({
        "model": "glm-5",
        "messages": [{"role": "user", "content": format!("my key is {real}")}],
        "metadata": {real: [format!("nested {real}")]},
    })
    .to_string();
    let _ = request(
        &gw,
        "POST",
        "/v1/chat/completions",
        &[
            ("x-api-key", &format!("{real} extra")),
            ("proxy-authorization", &format!("{real} tail")),
            ("x-goog-api-key", real),
        ],
        Some(&body),
    );
    let _ = request(
        &gw,
        "POST",
        &format!("/v1/{real}/chat/completions"),
        &[("Authorization", &format!("{real} Bearer other"))],
        Some(&body),
    );
    let rec = gw.requests();
    assert_eq!(rec[0].header("x-api-key"), Some("kn-****"));
    assert_eq!(rec[0].header("proxy-authorization"), Some("kn-****"));
    assert_eq!(rec[0].header("x-goog-api-key"), Some("kn-****"));
    assert_eq!(rec[1].header("authorization"), Some("kn-****"));
    let file = std::fs::read_to_string(&path).unwrap();
    for (what, text) in [("file", file.clone()), ("memory", format!("{rec:?}"))] {
        assert!(!text.contains(real), "key leaked in the {what}: {text}");
        assert!(!text.contains("abcdefgh12345678"), "{what}: {text}");
    }
    assert!(rec[1].path.contains("kn-****"), "{}", rec[1].path);
    assert!(rec[0].body_json.to_string().contains("my key is kn-****"));
    gw.shutdown();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn the_record_file_is_private_even_when_it_existed_open_to_everyone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("kenari-fakegw-mode-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.jsonl");
    std::fs::write(&path, "").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let fresh = dir.join("new.jsonl");
    for p in [&path, &fresh] {
        let gw = FakeGateway::builder(Options {
            models_fixture: fixture(),
            script: Script::Echo,
        })
        .record_to(p)
        .spawn()
        .unwrap();
        gw.shutdown();
        assert_eq!(
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_record_file_that_is_a_symlink_is_refused_and_its_target_untouched() {
    let dir = std::env::temp_dir().join(format!("kenari-fakegw-link-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("victim.txt");
    std::fs::write(&target, "precious").unwrap();
    let link = dir.join("out.jsonl");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let err = FakeGateway::builder(Options {
        models_fixture: fixture(),
        script: Script::Echo,
    })
    .record_to(&link)
    .spawn()
    .err()
    .expect("must fail");
    assert!(err.to_string().contains("symlink"), "{err}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "precious");
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---------------------------------------------------------------- per-tool child keys

mod accounts {
    use super::*;
    use crate::LoginKind;

    const LOGIN: &str = "kn-1091n1091n1091n1091n1091n1091n1091n1091n1091n10911";

    fn call(gw: &Handle, method: &str, path: &str, key: Option<&str>, body: Option<Value>) -> Resp {
        let auth = key.map(|k| format!("Bearer {k}"));
        let mut headers = Vec::new();
        if let Some(a) = &auth {
            headers.push(("Authorization", a.as_str()));
        }
        request(
            gw,
            method,
            path,
            &headers,
            body.map(|b| b.to_string()).as_deref(),
        )
    }

    fn mint(gw: &Handle, key: &str, tool: &str, host: &str) -> Resp {
        call(
            gw,
            "POST",
            "/v1/account/keys",
            Some(key),
            Some(json!({"tool": tool, "host": host})),
        )
    }

    fn code(r: &Resp) -> String {
        r.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn a_login_key_mints_a_labelled_child_and_the_key_is_returned_once() {
        let gw = gateway(Script::Echo);
        let r = mint(&gw, LOGIN, "zed", "laptop");
        assert_eq!(r.status, 201, "{}", r.body);
        let v = r.json();
        let key = v["key"].as_str().unwrap();
        assert!(key.starts_with("kn-") && key.len() == 51, "{key}");
        assert_ne!(key, LOGIN);
        assert_eq!(v["label"], "kenari-cli \u{b7} zed \u{b7} laptop");
        assert_eq!(v["prefix"], key[..11]);
        assert!(v["id"].as_str().unwrap().len() > 3);
        assert!(v["created_at"].as_i64().unwrap() > 1_700_000_000);

        let list = call(&gw, "GET", "/v1/account/keys", Some(LOGIN), None).json();
        assert_eq!(list["object"], "list");
        assert_eq!(list["data"].as_array().unwrap().len(), 1);
        let row = &list["data"][0];
        assert_eq!(row["id"], v["id"]);
        assert_eq!(row["label"], v["label"]);
        assert!(row.get("key").is_none(), "a list never shows a key: {row}");
        assert!(row["last_used_at"].is_null());
        let children = gw.children();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].key, key);
        assert!(children[0].active);
    }

    #[test]
    fn only_a_cli_login_key_may_call_the_endpoints() {
        let gw = FakeGateway::builder(Options {
            models_fixture: fixture(),
            script: Script::Echo,
        })
        .login_key_kind(LoginKind::Dashboard)
        .spawn()
        .unwrap();
        for (method, path) in [
            ("POST", "/v1/account/keys"),
            ("GET", "/v1/account/keys"),
            ("DELETE", "/v1/account/keys/x"),
        ] {
            let body = (method == "POST").then(|| json!({"tool": "zed", "host": "h"}));
            let r = call(&gw, method, path, Some(LOGIN), body);
            assert_eq!(r.status, 403, "{method}: {}", r.body);
            assert_eq!(code(&r), "cli_login_key_required", "{method}");
        }
        assert!(gw.children().is_empty());
    }

    #[test]
    fn a_child_can_never_mint_list_or_revoke() {
        let gw = gateway(Script::Echo);
        let child = mint(&gw, LOGIN, "zed", "laptop").json();
        let key = child["key"].as_str().unwrap();
        for (method, path) in [
            ("POST", "/v1/account/keys".to_string()),
            ("GET", "/v1/account/keys".to_string()),
            (
                "DELETE",
                format!("/v1/account/keys/{}", child["id"].as_str().unwrap()),
            ),
        ] {
            let body = (method == "POST").then(|| json!({"tool": "x", "host": "h"}));
            let r = call(&gw, method, &path, Some(key), body);
            assert_eq!(
                (r.status, code(&r)),
                (403, "cli_login_key_required".to_string()),
                "{method}"
            );
        }
        assert_eq!(gw.children().len(), 1);
        assert!(gw.children()[0].active);
    }

    #[test]
    fn a_missing_or_malformed_key_is_the_plain_text_401() {
        let gw = gateway(Script::Echo);
        let r = call(&gw, "GET", "/v1/account/keys", None, None);
        assert_eq!((r.status, r.body.as_str()), (401, "missing authorization"));
        let r = call(&gw, "GET", "/v1/account/keys", Some("sk-nope"), None);
        assert_eq!((r.status, r.body.as_str()), (401, "invalid key"));
    }

    #[test]
    fn the_body_and_the_alphabets_are_checked_like_the_server_checks_them() {
        let gw = gateway(Script::Echo);
        let r = call(
            &gw,
            "POST",
            "/v1/account/keys",
            Some(LOGIN),
            Some(json!({"tool": "zed"})),
        );
        assert_eq!((r.status, code(&r)), (400, "bad_request".to_string()));
        for tool in ["", "Zed", "a_b", "a b", &"a".repeat(41)] {
            let r = mint(&gw, LOGIN, tool, "h");
            assert_eq!(
                (r.status, code(&r)),
                (400, "bad_request".to_string()),
                "{tool:?}"
            );
        }
        for host in ["", "my mac", "a\u{b7}b", &"h".repeat(65)] {
            let r = mint(&gw, LOGIN, "zed", host);
            assert_eq!(
                (r.status, code(&r)),
                (400, "bad_request".to_string()),
                "{host:?}"
            );
        }
        assert!(mint(&gw, LOGIN, &"a".repeat(40), &"h".repeat(64)).status == 201);
    }

    #[test]
    fn the_cap_stops_the_next_mint_and_a_revoke_frees_a_place() {
        let gw = FakeGateway::builder(Options {
            models_fixture: fixture(),
            script: Script::Echo,
        })
        .child_key_cap(2)
        .spawn()
        .unwrap();
        let first = mint(&gw, LOGIN, "a", "h").json();
        assert_eq!(mint(&gw, LOGIN, "b", "h").status, 201);
        let r = mint(&gw, LOGIN, "c", "h");
        assert_eq!((r.status, code(&r)), (409, "child_key_cap".to_string()));
        // Another login has its own places.
        let other = "kn-2222n2222n2222n2222n2222n2222n2222n2222n2222n22222";
        assert_eq!(mint(&gw, other, "a", "h").status, 201);
        let id = first["id"].as_str().unwrap();
        let r = call(
            &gw,
            "DELETE",
            &format!("/v1/account/keys/{id}"),
            Some(LOGIN),
            None,
        );
        assert_eq!(r.status, 200);
        assert_eq!(r.json(), json!({"id": id, "revoked": true}));
        assert_eq!(mint(&gw, LOGIN, "c", "h").status, 201);
    }

    #[test]
    fn minting_too_fast_is_a_429() {
        let gw = FakeGateway::builder(Options {
            models_fixture: fixture(),
            script: Script::Echo,
        })
        .mint_limit_per_minute(2)
        .spawn()
        .unwrap();
        assert_eq!(mint(&gw, LOGIN, "a", "h").status, 201);
        assert_eq!(mint(&gw, LOGIN, "b", "h").status, 201);
        assert_eq!(mint(&gw, LOGIN, "c", "h").status, 429);
    }

    #[test]
    fn a_foreign_missing_or_already_revoked_id_is_a_404_and_existence_never_leaks() {
        let gw = gateway(Script::Echo);
        let mine = mint(&gw, LOGIN, "zed", "h").json();
        let other = "kn-2222n2222n2222n2222n2222n2222n2222n2222n2222n22222";
        let id = mine["id"].as_str().unwrap();
        let path = format!("/v1/account/keys/{id}");
        // Another login's key cannot see or revoke it.
        let r = call(&gw, "DELETE", &path, Some(other), None);
        assert_eq!((r.status, code(&r)), (404, "not_found".to_string()));
        assert!(gw.children()[0].active);
        assert_eq!(
            call(&gw, "GET", "/v1/account/keys", Some(other), None).json()["data"],
            json!([])
        );
        // Unknown id, then the real one twice.
        assert_eq!(
            call(&gw, "DELETE", "/v1/account/keys/nope", Some(LOGIN), None).status,
            404
        );
        assert_eq!(call(&gw, "DELETE", &path, Some(LOGIN), None).status, 200);
        assert_eq!(call(&gw, "DELETE", &path, Some(LOGIN), None).status, 404);
        // The login key cannot revoke itself through the endpoint either.
        assert_eq!(
            call(&gw, "DELETE", "/v1/account/keys/self", Some(LOGIN), None).status,
            404
        );
    }

    #[test]
    fn a_child_authenticates_chat_until_it_is_revoked_and_the_request_records_which_child() {
        let gw = gateway(Script::Text("ok".into()));
        let child = mint(&gw, LOGIN, "zed", "h").json();
        let key = child["key"].as_str().unwrap().to_string();
        let body = json!({"model": "glm-5", "messages": [{"role": "user", "content": "hi"}]});
        let ok = call(
            &gw,
            "POST",
            "/v1/chat/completions",
            Some(&key),
            Some(body.clone()),
        );
        assert_eq!(ok.status, 200, "{}", ok.body);
        let seen = gw.requests().into_iter().last().unwrap();
        assert_eq!(seen.key_id.as_deref(), child["id"].as_str());
        // The login key's own request records no child.
        call(
            &gw,
            "POST",
            "/v1/chat/completions",
            Some(LOGIN),
            Some(body.clone()),
        );
        assert_eq!(gw.requests().into_iter().last().unwrap().key_id, None);
        assert!(gw.children()[0].last_used_at.is_some());

        let id = child["id"].as_str().unwrap();
        assert_eq!(
            call(
                &gw,
                "DELETE",
                &format!("/v1/account/keys/{id}"),
                Some(LOGIN),
                None
            )
            .status,
            200
        );
        let r = call(&gw, "POST", "/v1/chat/completions", Some(&key), Some(body));
        assert_eq!((r.status, r.body.as_str()), (401, "invalid key"));
        assert!(!gw.children()[0].active);
    }

    #[test]
    fn revoking_the_login_key_revokes_its_children_and_stops_the_login_key() {
        let gw = gateway(Script::Text("ok".into()));
        let a = mint(&gw, LOGIN, "a", "h").json();
        let other = "kn-2222n2222n2222n2222n2222n2222n2222n2222n2222n22222";
        mint(&gw, other, "b", "h");
        gw.revoke_login_key(LOGIN);
        let body = json!({"model": "glm-5", "messages": [{"role": "user", "content": "hi"}]});
        for key in [LOGIN, a["key"].as_str().unwrap()] {
            let r = call(
                &gw,
                "POST",
                "/v1/chat/completions",
                Some(key),
                Some(body.clone()),
            );
            assert_eq!(r.status, 401, "{key}");
        }
        let r = call(&gw, "GET", "/v1/account/keys", Some(LOGIN), None);
        assert_eq!(r.status, 401);
        let children = gw.children();
        assert!(!children[0].active, "the child of the revoked login");
        assert!(children[1].active, "the other login's child is untouched");
    }

    #[test]
    fn the_quota_answer_can_be_chosen_by_the_test() {
        let gw = gateway(Script::Text("ok".into()));
        gw.set_quota(crate::quota_with_windows());
        let quota = call(&gw, "GET", "/v1/account/quota", Some(LOGIN), None).json();
        assert_eq!(quota["plan"]["windows"]["week"]["used_frac"], 0.81);
        assert_eq!(quota["plan"]["windows"]["month"]["budget_rp"], 300_000);
        assert_eq!(quota["alert_pct"], 80);
    }

    #[test]
    fn balance_and_quota_answer_to_any_live_key_and_to_nobody_else() {
        let gw = gateway(Script::Text("ok".into()));
        let child = mint(&gw, LOGIN, "zed", "h").json();
        let child_key = child["key"].as_str().unwrap();
        for path in ["/v1/account/balance", "/v1/account/quota"] {
            assert_eq!(call(&gw, "GET", path, None, None).status, 401, "{path}");
            assert_eq!(
                call(&gw, "GET", path, Some("nonsense"), None).status,
                401,
                "{path}"
            );
            assert_eq!(
                call(&gw, "GET", path, Some(LOGIN), None).status,
                200,
                "{path}"
            );
            assert_eq!(
                call(&gw, "GET", path, Some(child_key), None).status,
                200,
                "{path}"
            );
        }
        let balance = call(&gw, "GET", "/v1/account/balance", Some(LOGIN), None).json();
        assert!(balance["available_micro_idr"].as_i64().unwrap() > 0);
        assert_eq!(balance["currency"], "IDR");
        let quota = call(&gw, "GET", "/v1/account/quota", Some(LOGIN), None).json();
        assert!(quota["plan"].is_null() && quota["coupon"].is_null());
        gw.revoke_login_key(LOGIN);
        assert_eq!(
            call(&gw, "GET", "/v1/account/balance", Some(LOGIN), None).status,
            401
        );
        assert_eq!(
            call(&gw, "GET", "/v1/account/balance", Some(child_key), None).status,
            401
        );
        assert_eq!(
            call(&gw, "POST", "/v1/account/balance", Some(LOGIN), None).status,
            404
        );
    }

    #[test]
    fn the_dashboard_can_revoke_one_child_and_the_others_keep_working() {
        let gw = gateway(Script::Text("ok".into()));
        let a = mint(&gw, LOGIN, "a", "h").json();
        let b = mint(&gw, LOGIN, "b", "h").json();
        assert!(gw.revoke_child(a["id"].as_str().unwrap()));
        assert!(
            !gw.revoke_child(a["id"].as_str().unwrap()),
            "twice is nothing"
        );
        assert!(!gw.revoke_child("nope"));
        let body = json!({"model": "glm-5", "messages": [{"role": "user", "content": "hi"}]});
        let r = call(
            &gw,
            "POST",
            "/v1/chat/completions",
            Some(a["key"].as_str().unwrap()),
            Some(body.clone()),
        );
        assert_eq!(r.status, 401);
        let r = call(
            &gw,
            "POST",
            "/v1/chat/completions",
            Some(b["key"].as_str().unwrap()),
            Some(body),
        );
        assert_eq!(r.status, 200);
    }

    #[test]
    fn a_failed_revoke_can_be_injected_and_revokes_nothing() {
        let gw = gateway(Script::Text("ok".into()));
        let child = mint(&gw, LOGIN, "zed", "h").json();
        let path = format!("/v1/account/keys/{}", child["id"].as_str().unwrap());
        gw.fail_revokes_with(Some(503));
        assert_eq!(call(&gw, "DELETE", &path, Some(LOGIN), None).status, 503);
        assert!(gw.children()[0].active);
        gw.fail_revokes_with(None);
        assert_eq!(call(&gw, "DELETE", &path, Some(LOGIN), None).status, 200);
        assert!(!gw.children()[0].active);
    }

    #[test]
    fn a_mint_can_be_held_back() {
        let gw = gateway(Script::Text("ok".into()));
        gw.delay_mints(150);
        let started = std::time::Instant::now();
        let r = mint(&gw, LOGIN, "zed", "h");
        assert_eq!(r.status, 201);
        assert!(started.elapsed() >= std::time::Duration::from_millis(150));
    }

    #[test]
    fn account_requests_are_recorded_without_a_key() {
        let gw = gateway(Script::Echo);
        let child = mint(&gw, LOGIN, "zed", "h").json();
        let dump = serde_json::to_string(&gw.requests()).unwrap();
        assert!(
            !dump.contains(LOGIN) && !dump.contains(child["key"].as_str().unwrap()),
            "{dump}"
        );
        assert_eq!(gw.requests()[0].path, "/v1/account/keys");
        assert_eq!(gw.requests()[0].status, 201);
    }

    #[test]
    fn usage_route_authenticates_sequences_replies_and_records_queries() {
        let gw = gateway(Script::Echo);
        assert_eq!(
            call(
                &gw,
                "GET",
                "/v1/usage?start=1&end=2&api_key_id=k1",
                None,
                None
            )
            .status,
            401
        );
        let default = call(
            &gw,
            "GET",
            "/v1/usage?start=1&end=2&api_key_id=k1",
            Some(LOGIN),
            None,
        );
        assert_eq!(default.status, 200);
        assert_eq!(default.json()["total"]["requests"], 0);

        gw.set_usage_sequence(vec![
            (
                200,
                json!({"total": {"requests": 0, "prompt_tokens": 0, "completion_tokens": 0, "cost_micro_idr": 0}}),
            ),
            (
                200,
                json!({"total": {"requests": 3, "prompt_tokens": 100, "completion_tokens": 50, "cost_micro_idr": 2_000_000}}),
            ),
        ]);
        let first = call(
            &gw,
            "GET",
            "/v1/usage?start=10&end=20&api_key_id=k2",
            Some(LOGIN),
            None,
        );
        let second = call(
            &gw,
            "GET",
            "/v1/usage?start=10&end=22&api_key_id=k2",
            Some(LOGIN),
            None,
        );
        let third = call(
            &gw,
            "GET",
            "/v1/usage?start=10&end=24&api_key_id=k2",
            Some(LOGIN),
            None,
        );
        assert_eq!(first.json()["total"]["requests"], 0);
        assert_eq!(second.json()["total"]["requests"], 3);
        assert_eq!(third.json()["total"]["requests"], 3);
        assert_eq!(
            gw.usage_queries(),
            vec![
                "start=1&end=2&api_key_id=k1",
                "start=10&end=20&api_key_id=k2",
                "start=10&end=22&api_key_id=k2",
                "start=10&end=24&api_key_id=k2",
            ]
        );
    }

    #[test]
    fn payment_topup_turns_paid_on_second_poll_and_credits_balance() {
        let gw = gateway(Script::Echo);
        let inv = call(
            &gw,
            "POST",
            "/v1/account/topup",
            Some(LOGIN),
            Some(json!({"amount_idr": 50_000})),
        );
        assert_eq!(inv.status, 200);
        let body = inv.json();
        let id = body["id"].as_str().unwrap();
        assert_eq!(body["status"], "pending");
        assert_eq!(body["amount_idr"], 50_000);
        assert!(body["pay_url"].as_str().unwrap().contains(id));

        let path = format!("/v1/account/payments/{id}");
        let poll1 = call(&gw, "GET", &path, Some(LOGIN), None);
        assert_eq!(poll1.status, 200);
        assert_eq!(poll1.json()["status"], "pending");

        let poll2 = call(&gw, "GET", &path, Some(LOGIN), None);
        assert_eq!(poll2.status, 200);
        assert_eq!(poll2.json()["status"], "paid");
        assert_eq!(gw.balance_micro_idr(), 100_000_000_000);
    }

    #[test]
    fn payment_plans_and_packs_debit_saldo_and_check_terms() {
        let gw = gateway(Script::Echo);
        gw.set_balance_idr(200_000);

        let plans = call(&gw, "GET", "/v1/account/plans", Some(LOGIN), None);
        assert_eq!(plans.status, 200);
        assert_eq!(plans.json()["plans"].as_array().unwrap().len(), 2);

        let bought_plan = call(
            &gw,
            "POST",
            "/v1/account/plans/indie/buy",
            Some(LOGIN),
            Some(json!({"pay_from_balance": true})),
        );
        assert_eq!(bought_plan.status, 200);
        assert_eq!(bought_plan.json()["paid_from_balance"], true);
        assert_eq!(gw.balance_micro_idr(), 99_000_000_000);

        let packs = call(&gw, "GET", "/v1/account/packs", Some(LOGIN), None);
        assert_eq!(packs.status, 200);
        let pack = &packs.json()["packs"][0];
        assert!(pack.get("model").is_none());
        assert!(pack.get("display_name").is_none());
        assert!(pack.get("input_tokens").is_none());
        assert!(pack.get("output_tokens").is_none());
        assert_eq!(pack["tokens"], 1_000_000);
        assert_eq!(pack["can_buy"], 5);
        assert_eq!(pack["can_buy_again_at"], Value::Null);
        let expected = json!({
            "price_idr": pack["price_idr"],
            "models": ["glm-5-2", "glm-5-1"],
            "tokens": pack["tokens"],
            "duration_secs": pack["duration_secs"],
        });

        for bad_expected in [
            json!({"price_idr": 1, "models": ["glm-5-2", "glm-5-1"], "tokens": 1_000_000, "duration_secs": 2_592_000}),
            json!({"price_idr": 25_000, "models": ["glm-5-2"], "tokens": 1_000_000, "duration_secs": 2_592_000}),
            json!({"price_idr": 25_000, "models": ["glm-5-2", "glm-5-1"], "tokens": 999, "duration_secs": 2_592_000}),
            json!({"price_idr": 25_000, "models": ["glm-5-2", "glm-5-1"], "tokens": 1_000_000, "duration_secs": null}),
        ] {
            let mismatch = call(
                &gw,
                "POST",
                "/v1/account/packs/pack-glm-1m/buy",
                Some(LOGIN),
                Some(json!({
                    "idempotency_key": "k-mismatch",
                    "expected": bad_expected,
                })),
            );
            assert_eq!(mismatch.status, 409, "{bad_expected}");
            assert_eq!(mismatch.json()["error"]["code"], "terms_changed");
        }

        for bad_qty in [json!(0), json!(6), json!("two"), Value::Null] {
            let bad = call(
                &gw,
                "POST",
                "/v1/account/packs/pack-glm-1m/buy",
                Some(LOGIN),
                Some(json!({
                    "idempotency_key": "k-bad-qty",
                    "quantity": bad_qty,
                    "expected": expected,
                })),
            );
            assert_eq!(bad.status, 400, "{bad_qty}");
            assert_eq!(bad.json()["error"]["code"], "invalid_request");
        }

        // Omitting quantity defaults to 1.
        let bought_one = call(
            &gw,
            "POST",
            "/v1/account/packs/pack-glm-1m/buy",
            Some(LOGIN),
            Some(json!({
                "idempotency_key": "k-one",
                "expected": expected,
            })),
        );
        assert_eq!(bought_one.status, 200);
        let one_doc = bought_one.json();
        assert_eq!(one_doc["replayed"], false);
        assert_eq!(one_doc["quantity"], 1);
        assert_eq!(one_doc["tokens"], 1_000_000);
        assert_eq!(gw.balance_micro_idr(), 74_000_000_000);

        // Buying 3 debits 3x price, returns 3x tokens, and leaves can_buy = 1.
        gw.set_balance_idr(100_000);
        let bought_three = call(
            &gw,
            "POST",
            "/v1/account/packs/pack-glm-1m/buy",
            Some(LOGIN),
            Some(json!({
                "idempotency_key": "k-three",
                "quantity": 3,
                "expected": expected,
            })),
        );
        assert_eq!(bought_three.status, 200);
        let three_doc = bought_three.json();
        assert_eq!(three_doc["replayed"], false);
        assert_eq!(three_doc["quantity"], 3);
        assert_eq!(three_doc["tokens"], 3_000_000);
        assert_eq!(gw.balance_micro_idr(), 25_000_000_000);

        let after_packs = call(&gw, "GET", "/v1/account/packs", Some(LOGIN), None);
        assert_eq!(after_packs.json()["packs"][0]["can_buy"], 1);

        // Asking for 2 when only 1 remains fails without touching balance or can_buy.
        let over_limit = call(
            &gw,
            "POST",
            "/v1/account/packs/pack-glm-1m/buy",
            Some(LOGIN),
            Some(json!({
                "idempotency_key": "k-over",
                "quantity": 2,
                "expected": expected,
            })),
        );
        assert_eq!(over_limit.status, 409);
        assert_eq!(over_limit.json()["error"]["code"], "pack_limit_reached");
        assert_eq!(gw.balance_micro_idr(), 25_000_000_000);

        // Replay returns the original receipt even if can_buy is now 0.
        gw.set_pack_limit("pack-glm-1m", Some(0), Some(1_799_366_400));
        let replay = call(
            &gw,
            "POST",
            "/v1/account/packs/pack-glm-1m/buy",
            Some(LOGIN),
            Some(json!({
                "idempotency_key": "k-three",
                "quantity": 3,
                "expected": expected,
            })),
        );
        assert_eq!(replay.status, 200);
        let replay_doc = replay.json();
        assert_eq!(replay_doc["replayed"], true);
        assert_eq!(replay_doc["quantity"], 3);
        assert_eq!(replay_doc["tokens"], 3_000_000);
        assert_eq!(gw.balance_micro_idr(), 25_000_000_000);
    }

    #[test]
    fn payment_error_switch_injects_code_and_retry_after() {
        let gw = gateway(Script::Echo);
        gw.fail_payments_with_retry_after(429, "rate_limited", 9);
        let r = call(&gw, "GET", "/v1/account/plans", Some(LOGIN), None);
        assert_eq!(r.status, 429);
        assert_eq!(r.header("retry-after"), Some("9"));
        assert_eq!(r.json()["error"]["code"], "rate_limited");
    }

    #[test]
    fn crypto_deposit_allocates_the_shared_evm_address_once() {
        let gw = gateway(Script::Echo);
        let shown = call(&gw, "GET", "/v1/account/crypto/deposit", Some(LOGIN), None);
        assert_eq!(shown.status, 200);
        let panel = shown.json();
        assert_eq!(panel["networks"][0]["chain"], "base");
        assert_eq!(panel["networks"][1]["chain"], "polygon");
        assert_eq!(panel["networks"][0]["address"], Value::Null);
        assert_eq!(panel["acting_in_team"], false);
        assert_eq!(panel["deposits"].as_array().unwrap().len(), 1);

        for _ in 0..2 {
            let allocated = call(
                &gw,
                "POST",
                "/v1/account/crypto/deposit",
                Some(LOGIN),
                Some(json!({"family": "evm"})),
            );
            assert_eq!(allocated.status, 200);
            let panel = allocated.json();
            assert_eq!(panel["networks"][0]["address"], crate::SAMPLE_EVM_ADDRESS);
            assert_eq!(panel["networks"][1]["address"], crate::SAMPLE_EVM_ADDRESS);
        }

        gw.set_acting_in_team(true);
        let team = call(&gw, "GET", "/v1/account/crypto/deposit", Some(LOGIN), None);
        assert_eq!(team.json()["acting_in_team"], true);

        let bad = call(
            &gw,
            "POST",
            "/v1/account/crypto/deposit",
            Some(LOGIN),
            Some(json!({"family": "btc"})),
        );
        assert_eq!(bad.status, 400);
        assert_eq!(bad.json()["error"]["code"], "invalid_request");
    }

    #[test]
    fn crypto_topup_has_no_qris_names_its_minimum_and_turns_paid() {
        let gw = gateway(Script::Echo);
        let low = call(
            &gw,
            "POST",
            "/v1/account/topup",
            Some(LOGIN),
            Some(json!({"amount_idr": 5_000, "method": "crypto"})),
        );
        assert_eq!(low.status, 400);
        assert_eq!(low.json()["error"]["code"], "below_minimum");
        assert_eq!(low.json()["error"]["message"], crate::CRYPTO_MIN_MESSAGE);

        let inv = call(
            &gw,
            "POST",
            "/v1/account/topup",
            Some(LOGIN),
            Some(json!({"amount_idr": 50_000, "method": "crypto"})),
        );
        assert_eq!(inv.status, 200);
        let body = inv.json();
        assert_eq!(body["method"], "crypto");
        assert_eq!(body["amount_usd"], "2.86");
        assert_eq!(body["qris"], Value::Null);
        let id = body["id"].as_str().unwrap();
        let path = format!("/v1/account/payments/{id}");
        assert_eq!(
            call(&gw, "GET", &path, Some(LOGIN), None).json()["status"],
            "pending"
        );
        let paid = call(&gw, "GET", &path, Some(LOGIN), None).json();
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["qris"], Value::Null);

        let qris = call(
            &gw,
            "POST",
            "/v1/account/topup",
            Some(LOGIN),
            Some(json!({"amount_idr": 50_000})),
        );
        assert_eq!(qris.json()["method"], "qris");
    }
}
