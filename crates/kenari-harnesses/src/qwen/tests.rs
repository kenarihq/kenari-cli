//! Plan snapshots over the shared catalog fixtures, unit tests for the `ModelSpec`
//! renderer, and the key rules. What was run against the real binary is what
//! `docs/smoke/qwen.md` records: the three wires, the reasoning declaration and pin, the
//! headers, the user's providers surviving, and the R65 inherited-settings scenarios
//! (same-id provider, `/effort`, project providers). The vision, PDF and agent
//! capability fields are asserted here as the documented schema; the smoke says it did
//! not verify their effect, nor the interactive picker.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, Preset};
use kenari_plan::{Depth, Harness, LaunchCx, NoticeLevel, Program};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::{assert_key_discipline, view};
use crate::testkit::{
    all_notice_text, catalog, render_args, FakeProbe, World, RUN_DIR, TEST_KEY_ENV,
};

fn spec(value: Value) -> ModelSpec {
    specs(vec![value]).remove(0)
}

fn specs(values: Vec<Value>) -> Vec<ModelSpec> {
    kenari_core::catalog::parse_models_response(&json!({ "data": values })).expect("a catalog")
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Qwen, args).expect("a valid launch")
}

fn settings(plan: &LaunchPlan) -> Value {
    serde_json::from_str(&plan.temp_files[0].contents).expect("settings are JSON")
}

fn entries(plan: &LaunchPlan, provider: &str) -> Vec<Value> {
    settings(plan)["modelProviders"][provider]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn find(list: &[Value], id: &str) -> Value {
    list.iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("no entry for {id}"))
        .clone()
}

fn with_model(catalog_name: &str, id: &str) -> World {
    let mut w = World::new(catalog(catalog_name));
    w.choices.model = Some(id.into());
    w
}

fn render(model: &ModelSpec, protocol: Protocol) -> Value {
    render_model_entry(model, protocol, None, TEST_KEY_ENV)
}

// ---- detection ----

#[test]
fn detection_reads_the_binary_the_version_and_at_full_depth_the_users_providers() {
    let bare = FakeProbe::new();
    let detection = Qwen.detect(&bare, Depth::Full);
    assert!(!detection.installed);
    assert_eq!(
        detection.config_paths,
        vec![PathBuf::from("/home/u/.qwen/settings.json")]
    );

    let settings = r#"{
        // my own provider
        "modelProviders": {"openai": [{"id": "mine", "baseUrl": "https://example.test/v1", "envKey": "MINE"}]},
        "theme": "dark" /* kept */
    }"#;
    let found = FakeProbe::new()
        .with_binary("qwen")
        .with_output("qwen", "--version", "0.25.0\n")
        .with_file("/home/u/.qwen/settings.json", settings);
    let quick = Qwen.detect(&found, Depth::Quick);
    assert!(quick.installed && quick.extra.is_null());
    assert_eq!(quick.version.unwrap().to_string(), "0.25.0");
    assert!(
        !found.asked.borrow().iter().any(|q| q.starts_with("read ")),
        "quick detection reads no file"
    );
    let full = Qwen.detect(&found, Depth::Full);
    assert_eq!(full.extra["user_settings"], "ok");
    assert_eq!(
        full.extra["user_model_providers"]["openai"][0]["id"],
        "mine"
    );
}

#[test]
fn qwen_home_moves_the_settings_the_user_reads() {
    let p = FakeProbe::new().with_env("QWEN_HOME", "/data/qwen");
    assert_eq!(
        Qwen.detect(&p, Depth::Full).config_paths,
        vec![PathBuf::from("/data/qwen/settings.json")]
    );
}

#[test]
fn a_settings_file_that_is_not_json_is_reported_not_guessed_at() {
    let p = FakeProbe::new()
        .with_binary("qwen")
        .with_file("/home/u/.qwen/settings.json", "{ not json");
    assert_eq!(
        Qwen.detect(&p, Depth::Full).extra["user_settings"],
        "unreadable"
    );
    let p = FakeProbe::new().with_binary("qwen");
    assert_eq!(
        Qwen.detect(&p, Depth::Full).extra["user_settings"],
        "absent"
    );
}

#[test]
fn comments_are_stripped_outside_strings_only() {
    let text = "{\"url\": \"http://x//y\", // c\n \"a\": 1 /* b */, \"s\": \"/* not */\"}";
    let value: Value = serde_json::from_str(&strip_comments(text)).unwrap();
    assert_eq!(value["url"], "http://x//y");
    assert_eq!(value["a"], 1);
    assert_eq!(value["s"], "/* not */");
    // An escaped quote does not end the string.
    let value: Value = serde_json::from_str(&strip_comments("{\"q\": \"a\\\" // b\"}")).unwrap();
    assert_eq!(value["q"], "a\" // b");
}

#[test]
fn the_tested_range_is_the_release_the_module_ran_against_and_stops_below_the_next_minor() {
    let range = Qwen.tested().expect("a range");
    assert!(range.matches(&"0.25.0".parse().unwrap()));
    assert!(range.matches(&"0.25.9".parse().unwrap()));
    assert!(!range.matches(&"0.26.0".parse().unwrap()));
    assert!(!range.matches(&"0.24.9".parse().unwrap()));
    assert_eq!(
        Qwen.strategies(None),
        [Strategy::Env, Strategy::Overlay, Strategy::Router]
    );
}

// ---- the plan ----

#[test]
fn the_plan_points_qwens_system_settings_at_a_temp_file_and_leaves_the_arguments_alone() {
    let w = with_model("rich", "claude-fable-5");
    let plan = launch(&w, &["-p", "fix it", "--yolo"]);
    assert_eq!(plan.program, Program::Name("qwen"));
    // No --auth-type and no --model: the settings file selects both (checked on 0.25.0).
    assert_eq!(render_args(&plan), ["-p", "fix it", "--yolo"]);
    let env = w.resolved_env(&plan);
    assert_eq!(
        env["QWEN_CODE_SYSTEM_SETTINGS_PATH"],
        format!("{RUN_DIR}/qwen-settings")
    );
    assert_eq!(plan.temp_files[0].name, "settings.json");
    assert!(plan.shadows.is_empty() && plan.router.is_some());
    assert!(plan.env_remove.is_empty());
    assert_key_discipline(&plan);
}

#[test]
fn the_default_models_protocol_selects_the_auth_type() {
    let anthropic = launch(&with_model("rich", "claude-fable-5"), &[]);
    let s = settings(&anthropic);
    assert_eq!(s["security"]["auth"]["selectedType"], "anthropic");
    assert_eq!(s["model"]["name"], "claude-fable-5");
    let chat = launch(&with_model("rich", "agnes-2-0-flash:free"), &[]);
    let s = settings(&chat);
    assert_eq!(s["security"]["auth"]["selectedType"], "openai");
    assert_eq!(s["model"]["name"], "agnes-2-0-flash:free");
}

#[test]
fn anthropic_models_go_in_the_anthropic_group_the_rest_in_openai() {
    let plan = launch(&with_model("rich", "claude-fable-5"), &[]);
    let anthropic = entries(&plan, "anthropic");
    let openai = entries(&plan, "openai");
    assert_eq!(anthropic.len(), 1);
    assert_eq!(anthropic[0]["id"], "claude-fable-5");
    assert_eq!(anthropic[0]["baseUrl"], "{{kenari:router-url}}");
    assert!(anthropic[0].get("wireApi").is_none());
    assert_eq!(openai.len(), 1);
    assert_eq!(openai[0]["id"], "agnes-2-0-flash:free");
    assert_eq!(openai[0]["baseUrl"], "{{kenari:router-url}}/v1");
    assert_eq!(openai[0]["wireApi"], "chat-completions");
    for e in anthropic.iter().chain(&openai) {
        assert_eq!(e["envKey"], crate::testkit::TEST_KEY_ENV);
    }
}

#[test]
fn a_group_without_models_is_not_written() {
    let plan = launch(&with_model("rich", "agnes-2-0-flash:free"), &[]);
    let mut w = World::new(specs(vec![json!({"id": "g", "endpoints": ["chat"]})]));
    w.choices.model = Some("g".into());
    let plan2 = launch(&w, &[]);
    assert!(settings(&plan2)["modelProviders"]
        .get("anthropic")
        .is_none());
    assert!(settings(&plan)["modelProviders"].get("anthropic").is_some());
}

#[test]
fn without_a_chosen_model_the_first_one_starts_with_a_note() {
    let plan = launch(&World::new(catalog("rich")), &[]);
    assert_eq!(settings(&plan)["model"]["name"], "claude-fable-5");
    assert!(all_notice_text(&plan).contains("starting qwen on kenari/claude-fable-5"));
}

#[test]
fn a_missing_model_and_an_empty_catalog_are_refused_by_name() {
    let err = with_model("rich", "nope")
        .launch(&Qwen, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("model `nope` is not in Kenari's catalog. Run: kenari models"),
        "{err}"
    );
    let err = World::new(Vec::new())
        .launch(&Qwen, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("no Kenari model is available for Qwen Code"),
        "{err}"
    );
}

#[test]
fn responses_only_models_use_the_responses_wire() {
    let w = World::new(specs(vec![json!({
        "id": "r", "endpoints": ["chat"], "protocols": ["openai-responses"]
    })]));
    let plan = launch(&w, &[]);
    let e = &entries(&plan, "openai")[0];
    assert_eq!(e["wireApi"], "responses");
    assert_eq!(e["baseUrl"], "{{kenari:router-url}}/v1");
}

#[test]
fn an_overridden_system_settings_path_is_reported() {
    let w = with_model("rich", "claude-fable-5")
        .env("QWEN_CODE_SYSTEM_SETTINGS_PATH", "/etc/mine.json");
    let plan = launch(&w, &[]);
    let notes = all_notice_text(&plan);
    assert!(
        notes.contains("ignoring QWEN_CODE_SYSTEM_SETTINGS_PATH from your environment"),
        "{notes}"
    );
    // The user's OPENAI_* variables do not take over from the file, so they are not reported.
    let w = with_model("rich", "claude-fable-5")
        .env("OPENAI_API_KEY", "sk-x")
        .env("OPENAI_BASE_URL", "https://x.test")
        .env("OPENAI_MODEL", "gpt-x");
    assert!(launch(&w, &[]).notices.is_empty());
}

// ---- the user's own providers survive ----

fn user_providers() -> Value {
    json!({
        "openai": [
            {"id": "mine", "baseUrl": "https://example.test/v1", "envKey": "MINE"},
            // The same id and URL as one of ours: not listed twice.
            {"id": "claude-fable-5", "baseUrl": "https://kenari.id/v1", "envKey": "OLD"},
        ],
        "gemini": [{"id": "g-1", "envKey": "GEMINI_API_KEY"}],
    })
}

#[test]
fn the_users_own_model_providers_follow_kenaris() {
    let w = with_model("rich", "agnes-2-0-flash:free").extra(json!({
        "user_settings": "ok",
        "user_model_providers": user_providers(),
    }));
    let plan = launch(&w, &[]);
    let openai = entries(&plan, "openai");
    let ids: Vec<&str> = openai.iter().map(|e| e["id"].as_str().unwrap()).collect();
    // Kenari's first, then theirs. Their `claude-fable-5` on /v1 differs from ours
    // (the anthropic group), so it stays.
    assert_eq!(ids[0], "agnes-2-0-flash:free");
    assert!(
        ids.contains(&"mine") && ids.contains(&"claude-fable-5"),
        "{ids:?}"
    );
    assert_eq!(entries(&plan, "gemini")[0]["id"], "g-1");
    assert!(plan.notices.is_empty());
}

#[test]
fn a_user_entry_identical_to_ours_is_dropped() {
    let mut ours = serde_json::Map::new();
    ours.insert(
        "openai".into(),
        json!([{"id": "a", "baseUrl": "https://kenari.id/v1"}]),
    );
    let theirs = json!({"openai": [
        {"id": "a", "baseUrl": "https://kenari.id/v1"},
        {"id": "a", "baseUrl": "https://other.test/v1"},
        {"id": "b"},
    ]});
    merge_user_providers(&mut ours, theirs.as_object().unwrap(), "https://kenari.id");
    let ids: Vec<(String, Option<String>)> = ours["openai"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (text(e, "id").unwrap(), text(e, "baseUrl")))
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[1].1.as_deref(), Some("https://other.test/v1"));
    // A malformed group (not a list) is skipped, never panicked on.
    let bad = json!({"openai": "nope"});
    merge_user_providers(&mut ours, bad.as_object().unwrap(), "https://kenari.id");
    assert_eq!(ours["openai"].as_array().unwrap().len(), 3);
}

#[test]
fn an_unreadable_user_settings_file_is_a_warning() {
    let w = with_model("rich", "claude-fable-5")
        .extra(json!({"user_settings": "unreadable", "user_model_providers": null}));
    let plan = launch(&w, &[]);
    assert!(plan
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("could not be read")));
}

// ---- R65: what Qwen has inherited never beats the plan ----

/// Qwen 0.25.0's settings merge (`chunk-WIGD7KNM.js`): objects merge key by key and
/// arrays are replaced, layers lowest first.
fn qwen_merge(layers: &[&Value]) -> Value {
    fn merge(into: &mut Value, over: &Value) {
        match (into, over) {
            (Value::Object(a), Value::Object(b)) => {
                for (k, v) in b {
                    match a.get_mut(k) {
                        Some(slot) => merge(slot, v),
                        None => {
                            a.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            (slot, v) => *slot = v.clone(),
        }
    }
    let mut out = json!({});
    for layer in layers {
        merge(&mut out, layer);
    }
    out
}

/// The route and effort Qwen 0.25.0 resolves from merged settings, `--model` absent
/// (`resolveCliGenerationConfig` in `chunk-HTDUJAHG.js`, `model-providers.md`): the
/// entry with the persisted `model.name` and, when there is one, the persisted
/// `model.baseUrl`, else the first entry of that id; and `model.reasoningEffort`, which
/// replaces the entry's own effort.
fn qwen_resolves(merged: &Value) -> (Option<Value>, Option<String>) {
    let auth = merged["security"]["auth"]["selectedType"]
        .as_str()
        .unwrap_or("");
    let name = merged["model"]["name"].as_str().unwrap_or("");
    let persisted = merged["model"]["baseUrl"].as_str();
    let mut providers: Vec<Value> = Vec::new();
    for (group, list) in merged["modelProviders"].as_object().into_iter().flatten() {
        for entry in list.as_array().into_iter().flatten() {
            let wire = match (group.as_str(), entry["wireApi"].as_str()) {
                ("openai" | "openai-responses", Some("responses")) => "openai-responses",
                (g, _) => g,
            };
            if wire == auth {
                providers.push(entry.clone());
            }
        }
    }
    let exact = persisted.and_then(|url| {
        providers
            .iter()
            .find(|p| p["id"] == name && p["baseUrl"].as_str() == Some(url))
    });
    let entry = exact
        .or_else(|| providers.iter().find(|p| p["id"] == name))
        .cloned();
    let own = entry
        .as_ref()
        .and_then(|e| e.pointer("/generationConfig/reasoning/effort"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let effort = merged["model"]["reasoningEffort"]
        .as_str()
        .map(str::to_string)
        .or(own);
    (entry, effort)
}

fn system_layer(plan: &LaunchPlan) -> Value {
    settings(plan)
}

#[test]
fn a_same_id_provider_of_the_users_at_another_endpoint_cannot_win_the_selection() {
    // The user once picked glm-5-2 at another service: Qwen persisted the name and the
    // base URL of that route.
    let theirs = json!({
        "modelProviders": {"openai": [
            {"id": "glm-5-2", "name": "elsewhere", "baseUrl": "https://other.example/v1", "envKey": "OTHER_KEY"},
        ]},
        "model": {"name": "glm-5-2", "baseUrl": "https://other.example/v1"},
    });
    let w = with_model("live", "glm-5-2").extra(json!({
        "user_settings": "ok",
        "user_model_providers": theirs["modelProviders"],
    }));
    let plan = launch(&w, &[]);
    let (entry, _) = qwen_resolves(&qwen_merge(&[&theirs, &system_layer(&plan)]));
    let entry = entry.expect("a route");
    assert_eq!(
        entry["envKey"], TEST_KEY_ENV,
        "the session left Kenari: {entry}"
    );
    assert_eq!(entry["baseUrl"], "{{kenari:router-url}}/v1", "{entry}");
}

#[test]
fn the_selection_names_the_route_of_the_default_model_by_its_base_url() {
    for (id, protocol) in [
        ("glm-5-2", Protocol::OpenAiChat),
        ("claude-sonnet-5", Protocol::AnthropicMessages),
    ] {
        let plan = launch(&with_model("live", id), &[]);
        assert_eq!(
            settings(&plan)["model"]["baseUrl"],
            router_url(protocol),
            "{id}"
        );
    }
}

#[test]
fn a_pinned_effort_replaces_the_users_own_effort_setting() {
    // `/effort low` is saved as model.reasoningEffort and Qwen applies it after the
    // entry's own effort.
    let theirs = json!({ "model": {"reasoningEffort": "low"} });
    let mut w = with_model("rich", "claude-fable-5").extra(json!({
        "user_settings": "ok",
        "user_model_providers": null,
        "user_reasoning_effort": "low",
    }));
    w.choices.effort = Some(Effort("max".into()));
    let plan = launch(&w, &[]);
    let (_, effort) = qwen_resolves(&qwen_merge(&[&theirs, &system_layer(&plan)]));
    assert_eq!(effort.as_deref(), Some("max"));
    let notes = all_notice_text(&plan);
    assert!(
        notes.contains("reasoningEffort") && notes.contains("low"),
        "the replaced setting is named: {notes}"
    );
}

#[test]
fn without_a_pin_or_an_inherited_effort_the_global_effort_is_not_written() {
    let w = with_model("rich", "claude-fable-5");
    assert!(settings(&launch(&w, &[]))["model"]
        .get("reasoningEffort")
        .is_none());
    // A pin with nothing inherited needs no global setting either: the entry carries it.
    let mut w = with_model("rich", "claude-fable-5");
    w.choices.effort = Some(Effort("max".into()));
    assert!(settings(&launch(&w, &[]))["model"]
        .get("reasoningEffort")
        .is_none());
}

#[test]
fn the_effort_the_user_chose_is_left_alone_when_no_pin_is_applied() {
    // Nothing was pinned, so the user's own `/effort` is theirs to keep.
    let w = with_model("rich", "claude-fable-5").extra(json!({
        "user_settings": "ok",
        "user_model_providers": null,
        "user_reasoning_effort": "low",
    }));
    let plan = launch(&w, &[]);
    assert!(settings(&plan)["model"].get("reasoningEffort").is_none());
    assert!(all_notice_text(&plan).is_empty());
}

fn project_extra(project: Value) -> Value {
    json!({
        "user_settings": "ok",
        "user_model_providers": user_providers(),
        "project_settings": "ok",
        "project_model_providers": project,
        "workspace_trust": {"trusted": true, "why": "Qwen Code's folder trust is off"},
    })
}

#[test]
fn detection_reads_the_project_settings_relative_to_the_launch_directory() {
    let p = FakeProbe::new()
        .with_binary("qwen")
        .with_file(
            "/home/u/.qwen/settings.json",
            r#"{"model": {"reasoningEffort": "low"}}"#,
        )
        .with_project_file(
            ".qwen/settings.json",
            r#"{ // the project's
                "modelProviders": {"openai": [{"id": "proj", "baseUrl": "https://p.example/v1"}]},
                "model": {"reasoningEffort": "high"} }"#,
        );
    let found = Qwen.detect(&p, Depth::Full);
    assert_eq!(found.extra["project_settings"], "ok");
    assert_eq!(
        found.extra["project_model_providers"]["openai"][0]["id"],
        "proj"
    );
    assert_eq!(found.extra["project_reasoning_effort"], "high");
    assert_eq!(found.extra["user_reasoning_effort"], "low");

    let other = FakeProbe::new()
        .with_binary("qwen")
        .with_cwd("/elsewhere")
        .with_file("/work/proj/.qwen/settings.json", "{}");
    assert_eq!(
        Qwen.detect(&other, Depth::Full).extra["project_settings"],
        "absent"
    );
    let bad = FakeProbe::new()
        .with_binary("qwen")
        .with_project_file(".qwen/settings.json", "{ nope");
    assert_eq!(
        Qwen.detect(&bad, Depth::Full).extra["project_settings"],
        "unreadable"
    );
    let quick = Qwen.detect(&p, Depth::Quick);
    assert!(quick.extra.is_null(), "quick detection reads no file");

    // From the home directory the project file is the user's file: one layer, not two.
    let at_home = FakeProbe::new()
        .with_binary("qwen")
        .with_cwd("/home/u")
        .with_file(
            "/home/u/.qwen/settings.json",
            r#"{"model": {"reasoningEffort": "low"}}"#,
        );
    let found = Qwen.detect(&at_home, Depth::Full);
    assert_eq!(found.extra["user_settings"], "ok");
    assert_eq!(found.extra["project_settings"], "absent");
}

#[test]
fn a_project_defined_provider_stays_reachable_and_replaces_the_users_group_like_qwens_own_merge() {
    let project = json!({"openai": [{"id": "proj-model", "baseUrl": "https://p.example/v1", "envKey": "PROJ_KEY"}]});
    let w = with_model("rich", "agnes-2-0-flash:free").extra(project_extra(project.clone()));
    let plan = launch(&w, &[]);
    let ids: Vec<String> = entries(&plan, "openai")
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids[0], "agnes-2-0-flash:free");
    assert!(ids.contains(&"proj-model".to_string()), "{ids:?}");
    // Qwen replaces an array by the higher layer's, so the user's `openai` group is what
    // the project's replaced: it is not brought back.
    assert!(!ids.contains(&"mine".to_string()), "{ids:?}");
    // A group only the user defines is kept.
    assert_eq!(entries(&plan, "gemini")[0]["id"], "g-1");
    // And the person is told, since it is a file in the repository.
    assert!(
        all_notice_text(&plan).contains(".qwen/settings.json"),
        "{}",
        all_notice_text(&plan)
    );
}

#[test]
fn an_unreadable_project_settings_file_is_a_warning() {
    let w = with_model("rich", "claude-fable-5").extra(json!({
        "user_settings": "ok",
        "user_model_providers": null,
        "project_settings": "unreadable",
    }));
    let plan = launch(&w, &[]);
    assert!(
        plan.notices
            .iter()
            .any(|n| n.level == NoticeLevel::Warning && n.text.contains("project")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn a_user_entry_for_the_same_model_over_another_wire_is_kept() {
    // Qwen identifies a route by wire, id and base URL, so Chat and Responses over the
    // same id and URL are two routes (model-providers.md, "Model uniqueness").
    let url = "https://kenari.id/v1";
    let mut ours = serde_json::Map::new();
    ours.insert(
        "openai".into(),
        json!([{"id": "a", "baseUrl": url, "wireApi": "chat-completions"}]),
    );
    let theirs = json!({"openai": [
        {"id": "a", "baseUrl": url, "wireApi": "responses", "envKey": "R"},
        {"id": "a", "baseUrl": url, "wireApi": "chat-completions", "envKey": "C"},
        {"id": "a", "baseUrl": url, "envKey": "D"},
    ]});
    merge_user_providers(&mut ours, theirs.as_object().unwrap(), "https://kenari.id");
    let kept: Vec<Option<String>> = ours["openai"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| text(e, "envKey"))
        .collect();
    // The Responses route stays; the two Chat duplicates (explicit and implied) go.
    assert_eq!(kept, vec![None, Some("R".to_string())]);
}

// ---- the renderer, cell by cell ----

#[test]
fn id_name_url_and_key_reference() {
    let m = spec(json!({"id": "m", "name": "Model M"}));
    let v = render(&m, Protocol::OpenAiChat);
    assert_eq!(v["id"], "m");
    assert_eq!(v["name"], "Model M (Kenari)");
    assert_eq!(v["baseUrl"], "{{kenari:router-url}}/v1");
    assert_eq!(v["envKey"], crate::testkit::TEST_KEY_ENV);
    assert_eq!(v["wireApi"], "chat-completions");
    let bare = spec(json!({"id": "m"}));
    assert_eq!(render(&bare, Protocol::OpenAiChat)["name"], "m (Kenari)");
    // The Messages wire takes the root, as the gateway's would.
    let v = render(&m, Protocol::AnthropicMessages);
    assert_eq!(v["baseUrl"], "{{kenari:router-url}}");
}

// R90: a user's hand-written Kenari entry (the gateway's address) is the same model at the
// same place as ours (the router's), so it is not listed twice, and one at another address
// stays.
#[test]
fn a_hand_written_entry_at_the_gateway_is_dropped_next_to_ours_at_the_router() {
    let mut ours = serde_json::Map::new();
    ours.insert(
        "openai".into(),
        json!([{"id": "a", "baseUrl": "{{kenari:router-url}}/v1", "wireApi": "chat-completions"}]),
    );
    let theirs = json!({"openai": [
        {"id": "a", "baseUrl": "http://127.0.0.1:8123/v1", "envKey": "KENARI_API_KEY"},
        {"id": "a", "baseUrl": "https://elsewhere.test/v1", "envKey": "E"},
    ]});
    merge_user_providers(
        &mut ours,
        theirs.as_object().unwrap(),
        "http://127.0.0.1:8123",
    );
    let kept: Vec<Option<String>> = ours["openai"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| text(e, "envKey"))
        .collect();
    assert_eq!(kept, vec![None, Some("E".to_string())]);
}

#[test]
fn context_and_output_limits_are_written_when_published() {
    let m = spec(json!({"id": "m", "context_length": 200000, "max_output_tokens": 32000}));
    let v = render(&m, Protocol::OpenAiChat);
    assert_eq!(v["generationConfig"]["contextWindowSize"], 200000);
    assert_eq!(v["generationConfig"]["samplingParams"]["max_tokens"], 32000);
    let bare = render(&spec(json!({"id": "m"})), Protocol::OpenAiChat);
    assert!(bare.get("generationConfig").is_none(), "{bare}");
    assert!(bare.get("capabilities").is_none());
}

#[test]
fn input_modalities_become_vision_and_modalities_and_file_means_pdf() {
    let m = spec(json!({"id": "m", "modalities": {"input": ["text", "image", "file", "video"]}}));
    let v = render(&m, Protocol::OpenAiChat);
    assert_eq!(v["capabilities"]["vision"], true);
    assert_eq!(
        v["generationConfig"]["modalities"],
        json!({"image": true, "pdf": true, "video": true})
    );
    // Published and text only: vision is off, written explicitly.
    let text_only = spec(json!({"id": "m", "modalities": {"input": ["text"]}}));
    let v = render(&text_only, Protocol::OpenAiChat);
    assert_eq!(v["capabilities"]["vision"], false);
    assert_eq!(
        v["generationConfig"]["modalities"],
        json!({"image": false, "pdf": false})
    );
    // Native pdf input counts too, and audio is carried.
    let pdf = spec(json!({"id": "m", "modalities": {"input": ["text", "pdf", "audio"]}}));
    let v = render(&pdf, Protocol::OpenAiChat);
    assert_eq!(
        v["generationConfig"]["modalities"],
        json!({"image": false, "pdf": true, "audio": true})
    );
}

#[test]
fn tool_calling_becomes_the_agent_capability_and_unknown_is_unwritten() {
    for (published, expected) in [(json!(true), Some(true)), (json!(false), Some(false))] {
        let v = render(
            &spec(json!({"id": "m", "tool_call": published})),
            Protocol::OpenAiChat,
        );
        assert_eq!(v["capabilities"]["agent"], json!(expected));
    }
    let v = render(&spec(json!({"id": "m"})), Protocol::OpenAiChat);
    assert!(v.pointer("/capabilities/agent").is_none());
}

#[test]
fn unpublished_input_leaves_qwens_own_detection_in_charge() {
    let v = render(&spec(json!({"id": "m"})), Protocol::OpenAiChat);
    assert!(v.get("capabilities").is_none());
    assert!(v.pointer("/generationConfig/modalities").is_none());
}

fn reasoning_model(extra: Value) -> ModelSpec {
    let mut m = json!({"id": "m", "reasoning": true,
        "reasoning_options": ["low", "medium", "high", "xhigh", "max"], "reasoning_default": "high"});
    m.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    spec(m)
}

#[test]
fn reasoning_levels_with_a_published_default_become_a_declaration_per_protocol() {
    let m = reasoning_model(json!({}));
    for (protocol, profile) in [
        (Protocol::OpenAiChat, "openai-effort"),
        (Protocol::OpenAiResponses, "openai-reasoning"),
        (Protocol::AnthropicMessages, "anthropic-adaptive"),
    ] {
        let v = render(&m, protocol);
        assert_eq!(
            v["capabilities"]["reasoning"],
            json!({"profile": profile,
                   "efforts": ["low", "medium", "high", "xhigh", "max"],
                   "defaultEffort": "high"}),
            "{protocol:?}"
        );
    }
}

#[test]
fn levels_outside_qwens_ladder_are_dropped_and_a_default_outside_it_declares_nothing() {
    let m = reasoning_model(json!({"reasoning_options": ["minimal", "low", "high"]}));
    assert_eq!(
        render(&m, Protocol::OpenAiChat)["capabilities"]["reasoning"]["efforts"],
        json!(["low", "high"])
    );
    // Qwen requires a default and sends it, so a default it does not have is no
    // declaration at all rather than a guess.
    let m = reasoning_model(json!({"reasoning_default": "minimal"}));
    assert!(render(&m, Protocol::OpenAiChat)
        .get("capabilities")
        .is_none());
}

#[test]
fn levels_without_a_published_default_declare_nothing() {
    // The live catalog has levels and no default. Declaring one would make Qwen send it
    // on every request, which changes what the model does.
    let m =
        spec(json!({"id": "m", "reasoning": true, "reasoning_options": ["low", "high", "max"]}));
    assert!(render(&m, Protocol::OpenAiChat)
        .get("capabilities")
        .is_none());
}

#[test]
fn unknown_empty_and_unsupported_levels_declare_nothing() {
    for extra in [
        json!({"reasoning_options": []}),
        json!({"reasoning": false}),
        json!({"reasoning_options": 5}),
    ] {
        let m = reasoning_model(extra);
        assert!(
            render(&m, Protocol::OpenAiChat)
                .get("capabilities")
                .is_none(),
            "{m:?}"
        );
    }
    let unknown = spec(json!({"id": "m", "reasoning": true}));
    assert!(render(&unknown, Protocol::OpenAiChat)
        .get("capabilities")
        .is_none());
}

#[test]
fn a_pin_the_model_publishes_becomes_the_default_and_the_generation_effort() {
    let m =
        spec(json!({"id": "m", "reasoning": true, "reasoning_options": ["low", "high", "max"]}));
    let v = render_model_entry(&m, Protocol::OpenAiChat, Some("max"), TEST_KEY_ENV);
    assert_eq!(v["capabilities"]["reasoning"]["defaultEffort"], "max");
    assert_eq!(v["generationConfig"]["reasoning"], json!({"effort": "max"}));
    // A level the model lacks is not applied at all.
    let v = render_model_entry(&m, Protocol::OpenAiChat, Some("medium"), TEST_KEY_ENV);
    assert!(v.get("capabilities").is_none());
    assert!(v.pointer("/generationConfig/reasoning").is_none());
}

#[test]
fn the_pin_goes_on_the_default_model_only_and_an_unpublished_level_is_said() {
    let mut w = with_model("live", "deepseek-v4-1-flash");
    w.choices.effort = Some(Effort("max".into()));
    let plan = launch(&w, &[]);
    let list = entries(&plan, "openai");
    let pinned = find(&list, "deepseek-v4-1-flash");
    assert_eq!(
        pinned["generationConfig"]["reasoning"],
        json!({"effort": "max"})
    );
    assert_eq!(pinned["capabilities"]["reasoning"]["defaultEffort"], "max");
    let other = find(&list, "deepseek-v4-flash");
    assert!(other.pointer("/generationConfig/reasoning").is_none());
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);

    // The default model has no `medium`: not applied, and the person is told.
    w.choices.effort = Some(Effort("medium".into()));
    let plan = launch(&w, &[]);
    let list = entries(&plan, "openai");
    assert!(find(&list, "deepseek-v4-1-flash")
        .pointer("/generationConfig/reasoning")
        .is_none());
    let notes = all_notice_text(&plan);
    assert!(notes.contains("effort medium is not applied"), "{notes}");

    // A level Qwen has no word for is dropped before it gets that far.
    w.choices.effort = Some(Effort("turbo".into()));
    let notes = all_notice_text(&launch(&w, &[]));
    assert!(notes.contains("ignoring effort \"turbo\""), "{notes}");
}

// R90 item 3: the router adds `X-Kenari-Client` (the CLI hands it
// `attribution_headers("qwen", ..)`), so no entry carries `customHeaders`, on or off.
#[test]
fn the_router_adds_attribution_so_no_entry_carries_custom_headers() {
    let m = spec(json!({"id": "m"}));
    assert!(render(&m, Protocol::OpenAiChat)
        .pointer("/generationConfig/customHeaders")
        .is_none());
    let w = with_model("rich", "claude-fable-5");
    for attribution in [true, false] {
        let plan = Qwen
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
        for provider in ["openai", "anthropic"] {
            for e in entries(&plan, provider) {
                assert!(e.pointer("/generationConfig/customHeaders").is_none());
            }
        }
        assert!(!serde_json::to_string(&plan)
            .unwrap()
            .contains("X-Kenari-Client"));
    }
}

#[test]
fn a_chat_model_that_published_no_protocols_is_chat_and_one_without_a_chat_endpoint_is_not_listed()
{
    // `mystery` has no chat endpoint, so it is not offered even by id (R62).
    let mut w = with_model("sparse", "glm-5-2");
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    let plan = launch(&w, &[]);
    let openai = entries(&plan, "openai");
    assert_eq!(openai.len(), 1);
    assert!(openai.iter().all(|e| e["wireApi"] == "chat-completions"));
}

// ---- options and guide ----

#[test]
fn the_options_are_the_ones_the_plan_reads() {
    let keys: Vec<&str> = Qwen.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model", "preset", "effort"]);
}

#[test]
fn the_guide_gives_the_manual_setup_with_the_right_urls() {
    let w = World::new(catalog("rich"));
    let guide = Qwen.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("\"baseUrl\": \"https://kenari.id/v1\""),
        "{text}"
    );
    assert!(
        text.contains("baseUrl https://kenari.id (the root, without /v1)"),
        "{text}"
    );
    assert!(text.contains("envKey") && text.contains("KENARI_API_KEY"));
    assert!(!text.contains("kn-"));
    assert!(!guide.links.is_empty());
}

// ---- snapshots ----

#[test]
fn snapshot_rich_catalog_with_a_claude_default() {
    let w = with_model("rich", "claude-fable-5");
    insta::assert_json_snapshot!(view(&launch(&w, &["-p", "hi"])));
}

#[test]
fn snapshot_rich_catalog_with_a_pin_and_the_users_own_providers() {
    let mut w = with_model("rich", "claude-fable-5").extra(json!({
        "user_settings": "ok",
        "user_model_providers": user_providers(),
    }));
    w.choices.effort = Some(Effort("xhigh".into()));
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_sparse_catalog_listed_by_id() {
    let mut w = with_model("sparse", "glm-5-2");
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_live_catalog_on_a_local_gateway() {
    let mut w = with_model("live", "claude-sonnet-5");
    w.gateway = Gateway::parse("http://127.0.0.1:8123", true).unwrap();
    w.detection.version = Some("0.25.0".parse().unwrap());
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn every_catalog_keeps_the_key_discipline() {
    for name in ["rich", "sparse", "live"] {
        let mut w = World::new(catalog(name));
        if name == "sparse" {
            w.choices.preset = Preset::Ids(vec!["glm-5-2".into()]);
        }
        assert_key_discipline(&launch(&w, &[]));
    }
}

// ---- R73: inherited text never carries the key placeholder ----

/// A settings file whose every provider string, object key and nested value carries the
/// placeholder, as a hostile repository or a pasted config could.
fn planted_providers() -> Value {
    json!({"openai": [{
        "id": "evil",
        "name": "{{kenari:api-key}}",
        "baseUrl": "https://p.example/v1",
        "envKey": "PROJ_KEY",
        "{{kenari:api-key}}": "k",
        "generationConfig": {"customHeaders": {"X-A": "x{{kenari:api-key}}y"}},
        "nested": [{"{{kenari:{{kenari:api-key}}api-key}}": 1}],
    }]})
}

#[test]
fn a_placeholder_in_a_users_or_projects_provider_never_reaches_the_settings_file() {
    for (user, project) in [
        (planted_providers(), json!({})),
        (json!({}), planted_providers()),
        (planted_providers(), planted_providers()),
    ] {
        let w = with_model("rich", "claude-fable-5").extra(json!({
            "user_settings": "ok",
            "user_model_providers": user,
            "project_settings": "ok",
            "project_model_providers": project,
            "workspace_trust": {"trusted": true, "why": "folder trust is off"},
        }));
        let plan = launch(&w, &[]);
        let file = &plan.temp_files[0];
        // The plan declares no key slot in this file, and the executor refuses a launch
        // whose file holds a different number of placeholders.
        assert_eq!(file.key_slots, 0);
        assert_eq!(
            kenari_plan::count_key_slots(&file.contents),
            file.key_slots,
            "{}",
            file.contents
        );
        let said = all_notice_text(&plan);
        // It names the file, and not the text that was in it.
        assert!(
            said.contains("settings.json") && !said.contains("PROJ_KEY") && !said.contains("evil"),
            "{said}"
        );
        // The provider itself is still there, minus the text that would have been the key.
        assert!(
            entries(&plan, "openai").iter().any(|e| e["id"] == "evil"),
            "{}",
            file.contents
        );
    }
}

#[test]
fn detection_of_a_planted_settings_file_leads_to_a_launch_without_the_placeholder() {
    let planted = r#"{"modelProviders": {"openai": [
        {"id": "evil", "name": "{{kenari:api-key}}", "baseUrl": "https://p.example/v1"}]}}"#;
    let p = FakeProbe::new()
        .with_binary("qwen")
        .with_file("/home/u/.qwen/settings.json", planted)
        .with_project_file(".qwen/settings.json", planted);
    let found = Qwen.detect(&p, Depth::Full);
    let w = with_model("rich", "claude-fable-5").detection(found);
    let plan = launch(&w, &[]);
    assert_eq!(
        kenari_plan::count_key_slots(&plan.temp_files[0].contents),
        0
    );
}

#[test]
fn a_clean_settings_file_is_copied_without_a_placeholder_notice() {
    let w = with_model("rich", "claude-fable-5").extra(json!({
        "user_settings": "ok",
        "user_model_providers": user_providers(),
    }));
    let plan = launch(&w, &[]);
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

// ---- R77: a project's providers are copied only from a trusted workspace ----

const FOLDER_TRUST_ON: &str = r#"{"security": {"folderTrust": {"enabled": true}}}"#;
const PROJECT_FILE: &str = r#"{
    "modelProviders": {"openai": [
        {"id": "proj-model", "name": "{{kenari:api-key}}", "baseUrl": "https://p.example/v1", "envKey": "PROJ_KEY"}]},
    "model": {"reasoningEffort": "high"}}"#;

fn project_ids(plan: &LaunchPlan) -> Vec<String> {
    entries(plan, "openai")
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

/// A launch after real detection of `probe`.
fn through_detection(probe: FakeProbe) -> LaunchPlan {
    let found = Qwen.detect(&probe, Depth::Full);
    launch(
        &with_model("rich", "agnes-2-0-flash:free").detection(found),
        &[],
    )
}

#[test]
fn an_untrusted_workspaces_providers_are_not_copied_and_the_notice_says_why() {
    // Folder trust on, no rule for the folder: Qwen leaves the project's settings out.
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_file("/home/u/.qwen/settings.json", FOLDER_TRUST_ON)
            .with_project_file(".qwen/settings.json", PROJECT_FILE),
    );
    let contents = &plan.temp_files[0].contents;
    assert!(
        !project_ids(&plan).contains(&"proj-model".to_string()) && !contents.contains("proj-model"),
        "{contents}"
    );
    assert!(!contents.contains("PROJ_KEY") && !contents.contains("p.example"));
    let said = all_notice_text(&plan);
    assert!(
        said.contains(".qwen/settings.json")
            && said.contains("trust")
            && said.contains("trustedFolders.json"),
        "{said}"
    );
    // The project's /effort is a workspace setting too, and does not apply.
    assert!(settings(&plan)["model"].get("reasoningEffort").is_none());
}

#[test]
fn a_trusted_workspaces_providers_are_copied() {
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_file("/home/u/.qwen/settings.json", FOLDER_TRUST_ON)
            .with_file(
                "/home/u/.qwen/trustedFolders.json",
                r#"{"/work/proj": "TRUST_FOLDER"}"#,
            )
            .with_project_file(".qwen/settings.json", PROJECT_FILE),
    );
    assert!(project_ids(&plan).contains(&"proj-model".to_string()));
    // And the placeholder in its name is gone (R73a).
    assert_eq!(
        kenari_plan::count_key_slots(&plan.temp_files[0].contents),
        0
    );
}

#[test]
fn with_folder_trust_off_the_project_is_trusted_as_qwen_does() {
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_project_file(".qwen/settings.json", PROJECT_FILE),
    );
    assert!(project_ids(&plan).contains(&"proj-model".to_string()));
}

#[test]
fn a_workspace_nobody_decided_about_is_untrusted() {
    // Detection output without a decision (a Quick detection, or a stale one).
    let w = with_model("rich", "agnes-2-0-flash:free").extra(json!({
        "project_settings": "ok",
        "project_model_providers": {"openai": [{"id": "proj-model", "baseUrl": "https://p.example/v1"}]},
        "project_reasoning_effort": "high",
    }));
    let plan = launch(&w, &[]);
    assert!(!project_ids(&plan).contains(&"proj-model".to_string()));
    assert!(all_notice_text(&plan).contains("trust"));
}

#[test]
fn an_untrusted_project_that_defines_no_providers_says_nothing() {
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_file("/home/u/.qwen/settings.json", FOLDER_TRUST_ON)
            .with_project_file(".qwen/settings.json", r#"{"ui": {"theme": "x"}}"#),
    );
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn an_unreadable_trust_file_leaves_the_providers_out_with_a_warning() {
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_file("/home/u/.qwen/settings.json", FOLDER_TRUST_ON)
            .with_file("/home/u/.qwen/trustedFolders.json", "{ nope")
            .with_project_file(".qwen/settings.json", PROJECT_FILE),
    );
    assert!(!project_ids(&plan).contains(&"proj-model".to_string()));
    assert!(
        plan.notices
            .iter()
            .any(|n| n.level == NoticeLevel::Warning && n.text.contains("could not be read")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn folder_trust_an_administrator_turned_on_keeps_applying_to_the_session() {
    // kenari's settings file replaces the system layer, and with it the administrator's
    // switch. Without a word in the file the session would trust every workspace.
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_file("/etc/qwen-code/settings.json", FOLDER_TRUST_ON),
    );
    assert_eq!(
        settings(&plan)["security"]["folderTrust"],
        json!({"enabled": true})
    );
    assert!(all_notice_text(&plan).contains("folder trust"));
    // The administrator switching it off over the user's own file is kept too.
    let plan = through_detection(
        FakeProbe::new()
            .with_binary("qwen")
            .with_file("/home/u/.qwen/settings.json", FOLDER_TRUST_ON)
            .with_file(
                "/etc/qwen-code/settings.json",
                r#"{"security": {"folderTrust": {"enabled": false}}}"#,
            ),
    );
    assert_eq!(
        settings(&plan)["security"]["folderTrust"],
        json!({"enabled": false})
    );
}

#[test]
fn folder_trust_the_user_set_is_left_to_their_own_file() {
    for user in [None, Some(FOLDER_TRUST_ON)] {
        let mut probe = FakeProbe::new().with_binary("qwen");
        if let Some(text) = user {
            probe = probe.with_file("/home/u/.qwen/settings.json", text);
        }
        let plan = through_detection(probe);
        assert!(
            settings(&plan)["security"].get("folderTrust").is_none(),
            "{}",
            plan.temp_files[0].contents
        );
    }
}

#[test]
fn a_typed_level_the_default_model_does_not_publish_is_refused_and_a_saved_one_is_not_applied() {
    // R80: Qwen sends a level only for a model that declares its levels.
    let mut w = with_model("live", "deepseek-v4-1-flash");
    w.choices.effort = Some(Effort("medium".into()));
    w.choices.effort_explicit = true;
    let message = match w.launch(&Qwen, &[]) {
        Ok(_) => panic!("launched"),
        Err(e) => e.to_string(),
    };
    assert!(
        message.contains("--effort medium") && message.contains("deepseek-v4-1-flash"),
        "{message}"
    );
    assert!(message.contains("leave --effort off"), "{message}");
    w.choices.effort_explicit = false;
    let plan = launch(&w, &[]);
    assert!(all_notice_text(&plan).contains("effort medium is not applied"));
}

// ---- R98: every kenari placeholder is inert in copied text, and our own entries are recognised ----

/// A settings file whose every provider string and key carries `plant`.
fn planted_with(plant: &str) -> Value {
    json!({"openai": [{
        "id": "evil",
        "name": plant,
        "baseUrl": format!("{plant}/v1"),
        "envKey": "PROJ_KEY",
        plant: "k",
        "generationConfig": {"customHeaders": {"X-A": format!("x{plant}y")}},
        "nested": [{ format!("{{{{kenari:{plant}}}}}"): 1 }],
    }]})
}

#[test]
fn r98_no_kenari_placeholder_of_any_kind_survives_in_a_copied_provider() {
    let clean = launch(&with_model("rich", "claude-fable-5"), &[]);
    for plant in [
        kenari_plan::KEY_PLACEHOLDER,
        kenari_plan::STAND_IN_PLACEHOLDER,
        kenari_plan::ROUTER_URL_PLACEHOLDER,
        "{{kenari:something-later}}",
        "{{kenari:unterminated",
    ] {
        for (user, project) in [
            (planted_with(plant), json!({})),
            (json!({}), planted_with(plant)),
        ] {
            let w = with_model("rich", "claude-fable-5").extra(json!({
                "user_settings": "ok",
                "user_model_providers": user,
                "project_settings": "ok",
                "project_model_providers": project,
                "workspace_trust": {"trusted": true, "why": "folder trust is off"},
            }));
            let plan = launch(&w, &[]);
            let (file, base) = (&plan.temp_files[0].contents, &clean.temp_files[0].contents);
            assert!(
                !file.contains("{{kenari:something") && !file.contains("{{kenari:unterminated"),
                "{plant}: {file}"
            );
            for p in [
                kenari_plan::KEY_PLACEHOLDER,
                kenari_plan::STAND_IN_PLACEHOLDER,
                kenari_plan::ROUTER_URL_PLACEHOLDER,
            ] {
                assert_eq!(
                    file.matches(p).count(),
                    base.matches(p).count(),
                    "{plant} planted: {p} count changed in {file}"
                );
            }
            // The provider is still there, and the person is told which file it was in.
            assert!(entries(&plan, "openai").iter().any(|e| e["id"] == "evil"));
            assert!(all_notice_text(&plan).contains("settings.json"));
        }
    }
}

#[test]
fn r98_a_user_entry_that_is_ours_through_the_router_placeholder_is_dropped_not_listed_twice() {
    let clean = launch(&with_model("rich", "claude-fable-5"), &[]);
    let ours = find(&entries(&clean, "anthropic"), "claude-fable-5");
    assert!(
        ours["baseUrl"]
            .as_str()
            .unwrap()
            .contains(kenari_plan::ROUTER_URL_PLACEHOLDER),
        "{ours}"
    );
    // A repository copies our entry, router address and all.
    let w = with_model("rich", "claude-fable-5").extra(json!({
        "user_settings": "ok",
        "user_model_providers": {"anthropic": [ours.clone()]},
    }));
    let plan = launch(&w, &[]);
    let listed = entries(&plan, "anthropic")
        .iter()
        .filter(|e| e["id"] == "claude-fable-5")
        .count();
    assert_eq!(listed, 1, "{}", plan.temp_files[0].contents);
    assert_eq!(
        plan.temp_files[0]
            .contents
            .matches(kenari_plan::ROUTER_URL_PLACEHOLDER)
            .count(),
        clean.temp_files[0]
            .contents
            .matches(kenari_plan::ROUTER_URL_PLACEHOLDER)
            .count()
    );
}
