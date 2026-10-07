use std::time::Duration;

use super::*;

fn map(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    map
}

#[test]
fn safe_headers_drops_the_fixed_list_and_whatever_connection_names() {
    let headers = map(&[
        ("host", "127.0.0.1:1"),
        ("connection", "keep-alive, X-Hop-Secret"),
        ("x-hop-secret", "1"),
        ("accept-encoding", "gzip"),
        ("x-kenari-capability", "token"),
        ("content-length", "5"),
        ("x-keep", "a"),
        ("x-keep", "b"),
        ("content-type", "application/json"),
    ]);
    let safe = safe_headers(&headers, REQUEST_STRIP);
    let mut names: Vec<_> = safe.keys().map(|k| k.as_str()).collect();
    names.sort();
    assert_eq!(names, ["content-type", "x-keep"]);
    // Repeated headers survive as repeats.
    assert_eq!(safe.get_all("x-keep").iter().count(), 2);
}

#[test]
fn token_matches_compares_the_whole_value() {
    let ok = HeaderValue::from_static("abc");
    assert!(token_matches(Some(&ok), "abc"));
    for wrong in ["abd", "ab", "abcd", ""] {
        assert!(
            !token_matches(Some(&HeaderValue::from_str(wrong).unwrap()), "abc"),
            "{wrong:?}"
        );
    }
    assert!(!token_matches(None, "abc"));
}

#[test]
fn target_parse_rejects_what_would_misroute_or_leak_the_key() {
    let ok = Target::parse("https://kenari.id/v1/", "kenari_base", true, false).unwrap();
    assert_eq!(ok.base_path, "/v1");
    assert_eq!(
        ok.uri("/messages?x=1").unwrap().to_string(),
        "https://kenari.id/v1/messages?x=1"
    );
    assert_eq!(
        Target::parse("http://127.0.0.1:8080", "x", true, false)
            .unwrap()
            .base_path,
        ""
    );
    assert!(Target::parse("http://localhost:3000", "x", true, false).is_ok());
    assert!(Target::parse("http://[::1]:3000", "x", true, false).is_ok());
    // Plain http to a remote gateway would send the key in the clear.
    let err = Target::parse("http://kenari.id", "kenari_base", true, false).unwrap_err();
    assert!(err.to_string().contains("unencrypted"), "{err}");
    // R39: the flag lifts it for the gateway, like `Gateway::parse`, and for nothing else.
    assert!(err.to_string().contains("KENARI_ALLOW_HTTP=1"), "{err}");
    assert!(Target::parse("http://kenari.id", "kenari_base", true, true).is_ok());
    assert!(Target::parse("ftp://kenari.id", "kenari_base", true, true).is_err());
    // A native upstream carries no Kenari key, so the harness's own choice stands.
    assert!(Target::parse("http://native.example", "native_base", false, false).is_ok());
    for bad in [
        "",
        "kenari.id",
        "ftp://kenari.id",
        "https://kenari.id/?q=1",
        "/just/a/path",
    ] {
        assert!(Target::parse(bad, "x", false, false).is_err(), "{bad:?}");
    }
}

#[test]
fn json_response_is_the_error_envelope_with_a_trailing_newline() {
    let response = json_response(401, "Kenari login required. Run: kenari login");
    assert_eq!(response.status(), 401);
    assert_eq!(response.headers()["content-type"], "application/json");
}

fn test_state(events: SyncSender<RouterEvent>) -> State {
    State {
        harness: "codex".into(),
        planner: Arc::new(Planner {
            hooks: crate::hooks_for("passthrough", &Value::Null).unwrap(),
            models: ["glm-5-2".to_string()].into_iter().collect(),
            has_key: true,
            has_native: true,
        }),
        kenari: Target::parse("http://127.0.0.1:9", "kenari_base", true, false).unwrap(),
        native: None,
        key: None,
        attribution: Vec::new(),
        token: None,
        events,
        trace: false,
        client: crate::build_client(),
        body_limit: BODY_LIMIT,
        last_effort: Mutex::new(HashMap::new()),
    }
}

fn effort_forward(asked: &str) -> Forward {
    Forward {
        kenari: true,
        catalog_list: false,
        payload: Bytes::new(),
        model: Some("glm-5-2".into()),
        pinned: None,
        asked: Some(asked.into()),
    }
}

// R38. The change gate and the publication of the event are one step. With the lock
// released before the send, worker A could record `low`, be descheduled, let worker B
// record and publish `high`, and then publish `low` itself: the consumer ends on `low`
// while the gate holds `high`, and every later `high` is "unchanged" and never reported.
// The thread-local hook parks worker A exactly between the two steps.
#[test]
fn r38_the_gate_update_and_the_event_are_published_in_the_same_order() {
    let (tx, rx) = std::sync::mpsc::sync_channel::<RouterEvent>(16);
    let state = Arc::new(test_state(tx));
    let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();

    let a = {
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            BEFORE_EMIT.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    let _ = parked_tx.send(());
                    let _ = go_rx.recv();
                }));
            });
            state.record_effort(&HeaderMap::new(), 200, "glm-5-2", &effort_forward("low"));
        })
    };
    // A has updated the gate to `low` and is parked before publishing.
    parked_rx.recv().unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let b = {
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            state.record_effort(&HeaderMap::new(), 200, "glm-5-2", &effort_forward("high"));
            let _ = done_tx.send(());
        })
    };
    // Without the fix B finishes (and publishes `high`) while A is parked. With it, B
    // is waiting for A's lock, so this times out; either way A is released after.
    let _ = done_rx.recv_timeout(Duration::from_millis(500));
    go_tx.send(()).unwrap();
    a.join().unwrap();
    b.join().unwrap();

    let requested: Vec<Option<String>> = rx
        .try_iter()
        .map(|event| match event {
            RouterEvent::Effort { requested, .. } => requested,
            other => panic!("{other:?}"),
        })
        .collect();
    let gate = state.last_effort.lock().unwrap().get("glm-5-2").cloned();
    assert_eq!(
        gate.map(|(requested, _, _)| requested),
        Some(Some("high".to_string())),
        "the gate ends on the later update"
    );
    assert_eq!(
        requested.last(),
        Some(&Some("high".to_string())),
        "the consumer must end on what the gate holds, got {requested:?}"
    );
    assert_eq!(requested.len(), 2, "{requested:?}");
}
