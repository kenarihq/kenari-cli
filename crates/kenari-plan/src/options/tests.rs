use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::*;

fn table(value: Value) -> BTreeMap<String, Value> {
    match value {
        Value::Object(map) => map.into_iter().collect(),
        other => panic!("not a table: {other}"),
    }
}

fn role(key: &'static str) -> OptionSpec {
    OptionSpec {
        key,
        kind: OptionValueKind::Role { extra: &[] },
        help: "a slot",
    }
}

fn routed() -> OptionSchema {
    OptionSchema {
        specs: vec![role("roles.main"), role("roles.sonnet")],
    }
}

fn message(schema: &OptionSchema, value: Value) -> String {
    validate_options(schema, &table(value))
        .expect_err("the table must be refused")
        .to_string()
}

// R43: DESIGN §9 makes an unknown key in `[harness.*]` an error. A misspelled routing
// option used to load and launch with native roles.
#[test]
fn an_unknown_key_is_an_error_naming_the_key_and_the_accepted_ones() {
    let text = message(
        &routed(),
        json!({"roles": {}, "role": {"sonnet": {"model": "x"}}}),
    );
    assert!(text.contains("unknown key \"role\""), "{text}");
    assert!(
        text.contains("accepted keys: roles.main, roles.sonnet"),
        "{text}"
    );
}

#[test]
fn an_unknown_slot_inside_a_section_is_named_with_its_full_key() {
    let text = message(&routed(), json!({"roles": {"mian": "native"}}));
    assert!(text.contains("unknown key \"roles.mian\""), "{text}");
    assert!(text.contains("roles.main"), "{text}");
}

#[test]
fn a_section_that_is_not_a_table_is_refused() {
    let text = message(&routed(), json!({"roles": "native"}));
    assert!(text.contains("roles must be a table"), "{text}");
}

#[test]
fn declared_keys_and_empty_tables_pass() {
    let schema = routed();
    for ok in [
        json!({}),
        json!({"roles": {}}),
        json!({"roles": {"main": "native", "sonnet": {"model": "x"}}}),
    ] {
        validate_options(&schema, &table(ok.clone())).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    let models = OptionSchema::default_models();
    validate_options(
        &models,
        &table(json!({"model": "a", "small_model": "b", "preset": "all", "effort": "high"})),
    )
    .unwrap();
    // A schema with no routing refuses `roles`, and says what it takes instead.
    let text = message(&models, json!({"roles": {}}));
    assert!(text.contains("unknown key \"roles\""), "{text}");
    assert!(
        text.contains("accepted keys: model, small_model, preset, effort"),
        "{text}"
    );
}

#[test]
fn the_error_can_carry_the_path_it_was_found_at() {
    let err = check_options(&routed(), &table(json!({"role": 1})), "harness.claude")
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown key \"harness.claude.role\""), "{err}");
}
