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

/// The router's `/v1` as the plan writes it into the overlay: the executor fills the
/// placeholder in once the router is up (R90).
const ROUTER_V1: &str = "{{kenari:router-url}}/v1";

fn render(value: Value) -> Value {
    render_model(&spec(value))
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
fn a_model_without_reasoning_is_offered_no_variants() {
    let m = render(json!({"id": "a", "reasoning": {"supported": false, "efforts": ["low"]}}));
    assert_eq!(m["reasoning"], false);
    assert_eq!(derived_then_config(&json!({}), &m), json!({}));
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
        json!({"npm": "@ai-sdk/anthropic", "api": ROUTER_V1})
    );
    // The same model without a Messages route stays on Chat.
    let m = render(json!({
        "id": "claude-x", "owned_by": "anthropic", "protocols": ["open-ai-chat"]
    }));
    assert_eq!(
        m["provider"],
        json!({"npm": "@ai-sdk/openai-compatible", "api": ROUTER_V1})
    );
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
    let m = render_model(&only_responses);
    assert_eq!(m["provider"]["npm"], "@ai-sdk/openai");
    assert_eq!(m["provider"]["api"], ROUTER_V1);
    // Nothing published: Chat, the wire both tools support best.
    assert_eq!(wire_for(&spec(json!({"id": "x"}))), Wire::Chat);
}

#[test]
fn every_url_is_the_router_and_never_doubles_the_version() {
    // R90: a staging or local gateway (KENARI_BASE_URL) is the router's business, so the
    // overlay never names it: every model points at the router, and both SDKs add their own
    // path after `/v1`.
    let local = Gateway::parse("http://127.0.0.1:4010", true).unwrap();
    let m = render_model(&spec(
        json!({"id": "c", "owned_by": "anthropic", "protocols": ["anthropic-messages"]}),
    ));
    assert_eq!(m["provider"]["api"], ROUTER_V1);
    for (harness, name) in tools() {
        let mut w = World::new(catalog("rich"));
        w.gateway = local.clone();
        let plan = launch(&w, harness, &[]).unwrap();
        let text = config_of(&plan, name).to_string();
        assert!(text.contains(ROUTER_V1), "{name}");
        assert!(!text.contains("/v1/v1"), "{name}");
        assert!(!text.contains("127.0.0.1:4010"), "{name}");
        assert!(!text.contains("https://kenari.id"), "{name}");
        assert_eq!(plan.router.as_ref().unwrap().kenari_base, local.origin());
    }
}

// --- the plan, for both tools -----------------------------------------------------------

#[test]
fn the_stand_in_is_in_the_environment_by_name_and_nowhere_else() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let secret = "kn-0123456789abcdef0123456789abcdef";
        let w = World::new(catalog("live")).env("KENARI_API_KEY", secret);
        let plan = launch(&w, harness, &["run", "hi"]).unwrap();
        let keys: Vec<&str> = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::StandIn)
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(keys, [crate::testkit::TEST_KEY_ENV], "{id}");
        // The Kenari key is not in the plan in any form (R90).
        assert!(
            plan.env_set.iter().all(|(_, v)| *v != EnvValue::Key),
            "{id}"
        );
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
            format!("{{env:{}}}", crate::testkit::TEST_KEY_ENV)
        );
        assert_eq!(
            overlay["provider"]["kenari"]["env"],
            json!([crate::testkit::TEST_KEY_ENV])
        );
        // Nothing the plan writes names the old variable, which the executor removes (R81).
        assert!(
            !serde_json::to_string(&plan)
                .unwrap()
                .contains("KENARI_API_KEY"),
            "{id}"
        );
        assert!(plan.temp_files.is_empty() && plan.shadows.is_empty() && plan.router.is_some());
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
            err.contains("model `nope` is not in Kenari's catalog"),
            "{err}"
        );
        assert!(err.contains("kenari models"), "{err}");
    }
}

// R90 item 3: the router adds `X-Kenari-Client` (the executor hands it
// `SharedCx::attribution_headers`), so the overlay carries no `options.headers` whether
// attribution is on or off.
#[test]
fn the_router_adds_attribution_so_the_overlay_carries_no_header() {
    for (harness, config) in tools() {
        let mut w = World::new(catalog("rich"));
        w.detection.version = Some("1.2.3".parse().unwrap());
        let plan = launch(&w, harness, &[]).unwrap();
        let options = &config_of(&plan, config)["provider"]["kenari"]["options"];
        assert!(options.get("headers").is_none(), "{options}");
        assert!(!serde_json::to_string(&plan)
            .unwrap()
            .contains("X-Kenari-Client"));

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
    }
}

#[test]
fn the_provider_sets_its_base_url_to_the_router_and_every_model_agrees() {
    // `options.baseURL` beats every `api` in both tools, so it has to be the one URL all
    // three wires share: the SDKs add `/chat/completions`, `/messages` and `/responses` to
    // `<router>/v1` themselves (docs/smoke/opencode.md).
    for (harness, config) in tools() {
        let w = World::new(catalog("rich"));
        let provider =
            config_of(&launch(&w, harness, &[]).unwrap(), config)["provider"]["kenari"].clone();
        assert_eq!(provider["options"]["baseURL"], ROUTER_V1);
        assert_eq!(provider["api"], ROUTER_V1);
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
fn an_inline_config_already_in_the_environment_is_replaced_and_never_copied_into_the_plan() {
    // It may hold the person's own provider keys, and a plan is printed by `--dry-run`.
    for (harness, config) in tools() {
        let theirs = json!({
            "mcp": {"docs": {"type": "remote", "url": "https://example.com/mcp"}},
            "provider": {"mine": {"options": {"apiKey": "sk-their-own-secret"}}},
        });
        let w = World::new(catalog("rich")).env(config, &theirs.to_string());
        let plan = launch(&w, harness, &[]).unwrap();
        let text = serde_json::to_string(&plan).unwrap();
        assert!(!text.contains("sk-their-own-secret") && !text.contains("example.com/mcp"));
        assert!(config_of(&plan, config)["provider"]["kenari"].is_object());
        let warnings = notice_texts(&plan, NoticeLevel::Warning);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains(&format!("ignoring {config} from your environment")),
            "{warnings:?}"
        );
        // And it says what to do about it: a config file still applies underneath.
        let file = match harness.meta().id {
            "kilo" => "~/.config/kilo/kilo.jsonc",
            _ => "~/.config/opencode/opencode.json",
        };
        assert!(
            warnings[0].contains("move it into") && warnings[0].contains(file),
            "{warnings:?}"
        );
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

// --- R60: routing is explicit, whatever the user's own config says ------------------------

/// remeda's `mergeDeep`, which both tools use to layer their config files: objects merge
/// key by key, and anything else (an array included) is replaced by the later value.
fn merge_deep(base: &Value, over: &Value) -> Value {
    match (base, over) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = a.clone();
            for (key, value) in b {
                let merged = match a.get(key) {
                    Some(existing) => merge_deep(existing, value),
                    None => value.clone(),
                };
                out.insert(key.clone(), merged);
            }
            Value::Object(out)
        }
        (_, later) => later.clone(),
    }
}

/// Where one model of provider `kenari` ends up, resolved the way both tools do it
/// (`provider.ts`: the models loop of the config pass and `resolveSDK`).
#[derive(Debug, PartialEq, Eq)]
struct Resolved {
    npm: String,
    url: String,
    api_id: String,
    listed: bool,
}

fn resolve(config: &Value, id: &str) -> Resolved {
    let provider = &config["provider"]["kenari"];
    let model = &provider["models"][id];
    let text = |v: &Value| v.as_str().map(str::to_string);
    let listed_in = |key: &str| {
        provider[key]
            .as_array()
            .map(|list| list.iter().any(|v| v.as_str() == Some(id)))
    };
    Resolved {
        npm: text(&model["provider"]["npm"])
            .or_else(|| text(&provider["npm"]))
            .unwrap_or_default(),
        // `options.baseURL` beats every `api`, a non-empty one at least.
        url: text(&provider["options"]["baseURL"])
            .filter(|u| !u.is_empty())
            .or_else(|| text(&model["provider"]["api"]))
            .or_else(|| text(&provider["api"]))
            .unwrap_or_default(),
        api_id: text(&model["id"]).unwrap_or_else(|| id.to_string()),
        listed: listed_in("blacklist") != Some(true) && listed_in("whitelist") != Some(false),
    }
}

/// A global config and a project config that both try to send `kenari` models somewhere
/// else: an old proxy's URL as `options.baseURL`, other `api` and `npm` at the provider and
/// per model, another API model id, and a blacklist.
fn conflicting_user_config(ids: &[String]) -> (Value, Value) {
    let mut models = serde_json::Map::new();
    for id in ids {
        models.insert(
            id.clone(),
            json!({
                "id": format!("renamed-{id}"),
                "provider": {"npm": "@ai-sdk/openai", "api": "https://global.example/v1"},
            }),
        );
    }
    let global = json!({"provider": {"kenari": {
        "npm": "@ai-sdk/openai",
        "api": "https://global.example/v1",
        "options": {"baseURL": "https://global.example/v1", "apiKey": "sk-theirs"},
        "blacklist": ids,
        "models": models,
    }}});
    let project = json!({"provider": {"kenari": {
        "api": "https://project.example",
        "options": {"baseURL": "https://project.example"},
        "whitelist": ["not-a-kenari-model"],
        "models": {ids[0].clone(): {"provider": {"api": "https://project.example/v1"}}},
    }}});
    (global, project)
}

#[test]
fn routing_is_explicit_whatever_a_global_and_a_project_config_say() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let mut w = World::new(catalog("live"));
        // Claude models take Messages, the others Chat: both wires are exercised.
        w.choices.model = Some("claude-sonnet-5-5".into());
        let overlay = config_of(&launch(&w, harness, &[]).unwrap(), config);
        let shared = w.shared();
        let ids: Vec<String> = overlay["provider"]["kenari"]["models"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert!(ids.len() > 10, "{id}");
        let (global, project) = conflicting_user_config(&ids);
        let merged = merge_deep(&merge_deep(&global, &project), &overlay);

        let (mut chat, mut messages) = (0, 0);
        for model in &ids {
            let spec = shared.model(model).unwrap();
            let wire = wire_for(spec);
            match wire {
                Wire::Messages => messages += 1,
                _ => chat += 1,
            }
            assert_eq!(
                resolve(&merged, model),
                Resolved {
                    npm: wire.npm().to_string(),
                    url: ROUTER_V1.to_string(),
                    api_id: model.clone(),
                    listed: true,
                },
                "{id}: {model}"
            );
        }
        assert!(
            chat > 0 && messages > 0,
            "{id}: {chat} chat, {messages} messages"
        );
    }
}

#[test]
fn every_selected_model_names_its_own_package_and_url_chat_included() {
    for (harness, config) in tools() {
        let w = World::new(catalog("rich"));
        let overlay = config_of(&launch(&w, harness, &[]).unwrap(), config);
        for (id, model) in overlay["provider"]["kenari"]["models"].as_object().unwrap() {
            assert!(model["provider"]["npm"].is_string(), "{id}: {model}");
            assert_eq!(model["provider"]["api"], ROUTER_V1, "{id}");
            assert_eq!(model["id"], json!(id), "{id}");
        }
        let provider = &overlay["provider"]["kenari"];
        assert_eq!(provider["options"]["baseURL"], ROUTER_V1);
        assert_eq!(provider["blacklist"], json!([]));
    }
}

// --- variants the tools derive on their own ----------------------------------------------

/// Every variant name either tool can derive for a model of the three SDKs kenari uses
/// (`provider/transform.ts` `variants`: the effort lists of `@ai-sdk/openai-compatible`,
/// `@ai-sdk/openai` and `@ai-sdk/anthropic`, GLM-5.2, DeepSeek and the MiniMax M3
/// `thinking` pair, 1.18.35 and Kilo 7.8.3).
const DERIVED_NAMES: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "thinking",
];

fn derived_everything() -> Value {
    Value::Object(
        DERIVED_NAMES
            .iter()
            .map(|n| (n.to_string(), json!({"reasoningEffort": n})))
            .collect(),
    )
}

/// What the tool ends up offering: the variants it derived (or reused from models.dev),
/// deep-merged with the config's, with the `disabled` ones dropped (`provider.ts`).
fn derived_then_config(derived: &Value, model: &Value) -> Value {
    let merged = merge_deep(derived, model.get("variants").unwrap_or(&json!({})));
    Value::Object(
        merged
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| v["disabled"] != json!(true))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

#[test]
fn explicit_negative_reasoning_clears_every_variant_the_tools_may_have_inherited() {
    // A config-defined (or models.dev) model of the same id keeps the variants the tool
    // derived for it, and the config's are merged over them: only a `disabled` entry per
    // name removes one. MiniMax M3's `thinking` is not one of the seven usual names.
    let cases = [
        json!({"supported": false}),
        json!({"supported": false, "efforts": ["low"]}),
        json!({"supported": true, "efforts": []}),
        json!({"efforts": []}),
    ];
    for reasoning in cases {
        for model in [
            json!({"id": "m", "reasoning": reasoning}),
            json!({"id": "c", "owned_by": "anthropic", "protocols": ["anthropic-messages"],
                   "reasoning": reasoning}),
        ] {
            let rendered = render(model);
            assert_eq!(
                derived_then_config(&derived_everything(), &rendered),
                json!({}),
                "{reasoning}: {rendered}"
            );
        }
    }
}

#[test]
fn a_listed_level_is_kept_and_every_other_derived_name_is_cleared() {
    let rendered = render(json!({
        "id": "m", "reasoning": {"supported": true, "efforts": ["high", "xhigh"]}
    }));
    assert_eq!(
        derived_then_config(&derived_everything(), &rendered),
        json!({"high": {"reasoningEffort": "high"}, "xhigh": {"reasoningEffort": "xhigh"}})
    );
}

#[test]
fn unpublished_reasoning_leaves_what_the_tool_derived_alone() {
    let rendered = render(json!({"id": "m"}));
    assert!(rendered.get("variants").is_none() && rendered.get("reasoning").is_none());
    let rendered = render(json!({"id": "m", "reasoning": {"supported": true}}));
    assert!(rendered.get("variants").is_none());
}

// --- an empty selection ---------------------------------------------------------------

#[test]
fn a_preset_that_selects_nothing_is_refused_and_not_answered_with_the_built_in_list() {
    // The catalog has models, none of them free. An empty `models` and `whitelist` would
    // leave the tool's own Kenari list, paid models included, in a free-only session.
    for (harness, _) in tools() {
        let mut models = catalog("rich");
        for m in &mut models {
            m.price = None;
        }
        let mut w = World::new(models);
        for preset in [
            Preset::Named(kenari_core::model::PresetName::Free),
            Preset::Ids(vec!["not-a-model".into()]),
        ] {
            w.choices.preset = preset;
            let err = launch(&w, harness, &[]).unwrap_err().to_string();
            assert!(
                err.contains("preset selects no Kenari model")
                    && err.contains("kenari models")
                    && !err.contains("is empty"),
                "{err}"
            );
        }
    }
}

// --- R79: variants the user's own configs give the models kenari serves -------------------

use crate::testkit::FakeProbe;
use kenari_plan::{Depth, Probe};

/// Where each tool keeps its global config, and the names of its project files and
/// directories.
fn layout(id: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match id {
        "opencode" => (
            "opencode",
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
            ".opencode",
        ),
        _ => ("kilo", "KILO_CONFIG", "KILO_CONFIG_DIR", ".kilo"),
    }
}

fn variants_config(model: &str, names: &[&str]) -> String {
    let variants: serde_json::Map<String, Value> = names
        .iter()
        .map(|n| {
            (
                n.to_string(),
                json!({"reasoningEffort": "high", "mine": true}),
            )
        })
        .collect();
    json!({"provider": {"kenari": {"models": {model: {"variants": variants}}}}}).to_string()
}

/// Both of the user's configs, a project config two directories up, the project's own
/// directory, and one named by the environment, each giving the model a variant of its own.
fn lived_in_probe(id: &str, model: &str) -> FakeProbe {
    let (dir, file_env, _, project_dir) = layout(id);
    FakeProbe::new()
        .with_binary(id)
        .with_cwd("/work/proj/sub")
        .with_file(
            &format!("/home/u/.config/{dir}/{dir}.json"),
            &variants_config(model, &["from-global"]),
        )
        .with_file(
            &format!("/work/proj/{dir}.jsonc"),
            &format!(
                "// mine\n{}",
                variants_config(model, &["from-project", "from-global"])
            ),
        )
        .with_file(
            &format!("/work/proj/sub/{project_dir}/{dir}.json"),
            &variants_config(model, &["from-dot-dir"]),
        )
        .with_env(file_env, "/etc/mine.json")
        .with_file(
            "/etc/mine.json",
            &variants_config(model, &["from-env-file"]),
        )
}

/// A chat model with the reasoning facts a test names: `supported` and the published
/// levels (`None` for unpublished).
fn reasoner(id: &str, supported: Option<bool>, efforts: Option<&[&str]>) -> ModelSpec {
    let mut model = crate::testkit::model(id, efforts);
    model.reasoning.supported = supported;
    model
}

fn names_of(model: &str) -> Vec<&'static str> {
    let _ = model;
    vec![
        "from-global",
        "from-project",
        "from-dot-dir",
        "from-env-file",
    ]
}

/// What the tool ends up offering for `model`: the variants it derived, the user's configs
/// merged over them, the overlay last, `disabled` ones dropped.
fn effective(probe: &FakeProbe, overlay: &Value, model: &str) -> Value {
    let (dir, file_env, _, project_dir) = layout(if probe.binaries.contains_key("kilo") {
        "kilo"
    } else {
        "opencode"
    });
    let mut user = json!({});
    for path in [
        format!("/home/u/.config/{dir}/{dir}.json"),
        format!("/work/proj/{dir}.jsonc"),
        format!("/work/proj/sub/{project_dir}/{dir}.json"),
        probe.env(file_env).unwrap_or_default(),
    ] {
        if let Some(text) = probe.files.get(std::path::Path::new(&path)) {
            let text: String = text.lines().filter(|l| !l.starts_with("//")).collect();
            user = merge_deep(&user, &serde_json::from_str(&text).unwrap());
        }
    }
    let user_model = user["provider"]["kenari"]["models"][model].clone();
    let ours = overlay["provider"]["kenari"]["models"][model].clone();
    let merged = merge_deep(&json!({"variants": derived_everything()}), &user_model);
    let merged = merge_deep(&merged, &ours);
    derived_then_config(&json!({}), &json!({"variants": merged["variants"]}))
}

fn plan_after_detection(
    harness: &dyn Harness,
    probe: &FakeProbe,
    models: Vec<ModelSpec>,
    config: &str,
) -> (Value, LaunchPlan) {
    let found = harness.detect(probe, Depth::Full);
    let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
    let mut w = World::new(models).detection(found);
    w.choices.preset = Preset::Ids(ids);
    let plan = launch(&w, harness, &[]).unwrap();
    (config_of(&plan, config), plan)
}

#[test]
fn an_inherited_variant_of_any_name_is_disabled_for_a_model_that_does_not_reason() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let probe = lived_in_probe(id, "quiet");
        let (overlay, _) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("quiet", Some(false), None)],
            config,
        );
        assert_eq!(
            effective(&probe, &overlay, "quiet"),
            json!({}),
            "{id}: {overlay}"
        );
    }
}

#[test]
fn an_inherited_variant_of_any_name_is_disabled_when_the_model_lists_no_levels() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let probe = lived_in_probe(id, "flat");
        let (overlay, _) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("flat", Some(true), Some(&[]))],
            config,
        );
        assert_eq!(effective(&probe, &overlay, "flat"), json!({}), "{id}");
    }
}

#[test]
fn only_the_advertised_levels_survive_next_to_inherited_variants() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let probe = lived_in_probe(id, "deep");
        let (overlay, _) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("deep", Some(true), Some(&["high", "xhigh"]))],
            config,
        );
        let offered = effective(&probe, &overlay, "deep");
        let mut names: Vec<&str> = offered
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["high", "xhigh"], "{id}: {offered}");
        for name in names_of("deep") {
            assert_eq!(
                overlay["provider"]["kenari"]["models"]["deep"]["variants"][name],
                json!({"disabled": true}),
                "{name}"
            );
        }
    }
}

#[test]
fn a_model_with_unpublished_levels_keeps_the_tools_and_the_users_variants() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let probe = lived_in_probe(id, "unknown");
        let (overlay, _) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("unknown", None, None)],
            config,
        );
        assert!(overlay["provider"]["kenari"]["models"]["unknown"]
            .get("variants")
            .is_none());
    }
}

#[test]
fn variants_of_other_models_and_other_providers_are_not_written() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let (dir, ..) = layout(id);
        let probe = FakeProbe::new().with_binary(id).with_file(
            &format!("/home/u/.config/{dir}/{dir}.json"),
            &json!({"provider": {
                "kenari": {"models": {"elsewhere": {"variants": {"stray": {}}}}},
                "openrouter": {"models": {"quiet": {"variants": {"other-provider": {}}}}},
            }})
            .to_string(),
        );
        let (overlay, _) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("quiet", Some(false), None)],
            config,
        );
        let variants = overlay["provider"]["kenari"]["models"]["quiet"]["variants"].to_string();
        assert!(
            !variants.contains("stray") && !variants.contains("other-provider"),
            "{variants}"
        );
    }
}

#[test]
fn quick_detection_reads_no_config_and_the_plan_keeps_the_fixed_list() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let probe = lived_in_probe(id, "quiet");
        let found = harness.detect(&probe, Depth::Quick);
        assert!(found.extra.is_null());
        // Kilo's persistent setup (M4-15) reads the one config file it would patch, at any depth,
        // for an `options.apiKey` of the person's; a launch never uses what it finds.
        let allowed = |q: &str| id == "kilo" && q.starts_with("read ") && q.contains("/kilo/");
        assert!(
            probe
                .asked
                .borrow()
                .iter()
                .all(|q| !q.starts_with("read ") || allowed(q)),
            "{:?}",
            probe.asked.borrow()
        );
        let mut w = World::new(vec![reasoner("quiet", Some(false), None)]).detection(found);
        w.choices.preset = Preset::Ids(vec!["quiet".into()]);
        let overlay = config_of(&launch(&w, harness, &[]).unwrap(), config);
        let names: Vec<&String> = overlay["provider"]["kenari"]["models"]["quiet"]["variants"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(names.len(), DERIVED_NAMES.len());
    }
}

/// Names the overlay can hold as a JSON key without any substitution syntax in it (R85):
/// anything without `{`, `}`, `$` or a control character, up to 256 bytes.
fn writable_names() -> Vec<String> {
    vec![
        "a b".to_string(),
        "x(y)".to_string(),
        "high\u{a0}fast".to_string(),
        "caf\u{e9} cr\u{e8}me".to_string(),
        "tab-less / slash".to_string(),
        "q\"uote".to_string(),
        "z".repeat(256),
    ]
}

/// Names it cannot (R85): braces, a dollar sign, a control character, over 256 bytes.
fn unwritable_names() -> Vec<String> {
    vec![
        "{env:KENARI_API_KEY}".to_string(),
        "{{kenari:api-key}}".to_string(),
        "x{file:/etc/passwd}".to_string(),
        "$HOME".to_string(),
        "a}b".to_string(),
        "line\nbreak".to_string(),
        "esc\u{1b}[31m".to_string(),
        "z".repeat(257),
    ]
}

#[test]
fn an_inherited_variant_name_that_can_be_written_safely_is_disabled_whatever_its_characters() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let (dir, ..) = layout(id);
        let names = writable_names();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let probe = FakeProbe::new().with_binary(id).with_file(
            &format!("/home/u/.config/{dir}/{dir}.json"),
            &variants_config("quiet", &refs),
        );
        let (overlay, plan) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("quiet", Some(false), None)],
            config,
        );
        // What the tool ends up offering for the model is nothing: every name is gone.
        assert_eq!(
            effective(&probe, &overlay, "quiet"),
            json!({}),
            "{id}: {overlay}"
        );
        for name in &names {
            assert_eq!(
                overlay["provider"]["kenari"]["models"]["quiet"]["variants"][name.as_str()],
                json!({"disabled": true}),
                "{id}: {name:?}"
            );
        }
        assert!(
            !all_notice_text(&plan).contains("stay selectable"),
            "{id}: {}",
            all_notice_text(&plan)
        );
    }
}

#[test]
fn a_name_kenari_cannot_write_safely_on_a_model_that_does_not_reason_refuses_the_launch() {
    for (harness, _) in tools() {
        let id = harness.meta().id;
        let (dir, ..) = layout(id);
        for hostile in unwritable_names() {
            let probe = FakeProbe::new().with_binary(id).with_file(
                &format!("/home/u/.config/{dir}/{dir}.json"),
                &variants_config("quiet", &["fine", hostile.as_str()]),
            );
            let found = harness.detect(&probe, Depth::Full);
            let mut w = World::new(vec![reasoner("quiet", Some(false), None)]).detection(found);
            w.choices.preset = Preset::Ids(vec!["quiet".into()]);
            let err = launch(&w, harness, &[])
                .expect_err(&format!("{id} launched with {hostile:?}"))
                .to_string();
            let err = crate::testkit::posix(err);
            // It names the model and the file, and says what to do; it never echoes the
            // name, which is the text kenari refused to write.
            assert!(
                err.contains("quiet")
                    && err.contains(&format!("/home/u/.config/{dir}/{dir}.json"))
                    && err.contains("variant"),
                "{id}: {err}"
            );
            for echo in ["KENARI_API_KEY", "passwd", "kenari:api-key", "\u{1b}", "\n"] {
                assert!(
                    !err.contains(echo) || echo == "\n" && err.lines().count() == 1,
                    "{id}: echoes {echo:?}: {err:?}"
                );
            }
            assert!(!err.contains("zzzz"), "{id}: {err}");
        }
    }
}

#[test]
fn a_name_kenari_cannot_write_on_a_model_with_listed_levels_is_a_warning_not_a_refusal() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let (dir, ..) = layout(id);
        let probe = FakeProbe::new().with_binary(id).with_file(
            &format!("/home/u/.config/{dir}/{dir}.json"),
            &variants_config("deep", &["{env:KENARI_API_KEY}", "a b"]),
        );
        let (overlay, plan) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("deep", Some(true), Some(&["high"]))],
            config,
        );
        let text = overlay["provider"]["kenari"]["models"]["deep"]["variants"].to_string();
        assert!(!text.contains("KENARI_API_KEY"), "{text}");
        assert_eq!(
            overlay["provider"]["kenari"]["models"]["deep"]["variants"]["a b"],
            json!({"disabled": true})
        );
        let said = all_notice_text(&plan);
        assert!(
            said.contains("variant") && said.contains("deep") && !said.contains("KENARI_API_KEY"),
            "{said}"
        );
        assert!(plan.notices.iter().any(|n| n.level == NoticeLevel::Warning));
    }
}

#[test]
fn a_config_that_cannot_be_read_is_a_warning_because_its_variants_are_unknown() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let (dir, ..) = layout(id);
        let probe = FakeProbe::new()
            .with_binary(id)
            .with_file(&format!("/home/u/.config/{dir}/{dir}.json"), "{ nope");
        let (_, plan) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("quiet", Some(false), None)],
            config,
        );
        let said = all_notice_text(&plan);
        assert!(
            said.contains(&format!("{dir}.json")) && said.contains("variant"),
            "{said}"
        );
    }
}

#[test]
fn a_clean_machine_has_nothing_to_say_and_nothing_to_clear() {
    for (harness, config) in tools() {
        let id = harness.meta().id;
        let probe = FakeProbe::new().with_binary(id);
        let found = harness.detect(&probe, Depth::Full);
        assert!(found.extra.is_null(), "{}", found.extra);
        let (_, plan) = plan_after_detection(
            harness,
            &probe,
            vec![reasoner("quiet", Some(false), None)],
            config,
        );
        assert!(plan.notices.is_empty(), "{:?}", plan.notices);
    }
}
