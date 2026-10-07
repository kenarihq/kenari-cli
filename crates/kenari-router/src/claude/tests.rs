use http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};

use super::*;

fn roles(value: Value) -> Roles {
    Roles::from_config(&json!({ "roles": value })).unwrap()
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    map
}

fn mixed() -> Roles {
    roles(json!({
        "main": { "mode": "native" },
        "opus": { "mode": "native" },
        "sonnet": { "mode": "fixed", "model": "kenari/sonnet-model" },
        "haiku": { "mode": "native" },
        "fable": { "mode": "native" },
        "subagents": { "mode": "native" },
    }))
}

fn all_fixed() -> Roles {
    let every: serde_json::Map<String, Value> = CLAUDE_ROLES
        .iter()
        .map(|role| {
            (
                role.to_string(),
                json!({ "mode": "fixed", "model": "kenari/all-model" }),
            )
        })
        .collect();
    roles(Value::Object(every))
}

fn all_native() -> Roles {
    let every: serde_json::Map<String, Value> = CLAUDE_ROLES
        .iter()
        .map(|role| (role.to_string(), json!({ "mode": "native" })))
        .collect();
    roles(Value::Object(every))
}

#[test]
fn claude_routes_every_slot_needs_every_slot_not_just_one() {
    assert!(claude_routes_every_slot(&all_fixed()));
    assert!(!claude_routes_every_slot(&mixed()));
    assert!(!claude_routes_every_slot(&all_native()));
    assert!(!claude_routes_every_slot(&Roles::default()));
    // A role missing from the config is not a fixed role.
    let mut missing_one = serde_json::Map::new();
    for role in CLAUDE_ROLES.iter().filter(|r| **r != "subagents") {
        missing_one.insert(
            role.to_string(),
            json!({ "mode": "fixed", "model": "kenari/all-model" }),
        );
    }
    assert!(!claude_routes_every_slot(&roles(Value::Object(
        missing_one
    ))));
}

#[test]
fn claude_remap_matrix_hint_aware_mixed_routing_and_all_kenari_leftovers() {
    // Mixed: a main-class full id stays native.
    assert_eq!(
        remap_claude_model(
            "claude-sonnet-4-6",
            &headers(&[("x-claude-code-request-class", "main")]),
            &mixed()
        ),
        "claude-sonnet-4-6"
    );
    // Mixed: an auxiliary full id follows the sonnet slot.
    assert_eq!(
        remap_claude_model(
            "claude-sonnet-4-6",
            &headers(&[("x-claude-code-request-class", "auxiliary")]),
            &mixed()
        ),
        "kenari/sonnet-model"
    );
    // All-Kenari: a leftover built-in id is remapped without any hint.
    assert_eq!(
        remap_claude_model("claude-haiku-4-5", &HeaderMap::new(), &all_fixed()),
        "kenari/all-model"
    );
}

#[test]
fn a_bare_alias_follows_its_fixed_slot_without_hints() {
    for alias in ["sonnet", "Sonnet", "sonnet[1m]", "SONNET[1M]"] {
        assert_eq!(
            remap_claude_model(alias, &HeaderMap::new(), &mixed()),
            "kenari/sonnet-model",
            "{alias}"
        );
    }
    // A native slot's alias stays native.
    assert_eq!(
        remap_claude_model("haiku", &HeaderMap::new(), &mixed()),
        "haiku"
    );
}

#[test]
fn every_side_request_class_follows_the_slot_and_unknown_classes_do_not() {
    for class in CLAUDE_SIDE_REQUEST_CLASSES {
        let h = headers(&[("x-claude-code-request-class", class)]);
        assert!(is_claude_side_request(&h), "{class}");
        assert_eq!(
            remap_claude_model("claude-sonnet-4-6", &h, &mixed()),
            "kenari/sonnet-model",
            "{class}"
        );
    }
    // The header is trimmed and case-insensitive.
    let spaced = headers(&[("x-claude-code-request-class", "  Compaction ")]);
    assert!(is_claude_side_request(&spaced));
    for class in ["main", "", "other"] {
        let h = headers(&[("x-claude-code-request-class", class)]);
        assert!(!is_claude_side_request(&h), "{class:?}");
        assert_eq!(
            remap_claude_model("claude-sonnet-4-6", &h, &mixed()),
            "claude-sonnet-4-6"
        );
    }
}

#[test]
fn a_side_request_for_a_native_slot_stays_native() {
    let h = headers(&[("x-claude-code-request-class", "auxiliary")]);
    assert_eq!(
        remap_claude_model("claude-haiku-4-5", &h, &mixed()),
        "claude-haiku-4-5"
    );
}

#[test]
fn a_model_outside_every_family_follows_the_main_slot_when_it_is_a_side_request() {
    let roles = roles(json!({ "main": { "mode": "fixed", "model": "kenari/main-model" } }));
    let side = headers(&[("x-claude-code-request-class", "workflow")]);
    assert_eq!(
        remap_claude_model("some-other-model", &side, &roles),
        "kenari/main-model"
    );
    assert_eq!(
        remap_claude_model("some-other-model", &HeaderMap::new(), &roles),
        "some-other-model"
    );
}

#[test]
fn kenari_prefixed_and_empty_models_are_never_remapped() {
    assert_eq!(
        remap_claude_model("kenari/anything", &HeaderMap::new(), &all_fixed()),
        "kenari/anything"
    );
    assert_eq!(remap_claude_model("", &HeaderMap::new(), &all_fixed()), "");
}

#[test]
fn best_follows_fable_when_it_is_fixed_and_opus_otherwise() {
    let both = roles(json!({
        "opus": { "mode": "fixed", "model": "kenari/opus-model" },
        "fable": { "mode": "fixed", "model": "kenari/fable-model" },
    }));
    assert_eq!(
        remap_claude_model("best", &HeaderMap::new(), &both),
        "kenari/fable-model"
    );
    let opus_only = roles(json!({
        "opus": { "mode": "fixed", "model": "kenari/opus-model" },
        "fable": { "mode": "native" },
    }));
    assert_eq!(
        remap_claude_model("best", &HeaderMap::new(), &opus_only),
        "kenari/opus-model"
    );
}

#[test]
fn opusplan_plans_on_opus_and_works_on_sonnet() {
    let both = roles(json!({
        "opus": { "mode": "fixed", "model": "kenari/opus-model" },
        "sonnet": { "mode": "fixed", "model": "kenari/sonnet-model" },
    }));
    // No hints at all: the main turn, which is the planner.
    assert_eq!(
        remap_claude_model("opusplan", &HeaderMap::new(), &both),
        "kenari/opus-model"
    );
    let plan = headers(&[("x-claude-code-agent-type", "plan")]);
    assert_eq!(
        remap_claude_model("opusplan", &plan, &both),
        "kenari/opus-model"
    );
    let work = headers(&[("x-claude-code-request-class", "main")]);
    assert_eq!(
        remap_claude_model("opusplan", &work, &both),
        "kenari/sonnet-model"
    );
    let agent = headers(&[("x-claude-code-agent-type", "general-purpose")]);
    assert_eq!(
        remap_claude_model("opusplan", &agent, &both),
        "kenari/sonnet-model"
    );
}

#[test]
fn detect_claude_family_reads_aliases_ids_and_the_one_m_marker() {
    use ClaudeFamily::*;
    for (model, family) in [
        ("opus", Some(Opus)),
        ("claude-opus-5", Some(Opus)),
        ("claude-opus-5[1m]", Some(Opus)),
        ("CLAUDE-SONNET-4-6", Some(Sonnet)),
        ("sonnet[1M]", Some(Sonnet)),
        ("claude-haiku-4-5", Some(Haiku)),
        ("fable", Some(Fable)),
        ("claude-fable-1", Some(Fable)),
        ("best", Some(Best)),
        ("opusplan", Some(Opusplan)),
        ("gpt-5", None),
        ("", None),
        ("[1m]", None),
    ] {
        assert_eq!(detect_claude_family(model), family, "{model:?}");
    }
}

#[test]
fn strip_claude_one_m_marker_only_strips_a_trailing_marker() {
    assert_eq!(strip_claude_one_m_marker("minimax-m3[1m]"), "minimax-m3");
    assert_eq!(strip_claude_one_m_marker("minimax-m3[1M]"), "minimax-m3");
    assert_eq!(
        strip_claude_one_m_marker("minimax-m3[1m]-extra"),
        "minimax-m3[1m]-extra"
    );
    assert_eq!(strip_claude_one_m_marker("[1m]"), "");
    assert_eq!(strip_claude_one_m_marker("é[1m]"), "é");
    assert_eq!(strip_claude_one_m_marker("ab"), "ab");
}

#[test]
fn all_kenari_remaps_every_family_to_its_own_slot() {
    let roles = roles(json!({
        "main": { "mode": "fixed", "model": "kenari/m-main" },
        "opus": { "mode": "fixed", "model": "kenari/m-opus" },
        "sonnet": { "mode": "fixed", "model": "kenari/m-sonnet" },
        "haiku": { "mode": "fixed", "model": "kenari/m-haiku" },
        "fable": { "mode": "fixed", "model": "kenari/m-fable" },
        "subagents": { "mode": "fixed", "model": "kenari/m-sub" },
    }));
    for (model, expected) in [
        ("claude-opus-5", "kenari/m-opus"),
        ("claude-sonnet-4-6", "kenari/m-sonnet"),
        ("claude-haiku-4-5", "kenari/m-haiku"),
        ("claude-fable-1", "kenari/m-fable"),
        ("something-unknown", "kenari/m-main"),
    ] {
        assert_eq!(
            remap_claude_model(model, &HeaderMap::new(), &roles),
            expected,
            "{model}"
        );
    }
}
