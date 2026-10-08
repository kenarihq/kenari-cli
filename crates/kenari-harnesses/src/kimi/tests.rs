//! Kimi Code: plan structure, the `ModelSpec` renderer cell by cell, and plan snapshots
//! over the shared catalog fixtures. The real binary is exercised by hand, see
//! `docs/smoke/kimi.md`.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, ModelSpec, Preset, Protocol};
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, ShadowContent};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::{assert_key_discipline, launch_with, merged};
use crate::testkit::{all_notice_text, catalog, notice_texts, render_args, FakeProbe, World};

fn spec(value: Value) -> ModelSpec {
    serde_json::from_value(value).expect("a model")
}

fn world(name: &str) -> World {
    let mut w = World::new(catalog(name));
    w.detection.version = Some("2.1.1".parse().unwrap());
    w
}

fn with_model(mut w: World, id: &str) -> World {
    w.choices.model = Some(id.to_string());
    w
}

fn with_ids(mut w: World, ids: &[&str]) -> World {
    w.choices.preset = Preset::Ids(ids.iter().map(|s| s.to_string()).collect());
    w
}

fn launch(w: &World) -> LaunchPlan {
    launch_with(w, &Kimi, true, &[]).expect("a valid launch")
}

fn render(model: Value, protocol: Protocol) -> Value {
    render_model(&spec(model), protocol)
}

fn edits(plan: &LaunchPlan) -> Vec<Edit> {
    let ShadowContent::Merge { format, edits } = &plan.shadows.first().unwrap().files[0].content
    else {
        panic!("config.toml is merged");
    };
    assert_eq!(*format, Format::Toml);
    edits.clone()
}

/// The value the plan sets at `pointer`.
fn set_at(plan: &LaunchPlan, pointer: &str) -> Option<Value> {
    edits(plan).into_iter().find_map(|e| match e {
        Edit::Set { pointer: p, value } if p == pointer => Some(value),
        _ => None,
    })
}

// ---- detection ----

#[test]
fn detection_reads_the_bare_version_and_names_the_config_files() {
    let probe = FakeProbe::new()
        .with_binary("kimi")
        .with_output("kimi", "--version", "2.1.1\n");
    let detection = Kimi.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "2.1.1");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.kimi-code/config.toml"),
            PathBuf::from("/home/u/.kimi-code/tui.toml"),
        ]
    );
    assert_eq!(
        probe.asked.borrow().as_slice(),
        ["which kimi", "run kimi --version"]
    );
}

#[test]
fn the_data_dir_override_moves_the_config_paths() {
    let probe = FakeProbe::new().with_env("KIMI_CODE_HOME", "/data/kimi");
    assert_eq!(
        Kimi.detect(&probe, Depth::Full).config_paths[0],
        PathBuf::from("/data/kimi/config.toml")
    );
}

#[test]
fn only_the_two_point_one_series_was_tested() {
    let range = Kimi.tested().unwrap();
    assert!(range.matches(&"2.1.1".parse().unwrap()));
    assert!(range.matches(&"2.1.7".parse().unwrap()));
    assert!(!range.matches(&"2.2.0".parse().unwrap()));
    // The archived Python kimi-cli answers to the same binary name.
    assert!(!range.matches(&"1.40.0".parse().unwrap()));
}

#[test]
fn kimi_is_launch_only_and_answers_to_its_product_name() {
    assert!(Kimi.strategies(None).iter().all(|s| s.is_launch()));
    assert!(Kimi.strategies(None).contains(&Strategy::ShadowHome));
    assert!(Kimi.strategies(None).contains(&Strategy::Router));
    assert_eq!(META.aliases, ["kimi-code"]);
}

// ---- plan structure ----

#[test]
fn the_plan_gives_kimi_a_shadow_data_dir_and_the_stand_in_by_name() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    assert_eq!(
        plan.env_set,
        [
            (crate::testkit::TEST_KEY_ENV.to_string(), EnvValue::StandIn),
            (
                "KIMI_CODE_HOME".to_string(),
                EnvValue::ShadowPath(ShadowId("home"))
            ),
        ]
    );
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(shadow.real, PathBuf::from("/home/u/.kimi-code"));
    assert_eq!(shadow.files[0].rel, PathBuf::from("config.toml"));
    // The model is chosen in the config, so a person's own -m still wins.
    assert!(render_args(&plan).is_empty());
    assert_eq!(
        set_at(&plan, "/default_model"),
        Some(json!("kenari/claude-fable-5"))
    );
}

#[test]
fn the_real_data_dir_follows_the_users_override() {
    let w = with_model(world("rich"), "claude-fable-5").env("KIMI_CODE_HOME", "/data/kimi");
    assert_eq!(
        launch(&w).shadows.remove(0).real,
        PathBuf::from("/data/kimi")
    );
}

#[test]
fn providers_name_the_variable_and_only_the_protocols_in_use_are_written() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_eq!(
        set_at(&plan, "/providers/kenari").unwrap(),
        json!({
            "type": "openai",
            "base_url": "{{kenari:router-url}}/v1",
            "api_key_env": crate::testkit::TEST_KEY_ENV,
        })
    );
    assert_eq!(
        set_at(&plan, "/providers/kenari-anthropic").unwrap(),
        json!({
            "type": "anthropic",
            "base_url": "{{kenari:router-url}}",
            "api_key_env": crate::testkit::TEST_KEY_ENV,
        })
    );
    // Nothing in the rich catalog needs Responses.
    assert_eq!(set_at(&plan, "/providers/kenari-responses"), None);
}

#[test]
fn a_responses_only_catalog_writes_only_the_responses_provider() {
    let mut w = world("empty");
    w.catalog = vec![spec(json!({
        "id": "r1", "endpoints": ["chat"], "protocols": ["open-ai-responses"]
    }))];
    let plan = launch(&w);
    assert_eq!(
        set_at(&plan, "/providers/kenari-responses").unwrap()["type"],
        "openai_responses"
    );
    assert_eq!(set_at(&plan, "/providers/kenari"), None);
    assert_eq!(set_at(&plan, "/providers/kenari-anthropic"), None);
    assert_eq!(
        set_at(&plan, "/models/kenari~1r1").unwrap()["provider"],
        "kenari-responses"
    );
}

#[test]
fn a_gateway_override_is_the_routers_and_no_provider_carries_a_header() {
    // R90: every URL is the router's, whatever the gateway is, and the router adds the
    // attribution header, on or off.
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.gateway = Gateway::parse("http://127.0.0.1:4500", true).unwrap();
    let on = launch(&w);
    assert_eq!(
        set_at(&on, "/providers/kenari").unwrap()["base_url"],
        "{{kenari:router-url}}/v1"
    );
    assert_eq!(
        set_at(&on, "/providers/kenari-anthropic").unwrap()["base_url"],
        "{{kenari:router-url}}"
    );
    // Only the router's own `kenari_base` names the gateway.
    assert!(!serde_json::to_string(&on.shadows).unwrap().contains("4500"));
    assert_eq!(
        on.router.as_ref().unwrap().kenari_base,
        "http://127.0.0.1:4500"
    );
    for plan in [&on, &launch_with(&w, &Kimi, false, &[]).unwrap()] {
        assert!(set_at(plan, "/providers/kenari")
            .unwrap()
            .get("custom_headers")
            .is_none());
    }
}

#[test]
fn model_aliases_with_slashes_and_colons_are_one_pointer_segment() {
    let w = with_model(world("rich"), "agnes-2-0-flash:free");
    let plan = launch(&w);
    assert_eq!(
        set_at(&plan, "/default_model"),
        Some(json!("kenari/agnes-2-0-flash:free"))
    );
    let model = set_at(&plan, "/models/kenari~1agnes-2-0-flash:free").unwrap();
    assert_eq!(model["model"], "agnes-2-0-flash:free");
}

#[test]
fn effort_sets_the_global_thinking_effort_and_none_turns_thinking_off() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(Effort("max".into()));
    let plan = launch(&w);
    assert_eq!(set_at(&plan, "/thinking/effort"), Some(json!("max")));
    // A positive effort also turns thinking on: Kimi reads `enabled = false` before it
    // looks at the effort (R71).
    assert_eq!(set_at(&plan, "/thinking/enabled"), Some(json!(true)));
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);

    w.choices.effort = Some(Effort("none".into()));
    let plan = launch(&w);
    assert_eq!(set_at(&plan, "/thinking/enabled"), Some(json!(false)));
    assert_eq!(set_at(&plan, "/thinking/effort"), None);
}

#[test]
fn an_effort_the_model_lacks_or_kimi_does_not_know_is_warned_about() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(Effort("minimal".into()));
    let plan = launch(&w);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("takes low, medium, high, xhigh, max"),
        "{text}"
    );
    // Withheld, not written: Kimi would reject or ignore a level outside its set (R71).
    assert_eq!(set_at(&plan, "/thinking/effort"), None);
    assert_eq!(set_at(&plan, "/thinking/enabled"), None);

    // A level Kimi knows but this model does not advertise: the gateway adjusts it.
    let mut w = with_model(world("live"), "claude-sonnet-4-6");
    w.choices.effort = Some(Effort("xhigh".into()));
    let text = all_notice_text(&launch(&w));
    assert!(
        text.contains("claude-sonnet-4-6 does not advertise xhigh"),
        "{text}"
    );
}

#[test]
fn with_no_model_chosen_kimi_keeps_its_default_and_says_so() {
    let plan = launch(&world("rich"));
    assert_eq!(set_at(&plan, "/default_model"), None);
    assert!(all_notice_text(&plan).contains("no Kenari model chosen"));
    assert!(set_at(&plan, "/models/kenari~1claude-fable-5").is_some());
}

#[test]
fn passthrough_arguments_are_kept_in_order() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch_with(&w, &Kimi, true, &["-p", "hello", "-m", "mine"]).unwrap();
    assert_eq!(render_args(&plan), ["-p", "hello", "-m", "mine"]);
}

#[test]
fn a_toolless_chosen_model_is_warned_about_and_still_rendered() {
    let w = with_model(world("rich"), "legacy-chat-1");
    let plan = launch(&w);
    assert!(notice_texts(&plan, NoticeLevel::Warning)[0].contains("unable to call tools"));
    let model = set_at(&plan, "/models/kenari~1legacy-chat-1").unwrap();
    assert!(model.get("capabilities").is_none(), "{model}");
}

#[test]
fn nothing_to_render_is_an_error_with_the_remedy() {
    let err = launch_with(&World::new(catalog("empty")), &Kimi, true, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("no Kenari model is available for Kimi Code"),
        "{err}"
    );
}

// ---- the renderer, cell by cell ----

#[test]
fn an_anthropic_reasoning_model_over_messages() {
    let fable = render(
        json!({
            "id": "claude-fable-5", "name": "Claude Fable 5", "owned_by": "anthropic",
            "context": 1_000_000, "max_output": 128_000,
            "input": ["text", "image", "pdf", "file"],
            "reasoning": {"supported": true, "efforts": ["low", "medium", "high", "xhigh", "max"], "toggle": false, "default": "high"},
        }),
        Protocol::AnthropicMessages,
    );
    assert_eq!(
        fable,
        json!({
            "provider": "kenari-anthropic",
            "model": "claude-fable-5",
            "max_context_size": 1_000_000,
            "max_output_size": 128_000,
            "display_name": "Claude Fable 5",
            "capabilities": ["image_in", "always_thinking", "tool_use"],
            "support_efforts": ["low", "medium", "high", "xhigh", "max"],
            "default_effort": "high",
        })
    );
}

#[test]
fn a_model_the_gateway_says_nothing_about_gets_kimis_required_fields_only() {
    assert_eq!(
        render(json!({"id": "glm-5-2"}), Protocol::OpenAiChat),
        json!({
            "provider": "kenari",
            "model": "glm-5-2",
            "max_context_size": 131_072,
            "capabilities": ["tool_use"],
        })
    );
}

#[test]
fn none_is_the_off_value_and_not_a_selectable_level() {
    let m = render(
        json!({"id": "m", "reasoning": {"supported": true, "efforts": ["none", "low", "high"], "default": "none"}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["support_efforts"], json!(["low", "high"]));
    assert_eq!(m["off_effort"], "none");
    assert!(
        m.get("default_effort").is_none(),
        "none is not a default effort: {m}"
    );
    assert_eq!(m["capabilities"], json!(["thinking", "tool_use"]));
}

#[test]
fn a_toggle_or_an_unknown_toggle_is_plain_thinking() {
    for reasoning in [
        json!({"toggle": true, "efforts": ["low", "high"]}),
        json!({"efforts": ["low", "high"]}),
        json!({"supported": true}),
    ] {
        let m = render(
            json!({"id": "m", "reasoning": reasoning}),
            Protocol::OpenAiChat,
        );
        assert_eq!(
            m["capabilities"],
            json!(["thinking", "tool_use"]),
            "{reasoning}"
        );
    }
}

#[test]
fn a_toggle_with_no_levels_is_thinking_without_efforts() {
    let m = render(
        json!({"id": "m", "reasoning": {"toggle": true}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["capabilities"], json!(["thinking", "tool_use"]));
    assert!(m.get("support_efforts").is_none());
}

#[test]
fn a_published_empty_level_list_is_a_model_that_does_not_think() {
    let m = render(
        json!({"id": "m", "reasoning": {"efforts": []}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["capabilities"], json!(["tool_use"]));
    assert!(m.get("support_efforts").is_none());
}

#[test]
fn input_modalities_map_to_capabilities_and_documents_have_none() {
    let m = render(
        json!({"id": "m", "input": ["text", "image", "video", "audio", "pdf", "file"]}),
        Protocol::OpenAiChat,
    );
    assert_eq!(
        m["capabilities"],
        json!(["image_in", "video_in", "audio_in", "tool_use"])
    );
    let text_only = render(
        json!({"id": "m", "input": ["text", "file"]}),
        Protocol::OpenAiChat,
    );
    assert_eq!(text_only["capabilities"], json!(["tool_use"]));
}

#[test]
fn tool_use_is_withheld_only_when_the_gateway_says_no() {
    let no = render(json!({"id": "m", "tool_call": false}), Protocol::OpenAiChat);
    assert!(no.get("capabilities").is_none(), "{no}");
    let yes = render(json!({"id": "m", "tool_call": true}), Protocol::OpenAiChat);
    assert_eq!(yes["capabilities"], json!(["tool_use"]));
}

#[test]
fn a_zero_window_is_not_a_window() {
    let m = render(
        json!({"id": "m", "context": 0, "max_output": 0}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["max_context_size"], 131_072);
    assert!(m.get("max_output_size").is_none());
}

#[test]
fn adaptive_thinking_is_left_to_kimi_which_reads_it_from_the_model_id() {
    for protocol in [Protocol::AnthropicMessages, Protocol::OpenAiChat] {
        let m = render(
            json!({"id": "claude-x", "reasoning": {"supported": true, "efforts": ["low", "max"]}}),
            protocol,
        );
        assert!(m.get("adaptive_thinking").is_none(), "{m}");
    }
}

// ---- merging into the user's file ----

const USER_CONFIG: &str = r#"# my kimi config
default_model = "kimi-code/k3"
telemetry = false

[providers."managed:kimi-code"]
type = "kimi"
base_url = "https://api.kimi.com/coding/v1"
api_key = ""

[providers.kenari]
type = "openai"
base_url = "https://old.example/v1"
api_key = "plain-text-key-from-before"

[models."kimi-code/k3"]
provider = "managed:kimi-code"
model = "k3"
max_context_size = 1048576

[thinking]
enabled = true
keep = "all"
"#;

#[test]
fn the_merged_config_keeps_the_users_tables_and_replaces_only_kenaris() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w);
    let text = merged(&plan, "config.toml", USER_CONFIG);
    assert!(!text.contains("plain-text-key-from-before"), "{text}");
    assert!(!text.contains("old.example"));
    assert!(!text.contains("kn-"));
    let doc: Value = kenari_edit::parse(Format::Toml, &text).unwrap();
    assert_eq!(doc["default_model"], "kenari/claude-fable-5");
    assert_eq!(doc["telemetry"], false);
    assert_eq!(doc["providers"]["managed:kimi-code"]["type"], "kimi");
    assert_eq!(doc["models"]["kimi-code/k3"]["model"], "k3");
    // The user's [thinking] keys stay, ours are added.
    assert_eq!(doc["thinking"]["keep"], "all");
    assert_eq!(doc["thinking"]["effort"], "high");
    // The api_key the user had is gone with the table it was in: api_key and
    // api_key_env are mutually exclusive in Kimi.
    assert_eq!(
        doc["providers"]["kenari"]["api_key_env"],
        crate::testkit::TEST_KEY_ENV
    );
    assert!(doc["providers"]["kenari"].get("api_key").is_none());
    // Created when the user has no file at all.
    let fresh = kenari_edit::parse(Format::Toml, &merged(&plan, "config.toml", "")).unwrap();
    assert_eq!(fresh["providers"].as_object().unwrap().len(), 2);
}

#[test]
fn snapshot_merged_config_toml_on_the_rich_catalog() {
    let w = with_model(world("rich"), "claude-fable-5");
    insta::assert_snapshot!(merged(&launch(&w), "config.toml", USER_CONFIG));
}

// ---- plan snapshots over the shared catalogs ----

#[test]
fn snapshot_rich_catalog_with_a_chosen_model() {
    insta::assert_json_snapshot!(launch(&with_model(world("rich"), "claude-fable-5")));
}

#[test]
fn snapshot_rich_catalog_with_an_effort_and_passthrough_arguments() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(Effort("high".into()));
    insta::assert_json_snapshot!(launch_with(&w, &Kimi, true, &["-p", "hi"]).unwrap());
}

#[test]
fn snapshot_sparse_catalog_selected_by_id() {
    let w = with_model(
        with_ids(world("sparse"), &["glm-5-2", "mystery"]),
        "glm-5-2",
    );
    insta::assert_json_snapshot!(launch(&w));
}

#[test]
fn snapshot_live_catalog_agentic_without_a_chosen_model() {
    let plan = launch(&world("live"));
    assert_key_discipline(&plan);
    insta::assert_json_snapshot!(plan);
}

#[test]
fn snapshot_merged_live_catalog_config_toml_attribution_off() {
    let w = with_model(world("live"), "claude-opus-5");
    let plan = launch_with(&w, &Kimi, false, &[]).unwrap();
    insta::assert_snapshot!(merged(&plan, "config.toml", ""));
}

#[test]
fn every_live_model_renders_with_kimis_required_fields() {
    let w = with_model(world("live"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    let models: Vec<(String, Value)> = edits(&plan)
        .into_iter()
        .filter_map(|e| match e {
            Edit::Set { pointer, value } if pointer.starts_with("/models/") => {
                Some((pointer, value))
            }
            _ => None,
        })
        .collect();
    assert!(models.len() > 40, "{}", models.len());
    for (pointer, m) in &models {
        assert!(m["max_context_size"].as_u64().unwrap() >= 1, "{pointer}");
        assert!(
            m["provider"].is_string() && m["model"].is_string(),
            "{pointer}"
        );
        let alias = pointer.strip_prefix("/models/").unwrap().replace("~1", "/");
        assert_eq!(alias, format!("kenari/{}", m["model"].as_str().unwrap()));
        if let Some(caps) = m.get("capabilities") {
            for c in caps.as_array().unwrap() {
                assert!(
                    [
                        "image_in",
                        "video_in",
                        "audio_in",
                        "thinking",
                        "always_thinking",
                        "tool_use"
                    ]
                    .contains(&c.as_str().unwrap()),
                    "{pointer}: {c}"
                );
            }
        }
    }
}

// ---- guide ----

#[test]
fn the_guide_uses_the_gateways_urls_and_names_the_variable_never_a_key() {
    let mut w = world("rich");
    w.gateway = Gateway::parse("http://127.0.0.1:4500", true).unwrap();
    let guide = Kimi.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("http://127.0.0.1:4500/v1"), "{text}");
    assert!(
        text.contains("base_url = \"http://127.0.0.1:4500\""),
        "{text}"
    );
    assert!(text.contains("KENARI_API_KEY"));
    assert_eq!(
        kenari_core::redact::redact(&text),
        text,
        "a key-shaped string is in the guide"
    );
    assert!(
        text.contains("kimi provider add https://kenari.id/.well-known/models.dev.json"),
        "{text}"
    );
    assert!(text.contains("KIMI_MODEL_NAME="), "{text}");
    assert!(text.contains("api_key_env"), "{text}");
    assert!(!guide.links.is_empty());
}

// ---- inherited state that would beat the plan (R71) ----

#[test]
fn the_kimi_model_environment_family_is_removed_from_the_child_with_a_notice() {
    let w = with_model(world("rich"), "claude-fable-5")
        .env("KIMI_MODEL_NAME", "kimi-k3")
        .env("KIMI_MODEL_API_KEY", "sk-theirs")
        .env("KIMI_MODEL_BASE_URL", "https://api.kimi.com/coding/v1")
        .env("KIMI_MODEL_TEMPERATURE", "0.3")
        // Not the family: another variable of Kimi's, and one that merely looks alike.
        .env("KIMI_API_KEY", "sk-other")
        .env("KIMI_CODE_HOME", "/data/kimi")
        .env("MY_KIMI_MODEL_NAME", "x");
    let plan = launch(&w);
    assert_eq!(
        plan.env_remove,
        [
            "KIMI_MODEL_API_KEY",
            "KIMI_MODEL_BASE_URL",
            "KIMI_MODEL_NAME",
            "KIMI_MODEL_TEMPERATURE"
        ]
    );
    let env = w.resolved_env(&plan);
    assert!(!env.keys().any(|k| k.starts_with("KIMI_MODEL_")), "{env:?}");
    assert_eq!(env["KIMI_API_KEY"], "sk-other");
    assert_eq!(env["MY_KIMI_MODEL_NAME"], "x");
    let text = all_notice_text(&plan);
    assert!(
        text.contains("ignoring KIMI_MODEL_API_KEY, KIMI_MODEL_BASE_URL, KIMI_MODEL_NAME and KIMI_MODEL_TEMPERATURE from your environment"),
        "{text}"
    );
    // Never the values.
    assert!(!text.contains("sk-theirs"), "{text}");
}

#[test]
fn without_a_chosen_model_the_users_own_kimi_environment_model_is_left_alone() {
    let w = world("rich").env("KIMI_MODEL_NAME", "kimi-k3");
    let plan = launch(&w);
    assert!(plan.env_remove.is_empty(), "{:?}", plan.env_remove);
}

#[test]
fn an_empty_kimi_model_variable_is_not_reported() {
    let w = with_model(world("rich"), "claude-fable-5").env("KIMI_MODEL_NAME", "");
    assert!(launch(&w).env_remove.is_empty());
}

#[test]
fn a_positive_effort_turns_thinking_on_over_a_file_that_turned_it_off() {
    let user = "[thinking]\nenabled = false\nkeep = \"all\"\n";
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(Effort("high".into()));
    let doc = kenari_edit::parse(Format::Toml, &merged(&launch(&w), "config.toml", user)).unwrap();
    assert_eq!(doc["thinking"]["enabled"], true);
    assert_eq!(doc["thinking"]["effort"], "high");
    assert_eq!(doc["thinking"]["keep"], "all");

    // And none still turns it off over a file that had it on.
    w.choices.effort = Some(Effort("none".into()));
    let doc = kenari_edit::parse(
        Format::Toml,
        &merged(&launch(&w), "config.toml", "[thinking]\nenabled = true\n"),
    )
    .unwrap();
    assert_eq!(doc["thinking"]["enabled"], false);
}

#[test]
fn an_effort_outside_kimis_documented_set_is_withheld_whatever_the_model_advertises() {
    // `minimal` is a level the gateway publishes for some models, and Kimi has no such level.
    let mut w = with_model(world("live"), "claude-sonnet-4-6");
    w.choices.effort = Some(Effort("minimal".into()));
    let plan = launch(&w);
    assert_eq!(set_at(&plan, "/thinking/effort"), None);
    assert_eq!(set_at(&plan, "/thinking/enabled"), None);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("takes low, medium, high, xhigh, max"),
        "{text}"
    );
    assert!(text.contains("\"minimal\""), "{text}");
}

#[test]
fn a_model_that_does_not_reason_is_sent_no_effort_and_no_thinking_switch() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    // The shared tri-state: a published empty level list is a model that does not think.
    let model = w
        .catalog
        .iter_mut()
        .find(|m| m.id == "claude-fable-5")
        .unwrap();
    model.reasoning.efforts = Some(Vec::new());
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w);
    assert_eq!(set_at(&plan, "/thinking/effort"), None);
    assert_eq!(set_at(&plan, "/thinking/enabled"), None);
    assert!(all_notice_text(&plan).contains("advertises no reasoning levels"));
}
