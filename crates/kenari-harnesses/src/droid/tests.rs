//! Plan snapshots over the shared catalog fixtures, unit tests for the `ModelSpec`
//! renderer, and the key rules. What was run against the real binary is what
//! `docs/smoke/droid.md` records: the three wires, the key reference, headers and effort
//! on the request. These tests assert more than that: `noImageSupport` and the model
//! picker entries are the documented schema, and the smoke says it did not verify their
//! effect.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, Preset};
use kenari_plan::{Arg, Depth, Harness, LaunchCx, NoticeLevel, Program};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::{assert_key_discipline, view};
use crate::testkit::{
    all_notice_text, catalog, render_args, render_env, FakeProbe, World, RUN_DIR, TEST_KEY_ENV,
};

/// A model as the gateway words it, through the real parser.
fn spec(value: Value) -> ModelSpec {
    specs(vec![value]).remove(0)
}

fn specs(values: Vec<Value>) -> Vec<ModelSpec> {
    kenari_core::catalog::parse_models_response(&json!({ "data": values })).expect("a catalog")
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Droid, args).expect("a valid launch")
}

fn settings(plan: &LaunchPlan) -> Value {
    serde_json::from_str(&plan.temp_files[0].contents).expect("settings are JSON")
}

fn models(plan: &LaunchPlan) -> Vec<Value> {
    settings(plan)["customModels"]
        .as_array()
        .expect("customModels")
        .clone()
}

fn entry<'a>(models: &'a [Value], id: &str) -> &'a Value {
    models
        .iter()
        .find(|m| m["model"] == id)
        .unwrap_or_else(|| panic!("no entry for {id}"))
}

fn with_model(catalog_name: &str, id: &str) -> World {
    let mut w = World::new(catalog(catalog_name));
    w.choices.model = Some(id.into());
    w
}

#[test]
fn detection_finds_the_binary_and_the_version_and_reads_nothing_else() {
    let bare = FakeProbe::new();
    let detection = Droid.detect(&bare, Depth::Full);
    assert!(!detection.installed);
    assert_eq!(
        detection.config_paths,
        vec![PathBuf::from("/home/u/.factory/settings.json")]
    );

    let found = FakeProbe::new()
        .with_binary("droid")
        .with_output("droid", "--version", "0.235.0\n")
        .with_file("/home/u/.factory/settings.json", "{\"model\": \"x\"}");
    for depth in [Depth::Quick, Depth::Full] {
        let detection = Droid.detect(&found, depth);
        assert!(detection.installed);
        assert_eq!(detection.version.unwrap().to_string(), "0.235.0");
        assert_eq!(detection.binary, Some(PathBuf::from("/usr/bin/droid")));
        assert!(detection.extra.is_null());
    }
    // Launching needs nothing from the user's settings, and the probe is not asked.
    assert!(!found
        .asked
        .borrow()
        .iter()
        .any(|q| q.starts_with("read ") || q.starts_with("exists ")));
}

#[test]
fn the_tested_range_is_the_releases_the_module_ran_against_and_stops_below_the_next_minor() {
    let range = Droid.tested().expect("a range");
    assert!(range.matches(&"0.235.0".parse().unwrap()));
    assert!(range.matches(&"0.235.9".parse().unwrap()));
    // R100: 0.236.0 was smoked (docs/smoke/droid.md, R90 section) and is inside.
    assert!(range.matches(&"0.236.0".parse().unwrap()));
    assert!(range.matches(&"0.236.9".parse().unwrap()));
    // M5-8: 0.238.0 passed the canary of 2026-10-10, so the range runs to its next minor.
    assert!(range.matches(&"0.238.0".parse().unwrap()));
    assert!(range.matches(&"0.238.9".parse().unwrap()));
    assert!(!range.matches(&"0.239.0".parse().unwrap()));
    assert!(!range.matches(&"0.234.9".parse().unwrap()));
    // Env for the stand-in, Flags for `--settings`, Overlay for the settings file (R68),
    // Router for the key (R90).
    assert_eq!(
        Droid.strategies(None),
        [
            Strategy::Env,
            Strategy::Flags,
            Strategy::Overlay,
            Strategy::Router
        ]
    );
}

#[test]
fn the_plan_starts_droid_with_a_settings_file_before_the_users_words() {
    let w = with_model("rich", "claude-fable-5");
    let plan = launch(&w, &["exec", "--auto", "low", "fix it"]);
    assert_eq!(plan.program, Program::Name("droid"));
    // `--settings` goes first so it parses as Droid's own option even in front of a
    // subcommand, and the user's arguments follow untouched.
    assert_eq!(
        render_args(&plan),
        [
            "--settings".to_string(),
            format!("{RUN_DIR}/droid-settings"),
            "exec".into(),
            "--auto".into(),
            "low".into(),
            "fix it".into()
        ]
    );
    assert!(matches!(plan.args[1], Arg::TempPath(_)));
    assert_eq!(plan.temp_files.len(), 1);
    assert_eq!(plan.temp_files[0].name, "settings.json");
    assert!(plan.shadows.is_empty() && plan.router.is_some());
    assert!(plan.env_remove.is_empty());
}

#[test]
fn the_plan_uses_a_detected_binary_path() {
    let mut w = with_model("rich", "claude-fable-5");
    w.detection.binary = Some(PathBuf::from("/opt/droid"));
    assert_eq!(
        launch(&w, &[]).program,
        Program::Path(PathBuf::from("/opt/droid"))
    );
}

#[test]
fn the_credential_is_only_ever_an_environment_reference_to_the_stand_in() {
    for name in ["rich", "live"] {
        let w = with_model(
            name,
            if name == "rich" {
                "claude-fable-5"
            } else {
                "glm-5-2"
            },
        );
        let plan = launch(&w, &[]);
        assert_key_discipline(&plan);
        let env = w.resolved_env(&plan);
        assert_eq!(env[TEST_KEY_ENV], render_env(&EnvValue::StandIn));
        assert!(!env.contains_key("KENARI_API_KEY"));
        for model in models(&plan) {
            assert_eq!(model["apiKey"], format!("${{{TEST_KEY_ENV}}}"));
        }
    }
}

#[test]
fn the_chosen_model_is_the_session_default_through_the_settings_file() {
    let w = with_model("rich", "claude-fable-5");
    let plan = launch(&w, &["exec", "hi"]);
    let s = settings(&plan);
    // Droid selects a custom model as `custom:<id>`, and the file's `model` replaces the
    // user's own default for the session.
    assert_eq!(s["model"], "custom:claude-fable-5");
    assert!(s.get("reasoningEffort").is_none());
    assert!(all_notice_text(&plan).is_empty());
}

#[test]
fn without_a_chosen_model_the_first_listed_one_starts_and_a_note_says_so() {
    let w = World::new(catalog("rich"));
    let plan = launch(&w, &[]);
    assert_eq!(settings(&plan)["model"], "custom:claude-fable-5");
    let notes = all_notice_text(&plan);
    assert!(
        notes.contains("starting droid on kenari/claude-fable-5"),
        "{notes}"
    );
    assert!(plan.notices.iter().all(|n| n.level == NoticeLevel::Info));
}

#[test]
fn a_model_missing_from_the_catalog_or_the_catalog_itself_is_refused_by_name() {
    let w = with_model("rich", "nope");
    let err = w.launch(&Droid, &[]).unwrap_err().to_string();
    assert!(
        err.contains("model `nope` is not in Kenari's catalog. Run: kenari models"),
        "{err}"
    );
    // The agentic preset selects nothing from the bare catalog (no `endpoints`).
    let err = World::new(catalog("bare"))
        .launch(&Droid, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("no Kenari model is available for Factory Droid"),
        "{err}"
    );
    let err = World::new(Vec::new())
        .launch(&Droid, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("no Kenari model is available"), "{err}");
}

#[test]
fn a_chosen_model_outside_the_preset_is_listed_too() {
    let mut w = with_model("rich", "claude-fable-5");
    w.choices.preset = Preset::Ids(vec!["agnes-2-0-flash:free".into()]);
    let ids: Vec<String> = models(&launch(&w, &[]))
        .iter()
        .map(|m| m["model"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["claude-fable-5", "agnes-2-0-flash:free"]);
}

#[test]
fn the_preset_decides_which_models_are_listed() {
    let ids = |preset: Preset| -> Vec<String> {
        let mut w = with_model("live", "glm-5-2");
        w.choices.preset = preset;
        models(&launch(&w, &[]))
            .iter()
            .map(|m| m["model"].as_str().unwrap().to_string())
            .collect()
    };
    let all = ids(Preset::Named(kenari_core::model::PresetName::All));
    let agentic = ids(Preset::default());
    let free = ids(Preset::Named(kenari_core::model::PresetName::Free));
    assert!(all.len() >= agentic.len() && agentic.len() > free.len());
    assert!(free
        .iter()
        .all(|id| id.ends_with(":free") || id == "glm-5-2"));
    // The image and video routes are not chat models and never listed.
    assert!(!all
        .iter()
        .any(|id| id.contains("image") || id.contains("tts")));
}

// ---- the renderer, cell by cell ----

#[test]
fn each_protocol_gets_droids_provider_and_the_base_url_droid_appends_its_path_to() {
    let m = spec(json!({"id": "m", "endpoints": ["chat"]}));
    for (protocol, provider, url) in [
        (
            Protocol::AnthropicMessages,
            "anthropic",
            "{{kenari:router-url}}",
        ),
        (
            Protocol::OpenAiResponses,
            "openai",
            "{{kenari:router-url}}/v1",
        ),
        (
            Protocol::OpenAiChat,
            "generic-chat-completion-api",
            "{{kenari:router-url}}/v1",
        ),
    ] {
        let v = render_custom_model(&m, protocol, TEST_KEY_ENV);
        assert_eq!(v["provider"], provider, "{protocol:?}");
        assert_eq!(v["baseUrl"], url, "{protocol:?}");
    }
}

#[test]
fn a_local_gateway_is_the_routers_and_no_model_names_it() {
    // KENARI_BASE_URL reaches every harness through the router (R90): the file names only
    // the router, whatever the gateway is.
    let mut w = with_model("rich", "claude-fable-5");
    w.gateway = kenari_core::endpoint::Gateway::parse("http://127.0.0.1:8123", true).unwrap();
    let plan = launch(&w, &[]);
    for model in models(&plan) {
        let url = model["baseUrl"].as_str().unwrap();
        assert!(url.starts_with("{{kenari:router-url}}"), "{url}");
        assert!(!url.contains("8123"), "{url}");
    }
    assert_eq!(
        plan.router.as_ref().unwrap().kenari_base,
        "http://127.0.0.1:8123"
    );
}

#[test]
fn the_display_name_is_prefixed_and_falls_back_to_the_id() {
    let named = spec(json!({"id": "m", "name": "Model M"}));
    let bare = spec(json!({"id": "m"}));
    let name = |s: &ModelSpec| {
        render_custom_model(s, Protocol::OpenAiChat, TEST_KEY_ENV)["displayName"].clone()
    };
    assert_eq!(name(&named), "Kenari Model M");
    assert_eq!(name(&bare), "Kenari m");
}

#[test]
fn max_output_is_written_only_when_published() {
    let with = spec(json!({"id": "m", "max_output_tokens": 64000}));
    let without = spec(json!({"id": "m"}));
    let render = |s: &ModelSpec| render_custom_model(s, Protocol::OpenAiChat, TEST_KEY_ENV);
    assert_eq!(render(&with)["maxOutputTokens"], 64000);
    assert!(render(&without).get("maxOutputTokens").is_none());
}

#[test]
fn image_support_is_switched_off_only_by_a_published_list_without_it() {
    let render = |input: Value| {
        render_custom_model(
            &spec(json!({"id": "m", "modalities": {"input": input}})),
            Protocol::OpenAiChat,
            TEST_KEY_ENV,
        )
    };
    // Droid's default is image input on: unknown (empty) keeps it.
    assert!(render(json!([])).get("noImageSupport").is_none());
    assert!(render(json!(["text", "image"]))
        .get("noImageSupport")
        .is_none());
    assert_eq!(render(json!(["text", "file"]))["noImageSupport"], true);
    assert_eq!(render(json!(["text"]))["noImageSupport"], true);
}

// R90 item 3: the router adds `X-Kenari-Client` (the CLI hands it
// `attribution_headers("droid", ..)`, with the detected version), so no model carries
// `extraHeaders`, on or off.
#[test]
fn the_router_adds_attribution_so_no_model_carries_extra_headers() {
    let m = spec(json!({"id": "m"}));
    assert!(render_custom_model(&m, Protocol::OpenAiChat, TEST_KEY_ENV)
        .get("extraHeaders")
        .is_none());

    let mut w = with_model("rich", "claude-fable-5");
    w.detection.version = Some("0.235.1".parse().unwrap());
    for attribution in [true, false] {
        let plan = Droid
            .launch(&LaunchCx {
                shared: SharedCx {
                    attribution,
                    ..w.shared()
                },
                detection: &w.detection,
                args: &[],
                trace: false,
            })
            .unwrap();
        assert!(models(&plan)
            .iter()
            .all(|m| m.get("extraHeaders").is_none()));
        assert!(!serde_json::to_string(&plan)
            .unwrap()
            .contains("X-Kenari-Client"));
    }
    assert_eq!(
        w.shared().attribution_headers("droid", &w.detection)[0].1,
        "kenari/0.1.0 droid/0.235.1"
    );
}

#[test]
fn anthropic_models_go_over_messages_openai_models_over_responses_the_rest_over_chat() {
    let w = World::new(specs(vec![
        json!({"id": "c", "owned_by": "anthropic", "endpoints": ["chat"],
            "protocols": ["anthropic-messages", "openai-chat", "openai-responses"]}),
        json!({"id": "o", "owned_by": "openai", "endpoints": ["chat"],
            "protocols": ["openai-chat", "openai-responses"]}),
        json!({"id": "g", "owned_by": "z-ai", "endpoints": ["chat"],
            "protocols": ["openai-chat", "openai-responses"]}),
        // Anthropic's model without Messages published falls back to Chat.
        json!({"id": "c2", "owned_by": "anthropic", "endpoints": ["chat"],
            "protocols": ["openai-chat"]}),
        // A model that only speaks Responses is still usable.
        json!({"id": "r", "owned_by": "x", "endpoints": ["chat"],
            "protocols": ["openai-responses"]}),
    ]));
    let m = models(&launch(&w, &[]));
    let provider = |id: &str| entry(&m, id)["provider"].as_str().unwrap().to_string();
    assert_eq!(provider("c"), "anthropic");
    assert_eq!(provider("o"), "openai");
    assert_eq!(provider("g"), "generic-chat-completion-api");
    assert_eq!(provider("c2"), "generic-chat-completion-api");
    assert_eq!(provider("r"), "openai");
}

#[test]
fn a_chat_model_that_published_no_protocols_is_chat_and_one_without_a_chat_endpoint_is_not_listed()
{
    // `glm-5-2` is a chat model that published nothing else: the catalog infers its
    // protocols and Droid gets Chat Completions. `mystery` has no chat endpoint, so it is
    // never offered, even by id (R62).
    let mut w = with_model("sparse", "glm-5-2");
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    let m = models(&launch(&w, &[]));
    assert_eq!(m.len(), 1);
    for e in &m {
        assert_eq!(e["provider"], "generic-chat-completion-api");
        assert_eq!(e["baseUrl"], "{{kenari:router-url}}/v1");
        assert!(e.get("maxOutputTokens").is_none() && e.get("noImageSupport").is_none());
    }
}

#[test]
fn effort_becomes_reasoning_effort_and_an_unknown_level_is_dropped_with_a_warning() {
    let mut w = with_model("rich", "claude-fable-5");
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &["exec"]);
    assert_eq!(settings(&plan)["reasoningEffort"], "high");
    assert!(plan.notices.is_empty(), "high is advertised by fable");

    // Advertised levels are not Droid's business, but a pin the model lacks is said.
    w.choices.effort = Some(Effort("minimal".into()));
    let plan = launch(&w, &[]);
    assert_eq!(settings(&plan)["reasoningEffort"], "minimal");
    assert!(
        all_notice_text(&plan).contains("does not advertise minimal, only"),
        "{}",
        all_notice_text(&plan)
    );

    w.choices.effort = Some(Effort("turbo".into()));
    let plan = launch(&w, &[]);
    assert!(settings(&plan).get("reasoningEffort").is_none());
    let notes = all_notice_text(&plan);
    assert!(notes.contains("ignoring effort \"turbo\""), "{notes}");
    assert!(plan.notices.iter().any(|n| n.level == NoticeLevel::Warning));
}

#[test]
fn the_interactive_apps_factory_login_is_said_up_front_but_not_for_exec() {
    let w = with_model("rich", "claude-fable-5");
    for args in [&[][..], &["resume"], &["fix the bug"], &["--auto", "low"]] {
        let notes = all_notice_text(&launch(&w, args));
        assert!(
            notes.contains("asks for a Factory login"),
            "{args:?}: {notes}"
        );
    }
    assert!(all_notice_text(&launch(&w, &["exec", "hi"])).is_empty());
}

// ---- options and guide ----

#[test]
fn the_options_are_the_ones_the_plan_reads() {
    let keys: Vec<&str> = Droid.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model", "preset", "effort"]);
    let table = |v: Value| -> std::collections::BTreeMap<String, Value> {
        v.as_object().unwrap().clone().into_iter().collect()
    };
    assert!(Droid
        .validate_options(&table(json!({"model": "x", "effort": "high"})))
        .is_ok());
    let err = Droid
        .validate_options(&table(json!({"small_model": "x"})))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("unknown key \"harness.droid.small_model\""),
        "{err}"
    );
}

#[test]
fn the_guide_gives_the_manual_setup_with_the_right_urls() {
    let w = World::new(catalog("rich"));
    let guide = Droid.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("\"baseUrl\": \"https://kenari.id/v1\""),
        "{text}"
    );
    assert!(
        text.contains("baseUrl https://kenari.id for Claude"),
        "{text}"
    );
    assert!(text.contains("${KENARI_API_KEY}"));
    assert!(text.contains("Factory"));
    assert!(!text.contains("kn-"));
    assert_eq!(Droid.meta().id, "droid");
    assert!(!guide.links.is_empty());
}

// ---- snapshots ----

#[test]
fn snapshot_rich_catalog_with_the_default_model_chosen() {
    let w = with_model("rich", "claude-fable-5");
    insta::assert_json_snapshot!(view(&launch(&w, &["exec", "hi"])));
}

#[test]
fn snapshot_rich_catalog_without_a_chosen_model() {
    let w = World::new(catalog("rich"));
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_sparse_catalog_listed_by_id() {
    let mut w = with_model("sparse", "glm-5-2");
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_live_catalog_with_an_effort_and_a_local_gateway() {
    let mut w = with_model("live", "claude-sonnet-5");
    w.choices.effort = Some(Effort("high".into()));
    w.gateway = Gateway::parse("http://127.0.0.1:8123", true).unwrap();
    w.detection.version = Some("0.235.0".parse().unwrap());
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn every_catalog_keeps_the_key_discipline() {
    for name in ["rich", "sparse", "live"] {
        let mut w = World::new(catalog(name));
        if name == "sparse" {
            w.choices.preset = Preset::Ids(vec!["glm-5-2".into()]);
        }
        assert_key_discipline(&launch(&w, &["-r"]));
    }
}
