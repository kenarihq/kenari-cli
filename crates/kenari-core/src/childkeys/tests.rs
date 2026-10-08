use super::*;
use crate::endpoint::Gateway;
use crate::gateway::test_server::{Recorded, Reply, TestServer};

const LOGIN: &str = "kn-1091n1091n1091n1091n1091n1091n1091n1091n1091n10911";
const CHILD: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";

fn client(server: &TestServer, key: Option<&str>) -> Client {
    let gateway = Gateway::parse(&server.origin(), true).unwrap();
    Client::direct(gateway, key.map(|k| ApiKey::parse(k).unwrap()))
}

fn minted_body() -> String {
    format!(
        r#"{{"id":"key_01","key":"{CHILD}","prefix":"kn-c1c1c1c1","label":"kenari-cli · zed · laptop","created_at":1790000000}}"#
    )
}

fn error_body(code: &str, message: &str) -> String {
    format!(r#"{{"error":{{"message":"{message}","type":"x","param":null,"code":"{code}"}}}}"#)
}

#[test]
fn mint_posts_tool_and_host_with_the_login_key_and_returns_the_child_once() {
    let server = TestServer::start(|_| Reply::json(201, &minted_body()));
    let minted = mint(&client(&server, Some(LOGIN)), "zed", "laptop").unwrap();
    assert_eq!(minted.id, "key_01");
    assert_eq!(minted.key.expose(), CHILD);
    assert_eq!(minted.prefix, "kn-c1c1c1c1");
    assert_eq!(minted.label, "kenari-cli \u{b7} zed \u{b7} laptop");
    assert_eq!(minted.created_at, 1790000000);

    let seen: &Recorded = &server.recorded()[0];
    assert_eq!(
        (seen.method.as_str(), seen.target.as_str()),
        ("POST", "/v1/account/keys")
    );
    assert_eq!(
        seen.header("authorization"),
        Some(format!("Bearer {LOGIN}").as_str())
    );
    let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
    assert_eq!(body, serde_json::json!({"tool": "zed", "host": "laptop"}));
}

#[test]
fn mint_without_a_login_key_sends_nothing() {
    let server = TestServer::start(|_| Reply::json(201, &minted_body()));
    let err = mint(&client(&server, None), "zed", "laptop").unwrap_err();
    assert!(matches!(err, ChildKeyError::Invalid(_)), "{err:?}");
    assert!(server.recorded().is_empty());
}

#[test]
fn a_tool_or_host_the_server_would_refuse_is_refused_before_a_request_is_made() {
    let server = TestServer::start(|_| Reply::json(201, &minted_body()));
    let c = client(&server, Some(LOGIN));
    for tool in ["", "Zed", "a_b", "a b", &"a".repeat(41)] {
        let err = mint(&c, tool, "laptop").unwrap_err();
        assert!(
            matches!(err, ChildKeyError::Invalid(_)),
            "{tool:?}: {err:?}"
        );
    }
    for host in ["", "my mac", "a\u{b7}b", &"h".repeat(65)] {
        let err = mint(&c, "zed", host).unwrap_err();
        assert!(
            matches!(err, ChildKeyError::Invalid(_)),
            "{host:?}: {err:?}"
        );
    }
    assert!(server.recorded().is_empty());
}

#[test]
fn the_documented_error_codes_become_typed_errors() {
    let cases: [(u16, String, ChildKeyError); 6] = [
        (
            403,
            error_body("cli_login_key_required", "only the key from kenari login"),
            ChildKeyError::LoginKeyRequired,
        ),
        (
            409,
            error_body("child_key_cap", "maximum number"),
            ChildKeyError::Cap,
        ),
        (
            429,
            error_body("rate_limited", "slow"),
            ChildKeyError::RateLimited,
        ),
        (
            401,
            "invalid key".to_string(),
            ChildKeyError::Unauthorized { status: 401 },
        ),
        (
            404,
            error_body("not_found", "key not found"),
            ChildKeyError::NotFound,
        ),
        (
            500,
            error_body("internal_error", "internal error"),
            ChildKeyError::Server {
                status: 500,
                message: "internal error".into(),
            },
        ),
    ];
    for (status, body, want) in cases {
        let server = TestServer::start(move |_| Reply::json(status, &body.clone()));
        let got = mint(&client(&server, Some(LOGIN)), "zed", "laptop").unwrap_err();
        assert_eq!(got, want, "HTTP {status}");
    }
}

#[test]
fn a_restricted_login_key_is_unauthorized_not_a_dashboard_key() {
    let server = TestServer::start(|_| {
        Reply::json(403, &error_body("restricted_key_not_allowed", "restricted"))
    });
    let err = mint(&client(&server, Some(LOGIN)), "zed", "laptop").unwrap_err();
    assert!(
        matches!(err, ChildKeyError::Server { status: 403, .. }),
        "{err:?}"
    );
}

#[test]
fn an_unreachable_gateway_is_a_network_error() {
    let server = TestServer::start(|_| Reply::json(201, &minted_body()));
    let c = client(&server, Some(LOGIN));
    drop(server);
    let err = mint(&c, "zed", "laptop").unwrap_err();
    assert!(matches!(err, ChildKeyError::Network(_)), "{err:?}");
}

#[test]
fn a_success_without_the_documented_body_is_a_response_error_that_never_shows_a_key() {
    let server = TestServer::start(|_| Reply::json(201, &format!(r#"{{"key":"{CHILD}"}}"#)));
    let err = mint(&client(&server, Some(LOGIN)), "zed", "laptop").unwrap_err();
    assert!(matches!(err, ChildKeyError::Response(_)), "{err:?}");
    assert!(!err.to_string().contains(CHILD), "{err}");

    let server = TestServer::start(|_| {
        Reply::json(
            201,
            r#"{"id":"k","key":"not-a-key","prefix":"p","label":"l","created_at":1}"#,
        )
    });
    let err = mint(&client(&server, Some(LOGIN)), "zed", "laptop").unwrap_err();
    assert!(matches!(err, ChildKeyError::Response(_)), "{err:?}");
}

#[test]
fn list_returns_the_active_children_and_revoke_deletes_one_by_id() {
    let server = TestServer::start(|req| match req.method.as_str() {
        "GET" => Reply::json(
            200,
            r#"{"object":"list","data":[{"id":"a","prefix":"kn-aaaaaaaa","label":"kenari-cli · zed · laptop","created_at":2,"last_used_at":null},{"id":"b","prefix":"kn-bbbbbbbb","label":"kenari-cli · kilo · laptop","created_at":1,"last_used_at":5}]}"#,
        ),
        _ => Reply::json(200, r#"{"id":"a","revoked":true}"#),
    });
    let c = client(&server, Some(LOGIN));
    let children = list(&c).unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].id, "a");
    assert_eq!(children[0].last_used_at, None);
    assert_eq!(children[1].last_used_at, Some(5));
    revoke(&c, "a").unwrap();
    let seen = server.recorded();
    assert_eq!(
        (seen[1].method.as_str(), seen[1].target.as_str()),
        ("DELETE", "/v1/account/keys/a")
    );
    assert_eq!(
        seen[1].header("authorization"),
        Some(format!("Bearer {LOGIN}").as_str())
    );
}

#[test]
fn revoking_an_id_that_is_not_ours_is_not_found_and_an_id_cannot_inject_a_path() {
    let server = TestServer::start(|_| Reply::json(404, &error_body("not_found", "key not found")));
    let c = client(&server, Some(LOGIN));
    assert_eq!(revoke(&c, "zzz").unwrap_err(), ChildKeyError::NotFound);
    for bad in ["", "../x", "a/b", "a?b", "a b", "a#b", "%2e%2e"] {
        let err = revoke(&c, bad).unwrap_err();
        assert!(matches!(err, ChildKeyError::Invalid(_)), "{bad:?}: {err:?}");
    }
    assert_eq!(
        server.recorded().len(),
        1,
        "only the well-formed id was sent"
    );
}

#[test]
fn host_names_are_reduced_to_the_servers_alphabet_and_length() {
    assert_eq!(sanitize_host("laptop"), "laptop");
    assert_eq!(sanitize_host("My-Mac_2.local"), "My-Mac_2.local");
    assert_eq!(sanitize_host("Doedja's MacBook Pro"), "DoedjasMacBookPro");
    assert_eq!(sanitize_host("caf\u{e9}\u{b7}pc\n"), "cafpc");
    assert_eq!(sanitize_host(&"h".repeat(100)), "h".repeat(64));
    assert_eq!(sanitize_host(""), "unknown-host");
    assert_eq!(sanitize_host("\u{b7}\u{b7} !"), "unknown-host");
}

#[test]
fn labels_use_the_middle_dot_and_prefixes_are_shown_without_looking_like_keys() {
    assert_eq!(
        label("opencode", "laptop"),
        "kenari-cli \u{b7} opencode \u{b7} laptop"
    );
    assert_eq!(short_prefix("kn-abcd1234"), "kn-abcd\u{2026}");
    assert_eq!(short_prefix("kn-ab"), "kn-ab\u{2026}");
    assert_eq!(
        crate::redact::redact(&short_prefix("kn-abcd1234")),
        "kn-abcd\u{2026}"
    );
}

#[test]
fn a_fingerprint_names_a_key_without_being_it() {
    let a = fingerprint(&ApiKey::parse(LOGIN).unwrap());
    let b = fingerprint(&ApiKey::parse(CHILD).unwrap());
    assert_eq!(a.len(), 12);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
    assert_eq!(a, fingerprint(&ApiKey::parse(LOGIN).unwrap()));
    assert!(!LOGIN.contains(&a));
}

#[test]
fn the_error_texts_say_what_to_do() {
    let text = |e: ChildKeyError| e.to_string();
    let t = text(ChildKeyError::LoginKeyRequired);
    assert!(t.contains("kenari login"), "{t}");
    assert!(t.contains("--use-login-key"), "{t}");
    let t = text(ChildKeyError::Cap);
    assert!(t.contains("30"), "{t}");
    assert!(t.contains("kenari remove"), "{t}");
    assert!(t.contains("dashboard"), "{t}");
    let t = text(ChildKeyError::RateLimited);
    assert!(t.contains("minute"), "{t}");
    let t = text(ChildKeyError::Network("timed out".into()));
    assert!(t.contains("timed out"), "{t}");
    assert!(t.contains("--use-login-key"), "{t}");
}
