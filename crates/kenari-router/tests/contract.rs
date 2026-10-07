//! Port of the router cases in `test/contract.test.js` (kenarihq/cli): one session,
//! two upstreams, and what each of them is allowed to see.

mod common;

use bytes::Bytes;
use common::*;
use serde_json::json;

/// An upstream that answers every request as an SSE stream naming itself, two parts.
async fn labelled(label: &'static str) -> Upstream {
    upstream(move |_| async move {
        let (tx, body) = chan_body();
        tokio::spawn(async move {
            for part in 1..=2 {
                let line = format!("data: {{\"provider\":\"{label}\",\"part\":{part}}}\n\n");
                let _ = tx.send(Ok(Bytes::from(line))).await;
            }
        });
        http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(body)
            .unwrap()
    })
    .await
}

async fn request(url: &str, model: &str, headers: &[(&str, &str)]) -> Resp {
    post(
        url,
        "/v1/messages",
        headers,
        json!({ "model": model, "stream": true, "max_tokens": 128 }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_router_session_isolates_native_and_kenari_authentication() {
    let native = labelled("native").await;
    let kenari = labelled("kenari").await;
    let rig = Setup::new(&native.url, &kenari.url)
        .models(&["glm-5-2"])
        .start();
    let auth = [
        ("authorization", "Bearer native-session-token"),
        ("x-api-key", "native-api-key"),
    ];

    let response = request(rig.url(), "claude-sonnet-4-5", &auth).await;
    assert_eq!(response.status, 200);
    assert!(response.text().await.contains(r#""provider":"native""#));

    let response = request(rig.url(), "kenari/glm-5-2", &auth).await;
    assert_eq!(response.status, 200);
    assert!(response.text().await.contains(r#""provider":"kenari""#));

    let (native_seen, kenari_seen) = (native.seen(), kenari.seen());
    assert_eq!(native_seen[0].json()["model"], "claude-sonnet-4-5");
    assert_eq!(
        native_seen[0].header("authorization"),
        Some("Bearer native-session-token")
    );
    assert_eq!(native_seen[0].header("x-api-key"), Some("native-api-key"));

    assert_eq!(kenari_seen[0].json()["model"], "glm-5-2");
    assert_eq!(
        kenari_seen[0].header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(kenari_seen[0].header("x-api-key"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_kenari_model_fails_closed_without_upstream_request() {
    let native = labelled("native").await;
    let kenari = labelled("kenari").await;
    let rig = Setup::new(&native.url, &kenari.url).models(&[]).start();
    let response = request(rig.url(), "kenari/missing", &[]).await;
    assert_eq!(response.status, 400);
    assert!(response.text().await.contains("unknown or unavailable"));
    assert_eq!(native.count() + kenari.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logged_out_kenari_route_fails_while_native_route_continues() {
    let native = labelled("native").await;
    let kenari = labelled("kenari").await;
    let rig = Setup::new(&native.url, &kenari.url)
        .models(&["glm-5-2"])
        .no_key()
        .start();
    let denied = request(rig.url(), "kenari/glm-5-2", &[]).await;
    assert_eq!(denied.status, 401);
    assert!(denied.text().await.contains("kenari login"));

    let response = request(
        rig.url(),
        "gpt-5.4",
        &[("authorization", "Bearer native-session-token")],
    )
    .await;
    assert_eq!(response.status, 200);
    assert!(response.text().await.contains(r#""provider":"native""#));
    assert_eq!(native.count() + kenari.count(), 1);
    assert_eq!(native.count(), 1);
}
