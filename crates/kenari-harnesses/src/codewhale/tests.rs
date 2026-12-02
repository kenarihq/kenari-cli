//! Codewhale: detection, ShadowHome over `CODEWHALE_HOME`, multi-protocol `[providers.*]`
//! TOML merges, lock files, environment cleanup, effort handling, context limits, root
//! `--model` pinning, and plan snapshots.

use std::path::PathBuf;

use kenari_core::Effort;
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, ShadowContent, UnreadReason};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::{assert_key_discipline, merged};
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
fn tested_range_pins_0_10_4_below_0_11() {
    let req = Codewhale.tested().expect("tested range");
    for (version, inside) in [
        ("0.10.3", false),
        ("0.10.4", true),
        ("0.10.9", true),
        ("0.11.0-rc.1", false),
        ("0.11.0", false),
    ] {
        assert_eq!(
            req.matches(&version.parse().unwrap()),
            inside,
            "{version} vs {req}"
        );
    }
}

#[test]
fn plan_uses_shadow_home_lock_files_and_launch_key_env() {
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
    assert_eq!(set_at(&plan, "/route_preferences_version"), Some(json!(1)));
    assert_eq!(set_at(&plan, "/provider"), Some(json!("kenari-anthropic")));
    assert_eq!(
        set_at(&plan, "/default_text_model"),
        Some(json!("claude-fable-5"))
    );
    assert_eq!(render_args(&plan), ["--model", "claude-fable-5"]);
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

    let shadow_files: Vec<(&str, bool)> = plan.shadows[0]
        .files
        .iter()
        .map(|f| {
            (
                f.rel.to_str().unwrap(),
                matches!(
                    &f.content,
                    ShadowContent::Replace {
                        contents,
                        key_slots: 0
                    } if contents.is_empty()
                ),
            )
        })
        .collect();
    assert_eq!(
        shadow_files,
        [
            ("config.toml", false),
            ("config.toml.lock", true),
            ("settings.toml.lock", true),
        ]
    );
}

#[test]
fn guard_refuses_routing_flags_and_set_keys_while_allowing_continue_and_prompt() {
    let w = world("rich", Some("agnes-2-0-flash:free"));
    for bad in [
        &["--config", "/tmp/c.toml"][..],
        &["--config=/tmp/c.toml"],
        &["--profile", "work"],
        &["--profile=work"],
        &["--provider", "openai"],
        &["--api-key", "sk-1"],
        &["--base-url", "https://evil.example"],
        &["--set", "provider=openai"],
        &["--set=provider=openai"],
        &["--set", "\"provider\" = \"openai\""],
        &["--set", "providers.kenari.base_url=https://evil.example"],
        &["--set=providers.kenari.api_key=secret"],
        &["--set", "base_url=https://evil.example"],
        &["--set", "api_key=secret"],
        &["--set", "auth_mode=none"],
        &["--set", "profile=work"],
    ] {
        let Err(err) = w.launch(&Codewhale, bad) else {
            panic!("expected refusal for {bad:?}");
        };
        let err = err.to_string();
        assert!(err.contains("unsafe"), "{bad:?}: {err}");
    }
    // In Codewhale 0.10.4, -c is --continue and -p is --prompt (not --config / --profile).
    let plan = launch(&w, &["-c", "-p", "say hi", "--set", "verbosity=concise"]);
    assert_eq!(
        render_args(&plan),
        [
            "--model",
            "agnes-2-0-flash:free",
            "-c",
            "-p",
            "say hi",
            "--set",
            "verbosity=concise"
        ]
    );
}

#[test]
fn root_model_pin_skips_help_version_and_explicit_user_model() {
    let w = world("rich", Some("agnes-2-0-flash:free"));
    assert_eq!(render_args(&launch(&w, &["--help"])), ["--help"]);
    assert_eq!(render_args(&launch(&w, &["-V"])), ["-V"]);
    assert_eq!(
        render_args(&launch(&w, &["--model", "custom-id", "exec", "hi"])),
        ["--model", "custom-id", "exec", "hi"]
    );
    assert_eq!(
        render_args(&launch(&w, &["exec", "--no-tools", "hi"])),
        [
            "--model",
            "agnes-2-0-flash:free",
            "exec",
            "--no-tools",
            "hi"
        ]
    );
}

#[test]
fn inherited_env_overrides_are_removed_for_every_preferred_and_legacy_alias() {
    let pairs: &[(&str, &str)] = &[
        ("CODEWHALE_PROVIDER", "DEEPSEEK_PROVIDER"),
        ("CODEWHALE_MODEL", "DEEPSEEK_MODEL"),
        ("CODEWHALE_MODEL", "DEEPSEEK_DEFAULT_TEXT_MODEL"),
        ("CODEWHALE_BASE_URL", "DEEPSEEK_BASE_URL"),
        ("CODEWHALE_BASE_URL", "CODEWHALE_API_BASE"),
        ("CODEWHALE_CONFIG_PATH", "DEEPSEEK_CONFIG_PATH"),
        ("CODEWHALE_PROFILE", "DEEPSEEK_PROFILE"),
        ("CODEWHALE_AUTH_MODE", "DEEPSEEK_AUTH_MODE"),
        ("CODEWHALE_API_KEY", "DEEPSEEK_API_KEY"),
        (
            "CODEWHALE_CLI_API_KEY_SOURCE",
            "DEEPSEEK_CLI_API_KEY_SOURCE",
        ),
        ("CODEWHALE_HTTP_HEADERS", "DEEPSEEK_HTTP_HEADERS"),
    ];
    for &(preferred, legacy) in pairs {
        // Legacy alone
        let w_legacy = world("rich", Some("agnes-2-0-flash:free")).env(legacy, "v");
        let p_legacy = launch(&w_legacy, &[]);
        assert!(p_legacy.env_remove.iter().any(|n| n == legacy), "{legacy}");
        assert!(all_notice_text(&p_legacy).contains(legacy), "{legacy}");

        // Both preferred and legacy set together
        let w_both = world("rich", Some("agnes-2-0-flash:free"))
            .env(preferred, "v1")
            .env(legacy, "v2");
        let p_both = launch(&w_both, &[]);
        assert!(
            p_both.env_remove.iter().any(|n| n == preferred),
            "{preferred}"
        );
        assert!(p_both.env_remove.iter().any(|n| n == legacy), "{legacy}");
        let text = all_notice_text(&p_both);
        assert!(text.contains(preferred), "{preferred}: {text}");
        assert!(text.contains(legacy), "{legacy}: {text}");
    }

    // CODEWHALE_CLI_API_KEY
    let w_cli_key = world("rich", Some("agnes-2-0-flash:free")).env("CODEWHALE_CLI_API_KEY", "k");
    let p_cli_key = launch(&w_cli_key, &[]);
    assert!(p_cli_key
        .env_remove
        .iter()
        .any(|n| n == "CODEWHALE_CLI_API_KEY"));
    assert!(all_notice_text(&p_cli_key).contains("CODEWHALE_CLI_API_KEY"));

    // CODEWHALE_CONFIG is not read by Codewhale 0.10.4, so it is not touched.
    let w_unused = world("rich", Some("agnes-2-0-flash:free")).env("CODEWHALE_CONFIG", "/tmp/x");
    let p_unused = launch(&w_unused, &[]);
    assert!(!p_unused.env_remove.iter().any(|n| n == "CODEWHALE_CONFIG"));
    assert!(!all_notice_text(&p_unused).contains("CODEWHALE_CONFIG"));
}

#[test]
fn shadow_merge_strips_top_level_overrides_and_literal_api_keys_from_other_providers() {
    let active_key = "kn-deadbeef0123456789abcdef0123456789abcdef01234567";
    let user_toml = format!(
        r#"
profile = "work"
base_url = "https://other.example/v1"
api_key = "{active_key}"
auth_mode = "none"
telemetry = false

[providers.other]
kind = "openai-compatible"
base_url = "https://other.example/v1"
api_key = "{active_key}"
model = "other-model"

[profiles.work]
api_key = "{active_key}"

[profiles.work.providers.nested]
api_key = "{active_key}"
model = "nested-model"
"#
    );
    let probe = FakeProbe::new()
        .with_binary("codewhale")
        .with_file("/home/u/.codewhale/config.toml", &user_toml);
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection = Codewhale.detect(&probe, Depth::Full);
    let plan = launch(&w, &[]);
    let rendered = merged(&plan, "config.toml", &user_toml);
    assert!(
        !rendered.contains(active_key),
        "active key leaked into shadow config.toml:\n{rendered}"
    );
    let parsed = kenari_edit::parse(Format::Toml, &rendered).expect("valid merged TOML");
    assert!(parsed.get("profile").is_none());
    assert!(parsed.get("base_url").is_none());
    assert!(parsed.get("api_key").is_none());
    assert!(parsed.get("auth_mode").is_none());
    assert_eq!(parsed["route_preferences_version"], 1);
    assert_eq!(parsed["telemetry"], false);
    assert_eq!(parsed["providers"]["other"]["model"], "other-model");
    assert!(parsed["providers"]["other"].get("api_key").is_none());
    assert!(parsed["profiles"]["work"].get("api_key").is_none());
    assert!(parsed["profiles"]["work"]["providers"]["nested"]
        .get("api_key")
        .is_none());
}

#[test]
fn unread_user_config_refuses_launch_under_r82() {
    let probe = FakeProbe::new().with_binary("codewhale").with_unread_file(
        "/home/u/.codewhale/config.toml",
        UnreadReason::PermissionDenied,
    );
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection = Codewhale.detect(&probe, Depth::Full);
    let err = w
        .launch(&Codewhale, &[])
        .expect_err("unread config.toml must refuse")
        .to_string();
    assert!(err.contains("config.toml"), "{err}");
    assert!(err.contains("permission"), "{err}");
}

#[test]
fn effort_refused_on_chat_and_mapped_on_responses_and_anthropic() {
    // OpenAiChat: ProviderKind::Custom ignores reasoning_effort in reasoning_effort.rs.
    let chat_reason: ModelSpec = serde_json::from_value(json!({
        "id": "chat-reason",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "context": 200000,
        "reasoning": { "supported": true, "efforts": ["low", "medium", "high"] }
    }))
    .expect("model");
    let mut chat_explicit = World::new(vec![chat_reason.clone()]);
    chat_explicit.choices.model = Some("chat-reason".into());
    chat_explicit.choices.effort = Some(Effort("high".into()));
    chat_explicit.choices.effort_explicit = true;
    let err = chat_explicit
        .launch(&Codewhale, &[])
        .expect_err("explicit effort on Chat must refuse")
        .to_string();
    assert!(err.contains("Chat Completions"), "{err}");

    let mut chat_saved = World::new(vec![chat_reason]);
    chat_saved.choices.model = Some("chat-reason".into());
    chat_saved.choices.effort = Some(Effort("high".into()));
    chat_saved.choices.effort_explicit = false;
    let plan = launch(&chat_saved, &[]);
    assert_eq!(set_at(&plan, "/reasoning_effort"), None);
    assert!(plan
        .notices
        .iter()
        .any(|n| n.level == NoticeLevel::Warning && n.text.contains("Chat Completions")));

    // AnthropicMessages: high, minimal, none -> off, and off without false warning.
    let mut ant = world("rich", Some("claude-fable-5"));
    ant.choices.effort = Some(Effort("high".into()));
    let plan = launch(&ant, &["exec", "--no-tools", "say hi"]);
    assert_eq!(set_at(&plan, "/reasoning_effort"), Some(json!("high")));
    assert_eq!(
        render_args(&plan),
        ["--model", "claude-fable-5", "exec", "--no-tools", "say hi"]
    );

    let mut ant_min = world("rich", Some("claude-fable-5"));
    ant_min.choices.effort = Some(Effort("minimal".into()));
    let plan_min = launch(&ant_min, &[]);
    assert_eq!(
        set_at(&plan_min, "/reasoning_effort"),
        Some(json!("minimal"))
    );

    // OpenAiResponses with none/off and minimal.
    let resp_model: ModelSpec = serde_json::from_value(json!({
        "id": "resp-reason",
        "endpoints": ["chat"],
        "protocols": ["open-ai-responses"],
        "context": 200000,
        "reasoning": { "supported": true, "efforts": ["none", "minimal", "low", "high"] }
    }))
    .expect("model");
    let mut resp_none = World::new(vec![resp_model.clone()]);
    resp_none.choices.model = Some("resp-reason".into());
    resp_none.choices.effort = Some(Effort("none".into()));
    let p_none = launch(&resp_none, &[]);
    assert_eq!(set_at(&p_none, "/reasoning_effort"), Some(json!("off")));
    assert!(p_none.notices.is_empty(), "{:?}", p_none.notices);

    let mut resp_off = World::new(vec![resp_model.clone()]);
    resp_off.choices.model = Some("resp-reason".into());
    resp_off.choices.effort = Some(Effort("off".into()));
    let p_off = launch(&resp_off, &[]);
    assert_eq!(set_at(&p_off, "/reasoning_effort"), Some(json!("off")));
    assert!(p_off.notices.is_empty(), "{:?}", p_off.notices);

    // Non-reasoning model on Responses suppresses effort with a notice.
    let non_reason = serde_json::from_value(json!({
        "id": "resp-plain",
        "endpoints": ["chat"],
        "protocols": ["open-ai-responses"],
        "reasoning": { "supported": false }
    }))
    .expect("model");
    let mut nr = World::new(vec![non_reason]);
    nr.choices.model = Some("resp-plain".into());
    nr.choices.effort = Some(Effort("high".into()));
    let p_nr = launch(&nr, &[]);
    assert_eq!(set_at(&p_nr, "/reasoning_effort"), None);
    assert!(!p_nr.notices.is_empty());

    // Invalid effort on Anthropic: explicit refuses, saved warns and omits.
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
fn context_limits_are_checked_against_u32_max() {
    let at_max = u64::from(u32::MAX);
    let over_max = at_max + 1;
    let m_ok = serde_json::from_value(json!({
        "id": "fit-u32",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "context": at_max
    }))
    .expect("model");
    let m_big = serde_json::from_value(json!({
        "id": "over-u32",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "context": over_max
    }))
    .expect("model");

    let mut w = World::new(vec![m_ok, m_big]);
    w.choices.model = Some("over-u32".into());
    let plan = launch(&w, &[]);
    let provider = set_at(&plan, "/providers/kenari").expect("kenari provider");
    assert!(provider.get("context_window").is_none());
    assert_eq!(
        provider["model_context_windows"]["fit-u32"],
        json!(u32::MAX)
    );
    assert!(provider["model_context_windows"].get("over-u32").is_none());
    assert!(plan.notices.iter().any(|n| {
        n.level == NoticeLevel::Warning
            && n.text.contains("over-u32")
            && n.text.contains(&u32::MAX.to_string())
    }));

    // When the default model is at u32::MAX, context_window is written cleanly without notice.
    let m_ok_only = serde_json::from_value(json!({
        "id": "fit-u32",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "context": at_max
    }))
    .expect("model");
    let mut w_ok = World::new(vec![m_ok_only]);
    w_ok.choices.model = Some("fit-u32".into());
    let p_ok = launch(&w_ok, &[]);
    let prov_ok = set_at(&p_ok, "/providers/kenari").expect("kenari provider");
    assert_eq!(prov_ok["context_window"], json!(u32::MAX));
    assert_eq!(prov_ok["model_context_windows"]["fit-u32"], json!(u32::MAX));
    assert!(p_ok.notices.is_empty(), "{:?}", p_ok.notices);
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
fn snapshot_inherited_override_env() {
    let w = world("rich", Some("claude-fable-5"))
        .env("DEEPSEEK_CONFIG_PATH", "/tmp/other/config.toml")
        .env("DEEPSEEK_AUTH_MODE", "none");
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
