//! Cline CLI: detection, the plan (settings file, local session mode), the settings
//! renderer, and snapshots over the shared catalog fixtures.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::Effort;
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, KEY_PLACEHOLDER, STAND_IN_PLACEHOLDER};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{
    all_notice_text, catalog, notice_texts, render_args, FakeProbe, World, RUN_DIR,
};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn specs(values: Vec<Value>) -> Vec<kenari_core::ModelSpec> {
    kenari_core::catalog::parse_models_response(&json!({ "data": values })).expect("a catalog")
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Cline, args).expect("a valid launch")
}

fn settings_text(plan: &LaunchPlan) -> &str {
    &plan
        .temp_files
        .iter()
        .find(|t| t.id.0 == "cline-providers")
        .expect("the settings file")
        .contents
}

fn settings(plan: &LaunchPlan) -> Value {
    serde_json::from_str(settings_text(plan)).expect("the settings are JSON")
}

/// `providers.kenari.settings` of the generated file.
fn provider(plan: &LaunchPlan) -> Value {
    settings(plan)["providers"]["kenari"]["settings"].clone()
}

fn readable(plan: &LaunchPlan) -> Value {
    json!({ "plan": plan, "providers.json": settings(plan) })
}

// --- detection ------------------------------------------------------------------

#[test]
fn detection_finds_the_binary_and_reads_the_version() {
    let p = FakeProbe::new()
        .with_binary("cline")
        .with_output("cline", "--version", "3.0.69\n");
    let detection = Cline.detect(&p, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "3.0.69");
    assert_eq!(
        detection.config_paths,
        vec![PathBuf::from("/home/u/.cline/data/settings/providers.json")]
    );
    assert!(!Cline.detect(&FakeProbe::new(), Depth::Full).installed);
}

// R45
#[test]
fn quick_and_full_detection_ask_the_same_two_questions() {
    for depth in [Depth::Quick, Depth::Full] {
        let p = FakeProbe::new()
            .with_binary("cline")
            .with_output("cline", "--version", "3.0.69\n");
        Cline.detect(&p, depth);
        assert_eq!(*p.asked.borrow(), ["which cline", "run cline --version"]);
    }
}

// R44
#[test]
fn the_tested_range_is_the_release_the_module_was_smoked_against() {
    let range = Cline.tested().unwrap();
    assert!(range.matches(&"3.0.69".parse().unwrap()));
    assert!(range.matches(&"3.0.99".parse().unwrap()));
    assert!(!range.matches(&"3.1.0".parse().unwrap()));
    assert!(!range.matches(&"3.0.68".parse().unwrap()));
}

#[test]
fn meta_says_active_tier_one_and_the_strategies_are_env_flags_and_overlay() {
    assert_eq!(META.lifecycle, Lifecycle::Active);
    assert_eq!(META.tier, Tier::One);
    // Env for the settings path, Flags for `-P` and `-m`, Overlay for the settings file (R68),
    // Router for the key (R90).
    assert_eq!(
        Cline.strategies(None),
        [
            Strategy::Env,
            Strategy::Flags,
            Strategy::Overlay,
            Strategy::Router
        ]
        .as_slice()
    );
}

// R43
#[test]
fn small_model_is_not_an_option_of_cline() {
    let table = |v: Value| -> std::collections::BTreeMap<String, Value> {
        v.as_object().unwrap().clone().into_iter().collect()
    };
    assert!(Cline
        .validate_options(&table(json!({"model": "x", "effort": "high"})))
        .is_ok());
    let err = Cline
        .validate_options(&table(json!({"small_model": "x"})))
        .unwrap_err()
        .to_string();
    assert!(err.contains("accepted keys: model, effort"), "{err}");
}

// R43 again: one provider entry holds one model, so there is nothing for a preset to
// select (it was accepted and ignored).
#[test]
fn preset_is_not_an_option_of_cline_either() {
    let table = json!({"preset": "all"}).as_object().unwrap().clone();
    let err = Cline
        .validate_options(&table.into_iter().collect())
        .unwrap_err()
        .to_string();
    assert!(err.contains("accepted keys: model, effort"), "{err}");
}

// --- the plan -------------------------------------------------------------------

#[test]
fn a_launch_without_a_model_says_how_to_choose_one() {
    let err = world("rich", None)
        .launch(&Cline, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("Cline CLI needs a Kenari model"), "{err}");
    assert!(err.contains("[harness.cline]"), "{err}");
}

#[test]
fn a_model_outside_the_catalog_or_over_another_protocol_is_refused() {
    let err = world("rich", Some("nope"))
        .launch(&Cline, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("`nope` is not in Kenari's catalog"), "{err}");
    let err = world("rich", Some("gpt-image-2"))
        .launch(&Cline, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("model `gpt-image-2` cannot be used with Cline CLI: it is not a chat model"),
        "{err}"
    );
}

#[test]
fn the_plan_points_cline_at_a_temp_settings_file_and_runs_without_the_hub() {
    let w = world("rich", Some("claude-fable-5"));
    let plan = launch(&w, &["--json", "say hi"]);
    let env = w.resolved_env(&plan);
    assert_eq!(
        env["CLINE_PROVIDER_SETTINGS_PATH"],
        format!("{RUN_DIR}/cline-providers")
    );
    // With a hub already running, Cline resolves the provider from the hub's own
    // environment and ignores the variable above; local mode keeps the session in-process.
    assert_eq!(env["CLINE_SESSION_BACKEND_MODE"], "local");
    assert_eq!(
        render_args(&plan),
        ["-P", "kenari", "-m", "claude-fable-5", "--json", "say hi"]
    );
    assert_eq!(plan.temp_files.len(), 1);
    assert_eq!(plan.temp_files[0].name, "providers.json");
    assert!(plan.shadows.is_empty() && plan.router.is_some());
}

// Cline stores its credential literally: the settings file is the one place the plan carries
// it, and since R90 it is the launch's stand-in, as the placeholder the executor fills in.
// Nothing else (no variable, no argument) has it, no key slot is declared, and the Kenari key
// is not in the plan in any form.
#[test]
fn the_stand_in_is_the_placeholder_in_the_settings_file_and_nowhere_else() {
    for name in ["rich", "sparse", "live"] {
        let id = if name == "sparse" {
            "glm-5-2"
        } else {
            "claude-fable-5"
        };
        let id = if name == "live" { "glm-5-2" } else { id };
        let plan = launch(&world(name, Some(id)), &["--json", "x"]);
        assert!(
            !plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key),
            "{name}"
        );
        assert!(!plan.env_set.iter().any(|(_, v)| *v == EnvValue::StandIn));
        assert_eq!(
            settings_text(&plan).matches(STAND_IN_PLACEHOLDER).count(),
            1,
            "{name}"
        );
        assert!(!settings_text(&plan).contains(KEY_PLACEHOLDER), "{name}");
        assert_eq!(plan.temp_files[0].key_slots, 0, "{name}");
        assert_eq!(provider(&plan)["apiKey"], STAND_IN_PLACEHOLDER);
        let rest = serde_json::to_string(&(&plan.args, &plan.env_set, &plan.notices)).unwrap();
        assert!(
            !rest.contains(STAND_IN_PLACEHOLDER)
                && !rest.contains(KEY_PLACEHOLDER)
                && !rest.contains("kn-"),
            "{rest}"
        );
        assert!(!settings_text(&plan).contains("kn-"));
    }
}

#[test]
fn the_provider_names_the_chosen_model_and_the_routers_chat_base() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    let doc = settings(&plan);
    assert_eq!(doc["version"], 1);
    assert_eq!(doc["lastUsedProvider"], "kenari");
    let entry = &doc["providers"]["kenari"];
    assert_eq!(entry["tokenSource"], "manual");
    // Cline rejects a file whose entry has no timestamp. It comes from the context's
    // clock, so the plan stays pure.
    assert_eq!(entry["updatedAt"], "2026-10-02T00:13:20.000Z");
    let s = &entry["settings"];
    assert_eq!(s["provider"], "kenari");
    assert_eq!(s["model"], "claude-fable-5");
    assert_eq!(s["baseUrl"], "{{kenari:router-url}}/v1");
    // The router adds the attribution header (R90 item 3).
    assert!(s.get("headers").is_none(), "{s}");
}

#[test]
fn the_gateway_is_the_routers_and_the_file_names_only_the_router() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.gateway = Gateway::parse("http://127.0.0.1:9", true).unwrap();
    let plan = launch(&w, &[]);
    assert_eq!(provider(&plan)["baseUrl"], "{{kenari:router-url}}/v1");
    assert!(!settings_text(&plan).contains("127.0.0.1:9"));
    assert_eq!(plan.router.as_ref().unwrap().kenari_base, "http://127.0.0.1:9");
}

#[test]
fn the_router_adds_attribution_so_the_file_has_no_header_on_or_off() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection.version = Some("3.0.69".parse().unwrap());
    assert!(provider(&launch(&w, &[])).get("headers").is_none());
    assert_eq!(
        w.shared().attribution_headers("cline", &w.detection)[0].1,
        "kenari/0.1.0 cline/3.0.69"
    );
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Cline
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    assert!(provider(&plan).get("headers").is_none());
}

#[test]
fn variables_that_pick_another_provider_or_model_are_removed_and_reported() {
    let w = world("rich", Some("claude-fable-5"))
        .env("CLINE_PROVIDER", "anthropic")
        .env("CLINE_MODEL", "x");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert!(!env.contains_key("CLINE_PROVIDER") && !env.contains_key("CLINE_MODEL"));
    assert_eq!(
        notice_texts(&plan, NoticeLevel::Warning),
        ["ignoring CLINE_PROVIDER and CLINE_MODEL from your environment; this session routes through kenari. Run kenari status to see the active routing."]
    );
}

#[test]
fn one_info_notice_says_what_changes_for_the_session() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert!(notice_texts(&plan, NoticeLevel::Warning).is_empty());
    let info = notice_texts(&plan, NoticeLevel::Info);
    assert_eq!(info.len(), 1);
    assert!(info[0].contains("local session mode") && info[0].contains("only provider"));
}

// --- reasoning effort -------------------------------------------------------------

#[test]
fn an_effort_is_written_as_the_providers_reasoning_setting() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    assert_eq!(
        provider(&plan)["reasoning"],
        json!({"enabled": true, "effort": "high"})
    );
    assert!(notice_texts(&plan, NoticeLevel::Warning).is_empty());
    // No effort, no reasoning block.
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert!(provider(&plan).get("reasoning").is_none());
}

#[test]
fn an_effort_the_model_does_not_advertise_is_written_and_the_adjustment_named() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("none".into()));
    let plan = launch(&w, &[]);
    assert_eq!(provider(&plan)["reasoning"]["effort"], "none");
    assert!(all_notice_text(&plan).contains("does not advertise none"));
}

// R66, smoked on Cline CLI 3.0.69 (docs/smoke/cline.md): the file is valid for seven
// levels, but Cline sends `minimal` and `max` as `medium`, so only the five it sends as
// written are ever written, and the other two are mapped with a notice.
#[test]
fn an_effort_is_written_in_the_set_cline_sends_and_the_mapping_is_said() {
    let models = specs(vec![
        json!({"id": "r", "endpoints": ["chat"], "reasoning": true}),
    ]);
    for (asked, written, mapped) in [
        ("none", "none", false),
        ("low", "low", false),
        ("medium", "medium", false),
        ("high", "high", false),
        ("xhigh", "xhigh", false),
        ("minimal", "low", true),
        ("max", "xhigh", true),
    ] {
        let mut w = World::new(models.clone());
        w.choices.model = Some("r".into());
        w.choices.effort = Some(Effort(asked.into()));
        let plan = launch(&w, &[]);
        assert_eq!(provider(&plan)["reasoning"]["effort"], written, "{asked}");
        let notes = all_notice_text(&plan);
        assert_eq!(
            notes.contains(&format!("effort {asked} is sent to Cline as {written}")),
            mapped,
            "{asked}: {notes}"
        );
    }
}

#[test]
fn an_effort_cline_has_no_word_for_is_dropped_with_a_warning_and_never_written() {
    let models = specs(vec![
        json!({"id": "r", "endpoints": ["chat"], "reasoning": true}),
    ]);
    for asked in ["ultra", "turbo", "Max"] {
        let mut w = World::new(models.clone());
        w.choices.model = Some("r".into());
        w.choices.effort = Some(Effort(asked.into()));
        let plan = launch(&w, &[]);
        assert!(provider(&plan).get("reasoning").is_none(), "{asked}");
        let notes = all_notice_text(&plan);
        assert!(
            notes.contains(&format!("ignoring effort \"{asked}\"")) && notes.contains("xhigh"),
            "{notes}"
        );
        assert!(!notices_are_info_only(&plan));
    }
}

fn notices_are_info_only(plan: &LaunchPlan) -> bool {
    notice_texts(plan, NoticeLevel::Warning).is_empty()
}

#[test]
fn an_effort_on_a_model_without_levels_is_not_written() {
    let mut w = world("rich", Some("agnes-2-0-flash:free"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    assert!(provider(&plan).get("reasoning").is_none());
    assert!(all_notice_text(&plan).contains("advertises no reasoning levels"));
}

// --- the whole file is one the real Cline accepts ------------------------------------

/// What Cline CLI 3.0.69 does with a `providers.json` (seen on the real binary, docs/smoke/
/// cline.md, "What each settings field does"): one value it does not accept discards the
/// whole file and the session falls back to the account login. Accepted: a reasoning
/// level in `none minimal low medium high xhigh max`; `maxTokens` and `contextWindow` as
/// positive integers; capability names from its list; `updatedAt`.
fn cline_rejects(file: &Value) -> Option<String> {
    const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    const SENT: [&str; 5] = ["none", "low", "medium", "high", "xhigh"];
    const CAPABILITIES: [&str; 8] = [
        "reasoning",
        "prompt-cache",
        "streaming",
        "tools",
        "vision",
        "computer-use",
        "oauth",
        "popular",
    ];
    let entry = &file["providers"]["kenari"];
    let s = &entry["settings"];
    if entry["updatedAt"].as_str().is_none() {
        return Some("no updatedAt".into());
    }
    if let Some(level) = s.pointer("/reasoning/effort") {
        let level = level.as_str().unwrap_or("");
        if !LEVELS.contains(&level) {
            return Some(format!("reasoning level {level:?}"));
        }
        if !SENT.contains(&level) {
            return Some(format!(
                "level {level:?} is valid but Cline sends it as medium"
            ));
        }
    }
    for key in ["maxTokens", "contextWindow"] {
        if let Some(v) = s.get(key) {
            if v.as_u64().is_none_or(|n| n == 0) {
                return Some(format!("{key} {v}"));
            }
        }
    }
    for cap in s["capabilities"].as_array().into_iter().flatten() {
        if !CAPABILITIES.contains(&cap.as_str().unwrap_or("")) {
            return Some(format!("capability {cap}"));
        }
    }
    None
}

#[test]
fn every_catalog_and_every_effort_gives_a_file_cline_accepts() {
    let efforts = [
        None,
        Some("none"),
        Some("minimal"),
        Some("low"),
        Some("medium"),
        Some("high"),
        Some("xhigh"),
        Some("max"),
        Some("ultra"),
        Some("Max"),
    ];
    let mut bad = Vec::new();
    for name in ["rich", "sparse", "live"] {
        for spec in catalog(name) {
            for effort in efforts {
                let mut w = World::new(catalog(name));
                w.choices.model = Some(spec.id.clone());
                w.choices.effort = effort.map(|e| Effort(e.into()));
                let Ok(plan) = w.launch(&Cline, &[]) else {
                    continue; // not a chat model Cline can take
                };
                if let Some(why) = cline_rejects(&settings(&plan)) {
                    bad.push(format!("{name}/{} effort {effort:?}: {why}", spec.id));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} files Cline would discard: {bad:#?}",
        bad.len()
    );
}

#[test]
fn a_zero_limit_is_not_written_because_cline_discards_the_whole_file_for_it() {
    // The catalog keeps a published 0 (core test), which means "no limit known".
    let models = specs(vec![json!({
        "id": "z", "endpoints": ["chat"], "context_length": 0, "max_output_tokens": 0,
    })]);
    let mut w = World::new(models);
    w.choices.model = Some("z".into());
    let plan = launch(&w, &[]);
    let s = provider(&plan);
    assert!(
        s.get("maxTokens").is_none() && s.get("contextWindow").is_none(),
        "{s}"
    );
    assert_eq!(cline_rejects(&settings(&plan)), None);
}

// --- the renderer: every cell -------------------------------------------------------

fn render(name: &str, id: &str) -> Value {
    let models = catalog(name);
    let spec = models.iter().find(|m| m.id == id).unwrap();
    render_settings(spec, None, 0)["providers"]["kenari"]
        ["settings"]
        .clone()
}

#[test]
fn the_rich_model_renders_every_field() {
    assert_eq!(
        render("rich", "claude-fable-5"),
        json!({
            "provider": "kenari",
            "apiKey": STAND_IN_PLACEHOLDER,
            "model": "claude-fable-5",
            "baseUrl": "{{kenari:router-url}}/v1",
            "maxTokens": 128_000,
            "contextWindow": 1_000_000,
            "capabilities": ["tools", "reasoning", "vision"],
        })
    );
}

#[test]
fn a_model_that_published_nothing_gets_no_claims_but_the_default_tools_capability() {
    assert_eq!(
        render("sparse", "glm-5-2"),
        json!({
            "provider": "kenari",
            "apiKey": STAND_IN_PLACEHOLDER,
            "model": "glm-5-2",
            "baseUrl": "{{kenari:router-url}}/v1",
            "capabilities": ["tools"],
        })
    );
}

#[test]
fn tools_vision_and_reasoning_are_left_out_when_the_gateway_said_no() {
    let s = render("rich", "legacy-chat-1");
    assert_eq!(s["capabilities"], json!([]));
    assert_eq!(s["contextWindow"], 32_000);
    assert_eq!(s["maxTokens"], 4096);
    let s = render("rich", "agnes-2-0-flash:free");
    // Image but no reasoning.
    assert_eq!(s["capabilities"], json!(["tools", "vision"]));
}

// Cline rejects the whole file for a capability name it does not know (seen with
// "images", which sent the session to the Cline account login), so only names from its
// list are ever written.
#[test]
fn only_capability_names_cline_knows_are_written_on_every_catalog() {
    const KNOWN: [&str; 8] = [
        "reasoning",
        "prompt-cache",
        "streaming",
        "tools",
        "vision",
        "computer-use",
        "oauth",
        "popular",
    ];
    for name in ["rich", "sparse", "live"] {
        for spec in catalog(name) {
            let s = render_settings(&spec, None, 0);
            for cap in s["providers"]["kenari"]["settings"]["capabilities"]
                .as_array()
                .unwrap()
            {
                assert!(KNOWN.contains(&cap.as_str().unwrap()), "{name}/{}", spec.id);
            }
        }
    }
}

#[test]
fn the_timestamp_is_the_contexts_clock() {
    let models = catalog("sparse");
    let at = |now| {
        render_settings(&models[0], None, now)["providers"]
            ["kenari"]["updatedAt"]
            .clone()
    };
    assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(at(1_790_900_000), "2026-10-02T00:13:20.000Z");
}

// --- guide ------------------------------------------------------------------------------

#[test]
fn the_guide_warns_about_the_hub_and_the_key_on_the_command_line() {
    let w = world("rich", Some("claude-fable-5"));
    let text = Cline.guide(&w.shared()).steps.join("\n");
    assert!(
        text.contains("cline auth kenari -k kn-... -m claude-fable-5"),
        "{text}"
    );
    assert!(text.contains("baseUrl \"https://kenari.id/v1\""), "{text}");
    assert!(text.contains("CLINE_SESSION_BACKEND_MODE=local"), "{text}");
    // The model of a kenari session is chosen with `kenari run cline --model`: after the
    // shorthand `kenari cline`, every word belongs to Cline (gd F5).
    assert!(
        text.contains("`kenari run cline --model claude-fable-5`"),
        "{text}"
    );
    assert!(!text.contains("`kenari cline --model"), "{text}");
    assert!(text.contains("on the command line"), "{text}");
}

// --- snapshots ----------------------------------------------------------------------------

#[test]
fn snapshot_the_rich_catalog_with_an_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("xhigh".into()));
    w.detection.version = Some("3.0.69".parse().unwrap());
    insta::assert_json_snapshot!(readable(&launch(&w, &["--json", "hi"])));
}

#[test]
fn snapshot_the_sparse_catalog() {
    insta::assert_json_snapshot!(readable(&launch(&world("sparse", Some("glm-5-2")), &[])));
}

#[test]
fn snapshot_the_live_catalog_with_a_stale_environment() {
    let w = world("live", Some("gpt-6-sol"))
        .env("CLINE_PROVIDER", "anthropic")
        .env("CLINE_MODEL", "claude");
    insta::assert_json_snapshot!(readable(&launch(&w, &[])));
}

#[test]
fn snapshot_the_empty_catalog_is_an_error_not_a_plan() {
    let err = world("empty", Some("glm-5-2"))
        .launch(&Cline, &[])
        .unwrap_err()
        .to_string();
    insta::assert_snapshot!(err);
}

#[test]
fn snapshot_a_model_with_a_colon_and_no_reasoning() {
    insta::assert_json_snapshot!(readable(&launch(&world("live", Some("hy3:free")), &[])));
}
