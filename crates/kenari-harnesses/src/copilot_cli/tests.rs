//! GitHub Copilot CLI: detection, tested range, guards (`--config-dir`, child `--model`),
//! ShadowHome neutralizing `providers.json`, launch plan across all three protocols, effort
//! handling, inherited-environment cleanup, and plan snapshots.

use std::path::PathBuf;

use kenari_core::{Effort, Protocol};
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, PlanError, ShadowContent};
use serde_json::json;

use super::*;
use crate::testkit::{all_notice_text, catalog, render_args, FakeProbe, World};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&CopilotCli, args).expect("a valid launch")
}

fn env_val<'a>(plan: &'a LaunchPlan, name: &str) -> Option<&'a EnvValue> {
    plan.env_set
        .iter()
        .find_map(|(k, v)| (k == name).then_some(v))
}

#[test]
fn tested_range_is_bounded_by_patch() {
    let range = CopilotCli.tested().expect("tested range");
    for (version, expected) in [
        ("1.0.117", false),
        ("1.0.118", true),
        ("1.0.119", true),
        ("1.0.120", false),
        ("1.1.0", false),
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
fn detection_reads_copilot_version_and_respects_copilot_home() {
    let probe = FakeProbe::new().with_binary("copilot").with_output(
        "copilot",
        "--version",
        "GitHub Copilot CLI 1.0.118.\nRun 'copilot update' to check for updates.\n",
    );
    let detection = CopilotCli.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "1.0.118");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.copilot/config.json"),
            PathBuf::from("/home/u/.copilot/providers.json"),
        ]
    );

    let moved = FakeProbe::new().with_env("COPILOT_HOME", "/data/copilot");
    assert_eq!(
        CopilotCli.detect(&moved, Depth::Full).config_paths[0],
        PathBuf::from("/data/copilot/config.json")
    );
}

#[test]
fn launching_without_a_model_returns_needs_model() {
    let err = world("rich", None)
        .launch(&CopilotCli, &[])
        .expect_err("Copilot CLI needs a model for BYOK");
    assert!(matches!(
        err,
        PlanError::NeedsModel {
            id: "copilot-cli",
            ..
        }
    ));
}

#[test]
fn guards_config_dir_and_refuses_child_model_flag() {
    let w = world("rich", Some("claude-fable-5"));
    for bad in [
        &["--config-dir", "/tmp/other"][..],
        &["--config-dir=/tmp/other"][..],
    ] {
        let err = w
            .launch(&CopilotCli, bad)
            .expect_err("guarded flag must refuse")
            .to_string();
        assert!(err.contains("unsafe"), "{bad:?}: {err}");
    }

    for bad in [
        &["--model", "resp-only"][..],
        &["--model=resp-only"][..],
        &["-p", "hi", "--model", "resp-only"][..],
    ] {
        let err = w
            .launch(&CopilotCli, bad)
            .expect_err("child --model must refuse")
            .to_string();
        assert!(
            err.contains("kenari run copilot-cli --model"),
            "{bad:?}: {err}"
        );
        assert!(!err.contains(';'), "no semicolons: {err}");
    }

    // Literal `--model` after `--` is prompt text, not a flag.
    let plan = launch(&w, &["-p", "--", "--model", "literal"]);
    assert_eq!(render_args(&plan), ["-p", "--", "--model", "literal"]);
}

#[test]
fn shadows_copilot_home_and_neutralizes_providers_json() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert_eq!(
        env_val(&plan, "COPILOT_HOME"),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    assert_eq!(plan.shadows.len(), 1);
    let shadow = &plan.shadows[0];
    assert_eq!(shadow.real, PathBuf::from("/home/u/.copilot"));
    assert_eq!(shadow.files.len(), 1);
    assert_eq!(shadow.files[0].rel, PathBuf::from("providers.json"));
    assert_eq!(
        shadow.files[0].content,
        ShadowContent::Replace {
            contents: "{}\n".into(),
            key_slots: 0,
        }
    );
}

#[test]
fn respects_explicit_copilot_home_and_does_not_skip_pending_xdg_migration() {
    // 1. Unmigrated XDG_CONFIG_HOME/.copilot without ~/.copilot: leave COPILOT_HOME unset so
    // Copilot CLI runs its own startup migration and finds the user's login and sessions.
    let probe_xdg = FakeProbe::new()
        .with_binary("copilot")
        .with_env("XDG_CONFIG_HOME", "/home/u/.custom-config")
        .with_file("/home/u/.custom-config/.copilot/config.json", "{}");
    let mut w_xdg =
        world("rich", Some("claude-fable-5")).env("XDG_CONFIG_HOME", "/home/u/.custom-config");
    w_xdg.detection = CopilotCli.detect(&probe_xdg, Depth::Full);
    let plan_xdg = launch(&w_xdg, &[]);
    assert_eq!(env_val(&plan_xdg, "COPILOT_HOME"), None);
    assert!(plan_xdg.shadows.is_empty());
    assert_eq!(
        env_val(&plan_xdg, "COPILOT_PROVIDERS_CONFIG"),
        Some(&EnvValue::TempPath(EMPTY_PROVIDERS))
    );
    assert!(!plan_xdg
        .env_remove
        .iter()
        .any(|n| n == "COPILOT_PROVIDERS_CONFIG"));
    assert_eq!(plan_xdg.temp_files.len(), 1);
    assert_eq!(plan_xdg.temp_files[0].id, EMPTY_PROVIDERS);
    assert_eq!(plan_xdg.temp_files[0].name, "providers.json");
    assert_eq!(plan_xdg.temp_files[0].contents, "{}\n");
    assert_eq!(plan_xdg.temp_files[0].key_slots, 0);
    assert!(plan_xdg
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Info && n.text.contains("XDG migration")));

    // 2. Unmigrated default ~/.local/state/.copilot without ~/.copilot also leaves COPILOT_HOME
    // unset and points COPILOT_PROVIDERS_CONFIG at an empty temp file.
    let probe_state = FakeProbe::new().with_binary("copilot").with_file(
        "/home/u/.local/state/.copilot/session-state/s1/events.jsonl",
        "",
    );
    let mut w_state = world("rich", Some("claude-fable-5"));
    w_state.detection = CopilotCli.detect(&probe_state, Depth::Full);
    let plan_state = launch(&w_state, &[]);
    assert_eq!(env_val(&plan_state, "COPILOT_HOME"), None);
    assert!(plan_state.shadows.is_empty());
    assert_eq!(
        env_val(&plan_state, "COPILOT_PROVIDERS_CONFIG"),
        Some(&EnvValue::TempPath(EMPTY_PROVIDERS))
    );
    assert_eq!(plan_state.temp_files.len(), 1);

    // 3. Once ~/.copilot already exists, Copilot keeps legacy XDG files around after copying,
    // so kenari mirrors ~/.copilot in a shadow home as usual.
    let probe_migrated = FakeProbe::new()
        .with_binary("copilot")
        .with_file("/home/u/.config/.copilot/config.json", "{}")
        .with_file("/home/u/.copilot/config.json", "{}");
    let mut w_migrated = world("rich", Some("claude-fable-5"));
    w_migrated.detection = CopilotCli.detect(&probe_migrated, Depth::Full);
    let plan_migrated = launch(&w_migrated, &[]);
    assert_eq!(
        env_val(&plan_migrated, "COPILOT_HOME"),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    assert!(plan_migrated.temp_files.is_empty());
    assert!(plan_migrated
        .env_remove
        .iter()
        .any(|n| n == "COPILOT_PROVIDERS_CONFIG"));
    assert_eq!(
        plan_migrated.shadows[0].real,
        PathBuf::from("/home/u/.copilot")
    );

    // 4. Explicit COPILOT_HOME always mirrors that directory (Copilot skips XDG migration when
    // COPILOT_HOME is set).
    let probe_explicit = FakeProbe::new()
        .with_binary("copilot")
        .with_env("COPILOT_HOME", "/data/copilot")
        .with_file("/home/u/.config/.copilot/config.json", "{}");
    let mut w_explicit = world("rich", Some("claude-fable-5")).env("COPILOT_HOME", "/data/copilot");
    w_explicit.detection = CopilotCli.detect(&probe_explicit, Depth::Full);
    let plan_explicit = launch(&w_explicit, &[]);
    assert_eq!(
        env_val(&plan_explicit, "COPILOT_HOME"),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    assert_eq!(
        plan_explicit.shadows[0].real,
        PathBuf::from("/data/copilot")
    );
}

#[test]
fn anthropic_model_uses_anthropic_type_and_root_router_url() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_TYPE"),
        Some(&EnvValue::Lit("anthropic".into()))
    );
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_BASE_URL"),
        Some(&EnvValue::router_url(
            Protocol::AnthropicMessages,
            kenari_core::UrlStyle::Root
        ))
    );
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_API_KEY"),
        Some(&EnvValue::StandIn)
    );
    assert!(plan
        .env_remove
        .iter()
        .any(|n| n == "COPILOT_PROVIDER_WIRE_API"));
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_MAX_PROMPT_TOKENS"),
        Some(&EnvValue::Lit("1000000".into()))
    );
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_MAX_OUTPUT_TOKENS"),
        Some(&EnvValue::Lit("128000".into()))
    );
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_VISION"),
        Some(&EnvValue::Lit("true".into()))
    );
}

#[test]
fn responses_only_model_uses_responses_wire_api() {
    let model = serde_json::from_value(json!({
        "id": "resp-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-responses"],
        "context": 200000,
        "max_output": 32000
    }))
    .expect("a model");
    let mut w = World::new(vec![model]);
    w.choices.model = Some("resp-1".into());
    let plan = launch(&w, &[]);
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_TYPE"),
        Some(&EnvValue::Lit("openai".into()))
    );
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_WIRE_API"),
        Some(&EnvValue::Lit("responses".into()))
    );
    assert_eq!(
        env_val(&plan, "COPILOT_PROVIDER_BASE_URL"),
        Some(&EnvValue::router_url(
            Protocol::OpenAiResponses,
            kenari_core::UrlStyle::V1
        ))
    );
}

#[test]
fn inherited_provider_env_vars_are_cleared_and_reported() {
    let w = world("rich", Some("agnes-2-0-flash:free"))
        .env("COPILOT_PROVIDERS_CONFIG", "/tmp/providers.json")
        .env("COPILOT_PROVIDER_BEARER_TOKEN", "old-token");
    let plan = launch(&w, &[]);
    assert!(plan
        .env_remove
        .iter()
        .any(|n| n == "COPILOT_PROVIDERS_CONFIG"));
    assert!(plan
        .env_remove
        .iter()
        .any(|n| n == "COPILOT_PROVIDER_BEARER_TOKEN"));
    let text = all_notice_text(&plan);
    assert!(text.contains("COPILOT_PROVIDERS_CONFIG"), "{text}");
    assert!(text.contains("COPILOT_PROVIDER_BEARER_TOKEN"), "{text}");
}

#[test]
fn effort_passes_reasoning_effort_flag_and_validates_levels() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("xhigh".into()));
    let plan = launch(&w, &["-p", "hi"]);
    assert_eq!(
        render_args(&plan),
        ["--reasoning-effort", "xhigh", "-p", "hi"]
    );

    let mut bad = world("rich", Some("claude-fable-5"));
    bad.choices.effort = Some(Effort("turbo".into()));
    bad.choices.effort_explicit = true;
    let err = bad.launch(&CopilotCli, &[]).unwrap_err().to_string();
    assert!(err.contains("--effort turbo"), "{err}");

    bad.choices.effort_explicit = false;
    let saved = launch(&bad, &[]);
    assert!(render_args(&saved).is_empty());
    assert!(saved
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("turbo")));
}

#[test]
fn snapshot_rich_catalog_chat_model() {
    let w = world("rich", Some("agnes-2-0-flash:free"));
    crate::snapshot_json!(launch(&w, &[]));
}

#[test]
fn snapshot_rich_catalog_anthropic_model_with_effort_and_args() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    crate::snapshot_json!(launch(&w, &["-p", "say hi"]));
}

#[test]
fn snapshot_sparse_catalog() {
    let w = world("sparse", Some("glm-5-2"));
    crate::snapshot_json!(launch(&w, &[]));
}

#[test]
fn snapshot_inherited_provider_env() {
    let w = world("rich", Some("agnes-2-0-flash:free"))
        .env("COPILOT_PROVIDERS_CONFIG", "/tmp/providers.json")
        .env("COPILOT_PROVIDER_BEARER_TOKEN", "old-token");
    crate::snapshot_json!(launch(&w, &[]));
}

#[test]
fn snapshot_empty_catalog_is_an_error() {
    let err = world("empty", None)
        .launch(&CopilotCli, &[])
        .expect_err("empty catalog")
        .to_string();
    crate::snapshot_text!(err);
}
