//! GitHub Copilot CLI: detection, launch plan across all three protocols, effort handling,
//! inherited-environment cleanup, and plan snapshots over the shared catalog fixtures.

use std::path::PathBuf;

use kenari_core::{Effort, Protocol};
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, PlanError};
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
fn snapshot_empty_catalog_is_an_error() {
    let err = world("empty", Some("glm-5-2"))
        .launch(&CopilotCli, &[])
        .expect_err("empty catalog")
        .to_string();
    crate::snapshot_text!(err);
}
