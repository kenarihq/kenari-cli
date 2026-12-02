//! `GET /v1/tools`, `tools/call` over `POST /mcp` and the media links, over raw HTTP.

use serde_json::{json, Value};

use crate::tests::{gateway, request, Resp, KEY};
use crate::{Handle, Script, MEDIA_BYTES};

const ACCEPT: (&str, &str) = ("Accept", "application/json, text/event-stream");

fn call_with(gw: &Handle, key: Option<&str>, body: &Value) -> Resp {
    let auth = key.map(|k| format!("Bearer {k}"));
    let mut headers = vec![ACCEPT];
    if let Some(auth) = &auth {
        headers.push(("Authorization", auth));
    }
    request(gw, "POST", "/mcp", &headers, Some(&body.to_string()))
}

fn tool_call(gw: &Handle, key: Option<&str>, name: &str, arguments: Value) -> Resp {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": name, "arguments": arguments}});
    call_with(gw, key, &body)
}

/// The JSON of each event of an SSE reply, heartbeats left out.
fn events(r: &Resp) -> Vec<Value> {
    r.sse()
        .into_iter()
        .filter(|(_, data)| !data.is_empty())
        .map(|(_, data)| serde_json::from_str(&data).unwrap())
        .collect()
}

/// The JSON-RPC response of a reply, JSON or the last event of an SSE stream.
fn response(r: &Resp) -> Value {
    if r.header("content-type") == Some("text/event-stream") {
        events(r).pop().unwrap()
    } else {
        r.json()
    }
}

#[test]
fn the_tool_list_is_public_and_a_copy_of_the_live_one() {
    let gw = gateway(Script::Echo);
    let r = request(&gw, "GET", "/v1/tools", &[], None);
    assert_eq!(r.status, 200);
    let tools = r.json()["data"].as_array().unwrap().clone();
    assert!(tools.len() > 20);
    assert!(tools.iter().all(|t| t["input_schema"].is_object()));
}

#[test]
fn a_call_echoes_its_arguments_and_needs_both_accept_types() {
    let gw = gateway(Script::Echo);
    let r = tool_call(&gw, Some(KEY), "kenari_web_search", json!({"query": "q"}));
    assert_eq!(r.status, 200);
    let answer = response(&r);
    assert_eq!(answer["id"], 1);
    let text = answer["result"]["content"][0]["text"].clone();
    assert_eq!(text, r#"kenari_web_search {"query":"q"}"#);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "kenari_balance", "arguments": {}}});
    let auth = format!("Bearer {KEY}");
    let r = request(
        &gw,
        "POST",
        "/mcp",
        &[("Accept", "application/json"), ("Authorization", &auth)],
        Some(&body.to_string()),
    );
    assert_eq!(r.status, 406);
    let r = tool_call(&gw, Some(KEY), "kenari_nope", json!({}));
    assert_eq!(response(&r)["error"]["code"], -32602);
    assert_eq!(
        response(&r)["error"]["message"],
        "unknown tool: kenari_nope"
    );
}

#[test]
fn the_reply_carries_the_calls_id() {
    let gw = gateway(Script::Echo);
    for name in ["kenari_balance", "kenari_web_search"] {
        let body = json!({"jsonrpc": "2.0", "id": 42, "method": "tools/call",
                          "params": {"name": name, "arguments": {}}});
        assert_eq!(
            response(&call_with(&gw, Some(KEY), &body))["id"],
            42,
            "{name}"
        );
    }
}

#[test]
fn public_tools_need_no_key_and_a_key_that_is_not_accepted_is_a_coded_refusal() {
    let gw = gateway(Script::Echo);
    let r = tool_call(&gw, None, "kenari_search_docs", json!({"query": "x"}));
    assert_eq!(r.status, 200);
    let r = tool_call(&gw, None, "kenari_balance", json!({}));
    assert_eq!(r.status, 401);
    assert_eq!(r.json()["error"], "invalid_token");
    assert!(r.header("www-authenticate").unwrap().starts_with("Bearer "));
    let r = tool_call(&gw, Some("not-a-key"), "kenari_search_docs", json!({}));
    assert_eq!((r.status, r.body.as_str()), (401, "invalid key"));
    gw.revoke_login_key(KEY);
    let r = response(&tool_call(&gw, Some(KEY), "kenari_balance", json!({})));
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(
        r["result"]["_meta"],
        json!({"kenari.id/error": {"code": "invalid_api_key"}})
    );
    let r = response(&tool_call(&gw, Some(KEY), "kenari_search_docs", json!({})));
    assert!(r["result"]["isError"].is_null());
}

#[test]
fn a_v1_tool_answers_sse_and_a_read_tool_json() {
    let gw = gateway(Script::Echo);
    let r = tool_call(&gw, Some(KEY), "kenari_balance", json!({}));
    assert_eq!(r.header("content-type"), Some("application/json"));
    let r = tool_call(&gw, Some(KEY), "kenari_web_search", json!({"query": "q"}));
    assert_eq!(r.header("content-type"), Some("text/event-stream"));
    assert!(r.body.starts_with(": keepalive\n\n"), "{}", r.body);
    assert!(!r.body.contains("event:"), "{}", r.body);
    assert_eq!(events(&r).len(), 1, "no progress without a progressToken");
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "kenari_web_search", "arguments": {},
                                 "_meta": {"progressToken": "t"}}});
    let events = events(&call_with(&gw, Some(KEY), &body));
    assert_eq!(events[0]["method"], "notifications/progress");
    assert_eq!(events[0]["params"]["progressToken"], "t");
    gw.answer_tools_as_sse(Some(false));
    let r = tool_call(&gw, Some(KEY), "kenari_web_search", json!({}));
    assert_eq!(r.header("content-type"), Some("application/json"));
}

#[test]
fn a_file_is_a_file_entry_with_a_media_link_that_serves_bytes() {
    let gw = gateway(Script::Echo);
    let r = tool_call(&gw, Some(KEY), "kenari_music", json!({"prompt": "x"}));
    let result = &response(&r)["result"];
    let files = result["_meta"]["kenari.id/files"].as_array().unwrap();
    let mut keys: Vec<&String> = files[0].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["expires_at", "mime", "name", "url"]);
    let url = files[0]["url"].as_str().unwrap();
    let path = url.strip_prefix("http://127.0.0.1").unwrap();
    assert!(
        path.starts_with("/media/") && path.ends_with("/song.mp3"),
        "{url}"
    );
    let media = request(&gw, "GET", path, &[], None);
    assert_eq!(
        (media.status, media.body),
        (200, format!("{MEDIA_BYTES}{path}"))
    );
    gw.fail_media_with(Some(500));
    assert_eq!(request(&gw, "GET", path, &[], None).status, 500);
}

#[test]
fn refusals_and_scripted_results_replace_the_answer() {
    let gw = gateway(Script::Echo);
    gw.refuse_tools_with(Some("insufficient_balance"));
    let r = response(&tool_call(&gw, Some(KEY), "kenari_ask", json!({})));
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(
        r["result"]["_meta"],
        json!({"kenari.id/error": {"code": "insufficient_balance"}})
    );
    // A public tool is not refused for money.
    let r = response(&tool_call(&gw, None, "kenari_list_models", json!({})));
    assert!(r["result"]["isError"].is_null());
    gw.refuse_tools_with(None);
    gw.set_tool_result(Some(json!({"content": [], "isError": false})));
    let r = response(&tool_call(&gw, Some(KEY), "kenari_ask", json!({})));
    assert_eq!(r["result"], json!({"content": [], "isError": false}));
    let dump = serde_json::to_string(&gw.requests()).unwrap();
    assert!(!dump.contains(KEY), "{dump}");
}
