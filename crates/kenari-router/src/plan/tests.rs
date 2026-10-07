use serde_json::json;

use super::*;
use crate::hooks_for;

fn planner(hooks: &str, config: Value, has_key: bool, has_native: bool) -> Planner {
    Planner {
        hooks: hooks_for(hooks, &config).unwrap(),
        models: ["glm-5-2", "minimax-m3"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        has_key,
        has_native,
    }
}

fn plain() -> Planner {
    planner("passthrough", Value::Null, true, true)
}

fn post(planner: &Planner, body: &str) -> Result<Forward, Reject> {
    planner.plan(
        &Method::POST,
        "/v1/messages",
        &HeaderMap::new(),
        Bytes::from(body.to_string()),
    )
}

fn sent(forward: &Forward) -> Value {
    serde_json::from_slice(&forward.payload).unwrap()
}

#[test]
fn a_native_body_is_forwarded_byte_for_byte() {
    // Whitespace and key order included: native is never re-serialized.
    let body = "{ \"model\": \"gpt-5\",   \"max_tokens\": 32000 }\n";
    let forward = post(&plain(), body).unwrap();
    assert!(!forward.kenari);
    assert_eq!(forward.payload, body.as_bytes());
    assert_eq!(forward.model, None);
}

#[test]
fn json_that_is_not_an_object_goes_native_untouched() {
    for body in ["[1,2,3]", "\"kenari/glm-5-2\"", "null"] {
        let forward = post(&plain(), body).unwrap();
        assert!(!forward.kenari, "{body}");
        assert_eq!(forward.payload, body.as_bytes(), "{body}");
    }
}

fn post_typed(
    planner: &Planner,
    content_type: Option<&str>,
    body: &str,
) -> Result<Forward, Reject> {
    let mut headers = HeaderMap::new();
    if let Some(value) = content_type {
        headers.insert(http::header::CONTENT_TYPE, value.parse().unwrap());
    }
    planner.plan(
        &Method::POST,
        "/v1/messages",
        &headers,
        Bytes::from(body.to_string()),
    )
}

#[test]
fn r37_a_body_that_fails_to_parse_is_a_400_when_it_claims_json_or_claims_nothing() {
    for content_type in [
        None,
        Some("application/json"),
        Some("APPLICATION/JSON; charset=utf-8"),
        Some("application/vnd.anthropic+json"),
    ] {
        for body in ["not json", "{\"model\":", " "] {
            let reject = post_typed(&plain(), content_type, body).unwrap_err();
            assert_eq!(reject.status, 400, "{content_type:?} {body:?}");
            assert_eq!(reject.message, "request body is not valid JSON");
        }
    }
    // serde_json's depth limit is a parse failure like any other: fail closed.
    let deep = format!(
        "{{\"model\":\"gpt-5\",\"p\":{}0{}}}",
        "[".repeat(200),
        "]".repeat(200)
    );
    assert_eq!(post(&plain(), &deep).unwrap_err().status, 400);
}

#[test]
fn r37_a_body_that_declares_another_type_is_forwarded_untouched() {
    for content_type in [
        "text/plain",
        "application/octet-stream",
        "multipart/form-data; boundary=x",
    ] {
        let forward = post_typed(&plain(), Some(content_type), "not json").unwrap();
        assert!(!forward.kenari, "{content_type}");
        assert_eq!(forward.payload, &b"not json"[..], "{content_type}");
    }
}

#[test]
fn an_empty_body_is_native_and_stays_empty() {
    let forward = post(&plain(), "").unwrap();
    assert!(!forward.kenari);
    assert!(forward.payload.is_empty());
}

#[test]
fn a_kenari_model_loses_its_prefix_and_marker_and_only_that() {
    let forward = post(
        &plain(),
        r#"{"max_tokens":16,"model":"kenari/minimax-m3[1M]","stream":true}"#,
    )
    .unwrap();
    assert!(forward.kenari);
    assert_eq!(forward.model.as_deref(), Some("minimax-m3"));
    assert_eq!(
        sent(&forward),
        json!({ "max_tokens": 16, "model": "minimax-m3", "stream": true })
    );
    // Key order survives, so the body differs from the client's in the model only.
    assert_eq!(
        std::str::from_utf8(&forward.payload).unwrap(),
        r#"{"max_tokens":16,"model":"minimax-m3","stream":true}"#
    );
}

#[test]
fn unknown_or_malformed_kenari_models_are_400s_naming_the_model() {
    for model in [
        "kenari/missing",
        "kenari/",
        "kenari/minimax-m3[1m]-extra",
        "kenari/[1m]",
    ] {
        let body = json!({ "model": model }).to_string();
        let reject = post(&plain(), &body).unwrap_err();
        assert_eq!(reject.status, 400, "{model}");
        assert!(reject.message.contains(model), "{}", reject.message);
    }
}

#[test]
fn the_unknown_model_check_comes_before_the_login_check() {
    let logged_out = planner("passthrough", Value::Null, false, true);
    assert_eq!(
        post(&logged_out, r#"{"model":"kenari/missing"}"#)
            .unwrap_err()
            .status,
        400
    );
    let reject = post(&logged_out, r#"{"model":"kenari/glm-5-2"}"#).unwrap_err();
    assert_eq!(reject.status, 401);
    assert!(reject.message.contains("kenari login"));
    // Native keeps working without a key.
    assert!(post(&logged_out, r#"{"model":"gpt-5"}"#).is_ok());
}

#[test]
fn a_remap_that_changes_a_native_body_rewrites_only_the_model() {
    // A hook set that maps one native id to another: the native body must carry it.
    struct Rename;
    impl RouterHooks for Rename {
        fn remap_model(&self, model: &str, _: &HeaderMap) -> String {
            if model == "old" {
                "new".into()
            } else {
                model.into()
            }
        }
    }
    let planner = Planner {
        hooks: Box::new(Rename),
        models: Default::default(),
        has_key: true,
        has_native: true,
    };
    let forward = post(&planner, r#"{ "model": "old", "n": 1 }"#).unwrap();
    assert!(!forward.kenari);
    assert_eq!(sent(&forward), json!({ "model": "new", "n": 1 }));
    let untouched = post(&planner, r#"{ "model": "other" }"#).unwrap();
    assert_eq!(untouched.payload, r#"{ "model": "other" }"#.as_bytes());
}

#[test]
fn claude_remap_routes_a_side_request_to_kenari_and_sends_the_slot_model() {
    let config = json!({ "roles": { "sonnet": { "mode": "fixed", "model": "kenari/glm-5-2" } } });
    let planner = planner("claude", config, true, true);
    let mut headers = HeaderMap::new();
    headers.insert("x-claude-code-request-class", "auxiliary".parse().unwrap());
    let forward = planner
        .plan(
            &Method::POST,
            "/v1/messages",
            &headers,
            Bytes::from(r#"{"model":"claude-sonnet-4-6"}"#),
        )
        .unwrap();
    assert!(forward.kenari);
    assert_eq!(sent(&forward), json!({ "model": "glm-5-2" }));
}

#[test]
fn with_no_native_upstream_every_request_is_kenari_and_unprefixed_ids_are_not_checked() {
    let planner = planner("passthrough", Value::Null, true, false);
    let raw = r#"{ "model": "whatever", "stream": true }"#;
    let forward = post(&planner, raw).unwrap();
    assert!(forward.kenari);
    assert_eq!(forward.model.as_deref(), Some("whatever"));
    // Nothing needed rewriting, so the bytes are the client's.
    assert_eq!(forward.payload, raw.as_bytes());
    // A prefixed id is still checked against the catalog.
    assert_eq!(
        post(&planner, r#"{"model":"kenari/missing"}"#)
            .unwrap_err()
            .status,
        400
    );
    // And a missing key is a 401 even for an unprefixed request.
    let logged_out = self::planner("passthrough", Value::Null, false, false);
    assert_eq!(post(&logged_out, raw).unwrap_err().status, 401);
}

#[test]
fn a_request_without_a_model_gets_no_pin_and_no_injected_tools() {
    // GET /v1/models and friends reach Kenari when there is no native upstream: they
    // must not grow a body.
    let config = json!({ "roles": { "main": { "mode": "fixed", "model": "kenari/glm-5-2", "effort": "max" } } });
    let planner = planner("grok", config, true, false);
    let forward = planner
        .plan(&Method::GET, "/v1/files", &HeaderMap::new(), Bytes::new())
        .unwrap();
    assert!(forward.kenari);
    assert!(forward.payload.is_empty());
    assert_eq!(forward.model, None);
}

#[test]
fn tools_are_injected_once_and_a_non_array_tools_field_is_replaced() {
    let planner = planner("grok", Value::Null, true, true);
    let missing = post(&planner, r#"{"model":"kenari/glm-5-2"}"#).unwrap();
    assert_eq!(
        sent(&missing)["tools"],
        json!([{ "type": "kenari:web_search" }])
    );
    let present = post(
        &planner,
        r#"{"model":"kenari/glm-5-2","tools":[{"type":"kenari:web_search"},{"type":"function","name":"bash"}]}"#,
    )
    .unwrap();
    assert_eq!(
        sent(&present)["tools"],
        json!([{ "type": "kenari:web_search" }, { "type": "function", "name": "bash" }])
    );
    let appended = post(
        &planner,
        r#"{"model":"kenari/glm-5-2","tools":[{"type":"function","name":"bash"}]}"#,
    )
    .unwrap();
    assert_eq!(
        sent(&appended)["tools"],
        json!([{ "type": "function", "name": "bash" }, { "type": "kenari:web_search" }])
    );
    let wrong = post(&planner, r#"{"model":"kenari/glm-5-2","tools":"oops"}"#).unwrap();
    assert_eq!(
        sent(&wrong)["tools"],
        json!([{ "type": "kenari:web_search" }])
    );
    // A native request is never given the tool.
    let native = post(&planner, r#"{"model":"grok-build"}"#).unwrap();
    assert_eq!(native.payload, r#"{"model":"grok-build"}"#.as_bytes());
}

#[test]
fn a_pin_keeps_sibling_keys_and_replaces_a_non_object_output_config() {
    let config = json!({ "roles": { "main": { "mode": "fixed", "model": "kenari/glm-5-2", "effort": "max" } } });
    let planner = planner("codex", config, true, true);
    let sibling = post(
        &planner,
        r#"{"model":"kenari/glm-5-2","output_config":{"format":{"type":"json_schema"},"effort":"low"}}"#,
    )
    .unwrap();
    assert_eq!(
        sent(&sibling)["output_config"],
        json!({ "format": { "type": "json_schema" }, "effort": "max" })
    );
    assert_eq!(sibling.pinned.as_deref(), Some("max"));
    assert_eq!(sibling.asked.as_deref(), Some("max"));
    for odd in ["[1]", "\"x\"", "null", "3"] {
        let body = format!(r#"{{"model":"kenari/glm-5-2","output_config":{odd}}}"#);
        let forward = post(&planner, &body).unwrap();
        assert_eq!(
            sent(&forward)["output_config"],
            json!({ "effort": "max" }),
            "{odd}"
        );
    }
}

#[test]
fn without_a_pin_the_client_level_is_what_was_asked() {
    let forward = post(
        &plain(),
        r#"{"model":"kenari/glm-5-2","output_config":{"effort":"low"}}"#,
    )
    .unwrap();
    assert_eq!(forward.asked.as_deref(), Some("low"));
    assert_eq!(forward.pinned, None);
    // A level that is not a string was not asked for.
    let odd = post(
        &plain(),
        r#"{"model":"kenari/glm-5-2","output_config":{"effort":3}}"#,
    )
    .unwrap();
    assert_eq!(odd.asked, None);
}

#[test]
fn only_the_grok_all_kenari_models_get_request_is_a_catalog_list() {
    let all = json!({ "roles": {
        "main": { "mode": "fixed", "model": "kenari/glm-5-2" },
        "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
    } });
    let grok = planner("grok", all, true, true);
    for path in ["/v1/models", "/v1/models/", "/models", "/v1/models?limit=3"] {
        let forward = grok
            .plan(&Method::GET, path, &HeaderMap::new(), Bytes::new())
            .unwrap();
        assert!(forward.catalog_list && forward.kenari, "{path}");
    }
    for (method, path) in [
        (Method::POST, "/v1/models"),
        (Method::GET, "/v1/models/glm-5-2"),
        (Method::GET, "/v1/chat"),
    ] {
        let forward = grok
            .plan(&method, path, &HeaderMap::new(), Bytes::new())
            .unwrap();
        assert!(!forward.catalog_list, "{method} {path}");
    }
    // The list needs the key too.
    let logged_out = planner(
        "grok",
        json!({ "roles": { "main": "native" } }),
        false,
        true,
    );
    assert!(
        !logged_out
            .plan(&Method::GET, "/v1/models", &HeaderMap::new(), Bytes::new())
            .unwrap()
            .catalog_list
    );
}

#[test]
fn prefix_kenari_catalog_handles_data_models_and_foreign_bodies() {
    let prefixed = |raw: &str| {
        String::from_utf8(prefix_kenari_catalog(Bytes::from(raw.to_string())).to_vec()).unwrap()
    };
    assert_eq!(
        prefixed(r#"{"data":[{"id":"glm-5-2","x":1},{"id":"kenari/already"}]}"#),
        r#"{"data":[{"id":"kenari/glm-5-2","x":1},{"id":"kenari/already"}]}"#
    );
    assert_eq!(
        prefixed(r#"{"models":[{"id":"a"}]}"#),
        r#"{"models":[{"id":"kenari/a"}]}"#
    );
    // Entries without a string id, and bodies without a list, pass through.
    assert_eq!(
        prefixed(r#"{"data":[{"id":3},"x",null]}"#),
        r#"{"data":[{"id":3},"x",null]}"#
    );
    assert_eq!(prefixed("not json"), "not json");
    assert_eq!(prefixed(r#"{"error":"x"}"#), r#"{"error":"x"}"#);
    // `data` wins over `models` when both are arrays.
    assert_eq!(
        prefixed(r#"{"data":[{"id":"a"}],"models":[{"id":"b"}]}"#),
        r#"{"data":[{"id":"kenari/a"}],"models":[{"id":"b"}]}"#
    );
}
