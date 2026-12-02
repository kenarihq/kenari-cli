//! DeepSeek Harness: detection, Cordis `--patch` overlay rendering across all three wires,
//! argument placement for profiles, effort handling, and plan snapshots.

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

fn view(plan: &LaunchPlan) -> Value {
    json!({
        "program": plan.program,
        "args": plan.args,
        "env_set": plan.env_set,
        "env_remove": plan.env_remove,
        "router": plan.router,
        "notices": plan.notices,
        "patch": parsed_patch(plan),
    })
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
fn patch_uses_launch_key_env_and_router_urls() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert_key_discipline(&plan);
    assert_eq!(
        plan.env_set,
        [(TEST_KEY_ENV.to_string(), EnvValue::StandIn)]
    );
    let patch = parsed_patch(&plan);
    let inserts = patch[0]["insert"].as_array().expect("insert list");
    assert_eq!(inserts.len(), 2);
    assert_eq!(inserts[0]["config"]["provider"], "kenari");
    assert_eq!(inserts[0]["config"]["api"], "openai-completions");
    assert_eq!(inserts[0]["config"]["apiKeyEnv"], TEST_KEY_ENV);
    assert_eq!(inserts[0]["config"]["baseURL"], "{{kenari:router-url}}/v1");
    assert_eq!(inserts[1]["config"]["provider"], "kenari-anthropic");
    assert_eq!(inserts[1]["config"]["api"], "anthropic-messages");
    assert_eq!(inserts[1]["config"]["apiKeyEnv"], TEST_KEY_ENV);
    assert_eq!(inserts[1]["config"]["baseURL"], "{{kenari:router-url}}");
    assert_eq!(patch[1]["id"], "agent-default-model");
    assert_eq!(patch[1]["config"]["provider"], "kenari-anthropic");
    assert_eq!(patch[1]["config"]["model"], "claude-fable-5");
}

#[test]
fn patch_flag_is_placed_after_profile_selector() {
    let w = world("rich", Some("agnes-2-0-flash:free"));
    let expected = format!("{RUN_DIR}/kenari.patch.yml");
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
        render_args(&launch(&w, &["--no-open"])),
        ["web", "--patch", &expected, "--no-open"]
    );
}

#[test]
fn effort_is_validated_and_mapped_for_agent_default_model() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("none".into()));
    let plan = launch(&w, &[]);
    assert_eq!(parsed_patch(&plan)[1]["config"]["reasoningEffort"], "off");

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
