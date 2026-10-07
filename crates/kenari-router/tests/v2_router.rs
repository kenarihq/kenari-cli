//! Port of `test/v2-router.test.js` (kenarihq/cli). Each case keeps the JS name in
//! snake_case and its lesson comment; what could not be ported is listed in
//! docs/retired-tests.md.

mod common;

use bytes::Bytes;
use common::*;
use http::Method;
use kenari_router::RouterEvent;
use serde_json::{json, Value};

fn sse_two_chunks() -> Body {
    let (tx, body) = chan_body();
    tokio::spawn(async move {
        let _ = tx.send(Ok(Bytes::from_static(b"data: one\n\n"))).await;
        let _ = tx.send(Ok(Bytes::from_static(b"data: two\n\n"))).await;
    });
    body
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_isolates_native_and_kenari_model_auth_headers_and_token_rewrites() {
    let native = upstream(|_| async {
        http::Response::builder()
            .header("content-type", "text/event-stream")
            .header("x-route", "native")
            .body(sse_two_chunks())
            .unwrap()
    })
    .await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url).start();

    let native_body = "{ \"model\": \"gpt-5-6-luna\", \"max_tokens\": 32000 }\n";
    let response = post_raw(
        rig.url(),
        "/v1/messages",
        &[("authorization", "Bearer native-secret")],
        native_body,
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("x-route"), Some("native"));
    assert_eq!(response.text().await, "data: one\n\ndata: two\n\n");

    let response = post(
        rig.url(),
        "/v1/messages",
        &[
            ("authorization", "Bearer native-secret"),
            ("x-api-key", "native-api-secret"),
        ],
        json!({ "model": "kenari/gpt-5-6-luna", "max_tokens": 32000 }),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.json().await, json!({ "ok": true }));

    let seen_native = native.seen();
    let seen_kenari = kenari.seen();
    assert_eq!((seen_native.len(), seen_kenari.len()), (1, 1));
    assert_eq!(seen_native[0].json()["model"], "gpt-5-6-luna");
    assert_eq!(seen_native[0].raw, native_body.as_bytes());
    assert_eq!(seen_native[0].json()["max_tokens"], 32000);
    assert_eq!(
        seen_native[0].header("authorization"),
        Some("Bearer native-secret")
    );
    assert_eq!(seen_native[0].header("x-api-key"), None);
    assert_eq!(seen_kenari[0].json()["model"], "gpt-5-6-luna");
    // The JS case also raised max_tokens to the model's output limit through a
    // `compatibility` rule. The Node CLI never passed one to the router, so the
    // behaviour is retired (docs/retired-tests.md); the body here must be untouched.
    assert_eq!(seen_kenari[0].json()["max_tokens"], 32000);
    assert_eq!(
        seen_kenari[0].header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(seen_kenari[0].header("x-api-key"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_strips_claude_1m_markers_from_kenari_models_before_lookup_and_forwarding() {
    let both = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&both.url, &both.url)
        .models(&["minimax-m3"])
        .start();

    for marker in ["[1m]", "[1M]"] {
        let response = post_raw(
            rig.url(),
            "/v1/messages",
            &[],
            &json!({ "model": format!("kenari/minimax-m3{marker}") }).to_string(),
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.json().await, json!({ "ok": true }));
    }
    let native = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "claude-opus-5[1m]" }),
    )
    .await;
    assert_eq!(native.status, 200);
    assert_eq!(native.json().await, json!({ "ok": true }));

    let malformed = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "kenari/minimax-m3[1m]-extra" }),
    )
    .await;
    assert_eq!(malformed.status, 400);
    let models: Vec<Value> = both
        .seen()
        .iter()
        .map(|s| s.json()["model"].clone())
        .collect();
    assert_eq!(models, ["minimax-m3", "minimax-m3", "claude-opus-5[1m]"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_terminates_the_client_response_when_an_upstream_stream_aborts() {
    let base = upstream(|_| async {
        let (tx, body) = chan_body();
        tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from_static(b"data: partial\n\n"))).await;
            // The socket dies mid-stream: the body errors instead of ending. The JS
            // case used setImmediate; the pause lets the head and the first chunk
            // reach the client first. Without it the abort can land before the first
            // flush, and the client sees the connection drop before any status, which
            // is also a failed read but not the case under test.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let _ = tx.send(Err("upstream socket destroyed".into())).await;
        });
        http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(body)
            .unwrap()
    })
    .await;
    let rig = Setup::new(&base.url, &base.url).models(&[]).start();

    let response = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "claude-opus-5" }),
    )
    .await;
    assert_eq!(response.status, 200);
    // An aborted stream must not remain open, and must reject the downstream reader
    // rather than end cleanly: a clean end would look like a finished answer.
    let outcome = within(1, "aborted stream must not remain open", response.bytes()).await;
    assert!(
        outcome.is_err(),
        "aborted stream must reject the downstream reader"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_fails_closed_for_unknown_or_logged_out_kenari_model() {
    let base = upstream(|_| async { http::Response::new(full("")) }).await;
    let rig = Setup::new(&base.url, &base.url)
        .models(&["known"])
        .no_key()
        .start();
    let unknown = post(rig.url(), "/", &[], json!({ "model": "kenari/missing" })).await;
    assert_eq!(unknown.status, 400);
    let logged_out = post(rig.url(), "/", &[], json!({ "model": "kenari/known" })).await;
    assert_eq!(logged_out.status, 401);
    assert_eq!(base.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_capability_rejects_callers_before_reading_credentials_or_forwarding() {
    let base = upstream(|_| async { http::Response::new(full("")) }).await;
    let rig = Setup::new(&base.url, &base.url)
        .models(&[])
        .capability()
        .start();
    let response = post(rig.url(), "/", &[], json!({ "model": "native" })).await;
    assert_eq!(response.status, 403);
    assert_eq!(base.count(), 0);
}

// The gateway stamps x-kenari-gated-effort with the level that survived its capability
// gate. The JS cases went through startRouter, not startRouterServer, so the fork IPC
// was on the path: a callback that never crossed the boundary would pass a direct-call
// test and do nothing in a real session. The Rust equivalent of that boundary is the
// bounded channel handed to `start`, which these cases read; events are queued before
// the response reaches the client, so reading the response is all the settling needed.
struct EffortRig {
    rig: Rig,
    native: Upstream,
    kenari: Upstream,
}

async fn effort_router(gated: Option<&'static str>, status: u16, pins: Value) -> EffortRig {
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(move |_| async move {
        let mut response = http::Response::builder()
            .status(status)
            .header("content-type", "application/json");
        if let Some(gated) = gated {
            response = response.header("x-kenari-gated-effort", gated);
        }
        response.body(full(r#"{"ok":true}"#)).unwrap()
    })
    .await;
    let rig = Setup::new(&native.url, &kenari.url)
        .hooks("codex", json!({ "roles": pins }))
        .start();
    EffortRig {
        rig,
        native,
        kenari,
    }
}

async fn post_messages(rig: &Rig, body: Value) -> u16 {
    let response = post(rig.url(), "/v1/messages", &[], body).await;
    let status = response.status.as_u16();
    let _ = response.bytes().await;
    status
}

fn effort(
    model: &str,
    requested: Option<&str>,
    gated: Option<&str>,
    status: u16,
    pinned: bool,
) -> RouterEvent {
    RouterEvent::Effort {
        model: model.into(),
        requested: requested.map(Into::into),
        gated: gated.map(Into::into),
        status,
        pinned,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_records_the_level_asked_for_beside_the_level_the_gateway_applied() {
    // glm-5-2 advertises high and xhigh only, so a request for max comes back clamped.
    let e = effort_router(Some("xhigh"), 200, json!({})).await;
    post_messages(
        &e.rig,
        json!({
            "model": "kenari/glm-5-2",
            "max_tokens": 16,
            "thinking": { "type": "adaptive" },
            "output_config": { "effort": "max" },
        }),
    )
    .await;
    assert_eq!(
        e.rig.efforts(),
        [effort("glm-5-2", Some("max"), Some("xhigh"), 200, false)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_distinguishes_an_absent_header_from_an_absent_request_level() {
    let e = effort_router(None, 200, json!({})).await;
    post_messages(
        &e.rig,
        json!({ "model": "kenari/glm-5-2", "max_tokens": 16, "output_config": { "effort": "max" } }),
    )
    .await;
    // No header is not the same as a header reading none: the first means the gateway
    // applied nothing, the second means it applied the none level.
    let first = e.rig.efforts();
    assert_eq!(first, [effort("glm-5-2", Some("max"), None, 200, false)]);

    post_messages(
        &e.rig,
        json!({ "model": "kenari/gpt-5-6-luna", "max_tokens": 16 }),
    )
    .await;
    assert_eq!(
        e.rig.efforts(),
        [effort("gpt-5-6-luna", None, None, 200, false)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_records_a_non_200_rather_than_dropping_it() {
    let e = effort_router(None, 503, json!({})).await;
    let status = post_messages(
        &e.rig,
        json!({ "model": "kenari/glm-5-2", "max_tokens": 16, "output_config": { "effort": "low" } }),
    )
    .await;
    assert_eq!(status, 503);
    assert_eq!(
        e.rig.efforts(),
        [effort("glm-5-2", Some("low"), None, 503, false)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_reports_an_effort_change_not_every_request() {
    let e = effort_router(Some("xhigh"), 200, json!({})).await;
    let body = json!({ "model": "kenari/glm-5-2", "max_tokens": 16, "output_config": { "effort": "max" } });
    for _ in 0..3 {
        post_messages(&e.rig, body.clone()).await;
    }
    assert_eq!(
        e.rig.efforts().len(),
        1,
        "three identical requests are one record"
    );

    let mut changed = body.clone();
    changed["output_config"] = json!({ "effort": "low" });
    post_messages(&e.rig, changed).await;
    let records = e.rig.efforts();
    assert_eq!(records.len(), 1, "a changed level opens a new record");
    assert_eq!(
        records[0],
        effort("glm-5-2", Some("low"), Some("xhigh"), 200, false)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_records_nothing_for_a_native_route() {
    let e = effort_router(Some("max"), 200, json!({})).await;
    post_messages(
        &e.rig,
        json!({ "model": "gpt-5-6-luna", "max_tokens": 16, "output_config": { "effort": "max" } }),
    )
    .await;
    assert!(e.rig.efforts().is_empty());
    assert_eq!(e.native.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_the_effort_does_not_disturb_what_is_forwarded() {
    let e = effort_router(Some("xhigh"), 200, json!({})).await;
    let native_body =
        "{ \"model\": \"gpt-5-6-luna\", \"output_config\": { \"effort\": \"max\" } }\n";
    let response = post_raw(e.rig.url(), "/v1/messages", &[], native_body).await;
    let _ = response.bytes().await;
    // Native is byte for byte, whitespace and all.
    assert_eq!(e.native.seen()[0].raw, native_body.as_bytes());

    let original = json!({
        "model": "kenari/glm-5-2",
        "max_tokens": 16,
        "thinking": { "type": "adaptive" },
        "output_config": { "effort": "max" },
    });
    post_messages(&e.rig, original.clone()).await;
    // Kenari differs only in the model id. The level rides through untouched: the CLI
    // never clamps, strips, or injects, or the recorded pair would be a lie.
    let mut expected = original;
    expected["model"] = json!("glm-5-2");
    assert_eq!(e.kenari.seen()[0].json(), expected);
}

// R36: the effort record is shown by `kenari status`, so a key-shaped value in it (a
// client that puts a credential where the level goes, an upstream that echoes one in
// `x-kenari-gated-effort`) must be redacted before it leaves the router. What is
// forwarded is not touched: only the diagnostic copy is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r36_a_key_shaped_requested_effort_is_redacted_in_the_event_but_forwarded_as_sent() {
    let e = effort_router(None, 400, json!({})).await;
    let body = json!({
        "model": "kenari/glm-5-2",
        "max_tokens": 16,
        "output_config": { "effort": KEY },
    });
    post_messages(&e.rig, body).await;
    assert_eq!(
        e.rig.efforts(),
        [effort("glm-5-2", Some("kn-****"), None, 400, false)]
    );
    // The upstream still sees exactly what the client sent.
    assert_eq!(
        e.kenari.seen()[0].json()["output_config"]["effort"],
        json!(KEY)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r36_a_key_shaped_gated_effort_is_redacted_in_the_event() {
    let e = effort_router(Some(KEY), 200, json!({})).await;
    post_messages(
        &e.rig,
        json!({ "model": "kenari/glm-5-2", "output_config": { "effort": "high" } }),
    )
    .await;
    let records = e.rig.efforts();
    assert_eq!(
        records,
        [effort("glm-5-2", Some("high"), Some("kn-****"), 200, false)]
    );
    for record in records {
        assert!(
            !format!("{record:?}").contains("secret123456"),
            "{record:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_change_gate_is_per_model_so_alternating_slots_do_not_defeat_it() {
    // Claude Code alternates slots inside one session: sonnet for the work, haiku for
    // background tasks. With a single shared gate, A B A B looks like four changes and
    // writes on every request for the whole session.
    let e = effort_router(Some("xhigh"), 200, json!({})).await;
    for _ in 0..3 {
        for model in ["kenari/glm-5-2", "kenari/gpt-5-6-luna"] {
            post_messages(
                &e.rig,
                json!({ "model": model, "max_tokens": 16, "output_config": { "effort": "max" } }),
            )
            .await;
        }
    }
    let records = e.rig.efforts();
    assert_eq!(
        records.len(),
        2,
        "one record per model, not one per alternation"
    );
    let mut models: Vec<_> = records
        .iter()
        .map(|r| match r {
            RouterEvent::Effort { model, .. } => model.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    models.sort();
    assert_eq!(models, ["glm-5-2", "gpt-5-6-luna"]);
}

// A pinned slot is a decision over (route, pin, client level). The reported symptom is
// always one cell; the bug usually lives in a sibling, so every cell is asserted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effort_pin_matrix_route_by_pin_by_client_level() {
    // route, pin, client, expected effort reaching the upstream
    type Cell = (
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    );
    let cells: [Cell; 6] = [
        ("kenari", None, None, None),
        ("kenari", None, Some("low"), Some("low")),
        ("kenari", Some("max"), None, Some("max")),
        ("kenari", Some("max"), Some("low"), Some("max")),
        ("native", Some("max"), None, None),
        ("native", Some("max"), Some("low"), Some("low")),
    ];
    for (route, pin, client, expected) in cells {
        let label = format!("{route} pin={pin:?} client={client:?}");
        let pins = match pin {
            Some(level) => {
                json!({ "main": { "mode": "fixed", "model": "kenari/glm-5-2", "effort": level } })
            }
            None => json!({}),
        };
        let e = effort_router(None, 200, pins).await;
        let mut body = json!({
            "model": if route == "kenari" { "kenari/glm-5-2" } else { "glm-5-2" },
            "max_tokens": 16,
        });
        if let Some(client) = client {
            body["output_config"] = json!({ "effort": client });
        }
        post_messages(&e.rig, body).await;
        let seen = if route == "kenari" {
            e.kenari.seen()
        } else {
            e.native.seen()
        };
        assert_eq!(seen.len(), 1, "{label}");
        let got = seen[0].json()["output_config"]["effort"]
            .as_str()
            .map(str::to_string);
        assert_eq!(got.as_deref(), expected, "{label}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pin_adds_the_level_without_disturbing_the_rest_of_the_body() {
    let pins = json!({ "main": { "mode": "fixed", "model": "kenari/glm-5-2", "effort": "max" } });
    let e = effort_router(Some("xhigh"), 200, pins).await;
    post_messages(
        &e.rig,
        json!({
            "model": "kenari/glm-5-2",
            "max_tokens": 16,
            "thinking": { "type": "adaptive" },
            "output_config": { "format": { "type": "json_schema" } },
        }),
    )
    .await;
    let sent = e.kenari.seen()[0].json();
    // The sibling key inside output_config survives; only effort is added.
    assert_eq!(
        sent["output_config"],
        json!({ "format": { "type": "json_schema" }, "effort": "max" })
    );
    assert_eq!(sent["thinking"], json!({ "type": "adaptive" }));
    assert_eq!(sent["model"], "glm-5-2");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_records_the_pinned_level_flagged_as_pinned() {
    let pins = json!({ "main": { "mode": "fixed", "model": "kenari/glm-5-2", "effort": "max" } });
    let e = effort_router(Some("xhigh"), 200, pins).await;
    post_messages(
        &e.rig,
        json!({ "model": "kenari/glm-5-2", "max_tokens": 16, "output_config": { "effort": "low" } }),
    )
    .await;
    // The session asked for low and the pin overrode it. requested reports what the
    // upstream actually received, and the flag says why, so the two never silently differ.
    assert_eq!(
        e.rig.efforts(),
        [effort("glm-5-2", Some("max"), Some("xhigh"), 200, true)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_injects_kenari_server_tools_on_kenari_routes_only() {
    let native = upstream(|_| async { http::Response::new(full("{}")) }).await;
    let kenari = upstream(|_| async { http::Response::new(full("{}")) }).await;
    let rig = Setup::new(&native.url, &kenari.url)
        .hooks("grok", Value::Null)
        .start();
    for body in [
        json!({ "model": "grok-build", "tools": [{ "type": "function", "name": "bash" }] }),
        json!({ "model": "kenari/glm-5-2" }),
        json!({
            "model": "kenari/glm-5-2",
            "tools": [{ "type": "kenari:web_search" }, { "type": "function", "name": "bash" }],
        }),
    ] {
        let response = post(rig.url(), "/v1/chat/completions", &[], body).await;
        let _ = response.bytes().await;
    }
    let native_seen = native.seen();
    let kenari_seen: Vec<Value> = kenari.seen().iter().map(|s| s.json()).collect();
    assert_eq!(
        native_seen[0].json()["tools"],
        json!([{ "type": "function", "name": "bash" }])
    );
    assert_eq!(kenari_seen.len(), 2);
    assert_eq!(kenari_seen[0]["model"], "glm-5-2");
    assert_eq!(
        kenari_seen[0]["tools"],
        json!([{ "type": "kenari:web_search" }])
    );
    let tools = kenari_seen[1]["tools"].as_array().unwrap();
    assert_eq!(
        tools
            .iter()
            .filter(|t| t["type"] == "kenari:web_search")
            .count(),
        1
    );
    assert!(tools.iter().any(|t| t["name"] == "bash"));
}

fn grok_all_kenari() -> Value {
    json!({ "roles": {
        "main": { "mode": "fixed", "model": "kenari/glm-5-2" },
        "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
    } })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_prefixes_kenari_catalog_ids_when_kenari_catalog_is_set() {
    let kenari = upstream(|_| async {
        http::Response::builder()
            .header("content-type", "application/json")
            .body(full(
                json!({ "data": [{ "id": "glm-5-2" }, { "id": "kenari/already" }] }).to_string(),
            ))
            .unwrap()
    })
    .await;
    let native = upstream(|_| async {
        http::Response::new(full(
            json!({ "data": [{ "id": "should-not-run" }] }).to_string(),
        ))
    })
    .await;
    let rig = Setup::new(&native.url, &kenari.url)
        .hooks("grok", grok_all_kenari())
        .models(&["glm-5-2"])
        .start();
    let response = get(rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json().await,
        json!({ "data": [{ "id": "kenari/glm-5-2" }, { "id": "kenari/already" }] })
    );
    assert_eq!(native.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_warmup_head_and_get_api_hello_are_200_and_never_leave_the_router() {
    let bounce = upstream(|_| async {
        http::Response::builder()
            .status(500)
            .body(full("should-not-run"))
            .unwrap()
    })
    .await;
    let rig = Setup::new(&bounce.url, &bounce.url)
        .hooks("claude", json!({}))
        .models(&[])
        .capability()
        .start();

    let head = send(rig.url(), Method::HEAD, "/api/hello", &[], full("")).await;
    assert_eq!(head.status, 200);
    let got = get(rig.url(), "/api/hello", &[]).await;
    assert_eq!(got.status, 200);
    assert_eq!(bounce.count(), 0);

    let blocked = post(
        rig.url(),
        "/v1/messages",
        &[],
        json!({ "model": "claude-sonnet-4-6" }),
    )
    .await;
    assert_eq!(blocked.status, 403);
}

fn claude_roles(sonnet_only: bool) -> Value {
    let mut roles = serde_json::Map::new();
    for role in ["main", "opus", "sonnet", "haiku", "fable", "subagents"] {
        let slot = if sonnet_only {
            if role == "sonnet" {
                json!({ "mode": "fixed", "model": "kenari/sonnet-model" })
            } else {
                json!({ "mode": "native" })
            }
        } else {
            json!({ "mode": "fixed", "model": "kenari/all-model" })
        };
        roles.insert(role.into(), slot);
    }
    json!({ "roles": roles })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_remap_matrix_hint_aware_mixed_routing_and_all_kenari_leftovers() {
    struct Cell {
        label: &'static str,
        sonnet_only: bool,
        model: &'static str,
        class: Option<&'static str>,
        route: &'static str,
        sent: &'static str,
    }
    let cells = [
        Cell {
            label: "mixed main-class full id stays native",
            sonnet_only: true,
            model: "claude-sonnet-4-6",
            class: Some("main"),
            route: "native",
            sent: "claude-sonnet-4-6",
        },
        Cell {
            label: "mixed auxiliary full id remaps to the sonnet slot",
            sonnet_only: true,
            model: "claude-sonnet-4-6",
            class: Some("auxiliary"),
            route: "kenari",
            sent: "sonnet-model",
        },
        Cell {
            label: "all-Kenari remaps a leftover built-in id without hints",
            sonnet_only: false,
            model: "claude-haiku-4-5",
            class: None,
            route: "kenari",
            sent: "all-model",
        },
    ];
    for cell in cells {
        let native = upstream(|_| async { http::Response::new(full("{}")) }).await;
        let kenari = upstream(|_| async { http::Response::new(full("{}")) }).await;
        let rig = Setup::new(&native.url, &kenari.url)
            .hooks("claude", claude_roles(cell.sonnet_only))
            .models(&["sonnet-model", "all-model"])
            .start();
        let headers: Vec<(&str, &str)> = cell
            .class
            .map(|c| vec![("x-claude-code-request-class", c)])
            .unwrap_or_default();
        let response = post(
            rig.url(),
            "/v1/messages",
            &headers,
            json!({ "model": cell.model }),
        )
        .await;
        assert_eq!(response.status, 200, "{}", cell.label);
        let _ = response.bytes().await;
        let (hit, other) = if cell.route == "native" {
            (&native, &kenari)
        } else {
            (&kenari, &native)
        };
        assert_eq!(hit.count(), 1, "{}", cell.label);
        assert_eq!(other.count(), 0, "{}", cell.label);
        assert_eq!(hit.seen()[0].json()["model"], cell.sent, "{}", cell.label);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_get_v1_models_stays_on_the_native_proxy_when_kenari_catalog_is_off() {
    let kenari = upstream(|_| async {
        http::Response::builder()
            .status(500)
            .body(full("should-not-run"))
            .unwrap()
    })
    .await;
    let native = upstream(|_| async {
        http::Response::builder()
            .header("content-type", "application/json")
            .body(full(
                json!({ "data": [{ "id": "claude-sonnet-4-6" }] }).to_string(),
            ))
            .unwrap()
    })
    .await;
    let rig = Setup::new(&native.url, &kenari.url)
        .hooks(
            "claude",
            json!({ "roles": {
            "main": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "opus": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "sonnet": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "haiku": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "fable": { "mode": "fixed", "model": "kenari/glm-5-2" },
            "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
        } }),
        )
        .models(&["glm-5-2"])
        .start();
    let response = get(rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json().await,
        json!({ "data": [{ "id": "claude-sonnet-4-6" }] })
    );
    assert_eq!(kenari.count(), 0);
}
