//! R93: the router attaches the Kenari key only to a request that has authenticated itself,
//! on a router that also has a native upstream (Codex, Grok). `KenariCapability` wants the
//! capability token on the requests it routes to Kenari, `KenariStandIn` wants the launch's
//! stand-in there. A native request carries the harness's own credentials, is not checked
//! and is never given the key; a Kenari credential on it is refused.

mod common;

use common::*;
use kenari_plan::CallerAuth;
use serde_json::{json, Value};

const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";
const KENARI_MODEL: &str = "kenari/glm-5-2";
const NATIVE_MODEL: &str = "gpt-5-6-luna";
const MESSAGES: &str = "/v1/messages";

struct World {
    kenari: Upstream,
    native: Upstream,
    rig: Rig,
}

async fn world(auth: CallerAuth, hooks: &'static str, config: Value) -> World {
    let kenari = upstream(|seen| async move {
        if seen.uri.ends_with("/models") {
            http::Response::new(full(r#"{"data":[{"id":"glm-5-2"}]}"#))
        } else {
            json_ok()
        }
    })
    .await;
    let native = upstream(|_| async { json_ok() }).await;
    let mut setup = Setup::new(&native.url, &kenari.url)
        .hooks(hooks, config)
        .auth(auth);
    if auth == CallerAuth::KenariStandIn {
        setup = setup.with_stand_in(STAND_IN);
    }
    World {
        kenari,
        native,
        rig: setup.start(),
    }
}

async fn passthrough(auth: CallerAuth) -> World {
    world(auth, "passthrough", Value::Null).await
}

fn grok_all_kenari() -> Value {
    json!({ "roles": {
        "main": { "mode": "fixed", "model": "kenari/glm-5-2" },
        "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
    } })
}

async fn send_model(w: &World, headers: &[(&str, &str)], model: &str) -> (u16, String) {
    let response = post(w.rig.url(), MESSAGES, headers, json!({ "model": model })).await;
    let status = response.status.as_u16();
    (status, response.text().await)
}

// ---------------------------------------------------------------------------------
// KenariCapability
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kenari_request_without_the_token_is_refused_and_never_gets_the_key() {
    let w = passthrough(CallerAuth::KenariCapability).await;
    let (status, body) = send_model(&w, &[], KENARI_MODEL).await;
    assert_eq!(status, 403, "{body}");
    assert!(!body.contains(KEY));
    assert_eq!(
        w.kenari.count(),
        0,
        "the gateway saw an unauthenticated request"
    );
    assert_eq!(w.native.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_token_is_refused_for_every_kind_of_wrong() {
    let w = passthrough(CallerAuth::KenariCapability).await;
    let token = w.rig.router.capability_token.clone().unwrap();
    for wrong in [
        "".to_string(),
        token[..token.len() - 1].to_string(),
        format!("{token}0"),
        token.to_uppercase(),
        "x".repeat(token.len()),
        KEY.to_string(),
        STAND_IN.to_string(),
    ] {
        let (status, _) = send_model(&w, &[("x-kenari-capability", &wrong)], KENARI_MODEL).await;
        assert_eq!(status, 403, "{wrong:?}");
    }
    assert_eq!(w.kenari.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_token_makes_a_kenari_request_go_with_the_key_and_without_the_token() {
    let w = passthrough(CallerAuth::KenariCapability).await;
    let token = w.rig.router.capability_token.clone().unwrap();
    assert!(token.len() >= 32, "a token has to be hard to guess");
    let (status, body) = send_model(
        &w,
        &[
            ("x-kenari-capability", &token),
            ("authorization", "Bearer harness-own-credential"),
        ],
        KENARI_MODEL,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let seen = &w.kenari.seen()[0];
    assert_eq!(
        seen.header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(seen.header("x-kenari-capability"), None);
    assert_eq!(seen.json()["model"], "glm-5-2");
    assert_eq!(w.native.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_request_needs_no_token_and_never_gets_the_key_or_the_token() {
    let w = passthrough(CallerAuth::KenariCapability).await;
    let token = w.rig.router.capability_token.clone().unwrap();
    // Without the token: forwarded as it is, with the harness's own credential.
    let (status, _) = send_model(
        &w,
        &[("authorization", "Bearer chatgpt-login-token")],
        NATIVE_MODEL,
    )
    .await;
    assert_eq!(status, 200);
    // With it (a harness that sends it on every request): stripped.
    let (status, _) = send_model(
        &w,
        &[
            ("authorization", "Bearer chatgpt-login-token"),
            ("x-kenari-capability", &token),
        ],
        NATIVE_MODEL,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(w.kenari.count(), 0);
    for seen in w.native.seen() {
        assert_eq!(
            seen.header("authorization"),
            Some("Bearer chatgpt-login-token")
        );
        assert_eq!(seen.header("x-kenari-capability"), None);
        assert!(!format!("{:?}", seen.headers).contains(KEY));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unauthenticated_caller_learns_nothing_about_the_catalog() {
    let w = passthrough(CallerAuth::KenariCapability).await;
    let (known, _) = send_model(&w, &[], KENARI_MODEL).await;
    let (unknown, _) = send_model(&w, &[], "kenari/no-such-model").await;
    assert_eq!((known, unknown), (403, 403));
    // And a router that has no key says nothing about that either.
    let kenari = upstream(|_| async { json_ok() }).await;
    let native = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url)
        .auth(CallerAuth::KenariCapability)
        .no_key()
        .start();
    let response = post(rig.url(), MESSAGES, &[], json!({ "model": KENARI_MODEL })).await;
    assert_eq!(response.status, 403);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_authenticated_caller_still_hears_about_an_unknown_model_and_a_missing_login() {
    let w = passthrough(CallerAuth::KenariCapability).await;
    let token = w.rig.router.capability_token.clone().unwrap();
    let (status, body) = send_model(
        &w,
        &[("x-kenari-capability", &token)],
        "kenari/no-such-model",
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("unknown or unavailable"), "{body}");
    // No key: the caller that proved itself is told to log in; the one that did not is not.
    let kenari = upstream(|_| async { json_ok() }).await;
    let native = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &kenari.url)
        .auth(CallerAuth::KenariCapability)
        .no_key()
        .start();
    let token = rig.router.capability_token.clone().unwrap();
    let response = post(
        rig.url(),
        MESSAGES,
        &[("x-kenari-capability", &token)],
        json!({ "model": KENARI_MODEL }),
    )
    .await;
    assert_eq!(response.status, 401);
    assert!(response.text().await.contains("kenari login"));
    assert_eq!(kenari.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_catalog_list_of_an_all_kenari_grok_needs_the_token_too() {
    let w = world(CallerAuth::KenariCapability, "grok", grok_all_kenari()).await;
    let response = get(w.rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 403);
    assert_eq!(w.kenari.count(), 0);
    let token = w.rig.router.capability_token.clone().unwrap();
    let response = get(
        w.rig.url(),
        "/v1/models",
        &[("x-kenari-capability", &token)],
    )
    .await;
    assert_eq!(response.status, 200);
    let body: Value = response.json().await;
    assert_eq!(body["data"][0]["id"], "kenari/glm-5-2");
    assert_eq!(w.kenari.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capability_token_is_issued_only_to_the_modes_that_use_it() {
    for (auth, issued) in [
        (CallerAuth::None, false),
        (CallerAuth::Capability, true),
        (CallerAuth::KenariCapability, true),
        (CallerAuth::KenariStandIn, false),
    ] {
        let w = passthrough(auth).await;
        assert_eq!(w.rig.router.capability_token.is_some(), issued, "{auth:?}");
    }
}

// ---------------------------------------------------------------------------------
// KenariStandIn
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kenari_request_needs_the_stand_in_in_one_of_the_four_headers() {
    let w = passthrough(CallerAuth::KenariStandIn).await;
    let (status, body) = send_model(&w, &[], KENARI_MODEL).await;
    assert_eq!(status, 401, "{body}");
    assert!(!body.contains(KEY) && !body.contains(STAND_IN));
    let bearer = format!("Bearer {STAND_IN}");
    for (name, value) in [
        ("authorization", bearer.as_str()),
        ("x-api-key", STAND_IN),
        ("api-key", STAND_IN),
        ("x-goog-api-key", STAND_IN),
    ] {
        let (status, body) = send_model(&w, &[(name, value)], KENARI_MODEL).await;
        assert_eq!(status, 200, "{name}: {body}");
    }
    for seen in w.kenari.seen() {
        assert_eq!(
            seen.header("authorization"),
            Some(&*format!("Bearer {KEY}"))
        );
        for gone in ["x-api-key", "api-key", "x-goog-api-key"] {
            assert_eq!(seen.header(gone), None);
        }
        assert!(!format!("{:?}", seen.headers).contains(STAND_IN));
    }
    assert_eq!(w.kenari.count(), 4);
    assert_eq!(w.native.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_stand_in_never_reaches_the_gateway() {
    let w = passthrough(CallerAuth::KenariStandIn).await;
    for wrong in [
        format!("Bearer {}", &STAND_IN[..STAND_IN.len() - 1]),
        format!("Bearer {STAND_IN}0"),
        format!("Bearer {KEY}"),
        "Bearer kn-0123456789abcdef".to_string(),
        "Bearer ".to_string(),
        STAND_IN.to_string(),
    ] {
        let (status, _) = send_model(&w, &[("authorization", &wrong)], KENARI_MODEL).await;
        assert_eq!(status, 401, "{wrong:?}");
    }
    assert_eq!(w.kenari.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_request_keeps_its_own_credential_and_a_stand_in_on_it_is_refused() {
    let w = passthrough(CallerAuth::KenariStandIn).await;
    let (status, _) = send_model(
        &w,
        &[("authorization", "Bearer native-login")],
        NATIVE_MODEL,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        w.native.seen()[0].header("authorization"),
        Some("Bearer native-login")
    );
    // The stand-in is a Kenari credential: a native provider never sees it, wherever it
    // was put.
    let bearer = format!("Bearer {STAND_IN}");
    for (name, value) in [
        ("authorization", bearer.as_str()),
        ("x-api-key", STAND_IN),
        ("api-key", STAND_IN),
        ("x-goog-api-key", STAND_IN),
        ("x-anything-else", STAND_IN),
    ] {
        let (status, body) = send_model(&w, &[(name, value)], NATIVE_MODEL).await;
        assert_eq!(status, 401, "{name}: {body}");
        assert!(!body.contains(STAND_IN));
    }
    assert_eq!(
        w.native.count(),
        1,
        "the stand-in reached a native provider"
    );
    assert_eq!(w.kenari.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unauthenticated_caller_learns_nothing_about_the_catalog_here_either() {
    let w = passthrough(CallerAuth::KenariStandIn).await;
    let (known, _) = send_model(&w, &[], KENARI_MODEL).await;
    let (unknown, _) = send_model(&w, &[], "kenari/no-such-model").await;
    assert_eq!((known, unknown), (401, 401));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_all_kenari_grok_catalog_list_needs_the_stand_in() {
    let w = world(CallerAuth::KenariStandIn, "grok", grok_all_kenari()).await;
    let response = get(w.rig.url(), "/v1/models", &[]).await;
    assert_eq!(response.status, 401);
    assert_eq!(w.kenari.count(), 0);
    let bearer = format!("Bearer {STAND_IN}");
    let response = get(w.rig.url(), "/v1/models", &[("authorization", &bearer)]).await;
    assert_eq!(response.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_checks_the_stand_in_of_a_mixed_router_too() {
    let try_with = |stand_in: Option<&str>| {
        let mut setup = Setup::new("http://native.invalid", "http://127.0.0.1:9")
            .auth(CallerAuth::KenariStandIn);
        match stand_in {
            Some(s) => setup = setup.with_stand_in(s),
            None => setup.stand_in_value_withheld = true,
        }
        setup.try_start()
    };
    assert!(
        try_with(Some(STAND_IN)).is_ok(),
        "a native upstream is fine here"
    );
    for (why, bad) in [
        ("empty", Some("")),
        ("key-shaped", Some("kn-0123456789abcdef")),
        ("the key", Some(KEY)),
        ("not plain", Some("has a space")),
    ] {
        let error = try_with(bad).err().unwrap_or_else(|| panic!("{why}"));
        let text = error.to_string();
        assert!(text.contains("stand-in"), "{why}: {text}");
        assert!(!text.contains(KEY), "{why}: {text}");
    }
    assert!(try_with(None).is_err(), "no stand-in handed over");
}

// ---------------------------------------------------------------------------------
// the modes that exist already are unchanged
// ---------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn none_is_the_documented_residual_and_still_attaches_the_key_unauthenticated() {
    // CallerAuth::None is for a harness that cannot send any authenticator on a Kenari
    // route (R93, DESIGN §8). It is kept so such a harness works; nothing new uses it.
    let w = passthrough(CallerAuth::None).await;
    let (status, _) = send_model(&w, &[], KENARI_MODEL).await;
    assert_eq!(status, 200);
    assert_eq!(
        w.kenari.seen()[0].header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
}

// ---------------------------------------------------------------------------------
// Grok Build's `GET /v1/api-key` probe (docs/smoke/r93-codex-grok.md)
// ---------------------------------------------------------------------------------

fn grok_mixed() -> Value {
    json!({ "roles": {
        "main": { "mode": "native" },
        "subagents": { "mode": "fixed", "model": "kenari/glm-5-2" },
    } })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_all_kenari_grok_answers_its_api_key_probe_locally_when_the_stand_in_is_presented() {
    // Grok 1.0.50 probes XAI_API_KEY with this request, naming no model, and is "Not
    // signed in" unless it answers 200. It is the router's to answer: forwarding it would
    // mean sending the stand-in to the native upstream, or the key to the gateway.
    let w = world(CallerAuth::KenariStandIn, "grok", grok_all_kenari()).await;
    let bearer = format!("Bearer {STAND_IN}");
    let response = get(w.rig.url(), "/v1/api-key", &[("authorization", &bearer)]).await;
    assert_eq!(response.status, 200);
    let body = response.text().await;
    assert!(serde_json::from_str::<Value>(&body).is_ok(), "{body}");
    assert!(!body.contains(KEY) && !body.contains(STAND_IN));
    assert_eq!(w.kenari.count(), 0, "the probe went to the gateway");
    assert_eq!(w.native.count(), 0, "the probe went to the native upstream");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_all_kenari_grok_refuses_an_api_key_probe_that_did_not_authenticate() {
    let w = world(CallerAuth::KenariStandIn, "grok", grok_all_kenari()).await;
    let wrong = format!("Bearer {STAND_IN}0");
    for headers in [
        vec![],
        vec![("authorization", wrong.as_str())],
        vec![("authorization", "Bearer xai-native-login")],
        vec![("authorization", KEY)],
    ] {
        let response = get(w.rig.url(), "/v1/api-key", &headers).await;
        assert_eq!(response.status, 401, "{headers:?}");
        let body = response.text().await;
        assert!(!body.contains(KEY) && !body.contains(STAND_IN), "{body}");
    }
    assert_eq!(w.kenari.count(), 0);
    assert_eq!(
        w.native.count(),
        0,
        "an unauthenticated probe was forwarded"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grok_with_a_native_slot_still_sends_its_api_key_probe_to_the_native_upstream() {
    let w = world(CallerAuth::KenariCapability, "grok", grok_mixed()).await;
    let response = get(
        w.rig.url(),
        "/v1/api-key",
        &[("authorization", "Bearer xai-native-login")],
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(w.kenari.count(), 0, "the key went to a native probe");
    let seen = w.native.seen();
    assert_eq!(seen.len(), 1, "the probe did not reach the native upstream");
    assert_eq!(
        seen[0].header("authorization"),
        Some("Bearer xai-native-login")
    );
    assert!(!format!("{:?}", seen[0].headers).contains(KEY));
}
