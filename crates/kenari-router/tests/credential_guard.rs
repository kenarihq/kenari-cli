//! R34 (docs/m2-review-fixes.md): a native route never carries a Kenari credential.
//!
//! The Codex guide used to suggest `codex login --with-api-key` with a Kenari key. A
//! harness logged in that way sends the key as its own provider credential, and on a
//! native route the router would forward it to OpenAI, Anthropic or xAI. The router
//! answers 401 instead, without forwarding anything, and says how to fix it. Genuine
//! provider credentials keep passing, byte for byte.

mod common;

use common::*;
use serde_json::{json, Value};

/// Every header a harness may authenticate with, and how its value is shaped.
const AUTH_HEADERS: [&str; 4] = ["authorization", "x-api-key", "api-key", "anthropic-api-key"];

fn value_for(name: &str, token: &str) -> String {
    if name == "authorization" {
        format!("Bearer {token}")
    } else {
        token.to_string()
    }
}

struct Guarded {
    native: Upstream,
    kenari: Upstream,
    rig: Rig,
}

async fn guarded_with(hooks: &'static str, key: bool) -> Guarded {
    let native = upstream(|_| async { json_ok() }).await;
    let kenari = upstream(|_| async { json_ok() }).await;
    let mut setup = Setup::new(&native.url, &kenari.url).hooks(hooks, Value::Null);
    if !key {
        setup = setup.no_key();
    }
    let rig = setup.start();
    Guarded {
        native,
        kenari,
        rig,
    }
}

async fn guarded() -> Guarded {
    guarded_with("codex", true).await
}

/// POST a native-routed request (an unprefixed model) with `headers`.
async fn native_post(g: &Guarded, headers: &[(&str, &str)]) -> (u16, Value) {
    let response = post(
        g.rig.url(),
        "/v1/responses",
        headers,
        json!({ "model": "gpt-5-6-luna" }),
    )
    .await;
    let status = response.status.as_u16();
    let body = response.bytes().await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

fn message(body: &Value) -> String {
    body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_current_kenari_key_in_every_auth_header_is_refused_on_a_native_route() {
    for name in AUTH_HEADERS {
        let g = guarded().await;
        let value = value_for(name, KEY);
        let (status, body) = native_post(&g, &[(name, &value)]).await;
        assert_eq!(status, 401, "{name}: {body}");
        let text = message(&body);
        // The message names the harness and both ways out, and never echoes the key.
        assert!(text.contains("codex"), "{name}: {text}");
        assert!(text.contains("own provider credential"), "{name}: {text}");
        assert!(text.contains("kenari configure codex"), "{name}: {text}");
        assert!(!text.contains(KEY), "{name}: {text}");
        assert_eq!(
            g.native.count(),
            0,
            "{name}: the key reached the native upstream"
        );
        assert_eq!(g.kenari.count(), 0, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_message_names_the_harness_it_is_serving() {
    let g = guarded_with("claude", true).await;
    let (status, body) = native_post(&g, &[("x-api-key", KEY)]).await;
    assert_eq!(status, 401);
    let text = message(&body);
    assert!(text.contains("claude"), "{text}");
    assert!(text.contains("kenari configure claude"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeated_auth_header_is_checked_value_by_value() {
    for name in AUTH_HEADERS {
        let g = guarded().await;
        let genuine = value_for(name, "sk-genuine-provider-credential-123");
        let kenari_key = value_for(name, KEY);
        // The Kenari key hides in the second value, then in the first.
        for pair in [
            [(name, genuine.as_str()), (name, kenari_key.as_str())],
            [(name, kenari_key.as_str()), (name, genuine.as_str())],
        ] {
            let (status, body) = native_post(&g, &pair).await;
            assert_eq!(status, 401, "{name} repeated: {body}");
        }
        assert_eq!(
            g.native.count(),
            0,
            "{name}: a repeated value slipped through"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_exact_key_in_a_non_auth_header_is_refused_on_a_native_route() {
    for (name, value) in [
        ("x-forwarded-note", KEY.to_string()),
        ("x-custom", format!("token={KEY};more")),
        ("cookie", format!("session=abc; key={KEY}")),
        ("user-agent", format!("tool/1.0 ({KEY})")),
    ] {
        let g = guarded().await;
        let (status, body) = native_post(&g, &[(name, &value)]).await;
        assert_eq!(status, 401, "{name}: {body}");
        assert_eq!(
            g.native.count(),
            0,
            "{name}: the key reached the native upstream"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kn_shaped_token_that_is_not_the_current_key_is_refused_in_an_auth_header() {
    // A stale key, a key for another account, a key pasted into the wrong login.
    for name in AUTH_HEADERS {
        for with_key in [true, false] {
            let g = guarded_with("codex", with_key).await;
            let value = value_for(name, "kn-otherkey0123456789");
            let (status, body) = native_post(&g, &[(name, &value)]).await;
            assert_eq!(status, 401, "{name} key={with_key}: {body}");
            assert_eq!(g.native.count(), 0, "{name}");
        }
    }
    // The token may sit anywhere in the value.
    let g = guarded().await;
    let (status, _) = native_post(
        &g,
        &[("authorization", "Bearer  kn-otherkey0123456789, extra")],
    )
    .await;
    assert_eq!(status, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kn_shaped_token_in_a_non_auth_header_that_is_not_the_current_key_passes() {
    // Only the exact current key is a leak there: any header could carry any text.
    let g = guarded().await;
    let (status, _) = native_post(&g, &[("x-note", "kn-otherkey0123456789")]).await;
    assert_eq!(status, 200);
    assert_eq!(g.native.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_genuine_provider_credential_still_passes_untouched() {
    for (name, token) in [
        ("authorization", "sk-proj-AbCdEf0123456789_xyz"),
        ("x-api-key", "sk-ant-api03-AbCdEf0123456789-xyz"),
        ("api-key", "xai-0123456789abcdefghijklmn"),
        ("anthropic-api-key", "sk-ant-api03-ZyXwVu9876543210"),
        // `kn-` inside a longer token is part of that token, not a Kenari key.
        ("authorization", "sk-proj-abcd_kn-abcdefghijkl-wxyz"),
        ("x-api-key", "sk-live-knxkn-abcdefghijkl"),
        // Too short after the prefix to be key-shaped.
        ("authorization", "kn-short"),
    ] {
        let g = guarded().await;
        let value = value_for(name, token);
        let (status, body) = native_post(&g, &[(name, &value)]).await;
        assert_eq!(status, 200, "{name} {token}: {body}");
        let seen = g.native.seen();
        assert_eq!(seen.len(), 1, "{name} {token}");
        assert_eq!(seen[0].header(name), Some(value.as_str()), "{name} {token}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_kenari_route_is_not_affected_the_router_replaces_the_credential() {
    // On Kenari's route every native auth header is dropped and the real key set, so a
    // harness that happens to hold a Kenari key there is harmless and keeps working.
    let g = guarded().await;
    let response = post(
        g.rig.url(),
        "/v1/responses",
        &[
            ("authorization", &format!("Bearer {KEY}")),
            ("x-api-key", "kn-otherkey0123456789"),
            ("x-note", KEY),
        ],
        json!({ "model": "kenari/glm-5-2" }),
    )
    .await;
    assert_eq!(response.status, 200);
    let _ = response.bytes().await;
    let seen = g.kenari.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(seen[0].header("x-api-key"), None);
    assert_eq!(g.native.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_is_traced_as_local_and_never_carries_the_key() {
    let native = upstream(|_| async { json_ok() }).await;
    let rig = Setup::new(&native.url, &native.url)
        .hooks("codex", Value::Null)
        .trace()
        .start();
    let response = post(
        rig.url(),
        "/v1/responses",
        &[("authorization", &format!("Bearer {KEY}"))],
        json!({ "model": "gpt-5-6-luna" }),
    )
    .await;
    assert_eq!(response.status, 401);
    let _ = response.bytes().await;
    let lines = rig.traces();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(
        (line["route"].as_str(), line["status"].as_u64()),
        (Some("local"), Some(401))
    );
    assert!(!lines[0].contains("secret123456"), "{}", lines[0]);
}
