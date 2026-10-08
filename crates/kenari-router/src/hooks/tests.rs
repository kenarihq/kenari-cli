use serde_json::json;

use super::*;

#[test]
fn unknown_hooks_are_an_error() {
    let Err(RouterError::UnknownHooks(id)) = hooks_for("cursor", &Value::Null) else {
        panic!("expected UnknownHooks");
    };
    assert_eq!(id, "cursor");
}

#[test]
fn every_builtin_hook_set_accepts_a_null_configuration() {
    for id in ["claude", "codex", "grok", "passthrough"] {
        hooks_for(id, &Value::Null).unwrap_or_else(|e| panic!("{id}: {e}"));
        hooks_for(id, &json!({})).unwrap_or_else(|e| panic!("{id}: {e}"));
    }
}

#[test]
fn a_malformed_roles_table_is_a_config_error_naming_the_slot() {
    for (config, needle) in [
        (json!([]), "must be an object"),
        (json!({ "roles": 3 }), "\"roles\" must be an object"),
        (json!({ "roles": { "main": 3 } }), "roles.main"),
        (json!({ "roles": { "main": "nativ" } }), "unknown value"),
        (
            json!({ "roles": { "main": { "mode": "fixed" } } }),
            "needs a model",
        ),
        (
            json!({ "roles": { "main": { "mode": "fixed", "model": "a b" } } }),
            "not a Kenari model id",
        ),
        (
            json!({ "roles": { "main": { "mode": "native", "model": "x" } } }),
            "only a fixed slot",
        ),
        (
            json!({ "roles": { "main": { "mode": "fixed", "model": "x", "effort": " " } } }),
            "effort must be",
        ),
        (
            json!({ "roles": { "main": { "mode": "fixed", "model": "x", "extra": 1 } } }),
            "unknown key",
        ),
        (
            json!({ "roles": { "main": { "mode": "fixd", "model": "x" } } }),
            "unknown mode",
        ),
    ] {
        for id in ["claude", "codex", "grok"] {
            let Err(RouterError::Config(message)) = hooks_for(id, &config) else {
                panic!("{id} {config}: expected a config error");
            };
            assert!(
                message.contains(needle),
                "{id}: {message:?} lacks {needle:?}"
            );
        }
    }
}

#[test]
fn passthrough_ignores_its_configuration_entirely() {
    // Even a table that every other hook set rejects: no rewriting means no reading.
    let hooks = hooks_for("passthrough", &json!({ "roles": 3 })).unwrap();
    assert!(!hooks.serve_kenari_catalog());
    assert!(hooks.inject_tools().is_empty());
    assert_eq!(hooks.effort_pin("glm-5-2"), None);
    assert!(!hooks.answers_warmup_probe());
    assert_eq!(
        hooks.remap_model("claude-haiku-4-5", &HeaderMap::new()),
        "claude-haiku-4-5"
    );
}

#[test]
fn grok_routes_every_slot_needs_main_and_subagents_both_fixed() {
    // `grokRoutesEverySlot` in the Node CLI: the router answers /models itself only
    // when neither slot can reach a native model.
    let catalog = |roles: Value| {
        hooks_for("grok", &json!({ "roles": roles }))
            .unwrap()
            .serve_kenari_catalog()
    };
    let fixed = json!({ "mode": "fixed", "model": "kenari/glm-5-2" });
    let native = json!({ "mode": "native" });
    assert!(catalog(json!({ "main": fixed, "subagents": fixed })));
    assert!(!catalog(json!({ "main": native, "subagents": native })));
    assert!(!catalog(json!({ "main": fixed })));
    assert!(!catalog(json!({ "main": fixed, "subagents": native })));
    assert!(!catalog(json!({})));
}

#[test]
fn only_an_all_kenari_grok_answers_the_api_key_probe() {
    let answers = |id: &str, roles: Value| {
        hooks_for(id, &json!({ "roles": roles }))
            .unwrap()
            .answers_api_key_probe()
    };
    let fixed = json!({ "mode": "fixed", "model": "kenari/glm-5-2" });
    let native = json!({ "mode": "native" });
    assert!(answers(
        "grok",
        json!({ "main": fixed, "subagents": fixed })
    ));
    assert!(!answers(
        "grok",
        json!({ "main": fixed, "subagents": native })
    ));
    assert!(!answers("grok", json!({})));
    for id in ["claude", "codex", "passthrough"] {
        assert!(
            !answers(id, json!({ "main": fixed, "subagents": fixed })),
            "{id}"
        );
    }
}

#[test]
fn grok_injects_the_web_search_server_tool_whatever_its_roles() {
    let hooks = hooks_for("grok", &Value::Null).unwrap();
    assert_eq!(hooks.inject_tools(), ["kenari:web_search".to_string()]);
}

#[test]
fn only_claude_answers_the_warmup_probe() {
    assert!(hooks_for("claude", &Value::Null)
        .unwrap()
        .answers_warmup_probe());
    for id in ["codex", "grok", "passthrough"] {
        assert!(
            !hooks_for(id, &Value::Null).unwrap().answers_warmup_probe(),
            "{id}"
        );
    }
}

#[test]
fn effort_pins_come_from_fixed_slots_and_accept_both_config_shapes() {
    let config = json!({ "roles": {
        "main": { "mode": "fixed", "model": "kenari/glm-5-2", "effort": "max" },
        "review": "inherit",
        // The v3 config shape: no mode, no prefix.
        "extra": { "model": "gpt-6-sol", "effort": " minimal " },
        "subagents": { "mode": "fixed", "model": "kenari/plain" },
    } });
    for id in ["claude", "codex", "grok"] {
        let hooks = hooks_for(id, &config).unwrap();
        assert_eq!(hooks.effort_pin("glm-5-2"), Some("max"), "{id}");
        assert_eq!(hooks.effort_pin("gpt-6-sol"), Some("minimal"), "{id}");
        assert_eq!(hooks.effort_pin("plain"), None, "{id}");
        assert_eq!(hooks.effort_pin("other"), None, "{id}");
    }
}

#[test]
fn codex_has_no_remap_and_no_catalog_rewrite() {
    let config = json!({ "roles": { "main": { "mode": "fixed", "model": "kenari/glm-5-2" } } });
    let hooks = hooks_for("codex", &config).unwrap();
    assert!(!hooks.serve_kenari_catalog());
    assert!(hooks.inject_tools().is_empty());
    assert_eq!(hooks.remap_model("gpt-5", &HeaderMap::new()), "gpt-5");
}
