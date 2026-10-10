//! Pi: plan structure, the `ModelSpec` renderer cell by cell, and plan snapshots over
//! the shared catalog fixtures. The real binary is exercised by hand, see
//! `docs/smoke/pi.md`.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{ModelSpec, Preset, Protocol};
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
    w.detection.version = Some("1.0.4".parse().unwrap());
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
    launch_with(w, &Pi, true, &[]).expect("a valid launch")
}

fn render(model: Value, protocol: Protocol) -> Value {
    render_model(&spec(model), protocol)
}

/// The `models` array of the plan's provider.
fn provider_of(plan: &LaunchPlan) -> Value {
    let ShadowContent::Merge { edits, .. } = &plan.shadows.first().unwrap().files[0].content else {
        panic!("models.json is merged");
    };
    match &edits[0] {
        Edit::Set { pointer, value } => {
            assert_eq!(pointer, "/providers/kenari");
            value.clone()
        }
        other => panic!("{other:?}"),
    }
}

// ---- detection ----

#[test]
fn detection_finds_the_binary_and_reads_the_bare_version() {
    let probe = FakeProbe::new()
        .with_binary("pi")
        .with_output("pi", "--version", "1.0.4\n");
    let detection = Pi.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "1.0.4");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.pi/agent/models.json"),
            PathBuf::from("/home/u/.pi/agent/settings.json"),
            PathBuf::from("/home/u/.pi/agent/auth.json"),
        ]
    );
    // Only the binary and its version are asked for, at either depth.
    assert_eq!(
        probe.asked.borrow().as_slice(),
        ["which pi", "run pi --version"]
    );
}

#[test]
fn detection_without_pi_reports_not_installed_and_runs_nothing() {
    let probe = FakeProbe::new();
    let detection = Pi.detect(&probe, Depth::Full);
    assert!(!detection.installed);
    assert_eq!(probe.asked.borrow().as_slice(), ["which pi"]);
}

#[test]
fn the_agent_dir_override_moves_the_config_paths_and_expands_a_tilde() {
    let probe = FakeProbe::new().with_env("PI_CODING_AGENT_DIR", "~/agents/work");
    let detection = Pi.detect(&probe, Depth::Full);
    assert_eq!(
        detection.config_paths[0],
        PathBuf::from("/home/u/agents/work/models.json")
    );
}

#[test]
fn a_version_outside_the_range_is_outside_it() {
    let range = Pi.tested().unwrap();
    assert!(range.matches(&"1.0.4".parse().unwrap()));
    assert!(range.matches(&"1.0.9".parse().unwrap()));
    // M5-8: 1.1.0 passed the canary of 2026-10-10, so the range runs to its next minor.
    assert!(range.matches(&"1.1.0".parse().unwrap()));
    assert!(!range.matches(&"1.2.0".parse().unwrap()));
    assert!(!range.matches(&"0.73.1".parse().unwrap()));
}

#[test]
fn pi_is_a_launch_only_harness() {
    assert!(Pi.strategies(None).iter().all(|s| s.is_launch()));
    assert!(Pi.strategies(None).contains(&Strategy::Router));
    assert!(Pi.strategies(None).contains(&Strategy::ShadowHome));
    assert!(Pi
        .install(&kenari_plan::InstallCx {
            shared: world("rich").shared(),
            detection: &Detection::default(),
            placement: kenari_plan::KeyPlacement::Paste,
        })
        .is_err());
}

// ---- plan structure ----

#[test]
fn the_plan_points_pi_at_a_shadow_of_its_agent_dir_and_passes_the_stand_in_by_name() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    assert_eq!(
        plan.env_set,
        [
            (crate::testkit::TEST_KEY_ENV.to_string(), EnvValue::StandIn),
            (
                "PI_CODING_AGENT_DIR".to_string(),
                EnvValue::ShadowPath(ShadowId("home"))
            ),
        ]
    );
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(shadow.real, PathBuf::from("/home/u/.pi/agent"));
    assert_eq!(shadow.files.len(), 2);
    assert_eq!(shadow.files[0].rel, PathBuf::from("models.json"));
    assert_eq!(shadow.files[1].rel, PathBuf::from("auth.json"));
    assert!(plan.temp_files.is_empty());
    assert!(plan.router.is_some());
    assert_eq!(
        render_args(&plan),
        ["--provider", "kenari", "--model", "claude-fable-5"]
    );
}

#[test]
fn the_real_agent_dir_follows_the_users_override() {
    let w = with_model(world("rich"), "claude-fable-5").env("PI_CODING_AGENT_DIR", "~/agents/work");
    assert_eq!(
        launch(&w).shadows.remove(0).real,
        PathBuf::from("/home/u/agents/work")
    );
    let w = with_model(world("rich"), "claude-fable-5").env("PI_CODING_AGENT_DIR", "/srv/pi");
    assert_eq!(launch(&w).shadows.remove(0).real, PathBuf::from("/srv/pi"));
}

#[test]
fn the_apikey_is_an_env_reference_never_the_key() {
    let plan = launch(&with_model(world("rich"), "claude-fable-5"));
    let provider = provider_of(&plan);
    assert_eq!(
        provider["apiKey"],
        format!("${}", crate::testkit::TEST_KEY_ENV)
    );
    assert_eq!(provider["baseUrl"], "{{kenari:router-url}}/v1");
    assert_eq!(provider["api"], "openai-completions");
}

#[test]
fn passthrough_arguments_come_after_the_flags_so_the_persons_own_win() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch_with(&w, &Pi, true, &["-p", "hello", "--thinking", "low"]).unwrap();
    assert_eq!(
        render_args(&plan),
        [
            "--provider",
            "kenari",
            "--model",
            "claude-fable-5",
            "-p",
            "hello",
            "--thinking",
            "low"
        ]
    );
}

#[test]
fn a_gateway_override_is_the_routers_and_every_base_url_is_the_router() {
    // R90: the gateway is whatever the router forwards to; the file names only the router.
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.gateway = Gateway::parse("http://127.0.0.1:4500", true).unwrap();
    let plan = launch(&w);
    let provider = provider_of(&plan);
    assert_eq!(provider["baseUrl"], "{{kenari:router-url}}/v1");
    let fable = &provider["models"][0];
    assert_eq!(fable["baseUrl"], "{{kenari:router-url}}");
    assert_eq!(fable["api"], "anthropic-messages");
    assert!(!provider.to_string().contains("4500"));
    assert_eq!(
        plan.router.as_ref().unwrap().kenari_base,
        "http://127.0.0.1:4500"
    );
}

#[test]
fn the_router_adds_attribution_so_the_provider_has_no_headers() {
    // R90 item 3: the router adds `X-Kenari-Client` (the CLI hands it
    // `attribution_headers("pi", ..)`), so the provider carries none, on or off.
    let w = with_model(world("rich"), "claude-fable-5");
    let on = provider_of(&launch(&w));
    assert!(on.get("headers").is_none(), "{on}");
    let off = provider_of(&launch_with(&w, &Pi, false, &[]).unwrap());
    assert!(off.get("headers").is_none(), "{off}");
    assert_eq!(
        w.shared().attribution_headers("pi", &w.detection),
        [(
            "X-Kenari-Client".to_string(),
            "kenari/0.1.0 pi/1.0.4".to_string()
        )]
    );
    // Without a detected version the header still names the harness.
    let mut bare = with_model(world("rich"), "claude-fable-5");
    bare.detection.version = None;
    assert_eq!(
        bare.shared().attribution_headers("pi", &bare.detection)[0].1,
        "kenari/0.1.0 pi"
    );
}

#[test]
fn effort_becomes_pis_thinking_flag_and_none_is_off() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(kenari_core::Effort("max".into()));
    let plan = launch(&w);
    assert_eq!(
        &render_args(&plan)[4..],
        ["--thinking", "max"],
        "{:?}",
        render_args(&plan)
    );
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);

    w.choices.effort = Some(kenari_core::Effort("none".into()));
    assert_eq!(&render_args(&launch(&w))[4..], ["--thinking", "off"]);
}

#[test]
fn an_effort_the_model_does_not_advertise_is_warned_about_not_dropped() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(kenari_core::Effort("minimal".into()));
    let plan = launch(&w);
    assert_eq!(&render_args(&plan)[4..], ["--thinking", "minimal"]);
    assert!(
        notice_texts(&plan, NoticeLevel::Warning)[0]
            .contains("claude-fable-5 does not advertise minimal"),
        "{:?}",
        plan.notices
    );
}

#[test]
fn an_effort_pi_has_no_level_for_is_reported_and_not_passed() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(kenari_core::Effort("turbo".into()));
    let plan = launch(&w);
    assert_eq!(render_args(&plan).len(), 4, "{:?}", render_args(&plan));
    assert!(all_notice_text(&plan).contains("no thinking level \"turbo\""));
}

#[test]
fn with_no_model_chosen_pi_keeps_its_default_and_says_so() {
    let mut w = world("rich");
    w.choices.effort = Some(kenari_core::Effort("high".into()));
    let plan = launch(&w);
    assert!(render_args(&plan).is_empty());
    let text = all_notice_text(&plan);
    assert!(text.contains("no Kenari model chosen"), "{text}");
    assert!(
        text.contains("effort setting applies to a chosen Kenari model"),
        "{text}"
    );
    // The provider is still there for /model.
    assert!(provider_of(&plan)["models"].as_array().unwrap().len() >= 2);
}

#[test]
fn a_chosen_model_outside_the_preset_is_still_rendered_and_a_toolless_one_is_warned_about() {
    // `legacy-chat-1` has tool_call = false, so the agentic preset leaves it out.
    let w = with_model(world("rich"), "legacy-chat-1");
    let plan = launch(&w);
    let ids: Vec<String> = provider_of(&plan)["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ids,
        ["claude-fable-5", "agnes-2-0-flash:free", "legacy-chat-1"]
    );
    assert!(all_notice_text(&plan).contains("legacy-chat-1 as unable to call tools"));
}

#[test]
fn nothing_to_render_is_an_error_with_the_remedy() {
    let err = launch_err(&World::new(catalog("empty")));
    assert!(err.contains("no Kenari model is available for Pi"), "{err}");
    assert!(err.contains("kenari models"), "{err}");
    // The bare catalog has no `endpoints`, so no model is a chat model and no preset
    // keeps one.
    let err = launch_err(&world("bare"));
    assert!(err.contains("no Kenari model is available for Pi"), "{err}");
}

#[test]
fn a_model_the_catalog_lacks_is_refused_not_dropped() {
    let err = launch_err(&with_model(world("rich"), "nope"));
    assert!(
        err.contains("model `nope` is not in Kenari's catalog"),
        "{err}"
    );
}

fn launch_err(w: &World) -> String {
    launch_with(w, &Pi, true, &[]).unwrap_err().to_string()
}

// ---- the renderer, cell by cell ----

#[test]
fn an_anthropic_model_over_messages_gets_the_root_url_adaptive_thinking_and_its_levels() {
    let fable = render(
        json!({
            "id": "claude-fable-5", "name": "Claude Fable 5", "owned_by": "anthropic",
            "context": 1_000_000, "max_output": 128_000,
            "input": ["text", "image", "pdf", "file"],
            "reasoning": {"supported": true, "efforts": ["low", "medium", "high", "xhigh", "max"], "toggle": false},
            "protocols": ["anthropic-messages", "open-ai-chat"],
        }),
        Protocol::AnthropicMessages,
    );
    assert_eq!(
        fable,
        json!({
            "id": "claude-fable-5",
            "name": "Claude Fable 5",
            "api": "anthropic-messages",
            "baseUrl": "{{kenari:router-url}}",
            "reasoning": true,
            "thinkingLevelMap": {"off": null, "minimal": null, "xhigh": "xhigh", "max": "max"},
            "input": ["text", "image"],
            "contextWindow": 1_000_000,
            "maxTokens": 128_000,
            "compat": {"forceAdaptiveThinking": true},
        })
    );
}

#[test]
fn a_model_the_gateway_says_nothing_about_gets_only_what_is_certain() {
    let sparse = render(json!({"id": "glm-5-2"}), Protocol::OpenAiChat);
    assert_eq!(
        sparse,
        json!({
            "id": "glm-5-2",
            "input": ["text"],
            "compat": {"supportsDeveloperRole": false, "supportsStore": false},
        }),
        "no reasoning, no window, no limits: Pi's own defaults apply to what is unknown"
    );
}

#[test]
fn a_published_no_is_written_as_a_no() {
    let plain = render(
        json!({"id": "m", "reasoning": {"supported": false}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(plain["reasoning"], false);
    assert!(plain.get("thinkingLevelMap").is_none());
    // An empty list of levels is "no levels", which means no reasoning here.
    let empty = render(
        json!({"id": "m", "reasoning": {"efforts": []}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(empty["reasoning"], false);
}

#[test]
fn levels_the_model_lacks_are_nulled_and_an_advertised_none_is_pis_off() {
    let m = render(
        json!({"id": "m", "reasoning": {"supported": true, "efforts": ["none", "low", "high"]}}),
        Protocol::OpenAiChat,
    );
    // Over Chat Pi sends a reasoning-off value only when `off` maps to a string (R71,
    // the review's F5), so the gateway's `none` is written out.
    assert_eq!(
        m["thinkingLevelMap"],
        json!({"off": "none", "minimal": null, "medium": null})
    );
    assert_eq!(m["reasoning"], true);
    // The same on the other two routes, where Pi reads it as "off is available".
    for protocol in [Protocol::OpenAiResponses, Protocol::AnthropicMessages] {
        let m = render(
            json!({"id": "m", "reasoning": {"supported": true, "efforts": ["none", "low", "high"]}}),
            protocol,
        );
        assert_eq!(m["thinkingLevelMap"]["off"], "none", "{protocol:?}");
    }
    // No `none` among the levels: nothing to send, so no entry (a toggle alone says Pi may
    // switch thinking off, but not with which word).
    let m = render(
        json!({"id": "m", "reasoning": {"toggle": true, "efforts": ["low", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert!(m["thinkingLevelMap"].get("off").is_none(), "{m}");
}

#[test]
fn a_toggle_keeps_off_available_and_a_missing_one_does_not_close_it() {
    let toggle = render(
        json!({"id": "m", "reasoning": {"toggle": true, "efforts": ["low", "medium", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(toggle["thinkingLevelMap"], json!({"minimal": null}));
    // The gateway said nothing about a toggle: off is not taken away.
    let unknown = render(
        json!({"id": "m", "reasoning": {"efforts": ["low", "medium", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(unknown["thinkingLevelMap"], json!({"minimal": null}));
    let locked = render(
        json!({"id": "m", "reasoning": {"toggle": false, "efforts": ["low", "medium", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(
        locked["thinkingLevelMap"],
        json!({"off": null, "minimal": null})
    );
}

#[test]
fn a_reasoning_model_with_no_published_levels_is_left_to_pis_defaults() {
    let m = render(
        json!({"id": "m", "reasoning": {"supported": true}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["reasoning"], true);
    assert!(m.get("thinkingLevelMap").is_none());
}

#[test]
fn pi_levels_xhigh_and_max_appear_only_when_advertised() {
    let m = render(
        json!({"id": "m", "reasoning": {"efforts": ["minimal", "low", "medium", "high", "xhigh"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["thinkingLevelMap"], json!({"xhigh": "xhigh"}));
}

#[test]
fn input_maps_images_only_pdf_and_file_have_no_pi_counterpart() {
    for (input, expected) in [
        (json!(["text", "file"]), json!(["text"])),
        (json!(["text", "pdf", "file"]), json!(["text"])),
        (
            json!(["text", "image", "video", "audio"]),
            json!(["text", "image"]),
        ),
        (json!(["image"]), json!(["text", "image"])),
        (json!([]), json!(["text"])),
    ] {
        let m = render(json!({"id": "m", "input": input}), Protocol::OpenAiChat);
        assert_eq!(m["input"], expected, "{input}");
    }
}

#[test]
fn a_responses_only_model_keeps_the_v1_base_and_names_its_api() {
    let m = render(
        json!({"id": "m", "protocols": ["open-ai-responses"]}),
        Protocol::OpenAiResponses,
    );
    assert_eq!(m["api"], "openai-responses");
    assert!(m.get("baseUrl").is_none(), "same base as the provider: {m}");
    assert_eq!(m["compat"], json!({"supportsDeveloperRole": false}));
}

#[test]
fn adaptive_thinking_is_forced_only_for_models_with_adaptive_only_levels() {
    for (reasoning, forced) in [
        (json!({"supported": false}), false),
        (json!({"supported": true}), false),
        (
            json!({"supported": true, "efforts": ["low", "medium", "high"]}),
            false,
        ),
        (
            json!({"supported": true, "efforts": ["low", "high", "max"]}),
            true,
        ),
        (
            json!({"supported": true, "efforts": ["high", "xhigh"]}),
            true,
        ),
    ] {
        let m = render(
            json!({"id": "claude-x", "reasoning": reasoning}),
            Protocol::AnthropicMessages,
        );
        assert_eq!(m.get("compat").is_some(), forced, "{reasoning}: {m}");
    }
}

#[test]
fn the_provider_picks_the_protocol_per_model() {
    let w = with_model(world("rich"), "claude-fable-5");
    let provider = provider_of(&launch(&w));
    let by_id = |id: &str| {
        provider["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by_id("claude-fable-5")["api"], "anthropic-messages");
    // agnes lists openai-chat (and a protocol nobody knows): Chat, the provider default.
    assert!(by_id("agnes-2-0-flash:free").get("api").is_none());
}

// ---- merging into the user's file ----

const USER_MODELS: &str = r#"{
  // my local models
  "providers": {
    "ollama": { "baseUrl": "http://localhost:11434/v1", "api": "openai-completions", "apiKey": "ollama",
                "models": [ { "id": "qwen2.5-coder:7b" } ], },
    "kenari": { "baseUrl": "https://old.example/v1", "api": "openai-completions", "apiKey": "x", "models": [] }
  }
}"#;

#[test]
fn the_merged_models_json_keeps_the_users_providers_and_replaces_only_kenari() {
    let w = with_model(world("rich"), "agnes-2-0-flash:free");
    let plan = launch(&w);
    let text = merged(&plan, "models.json", USER_MODELS);
    let doc: Value = serde_json::from_str(&text).expect("the merged file is plain JSON");
    assert_eq!(
        doc["providers"]["ollama"]["models"][0]["id"],
        "qwen2.5-coder:7b"
    );
    assert_eq!(
        doc["providers"]["kenari"]["baseUrl"],
        "{{kenari:router-url}}/v1"
    );
    assert_eq!(
        doc["providers"]["kenari"]["apiKey"],
        format!("${}", crate::testkit::TEST_KEY_ENV)
    );
    assert!(!text.contains("old.example"));
    assert!(!text.contains("kn-"));
    // Created when the user has no file at all.
    let fresh: Value = serde_json::from_str(&merged(&plan, "models.json", "")).unwrap();
    assert_eq!(fresh["providers"].as_object().unwrap().len(), 1);
}

#[test]
fn snapshot_merged_models_json_on_the_rich_catalog() {
    let w = with_model(world("rich"), "claude-fable-5");
    insta::assert_snapshot!(merged(&launch(&w), "models.json", USER_MODELS));
}

// ---- plan snapshots over the shared catalogs ----

#[test]
fn snapshot_rich_catalog_with_a_chosen_model() {
    insta::assert_json_snapshot!(launch(&with_model(world("rich"), "claude-fable-5")));
}

#[test]
fn snapshot_rich_catalog_with_an_effort_and_passthrough_arguments() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(kenari_core::Effort("high".into()));
    insta::assert_json_snapshot!(launch_with(&w, &Pi, true, &["-p", "hi", "--no-session"]).unwrap());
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
fn snapshot_live_catalog_with_a_colon_in_the_model_id_and_attribution_off() {
    let w = with_model(world("live"), "agnes-2-0-flash:free");
    let plan = launch_with(&w, &Pi, false, &[]).unwrap();
    assert_eq!(&render_args(&plan)[3], "agnes-2-0-flash:free");
    insta::assert_json_snapshot!(plan);
}

#[test]
fn every_live_model_renders_and_none_leaks_a_key_shape() {
    let w = with_model(world("live"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    let provider = provider_of(&plan);
    let models = provider["models"].as_array().unwrap();
    assert!(models.len() > 40, "{}", models.len());
    for m in models {
        assert!(m["id"].is_string());
        assert!(m["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i == "text" || i == "image"));
        // Every level Pi is told about is a Pi level.
        if let Some(map) = m.get("thinkingLevelMap") {
            for (level, value) in map.as_object().unwrap() {
                assert!(PI_LEVELS.contains(&level.as_str()), "{level}");
                assert!(value.is_null() || value.is_string());
            }
        }
    }
}

// ---- guide ----

#[test]
fn the_guide_uses_the_gateways_urls_and_names_the_variable_never_a_key() {
    let mut w = world("rich");
    w.gateway = Gateway::parse("http://127.0.0.1:4500", true).unwrap();
    let guide = Pi.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("http://127.0.0.1:4500/v1"), "{text}");
    assert!(
        text.contains("\"baseUrl\": \"http://127.0.0.1:4500\""),
        "{text}"
    );
    assert!(text.contains("KENARI_API_KEY"));
    assert_eq!(
        kenari_core::redact::redact(&text),
        text,
        "a key-shaped string is in the guide"
    );
    assert!(text.contains("\"api\": \"anthropic-messages\""), "{text}");
    assert!(!guide.links.is_empty());
}

// ---- inherited state that would beat the plan (R71, R64) ----

const USER_AUTH: &str = r#"{
  "anthropic": { "type": "oauth", "refresh": "r-1", "access": "a-1", "expires": 1 },
  "kenari": { "type": "api_key", "key": "kn-staleXXXXXXXXXXXXXXXXXXXX" },
  "openrouter": { "type": "api_key", "key": "sk-or-1" }
}"#;

#[test]
fn the_plan_declares_pis_own_lock_on_auth_json() {
    // Pi's auth-storage takes `proper-lockfile` (realpath off) around every
    // read-modify-write of auth.json: the directory `auth.json.lock`, stale after 30 s
    // when held by an async writer. A write-back that does not take it can overwrite a
    // login Pi saves in another terminal between kenari's check and its rename (R75).
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_eq!(
        plan.native_locks,
        [kenari_plan::NativeLock {
            shadow: kenari_plan::ShadowId("home"),
            rel: PathBuf::from("auth.json"),
            convention: kenari_plan::LockConvention::ProperLockfile {
                stale_ms: 30_000,
                wait_ms: 10_000,
            },
        }]
    );
    assert!(plan.shadow_spec(plan.native_locks[0].shadow).is_some());
}

#[test]
fn the_shadow_owns_auth_json_and_drops_a_stored_kenari_credential_only() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    // models.json stays first: it is the file the rest of the module reads back.
    let rels: Vec<_> = plan.shadows[0]
        .files
        .iter()
        .map(|f| f.rel.clone())
        .collect();
    assert_eq!(
        rels,
        [PathBuf::from("models.json"), PathBuf::from("auth.json")]
    );
    let file = &plan.shadows[0].files[1];
    let ShadowContent::Merge { format, edits } = &file.content else {
        panic!("auth.json is merged");
    };
    assert_eq!(*format, Format::Json);
    assert_eq!(
        edits,
        &[Edit::Remove {
            pointer: "/kenari".into()
        }]
    );
    let text = merged(&plan, "auth.json", USER_AUTH);
    assert!(!text.contains("kn-stale"), "{text}");
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert!(doc.get("kenari").is_none());
    assert_eq!(doc["anthropic"]["refresh"], "r-1");
    assert_eq!(doc["openrouter"]["key"], "sk-or-1");
    // No real file: the merge starts from nothing.
    let fresh: Value = serde_json::from_str(&merged(&plan, "auth.json", "")).unwrap();
    assert_eq!(fresh, json!({}));
}

#[test]
fn a_model_id_pi_would_split_at_its_last_colon_is_refused_by_name() {
    // Pi reads `--model id:high` as the model `id` at thinking level `high`.
    for level in PI_LEVELS {
        let mut w = World::new(vec![crate::testkit::model(
            &format!("some-model:{level}"),
            None,
        )]);
        w.choices.model = Some(format!("some-model:{level}"));
        let err = launch_err(&w);
        assert!(
            err.contains(&format!("some-model:{level}"))
                && err.contains("Pi would read")
                && err.contains(&format!("thinking level \"{level}\"")),
            "{err}"
        );
    }
    // A colon that is not followed by one of Pi's levels is part of the id, as in the live
    // catalog's `agnes-2-0-flash:free`, and so is a level that is not the last segment.
    for id in ["agnes-2-0-flash:free", "m:high:free", "m-high", "m:HIGH"] {
        let mut w = World::new(vec![crate::testkit::model(id, None)]);
        w.choices.model = Some(id.to_string());
        assert!(launch_with(&w, &Pi, true, &[]).is_ok(), "{id}");
    }
}

#[test]
fn a_listed_model_with_such_an_id_is_not_a_reason_to_refuse_a_launch_that_does_not_pick_it() {
    let mut w = World::new(vec![
        crate::testkit::model("fine", None),
        crate::testkit::model("odd:high", None),
    ]);
    w.choices.model = Some("fine".into());
    assert!(launch_with(&w, &Pi, true, &[]).is_ok());
    w.choices.model = None;
    assert!(launch_with(&w, &Pi, true, &[]).is_ok());
}
