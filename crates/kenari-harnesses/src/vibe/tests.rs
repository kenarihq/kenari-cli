//! Mistral Vibe: plan structure, the `ModelSpec` renderer cell by cell, and plan
//! snapshots over the shared catalog fixtures. The real binary is exercised by hand, see
//! `docs/smoke/vibe.md`.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, ModelSpec, Preset, Protocol};
use kenari_plan::{Depth, EnvValue, Format, Harness, ShadowContent};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::{assert_key_discipline, launch_with, merged};
use crate::testkit::{all_notice_text, catalog, render_args, FakeProbe, World};

fn spec(value: Value) -> ModelSpec {
    serde_json::from_value(value).expect("a model")
}

fn world(name: &str) -> World {
    let mut w = World::new(catalog(name));
    w.detection.version = Some("2.26.0".parse().unwrap());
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
    launch_with(w, &Vibe, true, &[]).expect("a valid launch")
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

/// The entry the plan upserts into `pointer` whose `key` field is `id`.
fn upserted(plan: &LaunchPlan, pointer: &str, key: &str, id: &str) -> Option<Value> {
    edits(plan).into_iter().find_map(|e| match e {
        Edit::Upsert {
            pointer: p, value, ..
        } if p == pointer && value[key] == id => Some(value),
        _ => None,
    })
}

// ---- detection ----

#[test]
fn detection_reads_the_version_out_of_the_banner() {
    let probe =
        FakeProbe::new()
            .with_binary("vibe")
            .with_output("vibe", "--version", "vibe 2.26.0\n");
    let detection = Vibe.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "2.26.0");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.vibe/config.toml"),
            PathBuf::from("/home/u/.vibe/.env"),
        ]
    );
    assert_eq!(
        probe.asked.borrow().as_slice(),
        ["which vibe", "run vibe --version"]
    );
}

#[test]
fn the_home_override_moves_the_config_paths_and_expands_a_tilde() {
    let probe = FakeProbe::new().with_env("VIBE_HOME", "~/vibe-work");
    assert_eq!(
        Vibe.detect(&probe, Depth::Full).config_paths[0],
        PathBuf::from("/home/u/vibe-work/config.toml")
    );
}

#[test]
fn only_the_two_twenty_six_series_was_tested() {
    let range = Vibe.tested().unwrap();
    assert!(range.matches(&"2.26.0".parse().unwrap()));
    assert!(range.matches(&"2.26.3".parse().unwrap()));
    assert!(!range.matches(&"2.27.0".parse().unwrap()));
    assert!(!range.matches(&"1.9.0".parse().unwrap()));
}

#[test]
fn vibe_is_launch_only() {
    assert!(Vibe.strategies(None).iter().all(|s| s.is_launch()));
    assert!(Vibe.strategies(None).contains(&Strategy::ShadowHome));
    assert!(Vibe.strategies(None).contains(&Strategy::Router));
    assert_eq!(META.aliases, ["mistral-vibe"]);
}

// ---- plan structure ----

#[test]
fn the_plan_gives_vibe_a_shadow_home_the_stand_in_by_name_and_the_active_model_in_the_config() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    assert_eq!(
        plan.env_set,
        [
            (crate::testkit::TEST_KEY_ENV.to_string(), EnvValue::StandIn),
            (
                "VIBE_HOME".to_string(),
                EnvValue::ShadowPath(ShadowId("home"))
            ),
            // R76: the environment layer is the highest one a plan can reach.
            (
                "VIBE_ACTIVE_MODEL".to_string(),
                EnvValue::Lit("kenari/claude-fable-5".into())
            ),
        ]
    );
    assert_eq!(
        set_at(&plan, "/active_model"),
        Some(json!("kenari/claude-fable-5"))
    );
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(shadow.real, PathBuf::from("/home/u/.vibe"));
    assert_eq!(shadow.files[0].rel, PathBuf::from("config.toml"));
    assert!(render_args(&plan).is_empty());
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn the_real_home_follows_the_users_override() {
    let w = with_model(world("rich"), "claude-fable-5").env("VIBE_HOME", "/data/vibe");
    assert_eq!(
        launch(&w).shadows.remove(0).real,
        PathBuf::from("/data/vibe")
    );
}

#[test]
fn an_exported_active_model_is_replaced_for_the_session_and_reported() {
    let w = with_model(world("rich"), "claude-fable-5").env("VIBE_ACTIVE_MODEL", "devstral");
    let plan = launch(&w);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("ignoring VIBE_ACTIVE_MODEL from your environment"),
        "{text}"
    );
    // The plan sets the same name, so the child gets the pin and not the export.
    assert_eq!(
        w.resolved_env(&plan)["VIBE_ACTIVE_MODEL"],
        "kenari/claude-fable-5"
    );
    assert!(!text.contains("devstral"), "{text}");
    // Not chosen: the person's own export is left alone and not reported.
    let w = world("rich").env("VIBE_ACTIVE_MODEL", "devstral");
    let plan = launch(&w);
    assert!(plan.env_remove.is_empty());
    assert!(!all_notice_text(&plan).contains("ignoring"));
    assert_eq!(w.resolved_env(&plan)["VIBE_ACTIVE_MODEL"], "devstral");
}

#[test]
fn providers_name_the_variable_and_only_the_protocols_in_use_are_upserted() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_eq!(
        upserted(&plan, "/providers", "name", "kenari").unwrap(),
        json!({
            "name": "kenari",
            "api_base": "{{kenari:router-url}}/v1",
            "api_key_env_var": crate::testkit::TEST_KEY_ENV,
            "api_style": "openai",
            "backend": "generic",
        })
    );
    assert_eq!(
        upserted(&plan, "/providers", "name", "kenari-anthropic").unwrap(),
        json!({
            "name": "kenari-anthropic",
            "api_base": "{{kenari:router-url}}",
            "api_key_env_var": crate::testkit::TEST_KEY_ENV,
            "api_style": "anthropic",
            "backend": "generic",
        })
    );
    assert!(upserted(&plan, "/providers", "name", "kenari-responses").is_none());
}

#[test]
fn a_responses_only_catalog_upserts_only_the_responses_provider() {
    let mut w = world("empty");
    w.catalog = vec![spec(json!({
        "id": "r1", "endpoints": ["chat"], "protocols": ["open-ai-responses"]
    }))];
    let plan = launch(&w);
    let provider = upserted(&plan, "/providers", "name", "kenari-responses").unwrap();
    assert_eq!(provider["api_style"], "openai-responses");
    assert_eq!(provider["api_base"], "{{kenari:router-url}}/v1");
    assert!(upserted(&plan, "/providers", "name", "kenari").is_none());
    assert_eq!(
        upserted(&plan, "/models", "alias", "kenari/r1").unwrap()["provider"],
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
        upserted(&on, "/providers", "name", "kenari").unwrap()["api_base"],
        "{{kenari:router-url}}/v1"
    );
    assert_eq!(
        upserted(&on, "/providers", "name", "kenari-anthropic").unwrap()["api_base"],
        "{{kenari:router-url}}"
    );
    assert!(!serde_json::to_string(&on.shadows).unwrap().contains("4500"));
    assert_eq!(
        on.router.as_ref().unwrap().kenari_base,
        "http://127.0.0.1:4500"
    );
    let off = launch_with(&w, &Vibe, false, &[]).unwrap();
    for plan in [&on, &off] {
        assert!(upserted(plan, "/providers", "name", "kenari")
            .unwrap()
            .get("extra_headers")
            .is_none());
    }
}

#[test]
fn passthrough_arguments_are_kept_in_order() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch_with(&w, &Vibe, true, &["-p", "hello", "--trust"]).unwrap();
    assert_eq!(render_args(&plan), ["-p", "hello", "--trust"]);
}

#[test]
fn with_no_model_chosen_vibe_keeps_its_default_and_says_so() {
    let mut w = world("rich");
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w);
    assert_eq!(set_at(&plan, "/active_model"), None);
    let text = all_notice_text(&plan);
    assert!(text.contains("no Kenari model chosen"), "{text}");
    assert!(
        text.contains("effort setting applies to a chosen Kenari model"),
        "{text}"
    );
}

#[test]
fn effort_pins_the_chosen_models_thinking_level_only() {
    let mut w = with_model(world("live"), "claude-opus-5");
    w.choices.effort = Some(Effort("max".into()));
    let plan = launch(&w);
    assert_eq!(
        upserted(&plan, "/models", "alias", "kenari/claude-opus-5").unwrap()["thinking"],
        "max"
    );
    // Another model keeps the level the gateway's default (here none) gives it.
    assert!(
        upserted(&plan, "/models", "alias", "kenari/claude-opus-5-5")
            .unwrap()
            .get("thinking")
            .is_none()
    );
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn an_effort_vibe_cannot_hold_is_said_and_not_written() {
    // xhigh is advertised by the model but has no Vibe level.
    let mut w = with_model(world("live"), "claude-opus-5");
    w.choices.effort = Some(Effort("xhigh".into()));
    let plan = launch(&w);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("Vibe cannot send the thinking level \"xhigh\" to claude-opus-5"),
        "{text}"
    );
    assert!(upserted(&plan, "/models", "alias", "kenari/claude-opus-5")
        .unwrap()
        .get("thinking")
        .is_none());

    // A known level this model's list does not offer.
    let mut w = with_model(world("live"), "claude-opus-5");
    w.choices.effort = Some(Effort("none".into()));
    let text = all_notice_text(&launch(&w));
    assert!(
        text.contains("offers low, medium, high, max in Vibe, not \"off\""),
        "{text}"
    );
}

#[test]
fn a_model_that_does_not_reason_is_sent_no_effort_and_the_warning_names_it() {
    let mut w = with_model(world("rich"), "agnes-2-0-flash:free");
    w.choices.effort = Some(Effort("high".into()));
    // agnes does not reason (R62): nothing is sent, and the model is named.
    let plan = launch(&w);
    let text = all_notice_text(&plan);
    assert!(
        text.contains(
            "agnes-2-0-flash:free advertises no reasoning levels, so effort \"high\" is not sent."
        ),
        "{text}"
    );
    let model = upserted(&plan, "/models", "alias", "kenari/agnes-2-0-flash:free").unwrap();
    assert!(model.get("thinking").is_none(), "{model}");
}

#[test]
fn nothing_to_render_is_an_error_with_the_remedy() {
    let err = launch_with(&World::new(catalog("empty")), &Vibe, true, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("no Kenari model is available for Mistral Vibe"),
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
            "name": "claude-fable-5",
            "provider": "kenari-anthropic",
            "alias": "kenari/claude-fable-5",
            "display_name": "Claude Fable 5",
            "supports_images": true,
            "max_context_length": 1_000_000,
            "thinking": "high",
            "thinking_levels": ["low", "medium", "high", "max"],
        })
    );
}

#[test]
fn a_model_the_gateway_says_nothing_about_gets_only_what_is_certain() {
    assert_eq!(
        render(json!({"id": "glm-5-2"}), Protocol::OpenAiChat),
        json!({"name": "glm-5-2", "provider": "kenari", "alias": "kenari/glm-5-2"}),
        "no window, no modalities, no reasoning: Vibe's own defaults apply"
    );
}

#[test]
fn images_are_written_only_from_a_published_modality_list() {
    let text_only = render(
        json!({"id": "m", "input": ["text", "file"]}),
        Protocol::OpenAiChat,
    );
    assert_eq!(text_only["supports_images"], false);
    let image = render(
        json!({"id": "m", "input": ["text", "image"]}),
        Protocol::OpenAiChat,
    );
    assert_eq!(image["supports_images"], true);
    // Pdf, file, audio and video have no Vibe field.
    let rest = render(
        json!({"id": "m", "input": ["pdf", "audio", "video"]}),
        Protocol::OpenAiChat,
    );
    assert_eq!(rest["supports_images"], false);
}

#[test]
fn a_model_that_does_not_reason_offers_only_off() {
    for reasoning in [json!({"supported": false}), json!({"efforts": []})] {
        let m = render(
            json!({"id": "m", "reasoning": reasoning}),
            Protocol::OpenAiChat,
        );
        assert_eq!(m["thinking_levels"], json!(["off"]), "{reasoning}");
        assert!(m.get("thinking").is_none());
    }
}

#[test]
fn none_is_off_and_the_levels_vibe_lacks_are_dropped() {
    let m = render(
        json!({"id": "m", "reasoning": {"supported": true, "efforts": ["none", "minimal", "low", "high", "xhigh"], "default": "none"}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["thinking_levels"], json!(["off", "low", "high"]));
    assert_eq!(
        m["thinking"], "off",
        "the gateway's default is `none`, Vibe's `off`"
    );
}

#[test]
fn off_is_offered_unless_the_gateway_says_reasoning_cannot_be_turned_off() {
    let toggle = render(
        json!({"id": "m", "reasoning": {"toggle": true, "efforts": ["low", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(toggle["thinking_levels"], json!(["off", "low", "high"]));
    let unknown = render(
        json!({"id": "m", "reasoning": {"efforts": ["low", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(unknown["thinking_levels"], json!(["off", "low", "high"]));
    let locked = render(
        json!({"id": "m", "reasoning": {"toggle": false, "efforts": ["low", "high"]}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(locked["thinking_levels"], json!(["low", "high"]));
}

#[test]
fn a_default_effort_vibe_cannot_hold_is_left_to_vibe() {
    let m = render(
        json!({"id": "m", "reasoning": {"efforts": ["low", "high", "xhigh"], "default": "xhigh"}}),
        Protocol::OpenAiChat,
    );
    assert!(m.get("thinking").is_none(), "{m}");
}

#[test]
fn a_toggle_with_no_levels_is_off_or_high() {
    let m = render(
        json!({"id": "m", "reasoning": {"toggle": true}}),
        Protocol::OpenAiChat,
    );
    assert_eq!(m["thinking_levels"], json!(["off", "high"]));
}

#[test]
fn reasoning_with_nothing_published_keeps_vibes_five_levels() {
    let m = render(
        json!({"id": "m", "reasoning": {"supported": true}}),
        Protocol::OpenAiChat,
    );
    assert!(m.get("thinking_levels").is_none(), "{m}");
}

#[test]
fn levels_none_of_which_vibe_can_hold_leave_the_default_not_off_alone() {
    let m = render(
        json!({"id": "m", "reasoning": {"supported": true, "efforts": ["minimal", "xhigh"]}}),
        Protocol::OpenAiChat,
    );
    assert!(m.get("thinking_levels").is_none(), "{m}");
}

#[test]
fn over_responses_vibes_max_is_the_gateways_xhigh() {
    // Vibe sends `max` as `xhigh` on Responses and `max` as `max` elsewhere.
    let levels = json!({"supported": true, "efforts": ["low", "medium", "high", "xhigh"]});
    let responses = render(
        json!({"id": "m", "reasoning": levels}),
        Protocol::OpenAiResponses,
    );
    assert_eq!(
        responses["thinking_levels"],
        json!(["off", "low", "medium", "high", "max"])
    );
    let chat = render(
        json!({"id": "m", "reasoning": levels}),
        Protocol::OpenAiChat,
    );
    assert_eq!(
        chat["thinking_levels"],
        json!(["off", "low", "medium", "high"])
    );
    // A model whose top level is `max` cannot be sent it over Responses.
    let top = json!({"supported": true, "efforts": ["low", "max"]});
    let responses = render(
        json!({"id": "m", "reasoning": top}),
        Protocol::OpenAiResponses,
    );
    assert_eq!(responses["thinking_levels"], json!(["off", "low"]));
    let chat = render(json!({"id": "m", "reasoning": top}), Protocol::OpenAiChat);
    assert_eq!(chat["thinking_levels"], json!(["off", "low", "max"]));
}

#[test]
fn pinning_xhigh_over_responses_writes_max() {
    let mut w = world("empty");
    w.catalog = vec![spec(json!({
        "id": "r1", "endpoints": ["chat"], "protocols": ["open-ai-responses"],
        "reasoning": {"supported": true, "efforts": ["low", "high", "xhigh"], "toggle": true}
    }))];
    let mut w = with_model(w, "r1");
    w.choices.effort = Some(Effort("xhigh".into()));
    let plan = launch(&w);
    let model = upserted(&plan, "/models", "alias", "kenari/r1").unwrap();
    assert_eq!(model["thinking"], "max");
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn a_zero_window_is_not_a_window() {
    let m = render(json!({"id": "m", "context": 0}), Protocol::OpenAiChat);
    assert!(m.get("max_context_length").is_none());
}

// ---- merging into the user's file ----

const USER_CONFIG: &str = r#"# my vibe config
active_model = "devstral-2"
vim_keybindings = true

[[providers]]
name = "mistral"
api_base = "https://api.mistral.ai/v1"
api_key_env_var = "MISTRAL_API_KEY"

[[providers]]
name = "kenari"
api_base = "https://old.example/v1"
api_key_env_var = "OLD_KEY"

[[models]]
name = "mistral-vibe-cli-latest"
provider = "mistral"
alias = "devstral-2"
"#;

#[test]
fn the_merged_config_keeps_the_users_entries_and_replaces_only_kenaris() {
    let mut w = with_model(world("rich"), "agnes-2-0-flash:free");
    w.choices.preset = Preset::Ids(vec!["agnes-2-0-flash:free".into(), "claude-fable-5".into()]);
    let plan = launch(&w);
    let text = merged(&plan, "config.toml", USER_CONFIG);
    assert!(
        !text.contains("old.example") && !text.contains("OLD_KEY"),
        "{text}"
    );
    assert!(!text.contains("kn-"));
    let doc = kenari_edit::parse(Format::Toml, &text).unwrap();
    assert_eq!(doc["active_model"], "kenari/agnes-2-0-flash:free");
    assert_eq!(doc["vim_keybindings"], true);
    let names: Vec<&str> = doc["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["mistral", "kenari", "kenari-anthropic"]);
    assert_eq!(doc["providers"][1]["api_base"], "{{kenari:router-url}}/v1");
    let aliases: Vec<&str> = doc["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["alias"].as_str().unwrap())
        .collect();
    assert_eq!(
        aliases,
        [
            "devstral-2",
            "kenari/claude-fable-5",
            "kenari/agnes-2-0-flash:free"
        ]
    );
    // Created when the user has no file at all.
    let fresh = kenari_edit::parse(Format::Toml, &merged(&plan, "config.toml", "")).unwrap();
    assert_eq!(fresh["providers"].as_array().unwrap().len(), 2);
}

#[test]
fn snapshot_merged_config_toml_on_the_rich_catalog() {
    let w = with_model(world("rich"), "claude-fable-5");
    crate::snapshot_text!(merged(&launch(&w), "config.toml", USER_CONFIG));
}

// ---- plan snapshots over the shared catalogs ----

#[test]
fn snapshot_rich_catalog_with_a_chosen_model() {
    crate::snapshot_json!(launch(&with_model(world("rich"), "claude-fable-5")));
}

#[test]
fn snapshot_rich_catalog_with_an_effort_and_passthrough_arguments() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.choices.effort = Some(Effort("high".into()));
    crate::snapshot_json!(launch_with(&w, &Vibe, true, &["-p", "hi"]).unwrap());
}

#[test]
fn snapshot_sparse_catalog_selected_by_id() {
    let w = with_model(
        with_ids(world("sparse"), &["glm-5-2", "mystery"]),
        "glm-5-2",
    );
    crate::snapshot_json!(launch(&w));
}

#[test]
fn snapshot_live_catalog_agentic_without_a_chosen_model() {
    let plan = launch(&world("live"));
    assert_key_discipline(&plan);
    crate::snapshot_json!(plan);
}

#[test]
fn snapshot_merged_live_catalog_config_toml_attribution_off() {
    let w = with_model(world("live"), "claude-opus-5");
    let plan = launch_with(&w, &Vibe, false, &[]).unwrap();
    crate::snapshot_text!(merged(&plan, "config.toml", ""));
}

#[test]
fn every_live_model_renders_levels_vibe_knows() {
    let w = with_model(world("live"), "claude-fable-5");
    let plan = launch(&w);
    assert_key_discipline(&plan);
    let models: Vec<Value> = edits(&plan)
        .into_iter()
        .filter_map(|e| match e {
            Edit::Upsert { pointer, value, .. } if pointer == "/models" => Some(value),
            _ => None,
        })
        .collect();
    assert!(models.len() > 40, "{}", models.len());
    for m in &models {
        assert_eq!(
            m["alias"],
            format!("kenari/{}", m["name"].as_str().unwrap())
        );
        if let Some(levels) = m.get("thinking_levels") {
            for l in levels.as_array().unwrap() {
                assert!(VIBE_LEVELS.contains(&l.as_str().unwrap()), "{m}");
            }
        }
        if let Some(t) = m.get("thinking") {
            assert!(m["thinking_levels"].as_array().unwrap().contains(t), "{m}");
        }
    }
}

// ---- guide ----

#[test]
fn the_guide_uses_the_gateways_urls_and_names_the_variable_never_a_key() {
    let mut w = world("rich");
    w.gateway = Gateway::parse("http://127.0.0.1:4500", true).unwrap();
    let guide = Vibe.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("http://127.0.0.1:4500/v1"), "{text}");
    assert!(
        text.contains("api_base = \"http://127.0.0.1:4500\""),
        "{text}"
    );
    assert!(text.contains("KENARI_API_KEY"));
    assert_eq!(
        kenari_core::redact::redact(&text),
        text,
        "a key-shaped string is in the guide"
    );
    assert!(text.contains("api_key_env_var"), "{text}");
    assert!(!guide.links.is_empty());
}

// ---- inherited state that would beat the plan (R71, R64) ----

/// A probe where vibe is installed and the user has the files given.
fn probe() -> FakeProbe {
    FakeProbe::new()
        .with_binary("vibe")
        .with_output("vibe", "--version", "vibe 2.26.0\n")
}

/// The detection a launch gets (Full), as `World::detection`.
fn detected(probe: &FakeProbe) -> Detection {
    Vibe.detect(probe, Depth::Full)
}

fn world_detected(name: &str, probe: &FakeProbe) -> World {
    let mut w = world(name);
    w.detection = detected(probe);
    w
}

fn dotenv_edits(plan: &LaunchPlan) -> Vec<Edit> {
    let file = plan.shadows[0]
        .files
        .iter()
        .find(|f| f.rel.to_str() == Some(".env"))
        .expect("the shadow owns .env");
    let ShadowContent::Merge { format, edits } = &file.content else {
        panic!(".env is merged");
    };
    assert_eq!(*format, Format::DotEnv);
    edits.clone()
}

#[test]
fn the_shadow_owns_dotenv_and_removes_what_would_beat_the_plan_and_nothing_else() {
    let w = with_model(world("rich"), "claude-fable-5");
    let plan = launch(&w);
    assert_eq!(
        dotenv_edits(&plan),
        [
            Edit::Remove {
                pointer: "/VIBE_ACTIVE_MODEL".into()
            },
            Edit::Remove {
                pointer: "/KENARI_API_KEY".into()
            },
        ]
    );
    // config.toml stays first: it is the file the rest of the module reads back.
    assert_eq!(plan.shadows[0].files[0].rel, PathBuf::from("config.toml"));
    // What Vibe loads into its environment from the real file, minus those two.
    let user = "# keys\nMISTRAL_API_KEY=m-key\nVIBE_ACTIVE_MODEL=devstral-2\nKENARI_API_KEY=kn-staleXXXXXXXXXXXXXXXX\nVIBE_VIM=1\n";
    let text = merged(&plan, ".env", user);
    assert!(!text.contains("VIBE_ACTIVE_MODEL"), "{text}");
    assert!(
        !text.contains("KENARI_API_KEY") && !text.contains("kn-stale"),
        "{text}"
    );
    let doc = kenari_edit::parse(Format::DotEnv, &text).unwrap();
    assert_eq!(doc["MISTRAL_API_KEY"], "m-key");
    assert_eq!(doc["VIBE_VIM"], "1");
    // No real file: the merge starts from nothing.
    assert_eq!(merged(&plan, ".env", ""), "");

    // With no Kenari model chosen the person's own selection is theirs, in the file as
    // in the environment; a stale Kenari key still goes.
    let plan = launch(&world("rich"));
    assert_eq!(
        dotenv_edits(&plan),
        [Edit::Remove {
            pointer: "/KENARI_API_KEY".into()
        }]
    );
}

#[test]
fn full_detection_finds_a_project_config_that_selects_a_model_through_the_probe() {
    let p = probe().with_project_file(".vibe/config.toml", "active_model = \"devstral-2\"\n");
    let detection = detected(&p);
    assert_eq!(
        crate::testkit::posix(detection.extra["project_active_model"].as_str().unwrap()),
        "/work/proj/.vibe/config.toml"
    );
    // Quick detection reads nothing of the project.
    let p = probe().with_project_file(".vibe/config.toml", "active_model = \"devstral-2\"\n");
    Vibe.detect(&p, Depth::Quick);
    assert!(
        !p.asked
            .borrow()
            .iter()
            .any(|q| q.contains(".vibe/config.toml")),
        "{:?}",
        p.asked.borrow()
    );
}

#[test]
fn a_project_config_is_found_in_a_parent_directory_as_vibe_walks_up_and_stops_at_the_home() {
    // Vibe looks for `.vibe/config.toml` in the working directory and each parent.
    let p = probe().with_cwd("/work/proj/deep/er").with_file(
        "/work/proj/.vibe/config.toml",
        "active_model = \"devstral-2\"\n",
    );
    assert_eq!(
        crate::testkit::posix(detected(&p).extra["project_active_model"].as_str().unwrap()),
        "/work/proj/.vibe/config.toml"
    );
    // Run from the home directory itself, ~/.vibe/config.toml is the user's own file, not
    // a project's: Vibe's walk stops there.
    let p = probe().with_cwd("/home/u").with_file(
        "/home/u/.vibe/config.toml",
        "active_model = \"devstral-2\"\n",
    );
    assert!(detected(&p).extra["project_active_model"].is_null());
    // And the nearest file is the one Vibe reads, so a nearer one without it hides a
    // farther one with it.
    let p = probe()
        .with_cwd("/work/proj/sub")
        .with_file(
            "/work/proj/sub/.vibe/config.toml",
            "vim_keybindings = true\n",
        )
        .with_file(
            "/work/proj/.vibe/config.toml",
            "active_model = \"devstral-2\"\n",
        );
    assert!(detected(&p).extra["project_active_model"].is_null());
}

#[test]
fn a_project_config_with_no_active_model_or_none_at_all_is_not_a_conflict() {
    let p = probe().with_project_file(".vibe/config.toml", "vim_keybindings = true\n");
    assert!(detected(&p).extra["project_active_model"].is_null());
    assert!(detected(&probe()).extra["project_active_model"].is_null());
    // A file that is not TOML is Vibe's to complain about.
    let p = probe().with_project_file(".vibe/config.toml", "active_model = = =");
    assert!(detected(&p).extra["project_active_model"].is_null());
}

#[test]
fn a_project_config_that_selects_a_model_is_outvoted_by_the_session_with_a_notice() {
    let p = probe().with_project_file(".vibe/config.toml", "active_model = \"devstral-2\"\n");
    let w = with_model(world_detected("rich", &p), "claude-fable-5");
    let plan = launch(&w);
    // The environment layer sits above the project file, so it carries the choice.
    assert!(
        plan.env_set.contains(&(
            "VIBE_ACTIVE_MODEL".to_string(),
            EnvValue::Lit("kenari/claude-fable-5".into())
        )),
        "{:?}",
        plan.env_set
    );
    assert_eq!(
        w.resolved_env(&plan)["VIBE_ACTIVE_MODEL"],
        "kenari/claude-fable-5"
    );
    let text = crate::testkit::posix(all_notice_text(&plan));
    assert!(
        text.contains("/work/proj/.vibe/config.toml sets active_model"),
        "{text}"
    );
    // The config file still says it too, for the person's own /model inside Vibe.
    assert_eq!(
        set_at(&plan, "/active_model"),
        Some(json!("kenari/claude-fable-5"))
    );
    // The project's own text is not echoed.
    assert!(!text.contains("devstral"), "{text}");
}

#[test]
fn without_a_chosen_model_a_project_that_selects_one_is_left_alone() {
    let p = probe().with_project_file(".vibe/config.toml", "active_model = \"devstral-2\"\n");
    let plan = launch(&world_detected("rich", &p));
    assert!(plan.env_set.iter().all(|(n, _)| n != "VIBE_ACTIVE_MODEL"));
    assert!(!all_notice_text(&plan).contains("active_model"));
}

// ---- R76 (N4): the model travels in the environment on every launch ----

/// Vibe's configuration layers as `core/config/default_orchestrator.py` stacks them,
/// lowest to highest: the user's `config.toml`, the project's `.vibe/config.toml` of the
/// directory Vibe ends up in (after `--workdir`), then `VIBE_*` variables read without
/// regard to case (`layers/environment.py`, `case_sensitive=False`). The model Vibe
/// starts on, for the test to compare with the plan.
fn vibes_active_model(
    user: Option<&str>,
    project: Option<&str>,
    env: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let mut model = None;
    for text in [user, project].into_iter().flatten() {
        let doc = kenari_edit::parse(Format::Toml, text).expect("a toml file");
        if let Some(m) = doc["active_model"].as_str() {
            model = Some(m.to_string());
        }
    }
    // pydantic-settings lowercases the names; when several spellings are set one of
    // them wins, so a test that leaves more than one is a test of the race.
    let mut spellings: Vec<&String> = env
        .keys()
        .filter(|k| k.to_lowercase() == "vibe_active_model")
        .collect();
    spellings.sort();
    if let Some(name) = spellings.first() {
        if !env[*name].is_empty() {
            model = Some(env[*name].clone());
        }
    }
    model
}

#[test]
fn every_launch_with_a_model_pins_it_in_the_environment() {
    for name in ["rich", "live"] {
        let w = with_model(
            world(name),
            if name == "rich" {
                "claude-fable-5"
            } else {
                "claude-opus-5"
            },
        );
        let plan = launch(&w);
        let id = w.choices.model.clone().unwrap();
        assert_eq!(
            w.resolved_env(&plan).get("VIBE_ACTIVE_MODEL"),
            Some(&format!("kenari/{id}")),
            "{name}"
        );
    }
}

#[test]
fn a_workdir_to_a_project_that_selects_a_model_cannot_outvote_the_pin() {
    // N4, second scenario: kenari looked at its own working directory, which has no
    // project file; Vibe then changes into `--workdir` and reads that project's.
    let w = with_model(world_detected("rich", &probe()), "claude-fable-5");
    let plan = launch_with(&w, &Vibe, true, &["--workdir", "/work/other", "-p", "ping"]).unwrap();
    assert!(detected(&probe()).extra["project_active_model"].is_null());
    let project = "active_model = \"devstral-2\"\n";
    assert_eq!(
        vibes_active_model(
            Some("active_model = \"mistral-medium-3.5\"\n"),
            Some(project),
            &w.resolved_env(&plan)
        )
        .as_deref(),
        Some("kenari/claude-fable-5"),
        "the environment layer is above both files"
    );
}

#[test]
fn the_pin_wins_over_a_user_and_a_project_file_that_both_select_a_model() {
    let p = probe()
        .with_file(
            "/home/u/.vibe/config.toml",
            "active_model = \"devstral-2\"\n",
        )
        .with_project_file(".vibe/config.toml", "active_model = \"leanstral\"\n");
    let w = with_model(world_detected("rich", &p), "claude-fable-5");
    let plan = launch(&w);
    assert_eq!(
        vibes_active_model(
            Some("active_model = \"devstral-2\"\n"),
            Some("active_model = \"leanstral\"\n"),
            &w.resolved_env(&plan)
        )
        .as_deref(),
        Some("kenari/claude-fable-5")
    );
}

#[test]
fn every_case_variant_of_the_model_variable_is_removed_from_the_child() {
    // N4, first scenario: Vibe reads VIBE_* without regard to case.
    let w = with_model(world("rich"), "claude-fable-5")
        .env("vibe_active_model", "devstral-2")
        .env("Vibe_Active_Model", "mistral-medium-3.5")
        .env("VIBE_VIM", "1");
    let plan = launch(&w);
    let resolved = w.resolved_env(&plan);
    let spellings: Vec<&String> = resolved
        .keys()
        .filter(|k| k.to_lowercase() == "vibe_active_model")
        .collect();
    assert_eq!(spellings, ["VIBE_ACTIVE_MODEL"], "{resolved:?}");
    assert_eq!(resolved["VIBE_ACTIVE_MODEL"], "kenari/claude-fable-5");
    assert_eq!(resolved["VIBE_VIM"], "1", "an unrelated name stays");
    assert_eq!(
        vibes_active_model(None, None, &resolved).as_deref(),
        Some("kenari/claude-fable-5")
    );
    let text = all_notice_text(&plan);
    assert!(
        text.contains("vibe_active_model") && text.contains("Vibe_Active_Model"),
        "{text}"
    );
    assert!(
        !text.contains("devstral") && !text.contains("medium-3.5"),
        "{text}"
    );
    // No model chosen: the person's own spellings are theirs.
    let w = world("rich").env("vibe_active_model", "devstral-2");
    let plan = launch(&w);
    assert!(plan.env_remove.is_empty(), "{:?}", plan.env_remove);
}

#[test]
fn the_owned_dotenv_loses_every_case_variant_of_what_it_removes() {
    let p = probe().with_file(
        "/home/u/.vibe/.env",
        "# keys\nvibe_active_model=devstral-2\nMISTRAL_API_KEY=m-key\nVibe_Active_Model=leanstral\nkenari_api_key=old\nVIBE_ACTIVE_MODEL=x\n",
    );
    let w = with_model(world_detected("rich", &p), "claude-fable-5");
    let plan = launch(&w);
    let user = "# keys\nvibe_active_model=devstral-2\nMISTRAL_API_KEY=m-key\nVibe_Active_Model=leanstral\nkenari_api_key=old\nVIBE_ACTIVE_MODEL=x\n";
    let text = merged(&plan, ".env", user);
    assert_eq!(text, "# keys\nMISTRAL_API_KEY=m-key\n");
    // With no model chosen only the key's spellings go.
    let w = world_detected("rich", &p);
    let plan = launch(&w);
    assert_eq!(
        merged(&plan, ".env", user),
        "# keys\nvibe_active_model=devstral-2\nMISTRAL_API_KEY=m-key\nVibe_Active_Model=leanstral\nVIBE_ACTIVE_MODEL=x\n"
    );
}

#[test]
fn a_quick_detection_without_the_project_facts_still_pins_the_model() {
    let mut w = with_model(world("rich"), "claude-fable-5");
    w.detection = Vibe.detect(
        &probe().with_project_file(".vibe/config.toml", "active_model = \"x\"\n"),
        Depth::Quick,
    );
    let plan = launch(&w);
    assert_eq!(
        w.resolved_env(&plan)["VIBE_ACTIVE_MODEL"],
        "kenari/claude-fable-5"
    );
    // The notice about a project file needs the file; without it there is none.
    assert!(!all_notice_text(&plan).contains("sets active_model"));
}

// ---- R74 (N2): a kept .env line cannot expand what kenari removes or sets ----

const N2_DOTENV: &str = "KENARI_API_KEY=old-value-s3cret\nMISTRAL_API_KEY=\"${KENARI_API_KEY}\"\n";

fn with_dotenv(text: &str) -> FakeProbe {
    probe().with_file("/home/u/.vibe/.env", text)
}

fn refusal(w: &World) -> String {
    match launch_with(w, &Vibe, true, &[]) {
        Ok(plan) => panic!(
            "the launch was not refused ({} notices)",
            plan.notices.len()
        ),
        Err(e) => crate::testkit::posix(e.to_string()),
    }
}

#[test]
fn a_kept_dotenv_line_that_expands_the_injected_key_refuses_the_launch() {
    let w = with_model(
        world_detected("rich", &with_dotenv(N2_DOTENV)),
        "claude-fable-5",
    );
    let message = refusal(&w);
    assert!(message.contains("/home/u/.vibe/.env"), "{message}");
    assert!(
        message.contains("MISTRAL_API_KEY") && message.contains("KENARI_API_KEY"),
        "{message}"
    );
    assert!(message.contains("line 2"), "{message}");
    assert!(!message.contains("s3cret"), "{message}");
    // With no model chosen the key is still injected.
    let w = world_detected("rich", &with_dotenv(N2_DOTENV));
    assert!(refusal(&w).contains("MISTRAL_API_KEY"));
}

#[test]
fn single_quotes_double_quotes_and_defaults_all_expand_in_python_dotenv() {
    for line in [
        "A='${KENARI_API_KEY}'",
        "A=\"x-${KENARI_API_KEY}\"",
        "A=${KENARI_API_KEY:-none}",
        "A=${kenari_api_key}",
    ] {
        let w = with_model(world_detected("rich", &with_dotenv(line)), "claude-fable-5");
        assert!(refusal(&w).contains("line 1"), "{line}");
    }
}

#[test]
fn the_pinned_model_variable_is_watched_too_when_a_model_is_chosen() {
    let text = "ALIAS=${VIBE_ACTIVE_MODEL}\n";
    let w = with_model(world_detected("rich", &with_dotenv(text)), "claude-fable-5");
    assert!(refusal(&w).contains("VIBE_ACTIVE_MODEL"));
    // Not chosen: the plan neither removes nor sets it, so the line means what it did.
    assert!(launch_with(
        &world_detected("rich", &with_dotenv(text)),
        &Vibe,
        true,
        &[]
    )
    .is_ok());
}

#[test]
fn what_python_dotenv_does_not_expand_or_what_goes_away_does_not_refuse() {
    for text in [
        "A=$KENARI_API_KEY\n",
        "A=${KENARI_API_KEY:+x}\n",
        "# A=${KENARI_API_KEY}\n",
        "A=${OTHER}\nOTHER=1\n",
        // The line that carries the reference is itself removed.
        "VIBE_ACTIVE_MODEL=${KENARI_API_KEY}\n",
        "vibe_active_model=${X}\n",
        // The shadow home is not a secret and not the person's to redirect.
        "LOGS=${VIBE_HOME}/logs\n",
    ] {
        let w = with_model(world_detected("rich", &with_dotenv(text)), "claude-fable-5");
        assert!(
            launch_with(&w, &Vibe, true, &[]).is_ok(),
            "{text:?} -> {:?}",
            launch_with(&w, &Vibe, true, &[]).err()
        );
    }
}

#[test]
fn the_dotenv_facts_in_detection_hold_no_values() {
    let d = detected(&with_dotenv("TOKEN=\"hunter2-${KENARI_API_KEY}\"\n"));
    let kept = d.extra.to_string();
    assert!(
        kept.contains("TOKEN") && !kept.contains("hunter2"),
        "{kept}"
    );
    // A quick detection reads no .env.
    let p = with_dotenv(N2_DOTENV);
    Vibe.detect(&p, Depth::Quick);
    assert!(
        !p.asked.borrow().iter().any(|q| q.contains(".env")),
        "{:?}",
        p.asked.borrow()
    );
}

#[test]
fn effort_none_over_chat_is_said_to_be_inexpressible() {
    // Vibe omits reasoning_effort over Chat when thinking is off (F7): the model is not
    // told to stop, so a model that reasons by default still does.
    let mut spec = crate::testkit::model("chatty", Some(&["none", "low", "high"]));
    spec.reasoning.supported = Some(true);
    let mut w = World::new(vec![spec]);
    w.detection.version = Some("2.26.0".parse().unwrap());
    w.choices.model = Some("chatty".into());
    w.choices.effort = Some(Effort("none".into()));
    let plan = launch(&w);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("Vibe sends no reasoning setting over Chat Completions when thinking is off")
            && text.contains("chatty"),
        "{text}"
    );
    // R86: said, and not written (`a_saved_none_for_a_chat_model_is_withheld_from_the_model_entry`).
    assert!(upserted(&plan, "/models", "alias", "kenari/chatty")
        .unwrap()
        .get("thinking")
        .is_none());

    // Over Responses `off` is sent as `none`, and over Messages thinking is simply not asked
    // for: neither needs the warning.
    let mut w = with_model(world("live"), "claude-opus-5");
    w.choices.effort = Some(Effort("none".into()));
    assert!(
        !all_notice_text(&launch(&w)).contains("no reasoning setting"),
        "messages"
    );
}

// ---- a models table instead of [[models]] (F8) ----

const MODELS_AS_A_TABLE: &str = r#"vim_keybindings = true

[models.local]
name = "local-model"
provider = "llamacpp"

[models."kenari/claude-fable-5"]
name = "claude-fable-5"
provider = "old"
"#;

#[test]
fn full_detection_notices_a_models_table() {
    let p = probe().with_file("/home/u/.vibe/config.toml", MODELS_AS_A_TABLE);
    assert_eq!(detected(&p).extra["models_table"], true);
    let p = probe().with_file("/home/u/.vibe/config.toml", USER_CONFIG);
    assert_eq!(detected(&p).extra["models_table"], false);
    assert_eq!(detected(&probe()).extra["models_table"], false);
}

#[test]
fn a_models_table_is_merged_entry_by_entry_and_the_users_entries_stay() {
    let p = probe().with_file("/home/u/.vibe/config.toml", MODELS_AS_A_TABLE);
    let mut w = with_model(world_detected("rich", &p), "claude-fable-5");
    w.choices.preset = Preset::Ids(vec!["agnes-2-0-flash:free".into(), "claude-fable-5".into()]);
    let plan = launch(&w);
    let text = merged(&plan, "config.toml", MODELS_AS_A_TABLE);
    let doc = kenari_edit::parse(Format::Toml, &text).unwrap();
    assert_eq!(doc["models"]["local"]["provider"], "llamacpp");
    assert_eq!(doc["vim_keybindings"], true);
    // Ours replace the user's entry of the same alias, and carry the alias themselves.
    let ours = &doc["models"]["kenari/claude-fable-5"];
    assert_eq!(ours["provider"], "kenari-anthropic");
    assert_eq!(ours["alias"], "kenari/claude-fable-5");
    assert_eq!(
        doc["models"]["kenari/agnes-2-0-flash:free"]["provider"],
        "kenari"
    );
    assert!(doc["models"].is_object(), "still a table");
    assert_eq!(doc["active_model"], "kenari/claude-fable-5");
}

#[test]
fn a_models_list_is_still_upserted() {
    let p = probe().with_file("/home/u/.vibe/config.toml", USER_CONFIG);
    let w = with_model(world_detected("rich", &p), "claude-fable-5");
    let plan = launch(&w);
    assert!(upserted(&plan, "/models", "alias", "kenari/claude-fable-5").is_some());
    let doc = kenari_edit::parse(Format::Toml, &merged(&plan, "config.toml", USER_CONFIG)).unwrap();
    assert!(doc["models"].is_array());
}

// ---- R80 (N8): an explicit level the route cannot express is refused ----

fn explicit(mut w: World, level: &str) -> World {
    w.choices.effort = Some(Effort(level.into()));
    w.choices.effort_explicit = true;
    w
}

/// A Chat model that reasons and can be turned off.
fn chatty() -> World {
    let mut spec = crate::testkit::model("chatty", Some(&["none", "low", "high"]));
    spec.reasoning.supported = Some(true);
    let mut w = World::new(vec![spec]);
    w.detection.version = Some("2.26.0".parse().unwrap());
    w.choices.model = Some("chatty".into());
    w
}

#[test]
fn an_explicit_none_for_a_chat_model_is_refused_with_a_remedy() {
    let w = explicit(chatty(), "none");
    let message = refusal(&w);
    assert!(message.contains("--effort none"), "{message}");
    assert!(
        message.contains("Chat Completions") && message.contains("chatty"),
        "{message}"
    );
    assert!(
        message.contains("low") && message.contains("leave --effort off"),
        "{message}"
    );
}

#[test]
fn a_saved_none_for_a_chat_model_still_warns_and_the_run_goes_on() {
    let mut w = chatty();
    w.choices.effort = Some(Effort("none".into()));
    let plan = launch(&w);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("\"none\" cannot be expressed on this route"),
        "{text}"
    );
}

#[test]
fn an_explicit_level_vibe_cannot_send_or_the_model_does_not_offer_is_refused() {
    // xhigh: no Vibe level over Messages.
    let w = explicit(with_model(world("live"), "claude-opus-5"), "xhigh");
    let message = refusal(&w);
    assert!(
        message.contains("--effort xhigh") && message.contains("claude-opus-5"),
        "{message}"
    );
    // none: Vibe's off, which this model does not offer.
    let w = explicit(with_model(world("live"), "claude-opus-5"), "none");
    let message = refusal(&w);
    assert!(
        message.contains("--effort none") && message.contains("low, medium, high, max"),
        "{message}"
    );
}

#[test]
fn an_explicit_none_where_vibe_can_send_it_is_not_refused() {
    // Responses sends `off` as `none`; Messages simply does not ask for thinking.
    for protocol in ["open-ai-responses", "anthropic-messages"] {
        let mut w = World::new(vec![spec(json!({
            "id": "m1", "endpoints": ["chat"], "protocols": [protocol],
            "reasoning": {"supported": true, "efforts": ["none", "low", "high"]}
        }))]);
        w.detection.version = Some("2.26.0".parse().unwrap());
        w.choices.model = Some("m1".into());
        let w = explicit(w, "none");
        let plan = launch_with(&w, &Vibe, true, &[]).unwrap_or_else(|e| panic!("{protocol}: {e}"));
        assert_eq!(
            upserted(&plan, "/models", "alias", "kenari/m1").unwrap()["thinking"],
            "off",
            "{protocol}"
        );
        assert!(plan.notices.is_empty(), "{protocol}: {:?}", plan.notices);
    }
    // A level over Chat that Vibe sends and the model offers.
    assert!(launch_with(&explicit(chatty(), "low"), &Vibe, true, &[]).is_ok());
    // A model that does not reason is told so, and the run goes on: that is the model's
    // limit and not the route's.
    let w = explicit(with_model(world("rich"), "agnes-2-0-flash:free"), "high");
    let plan = launch_with(&w, &Vibe, true, &[]).unwrap();
    assert!(
        all_notice_text(&plan).contains("is not sent"),
        "{:?}",
        plan.notices
    );
}

// ---- R82: a dotenv that exists and was not read refuses the launch ----

use kenari_plan::UnreadReason;

#[test]
fn an_oversized_dotenv_is_refused_not_treated_as_a_file_without_references() {
    // The N2 pattern in a file the probe's size limit keeps from being read: the
    // executor reads it later without that limit, so detection finding nothing in it
    // must not be taken for the file having nothing to find.
    let unread = probe().with_unread_file(
        "/home/u/.vibe/.env",
        UnreadReason::TooLarge { limit: 1 << 20 },
    );
    for model in [true, false] {
        let mut w = world_detected("rich", &unread);
        if model {
            w = with_model(w, "claude-fable-5");
        }
        let message = refusal(&w);
        assert!(message.contains("/home/u/.vibe/.env"), "{message}");
        assert!(
            message.contains("could not be read") && message.contains("larger than"),
            "{message}"
        );
        assert!(!message.contains("s3cret"), "{message}");
    }
}

#[test]
fn a_dotenv_that_is_unreadable_for_any_reason_refuses_and_an_absent_one_does_not() {
    for reason in [
        UnreadReason::PermissionDenied,
        UnreadReason::NotRegular,
        UnreadReason::NotUtf8,
        UnreadReason::Other("an input/output error".into()),
    ] {
        let p = probe().with_unread_file("/home/u/.vibe/.env", reason.clone());
        let w = with_model(world_detected("rich", &p), "claude-fable-5");
        assert!(refusal(&w).contains("could not be read"), "{reason:?}");
    }
    // No file at all: nothing to check, the launch goes on.
    let w = with_model(world_detected("rich", &probe()), "claude-fable-5");
    assert!(launch_with(&w, &Vibe, true, &[]).is_ok());
    // A readable file without references too.
    let w = with_model(
        world_detected("rich", &with_dotenv("OTHER=1\n")),
        "claude-fable-5",
    );
    assert!(launch_with(&w, &Vibe, true, &[]).is_ok());
}

#[test]
fn the_vibe_home_override_moves_the_dotenv_that_is_checked() {
    let p = probe()
        .with_env("VIBE_HOME", "/srv/vibe")
        .with_unread_file("/srv/vibe/.env", UnreadReason::PermissionDenied);
    let mut w = with_model(world_detected("rich", &p), "claude-fable-5");
    w.env.insert("VIBE_HOME".into(), "/srv/vibe".into());
    assert!(refusal(&w).contains("/srv/vibe/.env"));
}

// ---- R86: a saved effort that cannot be expressed is withheld, not rewritten ----

#[test]
fn a_saved_none_for_a_chat_model_is_withheld_from_the_model_entry() {
    let mut w = chatty();
    w.choices.effort = Some(Effort("none".into()));
    let plan = launch(&w);
    let entry = upserted(&plan, "/models", "alias", "kenari/chatty").expect("the chosen model");
    assert!(
        entry.get("thinking").is_none(),
        "the saved level was written: {entry}"
    );
    // The levels the model offers are untouched, and the warning still says why.
    assert!(entry["thinking_levels"].is_array(), "{entry}");
    assert!(all_notice_text(&plan).contains("cannot be expressed"));
}
