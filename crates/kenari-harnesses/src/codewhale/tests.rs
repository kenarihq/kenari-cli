//! Codewhale: detection, ShadowHome over `CODEWHALE_HOME`, multi-protocol `[providers.*]`
//! TOML merges, environment cleanup, effort handling, and plan snapshots.

use std::path::PathBuf;

use kenari_core::Effort;
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, ShadowContent};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::assert_key_discipline;
use crate::testkit::{all_notice_text, catalog, render_args, FakeProbe, World, TEST_KEY_ENV};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Codewhale, args).expect("a valid launch")
}

fn set_at(plan: &LaunchPlan, pointer: &str) -> Option<Value> {
    let ShadowContent::Merge { edits, .. } = &plan.shadows[0].files[0].content else {
        panic!("config.toml is merged");
    };
    edits.iter().find_map(|e| match e {
        Edit::Set { pointer: p, value } if p == pointer => Some(value.clone()),
        _ => None,
    })
}

#[test]
fn detection_finds_codewhale_or_codew_and_respects_codewhale_home() {
    let probe = FakeProbe::new().with_binary("codewhale").with_output(
        "codewhale",
        "--version",
        "codewhale 0.10.4 (48669ad108fa)\n",
    );
    let detection = Codewhale.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.10.4");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.codewhale/config.toml"),
            PathBuf::from("/home/u/.codewhale/settings.toml"),
        ]
    );

    let short = FakeProbe::new().with_binary("codew").with_output(
        "codew",
        "--version",
        "codewhale 0.10.4\n",
    );
    assert!(Codewhale.detect(&short, Depth::Quick).installed);

    let moved = FakeProbe::new().with_env("CODEWHALE_HOME", "/data/cw");
    assert_eq!(
        Codewhale.detect(&moved, Depth::Full).config_paths[0],
        PathBuf::from("/data/cw/config.toml")
    );
}

#[test]
fn plan_uses_shadow_home_and_launch_key_env() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert_key_discipline(&plan);
    assert_eq!(
        plan.env_set,
        [
            (TEST_KEY_ENV.to_string(), EnvValue::StandIn),
            (
                "CODEWHALE_HOME".to_string(),
                EnvValue::ShadowPath(ShadowId("home"))
            ),
        ]
    );
    assert_eq!(plan.shadows[0].real, PathBuf::from("/home/u/.codewhale"));
    assert_eq!(set_at(&plan, "/provider"), Some(json!("kenari-anthropic")));
    assert_eq!(
        set_at(&plan, "/default_text_model"),
        Some(json!("claude-fable-5"))
    );
    let anthropic = set_at(&plan, "/providers/kenari-anthropic").expect("anthropic provider");
    assert_eq!(anthropic["kind"], "openai-compatible");
    assert_eq!(anthropic["wire"], "anthropic");
    assert_eq!(anthropic["base_url"], "{{kenari:router-url}}");
    assert_eq!(anthropic["api_key_env"], TEST_KEY_ENV);
    let chat = set_at(&plan, "/providers/kenari").expect("chat provider");
    assert_eq!(chat["kind"], "openai-compatible");
    assert_eq!(chat["wire"], "openai");
    assert_eq!(chat["base_url"], "{{kenari:router-url}}/v1");
    assert_eq!(chat["api_key_env"], TEST_KEY_ENV);
}

#[test]
fn inherited_env_overrides_are_removed_with_a_notice() {
    let w = world("rich", Some("agnes-2-0-flash:free"))
        .env("DEEPSEEK_BASE_URL", "https://other.example")
        .env("CODEWHALE_MODEL", "other-model");
    let plan = launch(&w, &[]);
    assert!(plan.env_remove.iter().any(|n| n == "DEEPSEEK_BASE_URL"));
    assert!(plan.env_remove.iter().any(|n| n == "CODEWHALE_MODEL"));
    let text = all_notice_text(&plan);
    assert!(text.contains("DEEPSEEK_BASE_URL"), "{text}");
    assert!(text.contains("CODEWHALE_MODEL"), "{text}");
}

#[test]
fn effort_validates_and_writes_reasoning_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &["exec", "--no-tools", "say hi"]);
    assert_eq!(set_at(&plan, "/reasoning_effort"), Some(json!("high")));
    assert_eq!(render_args(&plan), ["exec", "--no-tools", "say hi"]);

    let mut bad = world("rich", Some("claude-fable-5"));
    bad.choices.effort = Some(Effort("turbo".into()));
    bad.choices.effort_explicit = true;
    assert!(bad.launch(&Codewhale, &[]).is_err());

    bad.choices.effort_explicit = false;
    let saved = launch(&bad, &[]);
    assert_eq!(set_at(&saved, "/reasoning_effort"), None);
    assert!(saved
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("turbo")));
}

#[test]
fn snapshot_rich_catalog_with_chosen_model() {
    let w = world("rich", Some("claude-fable-5"));
    crate::snapshot_json!(launch(&w, &[]));
}

#[test]
fn snapshot_rich_catalog_with_effort_and_exec_args() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    crate::snapshot_json!(launch(&w, &["exec", "--no-tools", "say hi"]));
}

#[test]
fn snapshot_sparse_catalog() {
    let w = world("sparse", Some("glm-5-2"));
    crate::snapshot_json!(launch(&w, &[]));
}

#[test]
fn snapshot_empty_catalog_is_an_error() {
    let err = world("empty", None)
        .launch(&Codewhale, &[])
        .expect_err("empty catalog")
        .to_string();
    crate::snapshot_text!(err);
}
