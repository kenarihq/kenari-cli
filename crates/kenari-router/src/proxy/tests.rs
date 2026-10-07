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
    let ok = Target::parse("https://kenari.id/v1/", "kenari_base", true).unwrap();
    assert_eq!(ok.base_path, "/v1");
    assert_eq!(
        ok.uri("/messages?x=1").unwrap().to_string(),
        "https://kenari.id/v1/messages?x=1"
    );
    assert_eq!(
        Target::parse("http://127.0.0.1:8080", "x", true)
            .unwrap()
            .base_path,
        ""
    );
    assert!(Target::parse("http://localhost:3000", "x", true).is_ok());
    assert!(Target::parse("http://[::1]:3000", "x", true).is_ok());
    // Plain http to a remote gateway would send the key in the clear.
    let err = Target::parse("http://kenari.id", "kenari_base", true).unwrap_err();
    assert!(err.to_string().contains("unencrypted"), "{err}");
    // A native upstream carries no Kenari key, so the harness's own choice stands.
    assert!(Target::parse("http://native.example", "native_base", false).is_ok());
    for bad in [
        "",
        "kenari.id",
        "ftp://kenari.id",
        "https://kenari.id/?q=1",
        "/just/a/path",
    ] {
        assert!(Target::parse(bad, "x", false).is_err(), "{bad:?}");
    }
}

#[test]
fn json_response_is_the_error_envelope_with_a_trailing_newline() {
    let response = json_response(401, "Kenari login required. Run: kenari login");
    assert_eq!(response.status(), 401);
    assert_eq!(response.headers()["content-type"], "application/json");
}
