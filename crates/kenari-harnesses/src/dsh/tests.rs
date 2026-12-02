//! DeepSeek Harness: detection, tested range, Cordis `--patch` overlay rendering across all three
//! wires, argument placement for profiles/help/plugin, effort mapping and validation, overlay scope
//! notice, and plan snapshots.

use std::path::PathBuf;

use kenari_core::Effort;
use kenari_plan::{Depth, EnvValue, Format, Harness, NoticeLevel};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::assert_key_discipline;
use crate::testkit::{catalog, render_args, FakeProbe, World, RUN_DIR, TEST_KEY_ENV};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Dsh, args).expect("a valid launch")
}

fn parsed_patch(plan: &LaunchPlan) -> Value {
    let file = plan
        .temp_files
        .iter()
        .find(|t| t.id == PATCH)
        .expect("dsh patch temp file");
    assert_eq!(file.name, "kenari.patch.yml");
    kenari_edit::parse(Format::Yaml, &file.contents).expect("patch is valid YAML")
}

/// The full `LaunchPlan` as JSON with YAML `temp_files` parsed in place, pinning `temp_files`
/// (`id`, `name`, `key_slots`, count) and `shadows` just as `gwmodel::testing::view` does.
fn view(plan: &LaunchPlan) -> Value {
    let mut value = serde_json::to_value(plan).expect("a plan serializes");
    for file in value["temp_files"].as_array_mut().into_iter().flatten() {
        if let Some(text) = file["contents"].as_str() {
            if let Ok(parsed) = kenari_edit::parse(Format::Yaml, text) {
                file["contents"] = parsed;
            }
        }
    }
    value
}

#[test]
fn tested_range_pins_prerelease_policy() {
    let range = Dsh.tested().expect("tested range");
    for (version, expected) in [
        ("0.2.2-rc.4", false),
        ("0.2.2-rc.5", true),
        ("0.2.2-rc.6", true),
        ("0.2.2", true),
        ("0.2.3-rc.1", false),
        ("0.2.3", true),
        ("0.3.0-rc.1", false),
        ("0.3.0", false),
    ] {
        let parsed: Version = version.parse().expect("semver");
        assert_eq!(
            range.matches(&parsed),
            expected,
            "{range} vs {version}: expected {expected}"
        );
    }
}

#[test]
fn detection_reads_prerelease_version_and_respects_dsh_home() {
    let probe = FakeProbe::new()
        .with_binary("dsh")
        .with_output("dsh", "--version", "0.2.2-rc.5\n");
    let detection = Dsh.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.2.2-rc.5");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.dsh/profiles/web/cordis.patch.yml"),
            PathBuf::from("/home/u/.dsh/.credentials.yaml"),
        ]
    );

    let moved = FakeProbe::new().with_env("DSH_HOME", "/data/dsh");
    assert_eq!(
        Dsh.detect(&moved, Depth::Full).config_paths[0],
        PathBuf::from("/data/dsh/profiles/web/cordis.patch.yml")
    );
}

#[test]
fn patch_uses_launch_key_env_and_router_urls_across_all_three_wires() {
    let responses_model: ModelSpec = serde_json::from_value(json!({
        "id": "resp-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-responses"],
        "context": 200000
    }))
    .expect("model");
    let mut models = catalog("rich");
    models.push(responses_model);
    let mut w = World::new(models);
    w.choices.model = Some("resp-1".into());
    let plan = launch(&w, &[]);
    assert_key_discipline(&plan);
    assert_eq!(
        plan.env_set,
        [(TEST_KEY_ENV.to_string(), EnvValue::StandIn)]
    );
    let patch = parsed_patch(&plan);
    assert_eq!(patch[0]["id"], "llm-pi-ai");
    let providers = patch[0]["config"]["providers"]
        .as_object()
        .expect("providers map");
    assert_eq!(providers.len(), 3);
    assert_eq!(providers["kenari"]["api"], "openai-completions");
    assert_eq!(providers["kenari"]["apiKeyEnv"], TEST_KEY_ENV);
    assert_eq!(providers["kenari"]["baseURL"], "{{kenari:router-url}}/v1");
    assert_eq!(providers["kenari-responses"]["api"], "openai-responses");
    assert_eq!(providers["kenari-responses"]["apiKeyEnv"], TEST_KEY_ENV);
    assert_eq!(
        providers["kenari-responses"]["baseURL"],
        "{{kenari:router-url}}/v1"
    );
    assert_eq!(providers["kenari-anthropic"]["api"], "anthropic-messages");
    assert_eq!(providers["kenari-anthropic"]["apiKeyEnv"], TEST_KEY_ENV);
    assert_eq!(
        providers["kenari-anthropic"]["baseURL"],
        "{{kenari:router-url}}"
    );
    assert_eq!(patch[1]["id"], "agent-default-model");
    assert_eq!(patch[1]["config"]["provider"], "kenari-responses");
    assert_eq!(patch[1]["config"]["model"], "resp-1");
}

#[test]
fn guards_patch_flag_but_allows_short_p_for_profile_apps() {
    let w = world("rich", Some("claude-fable-5"));
    assert!(w.launch(&Dsh, &["--patch", "/tmp/evil.yml"]).is_err());
    assert!(w.launch(&Dsh, &["--patch=/tmp/evil.yml"]).is_err());
    // In dsh 0.2.2-rc.5 src/args.ts:170, --patch is long-only; -p passes through.
    let plan = launch(&w, &["headless", "-p", "hi"]);
    let expected = format!("{RUN_DIR}/dsh-patch");
    assert_eq!(
        render_args(&plan),
        ["headless", "--patch", &expected, "-p", "hi"]
    );
}

#[test]
fn patch_flag_placement_plugin_refusal_and_help_version_passthrough() {
    let w = world("rich", Some("agnes-2-0-flash:free"));
    let expected = format!("{RUN_DIR}/dsh-patch");
    assert_eq!(render_args(&launch(&w, &[])), ["web", "--patch", &expected]);
    assert_eq!(
        render_args(&launch(&w, &["headless", "say hi"])),
        ["headless", "--patch", &expected, "say hi"]
    );
    assert_eq!(
        render_args(&launch(&w, &["--profile", "headless", "say hi"])),
        ["--profile", "headless", "--patch", &expected, "say hi"]
    );
    assert_eq!(
        render_args(&launch(&w, &["--profile=tui", "--resume", "s1"])),
        ["--profile=tui", "--patch", &expected, "--resume", "s1"]
    );
    assert_eq!(
        render_args(&launch(
            &w,
            &["--from-default-profile", "web", "--profile", "rescue"]
        )),
        [
            "--from-default-profile",
            "web",
            "--profile",
            "rescue",
            "--patch",
            &expected,
        ]
    );
    assert_eq!(
        render_args(&launch(&w, &["--no-open"])),
        ["web", "--patch", &expected, "--no-open"]
    );

    // Top-level help and version pass through untouched without prepending `web --patch`.
    for flag in ["--help", "-h", "--version", "-V"] {
        let plan = launch(&w, &[flag]);
        assert_eq!(render_args(&plan), [flag]);
    }

    // `dsh plugin ...` is refused clearly rather than breaking passThroughOptions.
    let err = w
        .launch(&Dsh, &["plugin", "--profile", "tui", "add", "foo"])
        .expect_err("plugin subcommand must be refused")
        .to_string();
    assert!(err.contains("dsh plugin"), "{err}");
    assert!(!err.contains(';'), "no semicolons in user text: {err}");
}

#[test]
fn effort_maps_off_to_none_and_validates_against_model_efforts() {
    // claude-fable-5 advertises low, medium, high, max (not none): pinning none/off must fail
    // when explicit and warn+omit when saved (otherwise dsh throws UNSUPPORTED_REASONING_EFFORT).
    let mut w_explicit = world("rich", Some("claude-fable-5"));
    w_explicit.choices.effort = Some(Effort("none".into()));
    w_explicit.choices.effort_explicit = true;
    let err = w_explicit
        .launch(&Dsh, &[])
        .expect_err("unoffered none on claude-fable-5 must refuse")
        .to_string();
    assert!(err.contains("claude-fable-5"), "{err}");

    w_explicit.choices.effort_explicit = false;
    let saved = launch(&w_explicit, &[]);
    assert!(parsed_patch(&saved)[1]["config"]["reasoningEffort"].is_null());
    assert!(saved
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("claude-fable-5")));

    // Model advertising none, low, high: dict maps `off: "none"` (gateway wire spelling),
    // and both `--effort none` and `--effort off` succeed without any false warning.
    let with_off: ModelSpec = serde_json::from_value(json!({
        "id": "flex-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "reasoning": { "supported": true, "efforts": ["none", "low", "high"] }
    }))
    .expect("model");
    for typed in ["none", "off"] {
        let mut w = World::new(vec![with_off.clone()]);
        w.choices.model = Some("flex-1".into());
        w.choices.effort = Some(Effort(typed.into()));
        w.choices.effort_explicit = true;
        let plan = launch(&w, &[]);
        let patch = parsed_patch(&plan);
        assert_eq!(
            patch[0]["config"]["providers"]["kenari"]["models"][0]["reasoningEfforts"],
            json!({ "off": "none", "low": "low", "high": "high" })
        );
        assert_eq!(patch[1]["config"]["reasoningEffort"], "off");
        assert!(
            !plan.notices.iter().any(|n| n.level == NoticeLevel::Warning),
            "unexpected warning for {typed}: {:?}",
            plan.notices
        );
    }

    // Model whose only remaining effort is `none`: omit `reasoningEfforts` (dsh rejects an
    // off-only dict) and refuse explicit / warn+omit saved effort.
    let off_only: ModelSpec = serde_json::from_value(json!({
        "id": "off-only-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "reasoning": { "supported": true, "efforts": ["none"] }
    }))
    .expect("model");
    let mut w_off_only = World::new(vec![off_only]);
    w_off_only.choices.model = Some("off-only-1".into());
    let plan_no_effort = launch(&w_off_only, &[]);
    let patch_off_only = parsed_patch(&plan_no_effort);
    let model_entry = &patch_off_only[0]["config"]["providers"]["kenari"]["models"][0];
    assert!(model_entry.get("reasoningEfforts").is_none());

    w_off_only.choices.effort = Some(Effort("off".into()));
    w_off_only.choices.effort_explicit = true;
    assert!(w_off_only.launch(&Dsh, &[]).is_err());

    // Model with no published effort levels: refuse explicit, warn+omit saved.
    let unpublished: ModelSpec = serde_json::from_value(json!({
        "id": "silent-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"]
    }))
    .expect("model");
    let mut w_silent = World::new(vec![unpublished]);
    w_silent.choices.model = Some("silent-1".into());
    w_silent.choices.effort = Some(Effort("high".into()));
    w_silent.choices.effort_explicit = true;
    assert!(w_silent.launch(&Dsh, &[]).is_err());

    w_silent.choices.effort_explicit = false;
    let p_silent = launch(&w_silent, &[]);
    assert!(parsed_patch(&p_silent)[1]["config"]["reasoningEffort"].is_null());
    assert!(p_silent
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("silent-1")));

    // R59: a model whose only published efforts are malformed (filtered by `efforts(spec)`)
    // gets `reasoningEfforts: false` and skips effort cleanly.
    let mut malformed: ModelSpec = serde_json::from_value(json!({
        "id": "bad-efforts-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"]
    }))
    .expect("model");
    malformed.reasoning.supported = Some(true);
    malformed.reasoning.efforts = Some(vec![Effort("${HOME}".into())]);
    let mut w_bad = World::new(vec![malformed]);
    w_bad.choices.model = Some("bad-efforts-1".into());
    w_bad.choices.effort = Some(Effort("high".into()));
    let p_bad = launch(&w_bad, &[]);
    assert_eq!(
        parsed_patch(&p_bad)[0]["config"]["providers"]["kenari"]["models"][0]["reasoningEfforts"],
        json!(false)
    );
    assert!(parsed_patch(&p_bad)[1]["config"]["reasoningEffort"].is_null());

    // Unknown effort level: explicit refuses, saved warns and omits.
    let mut bad = world("rich", Some("claude-fable-5"));
    bad.choices.effort = Some(Effort("turbo".into()));
    bad.choices.effort_explicit = true;
    assert!(bad.launch(&Dsh, &[]).is_err());

    bad.choices.effort_explicit = false;
    let saved = launch(&bad, &[]);
    assert!(parsed_patch(&saved)[1]["config"]["reasoningEffort"].is_null());
    assert!(saved
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("turbo")));
}

#[test]
fn snapshot_rich_catalog_with_chosen_model() {
    let w = world("rich", Some("claude-fable-5"));
    crate::snapshot_json!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_rich_catalog_headless_with_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    crate::snapshot_json!(view(&launch(&w, &["headless", "say hi"])));
}

#[test]
fn snapshot_sparse_catalog() {
    let w = world("sparse", Some("glm-5-2"));
    crate::snapshot_json!(view(&launch(&w, &["headless", "say hi"])));
}

#[test]
fn snapshot_empty_catalog_is_an_error() {
    let err = world("empty", None)
        .launch(&Dsh, &[])
        .expect_err("empty catalog")
        .to_string();
    crate::snapshot_text!(err);
}
