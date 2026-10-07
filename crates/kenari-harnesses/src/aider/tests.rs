//! Aider: detection, the launch plan, the litellm metadata renderer, and plan snapshots
//! over the shared catalog fixtures.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, Preset};
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, KEY_PLACEHOLDER};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{
    all_notice_text, catalog, model, notice_texts, render_args, FakeProbe, World, RUN_DIR,
};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Aider, args).expect("a valid launch")
}

fn temp<'a>(plan: &'a LaunchPlan, id: &str) -> &'a str {
    &plan
        .temp_files
        .iter()
        .find(|t| t.id.0 == id)
        .unwrap_or_else(|| panic!("no temp file {id}"))
        .contents
}

fn metadata(plan: &LaunchPlan) -> Value {
    serde_json::from_str(temp(plan, "aider-metadata")).expect("the metadata is JSON")
}

/// The plan with each temp file's text parsed, so a snapshot shows the metadata as data.
fn readable(plan: &LaunchPlan) -> Value {
    let files: serde_json::Map<String, Value> = plan
        .temp_files
        .iter()
        .map(|t| {
            let value = serde_json::from_str(&t.contents).unwrap_or(json!(t.contents));
            (t.name.clone(), value)
        })
        .collect();
    json!({ "plan": plan, "files": files })
}

fn keys(plan: &LaunchPlan) -> Vec<&str> {
    plan.env_set
        .iter()
        .filter(|(_, v)| *v == EnvValue::Key)
        .map(|(n, _)| n.as_str())
        .collect()
}

// --- detection ------------------------------------------------------------------

#[test]
fn detection_finds_the_binary_and_reads_the_version() {
    let p =
        FakeProbe::new()
            .with_binary("aider")
            .with_output("aider", "--version", "aider 0.86.2\n");
    let detection = Aider.detect(&p, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.86.2");
    assert_eq!(
        detection.config_paths[0],
        PathBuf::from("/home/u/.aider.conf.yml")
    );
    assert!(!Aider.detect(&FakeProbe::new(), Depth::Full).installed);
}

// R45: Quick is the binary and the version; Full also looks at the user's config.
#[test]
fn quick_detection_runs_only_the_version_command_and_reads_no_file() {
    let p = FakeProbe::new()
        .with_binary("aider")
        .with_output("aider", "--version", "aider 0.86.2\n")
        .with_file("/home/u/.aider.conf.yml", "openai-api-key: sk-mine\n");
    let detection = Aider.detect(&p, Depth::Quick);
    assert!(detection.extra.is_null());
    assert_eq!(*p.asked.borrow(), ["which aider", "run aider --version"]);
    let full = Aider.detect(&p, Depth::Full);
    assert_eq!(full.extra["conf_sets_openai_key"], true);
}

#[test]
fn a_config_key_is_found_only_when_it_is_set_and_not_commented_out() {
    for (text, expected) in [
        ("openai-api-key: sk-1\n", true),
        ("dark-mode: true\nopenai-api-key: sk-1  # mine\n", true),
        ("#openai-api-key: sk-1\n", false),
        ("openai-api-key:\n", false),
        ("openai-api-key:   # unset\n", false),
        ("openai-api-base: https://x\n", false),
        ("", false),
    ] {
        assert_eq!(sets_openai_key(text), expected, "{text:?}");
    }
}

// R44
#[test]
fn the_tested_range_is_the_release_the_module_was_smoked_against() {
    let range = Aider.tested().unwrap();
    assert!(range.matches(&"0.86.2".parse().unwrap()));
    assert!(!range.matches(&"0.87.0".parse().unwrap()));
    assert!(!range.matches(&"0.85.9".parse().unwrap()));
}

#[test]
fn meta_says_maintenance_tier_one_and_strategies_are_env_and_flags() {
    assert_eq!(META.lifecycle, Lifecycle::Maintenance);
    assert_eq!(META.tier, Tier::One);
    assert_eq!(
        Aider.strategies(None),
        [Strategy::Env, Strategy::Flags].as_slice()
    );
}

// --- the plan -------------------------------------------------------------------

#[test]
fn a_launch_without_a_model_says_how_to_choose_one() {
    let err = world("rich", None)
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("Aider needs a Kenari model"), "{err}");
    assert!(err.contains("--model <id>"), "{err}");
    assert!(err.contains("[harness.aider]"), "{err}");
}

#[test]
fn a_model_outside_the_catalog_is_refused_by_name() {
    let err = world("rich", Some("nope"))
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("`nope` is not in Kenari's catalog"), "{err}");
}

#[test]
fn the_plan_points_aider_at_the_gateway_with_the_model_and_metadata_flags() {
    let w = world("rich", Some("claude-fable-5"));
    let plan = launch(&w, &["--message", "hi"]);
    let args = render_args(&plan);
    assert_eq!(
        args,
        [
            "--model",
            "openai/claude-fable-5",
            "--model-metadata-file",
            &format!("{RUN_DIR}/aider-metadata"),
            "--env-file",
            &format!("{RUN_DIR}/aider-env"),
            "--openai-api-base",
            "https://kenari.id/v1",
            "--model-settings-file",
            &format!("{RUN_DIR}/aider-settings"),
            "--message",
            "hi",
        ]
    );
    let env = w.resolved_env(&plan);
    assert_eq!(env["OPENAI_API_BASE"], "https://kenari.id/v1");
    assert_eq!(env["OPENAI_API_KEY"], "<key>");
}

// The base URL is derived from the gateway and the URL style, never assembled by hand:
// a local gateway (KENARI_BASE_URL) flows into the variable, the flag and the env file.
#[test]
fn the_base_url_follows_the_gateway() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.gateway = Gateway::parse("http://127.0.0.1:9", true).unwrap();
    let plan = launch(&w, &[]);
    assert_eq!(
        w.resolved_env(&plan)["OPENAI_API_BASE"],
        "http://127.0.0.1:9/v1"
    );
    assert!(render_args(&plan).contains(&"http://127.0.0.1:9/v1".to_string()));
    assert!(temp(&plan, "aider-env").contains("OPENAI_API_BASE=http://127.0.0.1:9/v1\n"));
}

// Aider reads the key from OPENAI_API_KEY and nowhere else: the one EnvValue::Key is
// under that name, and KENARI_API_KEY (which Aider never reads) is not set at all.
#[test]
fn the_key_is_in_openai_api_key_only_and_never_in_kenari_api_key() {
    let w = world("rich", Some("claude-fable-5"));
    let plan = launch(&w, &[]);
    assert_eq!(keys(&plan), ["OPENAI_API_KEY"]);
    assert!(!plan.env_set.iter().any(|(n, _)| n == "KENARI_API_KEY"));
    assert!(!w.resolved_env(&plan).contains_key("KENARI_API_KEY"));
}

// The key is never a literal anywhere in a plan: only the env reference and the one
// placeholder, which sits in the env file and nowhere else.
#[test]
fn the_placeholder_is_only_in_the_env_file_and_no_key_is_a_literal() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    for file in &plan.temp_files {
        let has = file.contents.contains(KEY_PLACEHOLDER);
        assert_eq!(has, file.id.0 == "aider-env", "{}", file.name);
        assert!(!file.contents.contains("kn-"), "{}", file.name);
    }
    assert_eq!(temp(&plan, "aider-env").matches(KEY_PLACEHOLDER).count(), 1);
    let text = serde_json::to_string(&plan).unwrap();
    assert!(!text.contains("kn-"), "{text}");
    for arg in render_args(&plan) {
        assert!(
            !arg.contains(KEY_PLACEHOLDER) && !arg.contains("kn-"),
            "{arg}"
        );
    }
}

#[test]
fn the_env_file_restores_kenaris_values_after_any_dotenv_file() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert_eq!(
        temp(&plan, "aider-env"),
        format!("OPENAI_API_BASE=https://kenari.id/v1\nOPENAI_API_KEY={KEY_PLACEHOLDER}\n")
    );
}

#[test]
fn settings_that_would_beat_the_environment_are_removed_from_it() {
    let w = world("rich", Some("claude-fable-5"))
        .env("AIDER_OPENAI_API_KEY", "sk-mine")
        .env("OPENAI_ORGANIZATION", "org-1")
        .env("OPENAI_API_KEY", "sk-theirs");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert!(!env.contains_key("AIDER_OPENAI_API_KEY"));
    assert!(!env.contains_key("OPENAI_ORGANIZATION"));
    assert_eq!(env["OPENAI_API_KEY"], "<key>");
    let warning = notice_texts(&plan, NoticeLevel::Warning).join("\n");
    assert!(
        warning.starts_with("ignoring OPENAI_API_KEY, OPENAI_ORGANIZATION and AIDER_OPENAI_API_KEY from your environment"),
        "{warning}"
    );
}

#[test]
fn a_clean_environment_gets_no_notice() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn a_config_file_key_is_warned_about() {
    let w = world("rich", Some("claude-fable-5")).extra(json!({"conf_sets_openai_key": true}));
    let text = all_notice_text(&launch(&w, &[]));
    assert!(
        text.contains("~/.aider.conf.yml sets openai-api-key"),
        "{text}"
    );
    let w = world("rich", Some("claude-fable-5")).extra(json!({"conf_sets_openai_key": false}));
    assert!(!all_notice_text(&launch(&w, &[])).contains("aider.conf"));
}

#[test]
fn a_small_model_becomes_the_weak_model() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("agnes-2-0-flash:free".into());
    let plan = launch(&w, &[]);
    let args = render_args(&plan);
    let at = args.iter().position(|a| a == "--weak-model").unwrap();
    assert_eq!(args[at + 1], "openai/agnes-2-0-flash:free");
    // Both models are in the metadata, even though the preset would list both anyway.
    let meta = metadata(&plan);
    assert!(meta.get("openai/agnes-2-0-flash:free").is_some());
    assert!(meta.get("openai/claude-fable-5").is_some());
    // Without one there is no flag.
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert!(!render_args(&plan).contains(&"--weak-model".to_string()));
}

#[test]
fn an_unknown_small_model_is_refused() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("nope".into());
    let err = w.launch(&Aider, &[]).unwrap_err().to_string();
    assert!(err.contains("`nope` is not in Kenari's catalog"), "{err}");
}

#[test]
fn a_model_aider_cannot_speak_to_is_refused_as_main_and_as_weak() {
    let err = world("rich", Some("gpt-image-2"))
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("gpt-image-2 is not served over OpenAI Chat"),
        "{err}"
    );
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("gpt-image-2".into());
    assert!(w.launch(&Aider, &[]).is_err());
    // A gateway that lists a model over Messages alone has nothing Aider can use.
    let mut only_messages = model("m", None);
    only_messages.protocols = [Protocol::AnthropicMessages].into_iter().collect();
    let mut w = World::new(vec![only_messages]);
    w.choices.model = Some("m".into());
    assert!(w.launch(&Aider, &[]).is_err());
}

#[test]
fn the_models_listed_are_the_preset_plus_the_chosen_ones_and_only_chat_models() {
    let mut w = world("rich", Some("legacy-chat-1"));
    w.choices.preset = Preset::Ids(vec!["claude-fable-5".into()]);
    let meta = metadata(&launch(&w, &[]));
    let ids: Vec<&String> = meta.as_object().unwrap().keys().collect();
    assert_eq!(ids, ["openai/claude-fable-5", "openai/legacy-chat-1"]);
    // The `all` preset still leaves out the image model: Aider cannot chat with it.
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.preset = Preset::Named(kenari_core::model::PresetName::All);
    let meta = metadata(&launch(&w, &[]));
    assert!(meta.get("openai/gpt-image-2").is_none());
    assert_eq!(meta.as_object().unwrap().len(), 3);
}

#[test]
fn every_live_chat_model_gets_an_entry() {
    let w = world("live", Some("glm-5-2"));
    let plan = launch(&w, &[]);
    let meta = metadata(&plan);
    let chat: Vec<_> = w
        .shared()
        .models()
        .into_iter()
        .map(|m| format!("openai/{}", m.id))
        .collect();
    assert!(chat.len() > 50);
    for id in &chat {
        assert!(meta.get(id).is_some(), "{id}");
    }
    assert_eq!(meta.as_object().unwrap().len(), chat.len());
}

// --- attribution ------------------------------------------------------------------

#[test]
fn the_attribution_header_travels_in_the_model_settings_file() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection.version = Some("0.86.2".parse().unwrap());
    let plan = launch(&w, &[]);
    let settings: Value = serde_json::from_str(temp(&plan, "aider-settings")).unwrap();
    assert_eq!(
        settings,
        json!([{
            "name": "aider/extra_params",
            "extra_params": {"extra_headers": {"X-Kenari-Client": "kenari/0.1.0 aider/0.86.2"}}
        }])
    );
}

#[test]
fn no_attribution_means_no_settings_file_and_no_flag() {
    let w = world("rich", Some("claude-fable-5"));
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Aider
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    assert!(plan.temp_files.iter().all(|t| t.id.0 != "aider-settings"));
    assert!(!render_args(&plan).contains(&"--model-settings-file".to_string()));
}

// --- effort -----------------------------------------------------------------------

#[test]
fn an_effort_is_sent_with_the_check_turned_off() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    let args = render_args(&plan);
    let at = args.iter().position(|a| a == "--reasoning-effort").unwrap();
    assert_eq!(args[at + 1], "high");
    assert_eq!(args[at + 2], "--no-check-model-accepts-settings");
    assert!(plan.notices.is_empty());
}

#[test]
fn an_effort_the_model_does_not_advertise_is_sent_and_the_adjustment_named() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("minimal".into()));
    let plan = launch(&w, &[]);
    assert!(render_args(&plan).contains(&"--reasoning-effort".to_string()));
    let text = all_notice_text(&plan);
    assert!(
        text.contains(
            "claude-fable-5 does not advertise minimal, only low, medium, high, xhigh, max"
        ),
        "{text}"
    );
}

#[test]
fn an_effort_on_a_model_without_levels_is_not_sent() {
    let mut w = world("rich", Some("agnes-2-0-flash:free"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    assert!(!render_args(&plan).contains(&"--reasoning-effort".to_string()));
    assert!(all_notice_text(&plan).contains("advertises no reasoning levels"));
    // A model whose levels the gateway never published gets the effort.
    let mut w = world("live", Some("kimi-k2-6"));
    w.choices.effort = Some(Effort("high".into()));
    assert!(render_args(&launch(&w, &[])).contains(&"--reasoning-effort".to_string()));
}

// --- the renderer: every cell ------------------------------------------------------

#[test]
fn the_rich_model_renders_every_field() {
    let rich = catalog("rich");
    let fable = rich.iter().find(|m| m.id == "claude-fable-5").unwrap();
    let entry = &Value::Object(render_metadata(&[fable]))["openai/claude-fable-5"];
    assert_eq!(
        *entry,
        json!({
            "litellm_provider": "openai",
            "mode": "chat",
            "max_input_tokens": 1_000_000,
            "max_output_tokens": 128_000,
            "max_tokens": 128_000,
            "supports_vision": true,
            "supports_pdf_input": true,
            "supports_function_calling": true,
            "supports_reasoning": true,
        })
    );
}

#[test]
fn a_model_that_published_nothing_gets_no_claims() {
    let sparse = catalog("sparse");
    let spec = &sparse[0];
    let entry = &Value::Object(render_metadata(&[spec]))["openai/glm-5-2"];
    assert_eq!(
        *entry,
        json!({"litellm_provider": "openai", "mode": "chat"})
    );
}

#[test]
fn no_image_and_no_tools_are_stated_as_false_not_left_out() {
    let rich = catalog("rich");
    let legacy = rich.iter().find(|m| m.id == "legacy-chat-1").unwrap();
    let entry = &Value::Object(render_metadata(&[legacy]))["openai/legacy-chat-1"];
    assert_eq!(entry["supports_vision"], false);
    assert_eq!(entry["supports_pdf_input"], false);
    assert_eq!(entry["supports_function_calling"], false);
    assert_eq!(entry["max_input_tokens"], 32_000);
    // `max_completion_tokens` is the gateway's older spelling of the output limit.
    assert_eq!(entry["max_output_tokens"], 4096);
    assert!(entry.get("supports_reasoning").is_none());
}

// File (Kenari converts documents) is not Pdf (the model reads them): only the second
// marks supports_pdf_input.
#[test]
fn a_document_converting_gateway_does_not_make_a_model_read_pdfs() {
    let rich = catalog("rich");
    let agnes = rich
        .iter()
        .find(|m| m.id == "agnes-2-0-flash:free")
        .unwrap();
    let entry = &Value::Object(render_metadata(&[agnes]))["openai/agnes-2-0-flash:free"];
    assert_eq!(entry["supports_vision"], true);
    assert_eq!(entry["supports_pdf_input"], false);
    assert_eq!(entry["supports_reasoning"], false);
}

#[test]
fn prices_are_never_written_because_the_units_differ() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    assert!(!temp(&plan, "aider-metadata").contains("cost"));
}

#[test]
fn model_ids_with_a_colon_are_keyed_under_the_provider_prefix() {
    let plan = launch(&world("live", Some("hy3:free")), &[]);
    assert!(metadata(&plan).get("openai/hy3:free").is_some());
    assert_eq!(render_args(&plan)[1], "openai/hy3:free");
}

// --- guide ------------------------------------------------------------------------

#[test]
fn the_guide_shows_the_manual_setup_with_the_gateways_base_url() {
    let w = world("rich", Some("claude-fable-5"));
    let guide = Aider.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("export OPENAI_API_BASE=https://kenari.id/v1"),
        "{text}"
    );
    assert!(
        text.contains("aider --model openai/claude-fable-5"),
        "{text}"
    );
    assert!(text.contains(".env"), "{text}");
}

// --- snapshots ---------------------------------------------------------------------

#[test]
fn snapshot_the_rich_catalog_with_a_small_model_and_an_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("agnes-2-0-flash:free".into());
    w.choices.effort = Some(Effort("xhigh".into()));
    w.detection.version = Some("0.86.2".parse().unwrap());
    insta::assert_json_snapshot!(readable(&launch(&w, &["--message", "hi"])));
}

#[test]
fn snapshot_the_sparse_catalog() {
    insta::assert_json_snapshot!(readable(&launch(&world("sparse", Some("glm-5-2")), &[])));
}

#[test]
fn snapshot_the_live_catalog_with_a_short_preset_and_a_stale_environment() {
    let mut w = world("live", Some("gpt-6-sol"))
        .env("OPENAI_API_KEY", "sk-theirs")
        .env("OPENAI_API_BASE", "https://api.openai.com/v1");
    w.choices.preset = Preset::Ids(vec![
        "gpt-6-sol".into(),
        "glm-5-2".into(),
        "kimi-k2-6".into(),
        "agnes-2-0-flash:free".into(),
        "deepseek-v4-flash".into(),
    ]);
    insta::assert_json_snapshot!(readable(&launch(&w, &[])));
}

#[test]
fn snapshot_the_empty_catalog_is_an_error_not_a_plan() {
    let err = world("empty", Some("glm-5-2"))
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    insta::assert_snapshot!(err);
}

#[test]
fn snapshot_without_attribution_on_the_rich_catalog() {
    let w = world("rich", Some("legacy-chat-1"));
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Aider
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    insta::assert_json_snapshot!(readable(&plan));
}
