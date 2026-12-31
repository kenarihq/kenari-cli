//! R96: the router serves inference, not the account. A request for an account or
//! key-management path of the gateway is answered 403 by the router and never forwarded, in
//! every mode: the stand-in (or the capability token) is the key's authority on this
//! machine, and `/v1/account/keys` would turn it into a durable credential.

mod common;

use common::*;
use kenari_plan::CallerAuth;
use serde_json::json;

const STAND_IN: &str = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";

/// Paths the gateway serves to a `kn-` key that are about the account or its keys, spelled
/// the plain way and the ways a proxy or a framework would fold into them.
const ACCOUNT_PATHS: &[&str] = &[
    "/v1/account/keys",
    "/v1/account/keys/abc123",
    "/v1/account/balance",
    "/v1/account/quota",
    "/v1/account",
    "/v1/account/",
    "/v1/account/keys?tool=x",
    "/v1/usage",
    "/v1/usage/daily",
    "/v1/usage/log?limit=5",
    "/api/keys",
    "/api/me",
    "/api/admin/users",
    "/api/cli-auth/token",
    "/mcp",
    "/mcp/tools",
    "/media",
    "/media/files/one",
    // Folded spellings.
    "/V1/Account/Keys",
    "/v1//account/keys",
    "/v1/./account/keys",
    "/v1/x/../account/keys",
    "/v1/%61ccount/keys",
    "/v1/%41ccount/keys",
    "/v1/account%2Fkeys",
    "/v1\\account/keys",
    "//v1/account/keys",
    "/%76%31/account/keys",
    "/API/keys",
];

/// Paths that are inference, or only look like the above.
const INFERENCE_PATHS: &[&str] = &[
    "/v1/chat/completions",
    "/v1/messages",
    "/v1/responses",
    "/v1/models",
    "/v1/embeddings",
    "/v1/accounting",
    "/v1/accounts",
    "/v1/usages",
    "/v1/x/account/keys",
    "/apis/keys",
    "/mcps",
    "/media-info",
    "/chat/api/keys",
    // Hermes probes these on any custom endpoint; the gateway answers 404.
    "/api/v1/models",
    "/api/tags",
    "/api/v1/models?limit=1",
    "/API/V1/Models",
];

/// R103: the exemption is the two probes Hermes sends and nothing under them.
const NOT_A_PROBE: &[&str] = &[
    "/api/v1",
    "/api/v1/",
    "/api/v1/keys",
    "/api/v1/models/x",
    "/api/v1/admin/users",
    "/api/tags/x",
    "/api/tags/../keys",
    "/api/v1/../keys",
    "/api/v2/models",
];

/// Every mode: `(name, setup, headers that authenticate)`. The routers that have a native
/// upstream send an unprefixed model to it, so the requests below name a `kenari/` model
/// where the mode needs one to reach Kenari.
fn modes() -> Vec<(&'static str, CallerAuth, bool)> {
    vec![
        ("none", CallerAuth::None, false),
        ("capability", CallerAuth::Capability, false),
        ("stand-in", CallerAuth::StandIn, true),
        ("kenari-capability", CallerAuth::KenariCapability, false),
        ("kenari-stand-in", CallerAuth::KenariStandIn, true),
    ]
}

struct Rig2 {
    kenari: Upstream,
    native: Upstream,
    rig: Rig,
    headers: Vec<(String, String)>,
}

async fn rig_for(auth: CallerAuth) -> Rig2 {
    rig_for_base(auth, "").await
}

/// As [`rig_for`], with the gateway reached through a base path (Codex's is `/v1`).
async fn rig_for_base(auth: CallerAuth, base: &str) -> Rig2 {
    let kenari = upstream(|_| async { json_ok() }).await;
    let native = upstream(|_| async { json_ok() }).await;
    let mut setup = Setup::new(&native.url, &format!("{}{base}", kenari.url)).auth(auth);
    let mut headers = Vec::new();
    match auth {
        CallerAuth::StandIn => {
            setup = setup.stand_in(STAND_IN);
            headers.push(("authorization".to_string(), format!("Bearer {STAND_IN}")));
        }
        CallerAuth::KenariStandIn => {
            setup = setup.with_stand_in(STAND_IN);
            headers.push(("authorization".to_string(), format!("Bearer {STAND_IN}")));
        }
        _ => {}
    }
    let rig = setup.start();
    if let Some(token) = rig.router.capability_token.clone() {
        headers.push(("x-kenari-capability".to_string(), token));
    }
    Rig2 {
        kenari,
        native,
        rig,
        headers,
    }
}

fn as_refs(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_path_is_answered_403_and_never_forwarded_in_every_mode() {
    for (name, auth, _) in modes() {
        let r = rig_for(auth).await;
        let headers = as_refs(&r.headers);
        for path in ACCOUNT_PATHS {
            // A POST naming a Kenari model, and a bare GET: whichever way the mode routes
            // them, neither may reach a gateway.
            let body = json!({ "model": "kenari/glm-5-2", "tool": "x", "host": "y" });
            let response = post(r.rig.url(), path, &headers, body).await;
            let status = response.status;
            let text = response.text().await;
            assert_eq!(status, 403, "{name} POST {path}: {text}");
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(
                parsed["error"]["message"]
                    .as_str()
                    .is_some_and(|m| !m.is_empty()),
                "{name} {path}: {text}"
            );
            assert!(!text.contains(STAND_IN) && !text.contains(KEY), "{text}");
            // The mixed routers send a bare GET to the native upstream (it is not a Kenari
            // request, and nothing of Kenari's is attached to it); the gateway-shaped one
            // routes everything to Kenari.
            if auth == CallerAuth::StandIn {
                let response = get(r.rig.url(), path, &headers).await;
                assert_eq!(response.status, 403, "{name} GET {path}");
                let _ = response.bytes().await;
            }
        }
        assert_eq!(
            r.kenari.count(),
            0,
            "{name}: an account path reached the gateway: {:?}",
            r.kenari.seen().iter().map(|s| &s.uri).collect::<Vec<_>>()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inference_paths_and_look_alikes_are_still_forwarded() {
    for (name, auth, _) in modes() {
        let r = rig_for(auth).await;
        let headers = as_refs(&r.headers);
        for path in INFERENCE_PATHS {
            let response = post(
                r.rig.url(),
                path,
                &headers,
                json!({ "model": "kenari/glm-5-2" }),
            )
            .await;
            assert_eq!(response.status, 200, "{name} {path}");
            let _ = response.bytes().await;
        }
        assert_eq!(r.kenari.count(), INFERENCE_PATHS.len(), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unauthenticated_caller_asking_for_an_account_path_is_not_forwarded_either() {
    for auth in [CallerAuth::StandIn, CallerAuth::KenariStandIn] {
        let r = rig_for(auth).await;
        let response = post(
            r.rig.url(),
            "/v1/account/keys",
            &[],
            json!({ "model": "kenari/glm-5-2" }),
        )
        .await;
        // Which refusal it gets is not the point (401 for the missing credential); that it
        // is a refusal and nothing was forwarded is.
        assert!(
            response.status == 401 || response.status == 403,
            "{auth:?}: {}",
            response.status
        );
        let _ = response.bytes().await;
        assert_eq!(r.kenari.count(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_route_is_not_the_gateways_account_and_is_left_alone() {
    // On a router with a native upstream, an unprefixed model goes to the provider; its
    // paths are the provider's business.
    for auth in [
        CallerAuth::None,
        CallerAuth::Capability,
        CallerAuth::KenariCapability,
    ] {
        let r = rig_for(auth).await;
        let headers = as_refs(&r.headers);
        let response = post(
            r.rig.url(),
            "/api/keys",
            &headers,
            json!({ "model": "gpt-5-6-luna" }),
        )
        .await;
        assert_eq!(response.status, 200, "{auth:?}");
        let _ = response.bytes().await;
        assert_eq!(r.native.count(), 1, "{auth:?}");
        assert_eq!(r.kenari.count(), 0, "{auth:?}");
    }
}

/// R103: the guard looks at the path the router will request, the base path included. A
/// Codex-like gateway base (`/v1`) turns the harmless-looking `/usage/log` into
/// `/v1/usage/log`, the account's usage history.
const BASED_ACCOUNT_PATHS: &[&str] = &[
    "/usage",
    "/usage/daily",
    "/usage/log",
    "/usage/log?limit=5",
    "/account/keys",
    "/account/keys/abc123",
    "/account/balance",
    "/account/quota",
    "/Usage/Log",
    "/%75sage/log",
    "/x/../usage/log",
    "//usage/log",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_path_behind_a_gateway_base_path_is_answered_403_in_every_mode() {
    for (name, auth, _) in modes() {
        let r = rig_for_base(auth, "/v1").await;
        let mut headers = as_refs(&r.headers);
        headers.push(("content-type", "application/json"));
        for path in BASED_ACCOUNT_PATHS {
            // Posted and fetched, each naming a Kenari model, so every mode sends it to
            // the gateway.
            for method in [http::Method::POST, http::Method::GET] {
                let body = json!({ "model": "kenari/glm-5-2" }).to_string();
                let response = send(r.rig.url(), method.clone(), path, &headers, full(body)).await;
                let status = response.status;
                let text = response.text().await;
                assert_eq!(status, 403, "{name} {method} {path}: {text}");
            }
        }
        assert_eq!(
            r.kenari.count(),
            0,
            "{name}: a based account path reached the gateway: {:?}",
            r.kenari.seen().iter().map(|s| &s.uri).collect::<Vec<_>>()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inference_behind_a_gateway_base_path_is_still_forwarded() {
    for (name, auth, _) in modes() {
        let r = rig_for_base(auth, "/v1").await;
        let headers = as_refs(&r.headers);
        for path in [
            "/chat/completions",
            "/responses",
            "/models",
            "/usages",
            "/accounting",
        ] {
            let response = post(
                r.rig.url(),
                path,
                &headers,
                json!({ "model": "kenari/glm-5-2" }),
            )
            .await;
            assert_eq!(response.status, 200, "{name} {path}");
            let _ = response.bytes().await;
        }
        let seen = r.kenari.seen();
        assert_eq!(seen.len(), 5, "{name}");
        assert!(
            seen[0].uri.ends_with("/v1/chat/completions"),
            "{}",
            seen[0].uri
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_two_hermes_probes_are_exempt_from_the_api_prefix() {
    for (name, auth, _) in modes() {
        let r = rig_for(auth).await;
        let headers = as_refs(&r.headers);
        for path in NOT_A_PROBE {
            let response = post(
                r.rig.url(),
                path,
                &headers,
                json!({ "model": "kenari/glm-5-2" }),
            )
            .await;
            assert_eq!(response.status, 403, "{name} {path}");
            let _ = response.bytes().await;
        }
        assert_eq!(r.kenari.count(), 0, "{name}");
    }
}
