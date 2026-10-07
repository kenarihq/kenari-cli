//! R37 (docs/m2-review-fixes.md): a body that claims to be JSON and is not parseable is
//! a 400, never a silent native route.
//!
//! serde_json refuses nesting deeper than 128. Valid JSON deeper than that used to fail
//! the parse, count as "no model", and go to the native provider whole, prompt included,
//! with no `kenari/` prefix handling and no login check. Node's `JSON.parse` accepts the
//! same body and routes it to Kenari. The router now fails closed instead.

mod common;

use common::*;
use http::Method;
use serde_json::json;

fn nested(depth: usize) -> String {
    format!(
        r#"{{"model":"kenari/glm-5-2","messages":[{{"role":"user","content":"private prompt"}}],"padding":{}0{}}}"#,
        "[".repeat(depth),
        "]".repeat(depth)
    )
}

async fn rig_with_both() -> (Upstream, Upstream, Rig) {
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url).start();
    (native, kenari, rig)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_nested_past_the_parser_depth_limit_is_a_400_and_reaches_no_upstream() {
    let (native, kenari, rig) = rig_with_both().await;
    let response = post_raw(rig.url(), "/v1/messages", &[], &nested(130)).await;
    assert_eq!(response.status, 400);
    assert_eq!(
        response.json().await,
        json!({ "error": { "message": "request body is not valid JSON" } })
    );
    assert_eq!(native.count(), 0, "the prompt went to the native provider");
    assert_eq!(kenari.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deep_but_parseable_json_still_routes_by_its_model() {
    let (native, kenari, rig) = rig_with_both().await;
    let response = post_raw(rig.url(), "/v1/messages", &[], &nested(100)).await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
    assert_eq!(native.count(), 0);
    assert_eq!(kenari.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn garbage_with_a_json_or_missing_content_type_is_a_400() {
    for content_type in [
        Some("application/json"),
        Some("Application/JSON; charset=utf-8"),
        Some("application/vnd.api+json"),
        None,
    ] {
        let (native, kenari, rig) = rig_with_both().await;
        let headers: Vec<(&str, &str)> = content_type
            .map(|value| ("content-type", value))
            .into_iter()
            .collect();
        let response = send(
            rig.url(),
            Method::POST,
            "/v1/messages",
            &headers,
            full("{\"model\": \"kenari/glm-5-2\", oops"),
        )
        .await;
        assert_eq!(response.status, 400, "{content_type:?}");
        assert_eq!(
            response.json().await["error"]["message"],
            "request body is not valid JSON",
            "{content_type:?}"
        );
        assert_eq!(native.count() + kenari.count(), 0, "{content_type:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_that_is_not_json_by_its_own_declaration_is_forwarded_untouched() {
    for content_type in [
        "text/plain",
        "application/octet-stream",
        "multipart/form-data; boundary=x",
    ] {
        let (native, kenari, rig) = rig_with_both().await;
        let response = send(
            rig.url(),
            Method::POST,
            "/v1/files",
            &[("content-type", content_type)],
            full("not json at all"),
        )
        .await;
        assert_eq!(response.status, 200, "{content_type}");
        let _ = response.bytes().await;
        let seen = native.seen();
        assert_eq!(seen.len(), 1, "{content_type}");
        assert_eq!(&seen[0].raw[..], b"not json at all");
        assert_eq!(kenari.count(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_that_is_not_an_object_and_an_empty_body_still_go_native() {
    let (native, kenari, rig) = rig_with_both().await;
    for body in ["[1,2,3]", "\"kenari/glm-5-2\"", "null"] {
        let response = post_raw(rig.url(), "/v1/messages", &[], body).await;
        assert_eq!(response.status, 200, "{body}");
        let _ = response.bytes().await;
    }
    let response = send(rig.url(), Method::POST, "/v1/messages", &[], full("")).await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
    assert_eq!(native.count(), 4);
    assert_eq!(kenari.count(), 0);
}
