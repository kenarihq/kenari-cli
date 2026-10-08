//! Ports of the Claude Code cases of `claude.test.js`, `v2-runtime-supervisor.test.js`
//! and `cli.test.js` (kenarihq/cli), same names in snake_case with their lesson
//! comments, plus plan snapshots over the shared catalog fixtures.
//!
//! The twelve `Claude remap: *` cases and `Claude GET /v1/models stays native` belong
//! to the router's `claude` hooks (`remapClaudeModel` is router behaviour) and are
//! ported there. `docs/retired-tests.md` lists what is not ported and why.

use std::path::PathBuf;

use kenari_plan::{Depth, Harness, NoticeLevel, PlanError, Probe};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{
    all_notice_text, catalog, model, notice_texts, render_args, FakeProbe, World, STAND_IN, TOKEN,
};

const ROLES: [&str; 6] = ["main", "opus", "sonnet", "haiku", "fable", "subagents"];

fn claude_roles(fixed: &[(&str, &str)]) -> Value {
    let mut roles = serde_json::Map::new();
    for (slot, id) in fixed {
        roles.insert((*slot).to_string(), json!({ "model": id }));
    }
    Value::Object(roles)
}

fn all_roles(id: &str) -> Value {
    claude_roles(&ROLES.map(|r| (r, id)))
}

/// A world whose catalog has every model id the tests route to.
fn world(ids: &[&str], roles: Value) -> World {
    World::new(ids.iter().map(|id| model(id, None)).collect()).roles(roles)
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Claude, args).expect("a valid launch")
}

#[test]
fn claude_adapter_only_detects_installation_and_never_edits_settings() {
    // The JS adapter looked at the config directory; detection now looks for the
    // binary, and the config directory only locates the settings file. The probe has
    // no way to write, which is what "never edits settings" means in this design, so
    // the file is checked to be byte for byte what it was.
    let settings = "/home/u/claude/settings.json";
    let probe = FakeProbe::new().with_env("CLAUDE_CONFIG_DIR", "/home/u/claude");
    let detection = Claude.detect(&probe, Depth::Full);
    assert!(!detection.installed);
    assert_eq!(detection.config_paths, vec![PathBuf::from(settings)]);

    let probe = probe
        .with_binary("claude")
        .with_file(settings, "{\"theme\":\"dark\"}\n")
        .with_output("claude", "--version", "2.1.290 (Claude Code)\n");
    let detection = Claude.detect(&probe, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.binary, Some(PathBuf::from("/usr/bin/claude")));
    assert_eq!(detection.config_paths, vec![PathBuf::from(settings)]);
    assert_eq!(detection.version.unwrap().to_string(), "2.1.290");
    assert_eq!(
        probe.read_to_string(settings.as_ref()).unwrap(),
        "{\"theme\":\"dark\"}\n"
    );
    assert!(
        probe.asked.borrow().iter().all(|q| !q.contains("login")),
        "detection only asks for the version"
    );
}

#[test]
fn detection_without_claude_config_dir_looks_in_the_home_directory() {
    let detection = Claude.detect(&FakeProbe::new(), Depth::Full);
    assert_eq!(
        detection.config_paths,
        vec![PathBuf::from("/home/u/.claude/settings.json")]
    );
}

#[test]
fn an_unparsable_version_is_kept_as_raw_text() {
    let probe = FakeProbe::new().with_binary("claude").with_output(
        "claude",
        "--version",
        "Claude Code (nightly)\n",
    );
    let detection = Claude.detect(&probe, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.version, None);
    assert_eq!(
        detection.version_raw.as_deref(),
        Some("Claude Code (nightly)")
    );
}

macro_rules! role_maps_independently {
    ($($test:ident: $role:literal => $variable:literal),* $(,)?) => {$(
        #[test]
        fn $test() {
            let w = world(&["the-model"], claude_roles(&[($role, "the-model")]));
            let plan = launch(&w, &[]);
            let env = w.resolved_env(&plan);
            assert_eq!(env[$variable], "kenari/the-model");
            for (other, other_variable) in ROLE_ENV {
                if other != $role {
                    assert_eq!(env.get(other_variable), None, "{other}");
                }
            }
        }
    )*};
}

role_maps_independently! {
    claude_main_role_maps_independently: "main" => "ANTHROPIC_MODEL",
    claude_opus_role_maps_independently: "opus" => "ANTHROPIC_DEFAULT_OPUS_MODEL",
    claude_sonnet_role_maps_independently: "sonnet" => "ANTHROPIC_DEFAULT_SONNET_MODEL",
    claude_haiku_role_maps_independently: "haiku" => "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    claude_fable_role_maps_independently: "fable" => "ANTHROPIC_DEFAULT_FABLE_MODEL",
    claude_subagents_role_maps_independently: "subagents" => "CLAUDE_CODE_SUBAGENT_MODEL",
}

#[test]
fn claude_launch_layers_only_fixed_roles_and_removes_credential_environment() {
    let w = world(
        &["gpt-5", "glm-5"],
        claude_roles(&[("opus", "gpt-5"), ("subagents", "glm-5")]),
    )
    .env("PATH", "/bin")
    .env("ANTHROPIC_DEFAULT_SONNET_MODEL", "user-sonnet")
    .env("ANTHROPIC_API_KEY", "secret");
    let plan = launch(&w, &["-p", "hello"]);
    assert_eq!(render_args(&plan), ["-p", "hello"]);
    let env = w.resolved_env(&plan);
    assert_eq!(env["ANTHROPIC_BASE_URL"], "http://127.0.0.1:9");
    assert_eq!(
        env["ANTHROPIC_CUSTOM_HEADERS"],
        format!("X-Kenari-Capability: {TOKEN}")
    );
    assert_eq!(env.get("ANTHROPIC_API_KEY"), None);
    assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "kenari/gpt-5");
    assert_eq!(env["ANTHROPIC_DEFAULT_SONNET_MODEL"], "user-sonnet");
    assert_eq!(env["CLAUDE_CODE_SUBAGENT_MODEL"], "kenari/glm-5");
    assert_eq!(env["CLAUDE_CODE_SUBAGENT_MODEL_FORCE"], "kenari/glm-5");
    assert_eq!(env["CLAUDE_CODE_NO_MODEL_FALLBACK"], "1");
    assert_eq!(env["CLAUDE_CODE_GATEWAY_HINT_HEADERS"], "1");
    assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL_NAME"], "gpt-5");
    assert_eq!(
        env["ANTHROPIC_DEFAULT_OPUS_MODEL_DESCRIPTION"],
        "Kenari gpt-5"
    );

    let err = w
        .launch(&Claude, &["--fallback-model", "sonnet"])
        .unwrap_err();
    assert!(
        err.to_string().contains("fallback models are disabled"),
        "{err}"
    );
}

#[test]
fn a_capability_header_the_user_already_set_is_kept_beside_ours() {
    let w = world(&["a"], claude_roles(&[("main", "a")]))
        .env("ANTHROPIC_CUSTOM_HEADERS", "  X-Team: blue  ");
    let plan = launch(&w, &[]);
    assert_eq!(
        w.resolved_env(&plan)["ANTHROPIC_CUSTOM_HEADERS"],
        format!("X-Team: blue\nX-Kenari-Capability: {TOKEN}")
    );
}

/// R98. The person's own header lines are copied into the value the executor fills, so a
/// placeholder in them would become the router's address, the stand-in or the key.
#[test]
fn r98_a_kenari_placeholder_in_the_users_own_header_lines_is_left_out() {
    for plant in [
        "{{kenari:api-key}}",
        "{{kenari:stand-in}}",
        "{{kenari:router-url}}",
        "{{kenari:later-one}}",
    ] {
        let w = world(&["a"], claude_roles(&[("main", "a")])).env(
            "ANTHROPIC_CUSTOM_HEADERS",
            &format!("X-Team: blue{plant}\nX-Other: {plant}"),
        );
        let plan = launch(&w, &[]);
        let value = w.resolved_env(&plan)["ANTHROPIC_CUSTOM_HEADERS"].clone();
        assert!(!value.contains("{{kenari:"), "{plant}: {value}");
        assert_eq!(
            value,
            format!("X-Team: blue\nX-Other: \nX-Kenari-Capability: {TOKEN}")
        );
        let said = crate::testkit::all_notice_text(&plan);
        assert!(said.contains("ANTHROPIC_CUSTOM_HEADERS"), "{said}");
        assert!(!said.contains("blue"), "{said}");
    }
}

// The manual setup in /docs/tools exports all three of these. Refusing to launch on
// them left a person who had followed the docs with no way to run the CLI at all, so
// the launch has to survive them and simply take them over.
#[test]
fn claude_launch_survives_the_documented_manual_environment_and_takes_it_over() {
    let w = world(
        &["gpt-5", "glm-5"],
        claude_roles(&[("opus", "gpt-5"), ("subagents", "glm-5")]),
    )
    .env("PATH", "/bin")
    .env("ANTHROPIC_BASE_URL", "https://kenari.id")
    .env("ANTHROPIC_AUTH_TOKEN", "kn-manual")
    .env("ANTHROPIC_API_KEY", "sk-manual")
    .env("ANTHROPIC_MODEL", "deepseek-v4-flash:free");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert_eq!(env["ANTHROPIC_BASE_URL"], "http://127.0.0.1:9");
    assert_eq!(env.get("ANTHROPIC_AUTH_TOKEN"), None);
    assert_eq!(env.get("ANTHROPIC_API_KEY"), None);
    assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "kenari/gpt-5");
    assert_eq!(env["PATH"], "/bin");
    // The native main slot keeps what the person exported for it.
    assert_eq!(env["ANTHROPIC_MODEL"], "deepseek-v4-flash:free");
    assert_eq!(
        notice_texts(&plan, NoticeLevel::Warning)[0],
        "ignoring ANTHROPIC_BASE_URL, ANTHROPIC_AUTH_TOKEN and ANTHROPIC_API_KEY from your environment; this session routes through kenari. Run kenari status to see the active routing."
    );
}

// Which slots are fixed decides whether a request can reach api.anthropic.com, and that
// decides whether the stand-in credential is safe to hand over. Both inputs, all cells:
// a stand-in must appear only when every slot is on Kenari, because Claude Code refuses
// to send anything without a credential and the router replaces this one anyway.
fn stand_in_case(roles: Value, expected: Option<&str>) {
    let w = world(&["a"], roles)
        .env("PATH", "/bin")
        .env("ANTHROPIC_AUTH_TOKEN", "user-token")
        .env("ANTHROPIC_API_KEY", "user-key");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert_eq!(
        env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        expected
    );
    // The person's own credential never survives, whichever cell this is.
    assert_ne!(
        env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some("user-token")
    );
    assert_eq!(env.get("ANTHROPIC_API_KEY"), None);
}

fn mixed() -> Value {
    claude_roles(&[
        ("main", "a"),
        ("opus", "a"),
        ("haiku", "a"),
        ("fable", "a"),
        ("subagents", "a"),
    ])
}

#[test]
fn claude_credential_stand_in_every_slot_on_kenari() {
    stand_in_case(all_roles("a"), Some(STAND_IN));
}

#[test]
fn claude_credential_stand_in_one_native_slot_gets_none() {
    stand_in_case(mixed(), None);
}

#[test]
fn claude_credential_stand_in_every_slot_native_gets_none() {
    stand_in_case(json!({}), None);
}

#[test]
fn claude_credential_stand_in_is_a_placeholder_the_executor_fills_never_a_literal() {
    // The plan says "a stand-in goes here"; the executor invents it per launch, so a
    // snapshot or a --dry-run can never show (or leak) one, and it cannot equal the key.
    let w = world(&["a"], all_roles("a"));
    let plan = launch(&w, &[]);
    assert!(plan
        .env_set
        .contains(&("ANTHROPIC_AUTH_TOKEN".into(), EnvValue::StandIn)));
    assert!(!plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key));
}

#[test]
fn claude_routes_every_slot_needs_every_slot_not_just_one() {
    let defs = slot_defs();
    let resolve = |roles: Value| {
        let mut options = std::collections::BTreeMap::new();
        options.insert("roles".to_string(), roles);
        Roles::resolve("claude", &options, &defs).unwrap()
    };
    assert!(routes_every_slot(&resolve(all_roles("a"))));
    assert!(!routes_every_slot(&resolve(mixed())));
    assert!(!routes_every_slot(&resolve(json!({}))));
    // A role missing from the config is not a fixed role.
    let missing_one = claude_roles(&[
        ("main", "a"),
        ("opus", "a"),
        ("sonnet", "a"),
        ("haiku", "a"),
        ("fable", "a"),
    ]);
    assert!(!routes_every_slot(&resolve(missing_one)));
}

// An empty value is not a takeover worth reporting.
#[test]
fn claude_launch_reports_no_override_for_an_empty_variable() {
    let w = world(&["a"], claude_roles(&[("main", "a")]))
        .env("ANTHROPIC_BASE_URL", "")
        .env("PATH", "/bin");
    let plan = launch(&w, &[]);
    assert!(
        !all_notice_text(&plan).contains("ignoring"),
        "{:?}",
        plan.notices
    );
}

#[test]
fn claude_launch_sets_force_and_fallback_only_for_the_slots_that_need_them() {
    let native = world(&[], json!({}))
        .env("PATH", "/bin")
        .env("CLAUDE_CODE_SUBAGENT_MODEL_FORCE", "leftover");
    let plan = launch(&native, &[]);
    let env = native.resolved_env(&plan);
    assert_eq!(env["CLAUDE_CODE_GATEWAY_HINT_HEADERS"], "1");
    assert_eq!(env.get("CLAUDE_CODE_NO_MODEL_FALLBACK"), None);
    assert_eq!(env.get("CLAUDE_CODE_SUBAGENT_MODEL_FORCE"), None);
    assert_eq!(env.get("CLAUDE_CODE_SKIP_FAST_MODE_NETWORK_ERRORS"), None);

    let mixed = world(&["glm-5-2"], claude_roles(&[("sonnet", "glm-5-2")])).env("PATH", "/bin");
    let plan = launch(&mixed, &[]);
    let env = mixed.resolved_env(&plan);
    assert_eq!(env["CLAUDE_CODE_NO_MODEL_FALLBACK"], "1");
    assert_eq!(env.get("CLAUDE_CODE_SUBAGENT_MODEL_FORCE"), None);
    assert_eq!(env["ANTHROPIC_DEFAULT_SONNET_MODEL_NAME"], "glm-5-2");
    assert_eq!(
        env["ANTHROPIC_DEFAULT_SONNET_MODEL_DESCRIPTION"],
        "Kenari glm-5-2"
    );
}

#[test]
fn claude_all_kenari_stand_in_uses_auth_token_interactively_and_api_key_for_bare() {
    let interactive = world(&["a"], all_roles("a")).env("PATH", "/bin");
    let env = interactive.resolved_env(&launch(&interactive, &[]));
    assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], STAND_IN);
    assert_eq!(env.get("ANTHROPIC_API_KEY"), None);
    assert_eq!(env["CLAUDE_CODE_SKIP_FAST_MODE_NETWORK_ERRORS"], "1");

    let bare = world(&["a"], all_roles("a")).env("PATH", "/bin");
    let env = bare.resolved_env(&launch(&bare, &["--bare", "-p", "hello"]));
    assert_eq!(env["ANTHROPIC_API_KEY"], STAND_IN);
    assert_eq!(env.get("ANTHROPIC_AUTH_TOKEN"), None);

    for simple in ["1", "true", "TRUE"] {
        let w = world(&["a"], all_roles("a"))
            .env("PATH", "/bin")
            .env("CLAUDE_CODE_SIMPLE", simple);
        let env = w.resolved_env(&launch(&w, &[]));
        assert_eq!(env["ANTHROPIC_API_KEY"], STAND_IN, "{simple}");
        assert_eq!(env.get("ANTHROPIC_AUTH_TOKEN"), None, "{simple}");
    }
    let w = world(&["a"], all_roles("a")).env("CLAUDE_CODE_SIMPLE", "0");
    let env = w.resolved_env(&launch(&w, &[]));
    assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], STAND_IN);
}

#[test]
fn claude_settings_conflicts_name_env_keys_and_api_key_helper() {
    assert!(settings_conflicts("null").is_empty());
    assert!(settings_conflicts("not json").is_empty());
    assert_eq!(
        settings_conflicts(
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://kenari.id","ANTHROPIC_AUTH_TOKEN":"kn"},"apiKeyHelper":"/bin/get-key"}"#
        ),
        [
            "settings.env.ANTHROPIC_BASE_URL",
            "settings.env.ANTHROPIC_AUTH_TOKEN",
            "settings.apiKeyHelper"
        ]
    );
    assert!(settings_conflicts(r#"{"env":{"ANTHROPIC_BASE_URL":""}}"#).is_empty());
}

#[test]
fn claude_settings_env_and_api_key_helper_are_reported_and_left_untouched() {
    // Detection reads the settings (the probe cannot write), launch only reports them.
    let settings = "/home/u/.claude/settings.json";
    let text = r#"{"env":{"ANTHROPIC_API_KEY":"sk-settings"},"apiKeyHelper":"/bin/get-key"}"#;
    let probe = FakeProbe::new()
        .with_binary("claude")
        .with_file(settings, text);
    let detection = Claude.detect(&probe, Depth::Full);
    assert_eq!(
        detection.extra["settings_conflicts"],
        json!(["settings.env.ANTHROPIC_API_KEY", "settings.apiKeyHelper"])
    );
    let w = world(&["narrow"], claude_roles(&[("sonnet", "narrow")])).detection(detection);
    let plan = launch(&w, &[]);
    let warnings = notice_texts(&plan, NoticeLevel::Warning);
    assert!(
        warnings[0].starts_with(
            "ignoring settings.env.ANTHROPIC_API_KEY and settings.apiKeyHelper from Claude settings;"
        ),
        "{warnings:?}"
    );
    assert_eq!(probe.files[&PathBuf::from(settings)], text);
}

#[test]
fn the_documented_manual_environment_is_reported_and_taken_over_not_fatal() {
    let w = world(&["narrow"], claude_roles(&[("sonnet", "narrow")]))
        .env("ANTHROPIC_BASE_URL", "https://kenari.id")
        .env("ANTHROPIC_AUTH_TOKEN", "kn-manual");
    let plan = launch(&w, &[]);
    let text = all_notice_text(&plan);
    assert!(
        text.contains("ignoring ANTHROPIC_BASE_URL and ANTHROPIC_AUTH_TOKEN"),
        "{text}"
    );
    assert!(
        text.contains("this session routes through kenari"),
        "{text}"
    );
    assert!(!text.contains("ambiguous"));
}

fn banner_world(ids: &[(&str, Option<&[&str]>)], roles: Value) -> World {
    World::new(ids.iter().map(|(id, e)| model(id, *e)).collect()).roles(roles)
}

#[test]
fn fixed_slots_print_advertised_effort_capabilities_and_narrowing_warning_on_stderr() {
    type Efforts = Option<&'static [&'static str]>;
    let cases: [(&str, Efforts, &str, bool); 5] = [
        (
            "unknown",
            None,
            "effort unknown (gateway reports no capability)",
            false,
        ),
        ("unsupported", Some(&[]), "effort unsupported", false),
        (
            "narrow",
            Some(&["high", "xhigh"]),
            "effort high, xhigh",
            true,
        ),
        (
            "full",
            Some(&["low", "medium", "high", "xhigh", "max"]),
            "effort low, medium, high, xhigh, max",
            false,
        ),
        (
            "minimal",
            Some(&["minimal", "low", "medium", "high", "xhigh", "max"]),
            "effort minimal, low, medium, high, xhigh, max",
            false,
        ),
    ];
    for (id, efforts, line, warning) in cases {
        let w = banner_world(&[(id, efforts)], claude_roles(&[("sonnet", id)]));
        let plan = launch(&w, &[]);
        let infos = notice_texts(&plan, NoticeLevel::Info);
        assert_eq!(
            infos,
            [format!("sonnet -> kenari/{id}  {line}")],
            "{id}: {:?}",
            plan.notices
        );
        let warnings = notice_texts(&plan, NoticeLevel::Warning);
        assert_eq!(!warnings.is_empty(), warning, "{id} warning state");
        if warning {
            assert!(
                warnings[0].contains("high, xhigh, so the gateway adjusts the rest"),
                "{warnings:?}"
            );
        }
    }
}

#[test]
fn native_only_wrapper_prints_no_capability_output() {
    let w = banner_world(&[], json!({}));
    let plan = launch(&w, &["--version"]);
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn the_narrowing_warning_is_per_model_not_per_slot_and_names_the_right_tool() {
    // The real shape: a user routing every slot at one model, not the one-slot mockup.
    let w = banner_world(&[("narrow", Some(&["high", "xhigh"]))], all_roles("narrow"));
    let plan = launch(&w, &["--version"]);
    let warned = notice_texts(&plan, NoticeLevel::Warning)
        .into_iter()
        .filter(|t| t.starts_with("Claude Code offers"))
        .count();
    assert_eq!(warned, 1, "one warning for the model, not one per slot");
    // Every slot still gets its own capability line: that part is per slot by design.
    let lines = notice_texts(&plan, NoticeLevel::Info)
        .into_iter()
        .filter(|t| t.contains("effort high, xhigh"))
        .count();
    assert_eq!(lines, 6);
}

#[test]
fn two_slots_on_different_models_each_report_their_own_capability_aligned() {
    let w = banner_world(
        &[
            ("aa", Some(&["high", "xhigh"])),
            (
                "bbbbbbbbbbbb",
                Some(&["low", "medium", "high", "xhigh", "max"]),
            ),
        ],
        claude_roles(&[("opus", "aa"), ("sonnet", "bbbbbbbbbbbb")]),
    );
    let plan = launch(&w, &[]);
    let rows = notice_texts(&plan, NoticeLevel::Info);
    assert_eq!(rows.len(), 2);
    // Each slot reports ITS OWN model. Indexing the catalog instead of matching by id
    // gives both rows the first model's levels, which a single-slot test cannot see.
    let opus = rows.iter().find(|r| r.contains("kenari/aa ")).unwrap();
    let sonnet = rows
        .iter()
        .find(|r| r.contains("kenari/bbbbbbbbbbbb"))
        .unwrap();
    assert!(opus.ends_with("effort high, xhigh"), "{opus}");
    assert!(
        sonnet.ends_with("effort low, medium, high, xhigh, max"),
        "{sonnet}"
    );
    // The model column is padded to the widest id, so "effort" starts at one column.
    assert_eq!(opus.find("effort"), sonnet.find("effort"));
    // Only the narrow model warns. The other advertises all five.
    let warnings = notice_texts(&plan, NoticeLevel::Warning);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("aa advertises only"), "{warnings:?}");
}

// buildClaudeLaunch refuses this, so the launch never happens. Printing capability
// advice first made a real run read as though the advice caused the error.
#[test]
fn a_launch_that_dies_on_a_bad_environment_prints_no_capability_advice_first() {
    let w = banner_world(
        &[("narrow", Some(&["high", "xhigh"]))],
        claude_roles(&[("sonnet", "narrow")]),
    );
    let err = w
        .launch(&Claude, &["--fallback-model", "sonnet"])
        .expect_err("refused");
    assert!(matches!(err, PlanError::Invalid(_)));
    assert!(err.to_string().contains("fallback models are disabled"));
    // The inline form is refused too, and a native-only session may use the flag.
    assert!(w.launch(&Claude, &["--fallback-model=sonnet"]).is_err());
    let native = banner_world(&[], json!({}));
    assert!(native
        .launch(&Claude, &["--fallback-model", "sonnet"])
        .is_ok());
}

#[test]
fn the_launch_banner_shows_a_pinned_slot_and_warns_only_when_the_model_cannot_honor_it() {
    let pinned = |level: &str| {
        banner_world(
            &[("narrow", Some(&["high", "xhigh"]))],
            json!({"sonnet": {"model": "narrow", "effort": level}}),
        )
    };
    // xhigh is advertised, so the pin is honored and there is nothing to warn about.
    let plan = launch(&pinned("xhigh"), &[]);
    assert_eq!(
        notice_texts(&plan, NoticeLevel::Info),
        ["sonnet -> kenari/narrow  effort xhigh (pinned; model offers high, xhigh)"]
    );
    // The five-level session mismatch is moot once a slot is pinned.
    assert!(notice_texts(&plan, NoticeLevel::Warning).is_empty());

    // max is not advertised, so the gateway will adjust it and the user should know.
    let plan = launch(&pinned("max"), &[]);
    assert!(
        all_notice_text(&plan).contains("narrow does not advertise max, only high, xhigh"),
        "{:?}",
        plan.notices
    );
}

#[test]
fn configure_pins_effort_per_slot_and_refuses_it_on_a_native_slot() {
    let w = world(
        &["glm-5-2"],
        json!({"sonnet": {"model": "glm-5-2", "effort": " xhigh "}}),
    );
    let plan = launch(&w, &[]);
    let spec = plan.router.unwrap();
    assert_eq!(
        spec.hooks_config["roles"]["sonnet"],
        json!({"mode": "fixed", "model": "kenari/glm-5-2", "effort": "xhigh"})
    );
    // A native slot never reaches the gateway, so pinning one is a mistake worth naming:
    // a pin lives on a { model, effort } table, and "native" has no such field.
    let bad = world(&["glm-5-2"], json!({"sonnet": {"effort": "max"}}));
    let err = bad.launch(&Claude, &[]).unwrap_err();
    assert!(err.to_string().contains("needs a model"), "{err}");
}

#[test]
fn roles_are_validated_before_anything_is_planned() {
    for (roles, needle) in [
        (
            json!({"sonnet": "picker"}),
            "unsupported claude.sonnet value \"picker\"",
        ),
        (
            json!({"sonnet": "inherit"}),
            "unsupported claude.sonnet value",
        ),
        (json!({"nope": "native"}), "unknown role \"claude.nope\""),
        (json!({"sonnet": 7}), "must be \"native\""),
        (
            json!({"sonnet": {"model": "kenari/glm-5-2"}}),
            "Write the id without the prefix: \"glm-5-2\"",
        ),
        (
            json!({"sonnet": {"model": "glm-5-2", "mode": "x"}}),
            "unknown key \"mode\"",
        ),
        (
            json!({"sonnet": {"model": "glm-5-2", "effort": " "}}),
            "effort must be a non-empty string",
        ),
        (json!("native"), "must be a table of slots"),
    ] {
        let w = world(&["glm-5-2"], roles.clone());
        let err = w.launch(&Claude, &[]).unwrap_err().to_string();
        assert!(err.contains(needle), "{roles}: {err}");
    }
}

#[test]
fn a_model_the_gateway_no_longer_lists_fails_closed() {
    let w = world(&["glm-5-2"], claude_roles(&[("sonnet", "removed-model")]));
    let err = w.launch(&Claude, &[]).unwrap_err().to_string();
    assert!(
        err.contains("model \"kenari/removed-model\"") && err.contains("kenari models"),
        "{err}"
    );
}

#[test]
fn the_router_is_told_where_native_and_kenari_requests_go() {
    let w = world(&["a"], claude_roles(&[("main", "a")]));
    let spec = launch(&w, &[]).router.unwrap();
    assert_eq!(spec.hooks, "claude");
    assert_eq!(spec.kenari_base, "https://kenari.id");
    assert_eq!(
        spec.native_base.as_deref(),
        Some("https://api.anthropic.com")
    );
    assert!(spec.caller_auth == kenari_plan::CallerAuth::Capability && !spec.trace);

    let mut traced = world(&["a"], claude_roles(&[("main", "a")]))
        .env("KENARI_CLAUDE_NATIVE_BASE_URL", "http://127.0.0.1:4010");
    traced.trace = true;
    let spec = launch(&traced, &[]).router.unwrap();
    assert_eq!(spec.native_base.as_deref(), Some("http://127.0.0.1:4010"));
    assert!(spec.trace);
}

#[test]
fn the_program_is_the_detected_binary_when_there_is_one() {
    let w = world(&[], json!({}));
    assert_eq!(
        launch(&w, &[]).program,
        kenari_plan::Program::Name("claude")
    );
    let probe = FakeProbe::new().with_binary("claude");
    let w = world(&[], json!({})).detection(Claude.detect(&probe, Depth::Full));
    assert_eq!(
        launch(&w, &[]).program,
        kenari_plan::Program::Path("/usr/bin/claude".into())
    );
}

#[test]
fn meta_options_and_guide_describe_claude_code() {
    assert_eq!(Claude.meta().id, "claude");
    let keys: Vec<_> = Claude.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(
        keys,
        [
            "roles.main",
            "roles.opus",
            "roles.sonnet",
            "roles.haiku",
            "roles.fable",
            "roles.subagents"
        ]
    );
    assert!(Claude
        .tested()
        .unwrap()
        .matches(&"2.1.282".parse().unwrap()));
    assert!(!Claude
        .tested()
        .unwrap()
        .matches(&"2.1.100".parse().unwrap()));
    assert!(Claude.strategies(None).iter().all(|s| s.is_launch()));
    let w = world(&[], json!({}));
    let guide = Claude.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("ANTHROPIC_BASE_URL=https://kenari.id\n"),
        "{text}"
    );
    assert!(!text.contains("/v1/messages\n"));
    assert!(text.contains("export ANTHROPIC_AUTH_TOKEN=$KENARI_API_KEY"));
    assert!(text.contains("https://kenari.id/v1/models"));
}

// Plan snapshots over the shared catalog fixtures (DESIGN.md 11.1). A change in what
// Claude Code is given shows up as a reviewed diff.

#[test]
fn snapshot_native_only_on_every_catalog() {
    for name in ["rich", "sparse", "empty"] {
        let w = World::new(catalog(name)).env("PATH", "/bin");
        insta::assert_json_snapshot!(format!("native_only_{name}"), launch(&w, &["-p", "hi"]));
    }
}

#[test]
fn snapshot_mixed_routing_on_the_rich_catalog() {
    let w = World::new(catalog("rich")).roles(json!({
        "sonnet": {"model": "claude-fable-5", "effort": "max"},
        "subagents": {"model": "agnes-2-0-flash:free"},
    }));
    insta::assert_json_snapshot!(launch(&w, &[]));
}

#[test]
fn snapshot_every_slot_on_kenari_on_the_sparse_catalog() {
    let w = World::new(catalog("sparse")).roles(all_roles("glm-5-2"));
    insta::assert_json_snapshot!(launch(&w, &["--bare", "-p", "hi"]));
}

#[test]
fn snapshot_live_catalog_with_a_user_environment_and_trace() {
    let mut w = World::new(catalog("live"))
        .roles(json!({
            "opus": {"model": "claude-opus-5-5"},
            "sonnet": {"model": "glm-5-2", "effort": "xhigh"},
            "haiku": {"model": "deepseek-v4-1-flash"},
        }))
        .env("ANTHROPIC_BASE_URL", "https://kenari.id")
        .env("ANTHROPIC_CUSTOM_HEADERS", "X-Team: blue");
    w.trace = true;
    w.detection.extra = json!({"settings_conflicts": ["settings.apiKeyHelper"]});
    insta::assert_json_snapshot!(launch(&w, &[]));
}

// R34 (harness side): the same rule for Claude Code. The manual setup exports a Kenari
// key as ANTHROPIC_AUTH_TOKEN, which is right for a session that skips kenari and wrong
// next to `kenari claude` with a native slot, where Claude Code would send that key to
// Anthropic. The guide says so.
#[test]
fn guide_warns_that_a_kenari_key_in_claude_settings_breaks_native_slots() {
    let w = world(&[], json!({}));
    let text = Claude.guide(&w.shared()).steps.join("\n");
    assert!(
        text.contains("native") && text.contains("not a Kenari key"),
        "{text}"
    );
}

// R45: Quick is the binary and the version; the settings file is read only for a launch.
#[test]
fn quick_detection_runs_only_the_version_command_and_reads_nothing() {
    let probe = FakeProbe::new()
        .with_binary("claude")
        .with_output("claude", "--version", "2.1.290 (Claude Code)\n")
        .with_file(
            "/home/u/.claude/settings.json",
            r#"{"env":{"ANTHROPIC_API_KEY":"x"}}"#,
        );
    let detection = Claude.detect(&probe, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "2.1.290");
    assert!(detection.extra.is_null());
    assert_eq!(
        *probe.asked.borrow(),
        ["which claude", "run claude --version"]
    );
    assert!(!Claude.detect(&probe, Depth::Full).extra.is_null());
}

// R46: the router derives pins from roles only, so a second, redundant copy in the hooks
// configuration is a place for the two to disagree.
#[test]
fn hooks_config_carries_pins_in_roles_and_has_no_effort_pins() {
    let w = world(
        &["glm-5-2"],
        json!({"sonnet": {"model": "glm-5-2", "effort": "max"}}),
    );
    let config = launch(&w, &[]).router.unwrap().hooks_config;
    assert_eq!(config["roles"]["sonnet"]["effort"], "max");
    assert!(config.get("effort_pins").is_none(), "{config}");
}
