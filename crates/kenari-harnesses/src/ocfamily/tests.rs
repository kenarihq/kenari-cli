//! The renderer cells and the plan rules both OpenCode and Kilo share. What differs
//! between the two (detection, names, snapshots) is in `opencode/tests.rs` and `kilo/tests.rs`.

use kenari_core::endpoint::Gateway;
use kenari_core::{ModelSpec, Preset};
use kenari_plan::{Arg, EnvValue, Harness, LaunchCx, LaunchPlan, NoticeLevel, PlanError};
use serde_json::{json, Value};

use super::*;
use crate::kilo::Kilo;
use crate::opencode::OpenCode;
use crate::testkit::{all_notice_text, catalog, notice_texts, World};

/// Both tools, with the variable each reads its inline config from.
fn tools() -> [(&'static dyn Harness, &'static str); 2] {
    [
        (&OpenCode, "OPENCODE_CONFIG_CONTENT"),
        (&Kilo, "KILO_CONFIG_CONTENT"),
    ]
}

fn spec(value: Value) -> ModelSpec {
    let mut value = value;
    if value.get("endpoints").is_none() {
        value["endpoints"] = json!(["chat"]);
    }
    serde_json::from_value(value).expect("a model")
}

fn gw() -> Gateway {
    Gateway::default_gateway()
}

fn render(value: Value) -> Value {
    render_model(&spec(value), &gw(), Wire::Chat)
}

fn config_of(plan: &LaunchPlan, name: &str) -> Value {
    let (_, value) = plan
        .env_set
        .iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("the plan sets no {name}"));
    match value {
        EnvValue::Lit(text) => serde_json::from_str(text).expect("the overlay is JSON"),
        other => panic!("{name} is {other:?}"),
    }
}

fn launch(w: &World, h: &dyn Harness, args: &[&str]) -> Result<LaunchPlan, PlanError> {
    w.launch(h, args)
}

// --- the renderer, one cell at a time ---------------------------------------------------

#[test]
fn the_name_is_the_gateways_when_it_has_one() {
    assert_eq!(
        render(json!({"id": "a", "name": "A Model"}))["name"],
        "A Model"
    );
    assert!(render(json!({"id": "a"})).get("name").is_none());
}

#[test]
fn limits_use_zero_for_what_the_gateway_did_not_say() {
    // Both tools read 0 as "unknown": no compaction trigger, output capped at 32000.
    let both = render(json!({"id": "a", "context": 400000, "max_output": 128000}));
    assert_eq!(both["limit"], json!({"context": 400000, "output": 128000}));
    let context = render(json!({"id": "a", "context": 400000}));
    assert_eq!(context["limit"], json!({"context": 400000, "output": 0}));
    let output = render(json!({"id": "a", "max_output": 8192}));
    assert_eq!(output["limit"], json!({"context": 0, "output": 8192}));
    // Nothing known: nothing claimed, so the models.dev entry of the same id keeps its own.
    assert!(render(json!({"id": "a"})).get("limit").is_none());
}

#[test]
fn input_modalities_always_keep_text_and_map_documents_to_pdf() {
    let m = render(json!({"id": "a", "input": ["image"]}));
    assert_eq!(m["modalities"]["input"], json!(["text", "image"]));
    assert_eq!(m["attachment"], true);

    // Kenari reads attached documents for any chat model: that is `pdf` to both tools.
    let m = render(json!({"id": "a", "input": ["text", "file"]}));
    assert_eq!(m["modalities"]["input"], json!(["text", "pdf"]));
    assert_eq!(m["attachment"], true);

    // `pdf` and `file` together are one `pdf`.
    let m = render(json!({"id": "a", "input": ["text", "pdf", "file", "image", "audio", "video"]}));
    assert_eq!(
        m["modalities"]["input"],
        json!(["text", "audio", "image", "video", "pdf"])
    );

    let m = render(json!({"id": "a", "input": ["text"]}));
    assert_eq!(m["modalities"]["input"], json!(["text"]));
    assert_eq!(m["attachment"], false);
}

#[test]
fn unknown_inputs_make_no_claim_about_images() {
    // The tools default a config-defined model to "no images"; a catalog model keeps the
    // flags models.dev has. Either way the gateway did not say, so neither is written.
    let m = render(json!({"id": "a"}));
    assert!(m.get("modalities").is_none());
    assert!(m.get("attachment").is_none());
}

#[test]
fn output_modalities_follow_the_gateway() {
    let m = render(json!({"id": "a", "input": ["text"], "output": ["text", "image"]}));
    assert_eq!(m["modalities"]["output"], json!(["text", "image"]));
    let m = render(json!({"id": "a", "input": ["text"]}));
    assert!(m["modalities"].get("output").is_none());
}

#[test]
fn tool_calling_is_a_tri_state() {
    assert_eq!(
        render(json!({"id": "a", "tool_call": true}))["tool_call"],
        true
    );
    assert_eq!(
        render(json!({"id": "a", "tool_call": false}))["tool_call"],
        false
    );
    assert!(render(json!({"id": "a"})).get("tool_call").is_none());
}

#[test]
fn reasoning_levels_become_variants_and_hide_the_ones_not_offered() {
    let m = render(json!({
        "id": "glm-5-2", "reasoning": {"supported": true, "efforts": ["high", "xhigh"]}
    }));
    assert_eq!(m["reasoning"], true);
    let variants = m["variants"].as_object().unwrap();
    assert_eq!(variants["high"], json!({"reasoningEffort": "high"}));
    assert_eq!(variants["xhigh"], json!({"reasoningEffort": "xhigh"}));
    // What the tools would derive on their own (low, medium, max, ...) is switched off.
    for hidden in ["none", "minimal", "low", "medium", "max"] {
        assert_eq!(variants[hidden], json!({"disabled": true}), "{hidden}");
    }
}

#[test]
fn an_explicit_empty_list_turns_every_level_off_and_unknown_leaves_them_alone() {
    let none = render(json!({"id": "a", "reasoning": {"supported": true, "efforts": []}}));
    assert_eq!(none["reasoning"], true);
    assert!(none["variants"]
        .as_object()
        .unwrap()
        .values()
        .all(|v| *v == json!({"disabled": true})));

    // `None` is "not published": the tool's own low, medium, high stay.
    let unknown = render(json!({"id": "a", "reasoning": {"supported": true}}));
    assert_eq!(unknown["reasoning"], true);
    assert!(unknown.get("variants").is_none());
}

#[test]
fn a_model_without_reasoning_gets_no_variants() {
    let m = render(json!({"id": "a", "reasoning": {"supported": false, "efforts": ["low"]}}));
    assert_eq!(m["reasoning"], false);
    assert!(m.get("variants").is_none());
    // Levels without a flag imply reasoning.
    let m = render(json!({"id": "a", "reasoning": {"efforts": ["low"]}}));
    assert_eq!(m["reasoning"], true);
    assert!(render(json!({"id": "a"})).get("reasoning").is_none());
}

#[test]
fn the_none_level_means_thinking_off_on_the_messages_wire() {
    let m = render(json!({
        "id": "claude-x", "owned_by": "anthropic", "protocols": ["anthropic-messages", "open-ai-chat"],
        "reasoning": {"supported": true, "efforts": ["none", "high"]}
    }));
    assert_eq!(
        m["variants"]["none"],
        json!({"thinking": {"type": "disabled"}})
    );
    assert_eq!(
        m["variants"]["high"],
        json!({"thinking": {"type": "adaptive"}, "effort": "high"})
    );
}

#[test]
fn prices_are_not_mapped() {
    let m = render(json!({
        "id": "a", "price": {"free": false, "input": 100, "output": 200}
    }));
    assert!(m.get("cost").is_none());
}

// --- protocol choice and URLs -----------------------------------------------------------

#[test]
fn anthropic_models_use_messages_and_carry_their_own_url() {
    let m = render(json!({
        "id": "claude-x", "owned_by": "anthropic",
        "protocols": ["anthropic-messages", "open-ai-chat", "open-ai-responses"]
    }));
    assert_eq!(
        m["provider"],
        json!({"npm": "@ai-sdk/anthropic", "api": "https://kenari.id/v1"})
    );
    // The same model without a Messages route stays on Chat.
    let m = render(json!({
        "id": "claude-x", "owned_by": "anthropic", "protocols": ["open-ai-chat"]
    }));
    assert!(m.get("provider").is_none());
}

#[test]
fn other_owners_use_chat_even_when_they_also_speak_messages() {
    let spec = spec(json!({
        "id": "gpt-x", "owned_by": "openai",
        "protocols": ["anthropic-messages", "open-ai-chat", "open-ai-responses"]
    }));
    assert_eq!(wire_for(&spec), Wire::Chat);
}

#[test]
fn a_model_with_one_other_protocol_uses_it() {
    let only_messages =
        spec(json!({"id": "m", "owned_by": "x", "protocols": ["anthropic-messages"]}));
    assert_eq!(wire_for(&only_messages), Wire::Messages);
    let only_responses = spec(json!({"id": "r", "protocols": ["open-ai-responses"]}));
    assert_eq!(wire_for(&only_responses), Wire::Responses);
    let m = render_model(&only_responses, &gw(), Wire::Chat);
    assert_eq!(m["provider"]["npm"], "@ai-sdk/openai");
    assert_eq!(m["provider"]["api"], "https://kenari.id/v1");
    // Nothing published: Chat, the wire both tools support best.
    assert_eq!(wire_for(&spec(json!({"id": "x"}))), Wire::Chat);
}

#[test]
fn every_url_comes_from_the_gateway_and_never_doubles_the_version() {
    // A staging or local gateway (KENARI_BASE_URL) reaches every model, and both SDKs add
    // their own path after `/v1`.
    let local = Gateway::parse("http://127.0.0.1:4010", true).unwrap();
    let m = render_model(
        &spec(json!({"id": "c", "owned_by": "anthropic", "protocols": ["anthropic-messages"]})),
        &local,
        Wire::Chat,
    );
    assert_eq!(m["provider"]["api"], "http://127.0.0.1:4010/v1");
    for (harness, name) in tools() {
        let mut w = World::new(catalog("rich"));
        w.gateway = local.clone();
        let plan = launch(&w, harness, &[]).unwrap();
        let text = config_of(&plan, name).to_string();
        assert!(text.contains("http://127.0.0.1:4010/v1"), "{name}");
        assert!(!text.contains("/v1/v1"), "{name}");
        assert!(!text.contains("https://kenari.id"), "{name}");
    }
}

// --- the plan, for both tools -----------------------------------------------------------

#[test]
fn the_key_is_in_the_environment_by_name_and_nowhere_else() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let secret = "kn-0123456789abcdef0123456789abcdef";
        let w = World::new(catalog("live")).env("KENARI_API_KEY", secret);
        let plan = launch(&w, harness, &["run", "hi"]).unwrap();
        let keys: Vec<&str> = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::Key)
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(keys, ["KENARI_API_KEY"], "{id}");
        let text = serde_json::to_string(&plan).unwrap();
        assert!(!text.contains(secret), "{id}");
        assert_eq!(
            kenari_core::redact::redact(&text),
            text,
            "{id}: a key-shaped string"
        );
        // The overlay refers to the variable, never to a value.
        let overlay = config_of(&plan, config);
        assert_eq!(
            overlay["provider"]["kenari"]["options"]["apiKey"],
            "{env:KENARI_API_KEY}"
        );
        assert_eq!(
            overlay["provider"]["kenari"]["env"],
            json!(["KENARI_API_KEY"])
        );
        assert!(plan.temp_files.is_empty() && plan.shadow_home.is_none() && plan.router.is_none());
        assert!(plan.env_remove.is_empty());
    }
}

#[test]
fn the_users_arguments_pass_through_untouched() {
    for (harness, _) in tools() {
        let w = World::new(catalog("rich"));
        let plan = launch(
            &w,
            harness,
            &["run", "-m", "other/x", "--variant", "high", "say hi"],
        )
        .unwrap();
        let args: Vec<&str> = plan
            .args
            .iter()
            .map(|a| match a {
                Arg::Lit(s) => s.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            args,
            ["run", "-m", "other/x", "--variant", "high", "say hi"]
        );
    }
}

#[test]
fn the_overlay_lists_the_preset_and_names_it_in_the_whitelist() {
    for (harness, config) in tools() {
        let w = World::new(catalog("live"));
        let plan = launch(&w, harness, &[]).unwrap();
        let provider = &config_of(&plan, config)["provider"]["kenari"];
        let models: Vec<&String> = provider["models"].as_object().unwrap().keys().collect();
        let whitelist: Vec<&str> = provider["whitelist"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(models.len(), whitelist.len());
        assert!(models.iter().all(|m| whitelist.contains(&m.as_str())));
        // The agentic preset: chat models only, as `kenari models` shows them.
        let expected = World::new(catalog("live")).shared().models().len();
        assert_eq!(models.len(), expected);
        assert!(models.len() > 50);
    }
}

#[test]
fn an_explicit_preset_selects_exactly_those_models() {
    for (harness, config) in tools() {
        let mut w = World::new(catalog("live"));
        w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "claude-fable-5".into()]);
        let plan = launch(&w, harness, &[]).unwrap();
        let provider = &config_of(&plan, config)["provider"]["kenari"];
        assert_eq!(provider["whitelist"], json!(["claude-fable-5", "glm-5-2"]));
    }
}

#[test]
fn the_chosen_models_are_set_and_listed_even_when_the_preset_left_them_out() {
    for (harness, config) in tools() {
        let mut w = World::new(catalog("rich"));
        // `legacy-chat-1` has tool_call false: not in the agentic preset.
        w.choices.model = Some("legacy-chat-1".into());
        w.choices.small_model = Some("claude-fable-5".into());
        let plan = launch(&w, harness, &[]).unwrap();
        let overlay = config_of(&plan, config);
        assert_eq!(overlay["model"], "kenari/legacy-chat-1");
        assert_eq!(overlay["small_model"], "kenari/claude-fable-5");
        let whitelist = overlay["provider"]["kenari"]["whitelist"]
            .as_array()
            .unwrap();
        assert!(whitelist.contains(&json!("legacy-chat-1")));
        // No duplicates for the one the preset already had.
        assert_eq!(
            whitelist
                .iter()
                .filter(|v| **v == json!("claude-fable-5"))
                .count(),
            1
        );
    }
}

#[test]
fn without_a_choice_no_default_model_is_forced() {
    for (harness, config) in tools() {
        let w = World::new(catalog("rich"));
        let overlay = config_of(&launch(&w, harness, &[]).unwrap(), config);
        assert!(overlay.get("model").is_none());
        assert!(overlay.get("small_model").is_none());
    }
}

#[test]
fn a_model_the_gateway_does_not_list_is_refused_by_name() {
    for (harness, _) in tools() {
        let mut w = World::new(catalog("rich"));
        w.choices.model = Some("nope".into());
        let err = launch(&w, harness, &[]).unwrap_err().to_string();
        assert!(
            err.contains("\"nope\" is not in Kenari's model list"),
            "{err}"
        );
        assert!(err.contains("kenari models"), "{err}");
    }
}

#[test]
fn attribution_goes_in_the_provider_headers_and_off_means_off() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let mut w = World::new(catalog("rich"));
        w.detection.version = Some("1.2.3".parse().unwrap());
        let plan = launch(&w, harness, &[]).unwrap();
        assert_eq!(
            config_of(&plan, config)["provider"]["kenari"]["options"]["headers"],
            json!({"X-Kenari-Client": format!("kenari/0.1.0 {id}/1.2.3")})
        );

        let mut shared = w.shared();
        shared.attribution = false;
        let plan = harness
            .launch(&LaunchCx {
                shared,
                detection: &w.detection,
                args: &[],
                trace: false,
            })
            .unwrap();
        let options = &config_of(&plan, config)["provider"]["kenari"]["options"];
        assert!(options.get("headers").is_none(), "{options}");
        assert!(!serde_json::to_string(&plan)
            .unwrap()
            .contains("X-Kenari-Client"));
    }
}

#[test]
fn no_provider_level_base_url_is_set_because_it_would_beat_every_models_own() {
    // `options.baseURL` wins over a model's `provider.api` in both tools, which would send
    // the Anthropic-owned models to the chat path (docs/smoke/opencode.md).
    for (harness, config) in tools() {
        let w = World::new(catalog("rich"));
        let provider =
            config_of(&launch(&w, harness, &[]).unwrap(), config)["provider"]["kenari"].clone();
        assert!(provider["options"].get("baseURL").is_none());
        assert_eq!(provider["api"], "https://kenari.id/v1");
        assert_eq!(provider["npm"], "@ai-sdk/openai-compatible");
    }
}

#[test]
fn an_empty_catalog_launches_with_the_provider_and_no_whitelist_and_says_so() {
    for (harness, config) in tools() {
        let w = World::new(catalog("empty"));
        let plan = launch(&w, harness, &[]).unwrap();
        let provider = &config_of(&plan, config)["provider"]["kenari"];
        // A whitelist of nothing would hide the whole provider.
        assert!(provider.get("whitelist").is_none());
        assert!(provider.get("models").is_none());
        assert!(all_notice_text(&plan).contains("model list is empty"));
    }
}

#[test]
fn an_effort_is_not_pinned_and_the_person_is_told_where_the_levels_are() {
    for (harness, _) in tools() {
        let mut w = World::new(catalog("rich"));
        w.choices.effort = Some(kenari_core::Effort("high".into()));
        let plan = launch(&w, harness, &[]).unwrap();
        let warnings = notice_texts(&plan, NoticeLevel::Warning);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("ctrl+t"), "{warnings:?}");
    }
}

#[test]
fn an_inline_config_already_in_the_environment_is_kept_and_ours_goes_on_top() {
    for (harness, config) in tools() {
        let theirs = json!({
            "mcp": {"docs": {"type": "remote", "url": "https://example.com/mcp"}},
            "provider": {"kenari": {"options": {"timeout": 5000}}, "mine": {"npm": "x"}},
            "model": "mine/x",
        });
        let w = World::new(catalog("rich")).env(config, &theirs.to_string());
        let plan = launch(&w, harness, &[]).unwrap();
        let merged = config_of(&plan, config);
        assert_eq!(merged["mcp"], theirs["mcp"]);
        assert_eq!(merged["provider"]["mine"], json!({"npm": "x"}));
        assert_eq!(merged["provider"]["kenari"]["options"]["timeout"], 5000);
        assert_eq!(
            merged["provider"]["kenari"]["options"]["apiKey"],
            "{env:KENARI_API_KEY}"
        );
        // Their default model stays theirs unless a model was chosen.
        assert_eq!(merged["model"], "mine/x");
        assert!(all_notice_text(&plan).contains("is kept"));

        let mut w = World::new(catalog("rich")).env(config, &theirs.to_string());
        w.choices.model = Some("claude-fable-5".into());
        let merged = config_of(&launch(&w, harness, &[]).unwrap(), config);
        assert_eq!(merged["model"], "kenari/claude-fable-5");
    }
}

#[test]
fn an_inline_config_that_is_not_an_object_is_ignored_with_a_warning() {
    for (harness, config) in tools() {
        for bad in ["not json", "[1,2]", "\"text\""] {
            let w = World::new(catalog("rich")).env(config, bad);
            let plan = launch(&w, harness, &[]).unwrap();
            assert!(
                notice_texts(&plan, NoticeLevel::Warning)
                    .iter()
                    .any(|t| t.contains(&format!("ignoring {config}"))),
                "{bad}"
            );
            assert!(config_of(&plan, config)["provider"]["kenari"].is_object());
        }
    }
}

#[test]
fn the_overlay_fits_in_one_environment_string_even_for_every_model() {
    // Linux refuses an environment string over 128 KiB (MAX_ARG_STRLEN) when it starts the
    // child, so the largest overlay we can be asked for has to stay well under it.
    for (harness, config) in tools() {
        let mut w = World::new(catalog("live"));
        w.choices.preset = Preset::Named(kenari_core::model::PresetName::All);
        let plan = launch(&w, harness, &[]).unwrap();
        let (_, value) = plan.env_set.iter().find(|(n, _)| n == config).unwrap();
        let EnvValue::Lit(text) = value else { panic!() };
        assert!(text.len() < 100_000, "{} bytes", text.len());
    }
}

#[test]
fn merging_is_deep_for_objects_and_replaces_anything_else() {
    let mut base = json!({"a": {"b": 1, "c": [1]}, "d": 1});
    merge(&mut base, json!({"a": {"c": [2], "e": 3}, "d": {"x": 1}}));
    assert_eq!(
        base,
        json!({"a": {"b": 1, "c": [2], "e": 3}, "d": {"x": 1}})
    );
}

#[test]
fn options_are_model_small_model_and_preset_and_an_effort_key_is_refused() {
    for (harness, _) in tools() {
        let id = harness.meta().id;
        let keys: Vec<&str> = harness.options().specs.iter().map(|s| s.key).collect();
        assert_eq!(keys, ["model", "small_model", "preset"], "{id}");
        let mut table = std::collections::BTreeMap::new();
        table.insert("effort".to_string(), json!("high"));
        let err = harness.validate_options(&table).unwrap_err().to_string();
        assert!(
            err.contains(&format!("unknown key \"harness.{id}.effort\"")),
            "{err}"
        );
        assert!(
            err.contains("accepted keys: model, small_model, preset"),
            "{err}"
        );
    }
}
