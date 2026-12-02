//! oh-my-pi (`omp`): detection, tested range, `models.yml` rendering across all three wires,
//! env isolation, R61 passthrough guards, effort validation, and plan snapshots.

use std::path::PathBuf;

use kenari_core::{Effort, ModelSpec};
use kenari_plan::{Depth, EnvValue, Format, Harness, NoticeLevel, ShadowContent};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::assert_key_discipline;
use crate::testkit::{catalog, render_args, FakeProbe, World, TEST_KEY_ENV};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.detection.version = Some("19.4.1".parse().unwrap());
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Omp, args).expect("a valid launch")
}

fn provider_of(plan: &LaunchPlan) -> Value {
    let file = &plan.shadows[0].files[0];
    assert_eq!(file.rel, PathBuf::from("models.yml"));
    let ShadowContent::Merge { format, edits } = &file.content else {
        panic!("models.yml is merged");
    };
    assert_eq!(*format, Format::Yaml);
    match &edits[0] {
        Edit::Set { pointer, value } => {
            assert_eq!(pointer, "/providers/kenari");
            value.clone()
        }
        other => panic!("unexpected edit: {other:?}"),
    }
}

#[test]
fn detection_reads_version_and_respects_agent_and_config_dir_vars() {
    let probe = FakeProbe::new()
        .with_binary("omp")
        .with_output("omp", "--version", "omp/19.4.1\n");
    let detection = Omp.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "19.4.1");
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.omp/agent/models.yml"),
            PathBuf::from("/home/u/.omp/agent/config.yml"),
            PathBuf::from("/home/u/.omp/agent/agent.db"),
        ]
    );
    assert_eq!(
        probe.asked.borrow().as_slice(),
        ["which omp", "run omp --version"]
    );

    let absent = FakeProbe::new();
    let d_absent = Omp.detect(&absent, Depth::Full);
    assert!(!d_absent.installed);
    assert_eq!(absent.asked.borrow().as_slice(), ["which omp"]);

    let by_pi = FakeProbe::new().with_env("PI_CODING_AGENT_DIR", "~/custom-agent");
    assert_eq!(
        Omp.detect(&by_pi, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/custom-agent/models.yml")
    );

    // OMP_CODING_AGENT_DIR mirrors over PI_CODING_AGENT_DIR.
    let by_omp = FakeProbe::new()
        .with_env("PI_CODING_AGENT_DIR", "/old")
        .with_env("OMP_CODING_AGENT_DIR", "/omp-agent");
    assert_eq!(
        Omp.detect(&by_omp, Depth::Quick).config_paths[0],
        PathBuf::from("/omp-agent/models.yml")
    );

    let by_cfg = FakeProbe::new().with_env("PI_CONFIG_DIR", ".custom-omp");
    assert_eq!(
        Omp.detect(&by_cfg, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.custom-omp/agent/models.yml")
    );
}

#[test]
fn tested_range_covers_19_4_and_stops_at_19_5() {
    let range = Omp.tested().expect("tested range");
    assert!(range.matches(&"19.4.1".parse().unwrap()));
    assert!(range.matches(&"19.4.9".parse().unwrap()));
    assert!(!range.matches(&"19.4.0".parse().unwrap()));
    assert!(!range.matches(&"19.5.0".parse().unwrap()));
}

#[test]
fn models_yml_uses_bare_key_env_auth_api_key_and_all_three_wires() {
    let responses_model: ModelSpec = serde_json::from_value(json!({
        "id": "resp-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-responses"],
        "context": 200000,
        "reasoning": {"supported": true, "efforts": ["minimal", "low", "medium", "high", "xhigh"]}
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
        [
            (TEST_KEY_ENV.to_string(), EnvValue::StandIn),
            (
                "PI_CODING_AGENT_DIR".to_string(),
                EnvValue::ShadowPath(ShadowId("home"))
            ),
        ]
    );
    let provider = provider_of(&plan);
    // Bare env var name (no leading `$`), resolved by omp's `$envExact`.
    assert_eq!(provider["apiKey"], TEST_KEY_ENV);
    // Required so `anthropic-messages` does not force Claude-Code OAuth cloaking.
    assert_eq!(provider["auth"], "apiKey");
    assert_eq!(provider["api"], "openai-completions");
    assert_eq!(provider["baseUrl"], "{{kenari:router-url}}/v1");

    let list = provider["models"].as_array().expect("models array");
    let chat = list
        .iter()
        .find(|m| m["id"] == "agnes-2-0-flash:free")
        .expect("chat");
    assert!(chat.get("api").is_none());
    assert!(chat.get("baseUrl").is_none());
    assert_eq!(
        chat["compat"],
        json!({"supportsDeveloperRole": false, "supportsStore": false})
    );

    let messages = list
        .iter()
        .find(|m| m["id"] == "claude-fable-5")
        .expect("messages");
    assert_eq!(messages["api"], "anthropic-messages");
    assert_eq!(messages["baseUrl"], "{{kenari:router-url}}");
    assert_eq!(messages["thinking"]["mode"], "anthropic-adaptive");
    assert!(messages.get("compat").is_none());

    let responses = list
        .iter()
        .find(|m| m["id"] == "resp-1")
        .expect("responses");
    assert_eq!(responses["api"], "openai-responses");
    assert!(responses.get("baseUrl").is_none());
    assert_eq!(responses["thinking"]["mode"], "effort");
    assert_eq!(responses["compat"], json!({"supportsDeveloperRole": false}));
}

#[test]
fn clears_profile_broker_and_role_env_overrides_with_notice() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.env.insert("OMP_PROFILE".into(), "work".into());
    w.env
        .insert("OMP_AUTH_BROKER_URL".into(), "https://broker.local".into());
    w.env
        .insert("OMP_CODING_AGENT_DIR".into(), "/other/agent".into());
    let plan = launch(&w, &[]);
    for var in OVERRIDE_VARS {
        assert!(
            plan.env_remove.contains(&var.to_string()),
            "missing env_remove for {var}"
        );
    }
    assert_eq!(plan.shadows[0].real, PathBuf::from("/other/agent"));
    assert!(plan.notices.iter().any(|n| {
        n.level == NoticeLevel::Warning
            && n.text.contains("OMP_PROFILE")
            && n.text.contains("OMP_AUTH_BROKER_URL")
            && n.text.contains("OMP_CODING_AGENT_DIR")
    }));
}

#[test]
fn guards_routing_flags_and_admin_subcommands_while_passing_help_and_print() {
    let w = world("rich", Some("claude-fable-5"));
    for bad in [
        &["--provider", "openai"][..],
        &["--api-key", "sk-x"][..],
        &["--profile", "work"][..],
        &["--alias", "work"][..],
        &["--config", "/tmp/c.yml"][..],
        &["--preset", "fast"][..],
        &["--smol", "openai/gpt-4o-mini"][..],
        &["--slow", "anthropic/claude"][..],
        &["--plan", "anthropic/claude"][..],
        &["-c"][..],
        &["--continue"][..],
        &["-r", "sess-1"][..],
        &["--resume"][..],
        &["--restore"][..],
        &["--session", "s"][..],
        &["--fork", "s"][..],
        &["--from-claude"][..],
        &["--from-codex"][..],
        &["-e", "/tmp/ext.js"][..],
        &["--extension", "/tmp/ext.js"][..],
        &["--hook", "/tmp/h.js"][..],
        &["--trusted-extension", "/tmp/ext.js"][..],
        &["auth", "list"][..],
        &["login"][..],
        &["plugin", "install", "foo"][..],
        &["update"][..],
        &["config", "path"][..],
    ] {
        assert!(w.launch(&Omp, bad).is_err(), "expected refusal for {bad:?}");
    }

    let print_plan = launch(&w, &["-p", "say hi", "--no-session"]);
    assert_eq!(
        render_args(&print_plan),
        [
            "--provider",
            "kenari",
            "--model",
            "claude-fable-5",
            "-p",
            "say hi",
            "--no-session"
        ]
    );

    for passthrough in [
        &["--help"][..],
        &["-h"][..],
        &["--version"][..],
        &["-v"][..],
    ] {
        let p = launch(&w, passthrough);
        assert_eq!(render_args(&p), passthrough);
    }
}

#[test]
fn refuses_model_id_ending_in_a_thinking_suffix_but_allows_free() {
    let free = world("rich", Some("agnes-2-0-flash:free"));
    assert!(free.launch(&Omp, &[]).is_ok());

    for id in ["custom:high", "custom:xhi", "custom:off"] {
        let m: ModelSpec = serde_json::from_value(json!({
            "id": id,
            "endpoints": ["chat"],
            "protocols": ["open-ai-chat"]
        }))
        .expect("model");
        let mut w = World::new(vec![m]);
        w.choices.model = Some(id.into());
        let err = w
            .launch(&Omp, &[])
            .expect_err("thinking suffix must fail")
            .to_string();
        assert!(err.contains(id), "{err}");
    }
}

#[test]
fn effort_sends_exact_levels_and_refuses_inexact_off_and_anthropic_minimal() {
    let chat_model: ModelSpec = serde_json::from_value(json!({
        "id": "glm-5-2",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "reasoning": {"supported": true, "efforts": ["minimal", "low", "medium", "high", "xhigh"]}
    }))
    .expect("model");

    // Chat Completions: minimal..max pass verbatim.
    let mut chat = World::new(vec![chat_model.clone()]);
    chat.choices.model = Some("glm-5-2".into());
    chat.choices.effort = Some(Effort("high".into()));
    chat.choices.effort_explicit = true;
    let p_chat = launch(&chat, &[]);
    assert_eq!(
        render_args(&p_chat),
        [
            "--provider",
            "kenari",
            "--model",
            "glm-5-2",
            "--thinking",
            "high"
        ]
    );

    // `none` is not exact (`--thinking off` sends minimal/low): explicit refuses, saved warns.
    let mut off = World::new(vec![chat_model]);
    off.choices.model = Some("glm-5-2".into());
    off.choices.effort = Some(Effort("none".into()));
    off.choices.effort_explicit = true;
    let err = off
        .launch(&Omp, &[])
        .expect_err("explicit none must fail")
        .to_string();
    assert!(err.contains("--effort none"), "{err}");

    off.choices.effort_explicit = false;
    let p_off = launch(&off, &[]);
    assert!(!render_args(&p_off).iter().any(|a| a == "--thinking"));
    assert!(p_off
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("none")));

    // Anthropic Messages (`anthropic-adaptive`): `minimal` is not supported.
    let mut anth_min = world("rich", Some("claude-fable-5"));
    anth_min.choices.effort = Some(Effort("minimal".into()));
    anth_min.choices.effort_explicit = true;
    assert!(anth_min.launch(&Omp, &[]).is_err());

    anth_min.choices.effort_explicit = false;
    let p_anth_min = launch(&anth_min, &[]);
    assert!(!render_args(&p_anth_min).iter().any(|a| a == "--thinking"));
    assert!(p_anth_min
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("minimal")));

    // Anthropic Messages: `max` passes verbatim.
    let mut anth_max = world("rich", Some("claude-fable-5"));
    anth_max.choices.effort = Some(Effort("max".into()));
    anth_max.choices.effort_explicit = true;
    let p_anth_max = launch(&anth_max, &[]);
    assert_eq!(
        render_args(&p_anth_max),
        [
            "--provider",
            "kenari",
            "--model",
            "claude-fable-5",
            "--thinking",
            "max"
        ]
    );
}

#[test]
fn snapshot_rich_catalog_with_chosen_model() {
    let w = world("rich", Some("claude-fable-5"));
    crate::snapshot_json!(serde_json::to_value(launch(&w, &[])).expect("plan"));
}

#[test]
fn snapshot_rich_catalog_print_with_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    crate::snapshot_json!(
        serde_json::to_value(launch(&w, &["-p", "say hi", "--no-session"])).expect("plan")
    );
}

#[test]
fn snapshot_sparse_catalog() {
    let w = world("sparse", Some("glm-5-2"));
    crate::snapshot_json!(
        serde_json::to_value(launch(&w, &["-p", "say hi", "--no-session"])).expect("plan")
    );
}

#[test]
fn snapshot_empty_catalog_is_an_error() {
    let err = world("empty", None)
        .launch(&Omp, &[])
        .expect_err("empty catalog")
        .to_string();
    crate::snapshot_text!(err);
}
