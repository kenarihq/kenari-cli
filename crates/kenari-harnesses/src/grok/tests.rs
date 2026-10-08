//! Ports of the Grok Build cases of `grok.test.js`, `v2-runtime-supervisor.test.js`
//! and `cli.test.js` (kenarihq/cli), same names in snake_case with their lesson
//! comments, plus plan snapshots over the shared catalog fixtures.
//!
//! The Node CLI resolved the login method at launch. Here that is `detect` (through
//! the probe) and the launch reads the result from `Detection::extra`.

use std::path::PathBuf;

use kenari_plan::{Depth, Harness, NoticeLevel, Program};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{
    all_notice_text, catalog, model, notice_texts, render_args, FakeProbe, World, ROUTER, STAND_IN,
};

fn grok_extra(native: Option<&str>) -> Value {
    json!({ "native_override": null, "login": native.map(|_| "auth-json"), "native_base": native })
}

fn fixed(id: &str) -> Value {
    json!({ "main": { "model": id } })
}

fn world(ids: &[&str], roles: Value, native: Option<&str>) -> World {
    World::new(ids.iter().map(|id| model(id, None)).collect())
        .roles(roles)
        .extra(grok_extra(native))
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Grok, args).expect("a valid launch")
}

#[test]
fn grok_adapter_only_detects_installation_and_never_edits_config() {
    // The JS adapter looked at the home directory; detection now looks for the binary,
    // and GROK_HOME only locates the config and auth files. The probe cannot write, so
    // the file is checked to be what it was.
    let config = "/home/u/grok/config.toml";
    let bare = FakeProbe::new().with_env("GROK_HOME", "/home/u/grok");
    let detection = Grok.detect(&bare, Depth::Full);
    assert!(!detection.installed);
    assert_eq!(
        detection.config_paths,
        vec![
            PathBuf::from(config),
            PathBuf::from("/home/u/grok/auth.json")
        ]
    );

    let found = bare
        .with_binary("grok")
        .with_file(config, "models.default = \"grok-build\"\n");
    let detection = Grok.detect(&found, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.config_paths[0], PathBuf::from(config));
    assert_eq!(Grok.meta().id, "grok");
    assert_eq!(Grok.meta().name, "Grok Build");
    assert_eq!(
        found.files[&PathBuf::from(config)],
        "models.default = \"grok-build\"\n"
    );
}

#[test]
fn detection_without_grok_home_looks_in_the_home_directory() {
    assert_eq!(
        Grok.detect(&FakeProbe::new(), Depth::Full).config_paths[0],
        PathBuf::from("/home/u/.grok/config.toml")
    );
}

#[test]
fn a_version_banner_that_is_not_semver_is_kept_as_raw_text() {
    let p = FakeProbe::new().with_binary("grok").with_output(
        "grok",
        "--version",
        "grok build 2026.10 nightly\n",
    );
    let detection = Grok.detect(&p, Depth::Full);
    assert_eq!(detection.version.unwrap().to_string(), "2026.10.0");
    let p =
        FakeProbe::new()
            .with_binary("grok")
            .with_output("grok", "--version", "Grok Build (dev)\n");
    let detection = Grok.detect(&p, Depth::Full);
    assert_eq!(detection.version, None);
    assert_eq!(detection.version_raw.as_deref(), Some("Grok Build (dev)"));
}

#[test]
fn grok_launch_points_the_chat_proxy_at_the_router_and_pins_the_default_model() {
    let w = world(&["glm-5-2"], fixed("glm-5-2"), Some(CHAT_PROXY_ORIGIN))
        .env("PATH", "/bin")
        .env("XAI_API_KEY", "user-key");
    let plan = launch(&w, &["-p", "hello"]);
    assert_eq!(render_args(&plan), ["-p", "hello"]);
    let env = w.resolved_env(&plan);
    assert_eq!(env["GROK_CLI_CHAT_PROXY_BASE_URL"], format!("{ROUTER}/v1"));
    assert_eq!(env["GROK_MODELS_BASE_URL"], format!("{ROUTER}/v1"));
    assert_eq!(env["GROK_DEFAULT_MODEL"], "kenari/glm-5-2");
    assert_eq!(env["XAI_API_KEY"], STAND_IN);
    assert_eq!(env["GROK_XAI_API_BASE_URL"], format!("{ROUTER}/v1"));
}

#[test]
fn grok_api_key_native_also_overrides_grok_xai_api_base_url_and_keeps_the_user_key() {
    let w = world(&[], json!({}), Some(API_ORIGIN))
        .env("PATH", "/bin")
        .env("XAI_API_KEY", "xai-user");
    let env = w.resolved_env(&launch(&w, &[]));
    assert_eq!(env["GROK_CLI_CHAT_PROXY_BASE_URL"], format!("{ROUTER}/v1"));
    assert_eq!(env["GROK_XAI_API_BASE_URL"], format!("{ROUTER}/v1"));
    assert_eq!(env.get("GROK_MODELS_BASE_URL"), None);
    assert_eq!(env.get("GROK_DEFAULT_MODEL"), None);
    assert_eq!(env["XAI_API_KEY"], "xai-user");
}

#[test]
fn a_chat_proxy_login_leaves_the_api_base_url_alone() {
    let w =
        world(&[], json!({}), Some(CHAT_PROXY_ORIGIN)).env("GROK_XAI_API_BASE_URL", "https://mine");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert_eq!(env["GROK_XAI_API_BASE_URL"], "https://mine");
    // Not replaced, so not reported as ignored.
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn grok_routes_every_slot_and_env_conflict_reporting() {
    let routes_every_slot = |roles: Value, ids: &[&str]| {
        let w = world(ids, roles, Some(CHAT_PROXY_ORIGIN));
        let plan = launch(&w, &[]);
        w.resolved_env(&plan).contains_key("GROK_MODELS_BASE_URL")
    };
    assert!(routes_every_slot(fixed("a"), &["a"]));
    assert!(!routes_every_slot(json!({}), &[]));
    assert!(!routes_every_slot(json!({"main": "native"}), &[]));

    let w = world(&["a"], fixed("a"), None)
        .env(
            "GROK_CLI_CHAT_PROXY_BASE_URL",
            "https://cli-chat-proxy.grok.com/v1",
        )
        .env("PATH", "/bin");
    let plan = launch(&w, &[]);
    assert!(
        notice_texts(&plan, NoticeLevel::Warning)[0]
            .starts_with("ignoring GROK_CLI_CHAT_PROXY_BASE_URL from your environment"),
        "{:?}",
        plan.notices
    );
    let w = world(&["a"], fixed("a"), None).env("GROK_DEFAULT_MODEL", "");
    assert!(!all_notice_text(&launch(&w, &[])).contains("ignoring"));
}

#[test]
fn a_users_own_default_model_still_applies_when_main_is_native_and_is_not_reported() {
    // Reporting a variable as ignored when it is not would be wrong: only what the
    // launch actually replaces is named.
    let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN)).env("GROK_DEFAULT_MODEL", "grok-4-7");
    let plan = launch(&w, &[]);
    assert_eq!(w.resolved_env(&plan)["GROK_DEFAULT_MODEL"], "grok-4-7");
    assert!(plan.notices.is_empty());
    let w =
        world(&["a"], fixed("a"), Some(CHAT_PROXY_ORIGIN)).env("GROK_DEFAULT_MODEL", "grok-4-7");
    let plan = launch(&w, &[]);
    assert_eq!(w.resolved_env(&plan)["GROK_DEFAULT_MODEL"], "kenari/a");
    assert!(all_notice_text(&plan).contains("ignoring GROK_DEFAULT_MODEL"));
}

#[test]
fn resolve_grok_native_base_prefers_override_then_auth_json_then_xai_api_key() {
    let bin = || {
        FakeProbe::new()
            .with_binary("grok")
            .with_env("GROK_HOME", "/home/u/grok")
    };
    let native = |p: &FakeProbe| Grok.detect(p, Depth::Full).extra["native_base"].clone();
    assert_eq!(
        native(&bin().with_env("KENARI_GROK_NATIVE_BASE_URL", "https://example.test///")),
        "https://example.test"
    );
    assert!(native(&bin()).is_null());
    assert_eq!(native(&bin().with_env("XAI_API_KEY", "xai-1")), API_ORIGIN);
    assert_eq!(
        native(
            &bin()
                .with_env("XAI_API_KEY", "xai-1")
                .with_file("/home/u/grok/auth.json", "{}")
        ),
        CHAT_PROXY_ORIGIN
    );
    // The override outranks both.
    assert_eq!(
        native(
            &bin()
                .with_env("XAI_API_KEY", "xai-1")
                .with_file("/home/u/grok/auth.json", "{}")
                .with_env("KENARI_GROK_NATIVE_BASE_URL", "https://example.test/")
        ),
        "https://example.test"
    );
    // A blank key is no key.
    assert!(native(&bin().with_env("XAI_API_KEY", "  ")).is_null());
}

#[test]
fn all_kenari_grok_launches_with_only_a_kenari_login() {
    let w = world(&["glm-5-2"], fixed("glm-5-2"), None);
    let plan = launch(&w, &["--version"]);
    assert_eq!(
        notice_texts(&plan, NoticeLevel::Info),
        ["main -> kenari/glm-5-2  effort unknown (gateway reports no capability)"]
    );
    assert!(!all_notice_text(&plan).contains("subagents"));
    assert!(!all_notice_text(&plan).contains("grok login"));
    // Nothing native is reachable, so the native upstream is just the default origin.
    assert_eq!(
        plan.router.unwrap().native_base.as_deref(),
        Some(API_ORIGIN)
    );
}

#[test]
fn all_kenari_grok_honors_the_native_override_for_its_upstream() {
    let w = World::new(vec![model("a", None)])
        .roles(fixed("a"))
        .extra(json!({
            "native_override": "https://proxy.example", "login": "override",
            "native_base": "https://proxy.example"
        }));
    let plan = launch(&w, &[]);
    assert_eq!(
        plan.router.as_ref().unwrap().native_base.as_deref(),
        Some("https://proxy.example")
    );
    // The override is not the API origin, but a stand-in key still needs the router.
    let env = w.resolved_env(&plan);
    assert_eq!(env["GROK_XAI_API_BASE_URL"], format!("{ROUTER}/v1"));
}

#[test]
fn native_grok_still_needs_a_grok_login() {
    let w = world(&[], json!({"main": "native"}), None);
    let err = w.launch(&Grok, &["--version"]).unwrap_err().to_string();
    assert!(err.contains("grok login"), "{err}");
    // With an XAI_API_KEY, detection finds a login method and the launch goes ahead.
    let p = FakeProbe::new()
        .with_binary("grok")
        .with_env("XAI_API_KEY", "xai-test");
    let w = World::new(vec![]).detection(Grok.detect(&p, Depth::Full));
    assert!(w.launch(&Grok, &["--version"]).is_ok());
}

#[test]
fn grok_launch_reports_overridden_grok_environment_variables() {
    let w = world(&["glm-5-2"], fixed("glm-5-2"), None).env(
        "GROK_CLI_CHAT_PROXY_BASE_URL",
        "https://cli-chat-proxy.grok.com/v1",
    );
    let plan = launch(&w, &["--version"]);
    assert!(
        all_notice_text(&plan).contains("ignoring GROK_CLI_CHAT_PROXY_BASE_URL"),
        "{:?}",
        plan.notices
    );
}

#[test]
fn grok_automation_copies_matching_slots_and_rejects_a_mismatch() {
    // Grok's subagents inherit the parent model, so the slot always follows main.
    let w = world(&["glm-5-2"], fixed("glm-5-2"), None);
    let config = launch(&w, &[]).router.unwrap().hooks_config;
    assert_eq!(
        config["roles"],
        json!({
            "main": {"mode": "fixed", "model": "kenari/glm-5-2"},
            "subagents": {"mode": "fixed", "model": "kenari/glm-5-2"},
        })
    );
    // A migrated config holds an equal copy, which is accepted.
    let equal = json!({"main": {"model": "glm-5-2"}, "subagents": {"model": "glm-5-2"}});
    assert!(world(&["glm-5-2"], equal, None).launch(&Grok, &[]).is_ok());
    let native = json!({"main": "native", "subagents": "native"});
    assert!(world(&[], native, Some(CHAT_PROXY_ORIGIN))
        .launch(&Grok, &[])
        .is_ok());

    let err = world(
        &["glm-5-2"],
        json!({"main": "native", "subagents": {"model": "glm-5-2"}}),
        Some(CHAT_PROXY_ORIGIN),
    )
    .launch(&Grok, &[])
    .unwrap_err()
    .to_string();
    assert!(err.contains("inherit the parent model"), "{err}");
    // And the banner never lists the follow-the-parent slot.
    assert!(!all_notice_text(&launch(&w, &[])).contains("subagents"));
}

#[test]
fn grok_pins_effort_on_main_and_follows_it_for_subagents() {
    let w = world(
        &["glm-5-2"],
        json!({"main": {"model": "glm-5-2", "effort": "xhigh"}}),
        None,
    );
    let config = launch(&w, &[]).router.unwrap().hooks_config;
    assert_eq!(config["roles"]["main"]["effort"], "xhigh");
    assert_eq!(config["roles"]["subagents"]["effort"], "xhigh");
}

#[test]
fn the_router_is_told_where_native_and_kenari_requests_go() {
    let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN));
    let spec = launch(&w, &[]).router.unwrap();
    assert_eq!(spec.hooks, "grok");
    assert_eq!(spec.kenari_base, "https://kenari.id");
    assert_eq!(spec.native_base.as_deref(), Some(CHAT_PROXY_ORIGIN));
    // R93: native Grok sends its own login, so a Kenari request proves itself with the
    // capability header; see the tests below.
    assert_eq!(spec.caller_auth, kenari_plan::CallerAuth::KenariCapability);
    assert_eq!(WEB_SEARCH_TOOL, "kenari:web_search");
}

#[test]
fn the_program_is_the_detected_binary_when_there_is_one() {
    let p = FakeProbe::new()
        .with_binary("grok")
        .with_env("XAI_API_KEY", "k");
    let w = World::new(vec![]).detection(Grok.detect(&p, Depth::Full));
    assert_eq!(
        launch(&w, &[]).program,
        Program::Path("/usr/bin/grok".into())
    );
}

#[test]
fn meta_options_and_guide_describe_grok_build() {
    let keys: Vec<_> = Grok.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["roles.main", "roles.subagents"]);
    // R44: nothing has been verified, and the module says so instead of claiming it.
    assert_eq!(Grok.tested(), None);
    let w = world(&[], json!({}), None);
    let text = Grok.guide(&w.shared()).steps.join("\n");
    assert!(text.contains("kenari grok"));
    assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'));
}

#[test]
fn snapshot_native_only_on_every_catalog() {
    for name in ["rich", "sparse", "empty"] {
        let w = World::new(catalog(name)).extra(grok_extra(Some(CHAT_PROXY_ORIGIN)));
        insta::assert_json_snapshot!(format!("native_only_{name}"), launch(&w, &["-p", "hi"]));
    }
}

#[test]
fn snapshot_native_with_an_xai_api_key_login() {
    let w = World::new(catalog("rich"))
        .extra(json!({"native_override": null, "login": "xai-api-key", "native_base": API_ORIGIN}))
        .env("XAI_API_KEY", "xai-user");
    insta::assert_json_snapshot!(launch(&w, &[]));
}

#[test]
fn snapshot_all_kenari_on_the_rich_catalog() {
    let w = World::new(catalog("rich"))
        .roles(fixed("claude-fable-5"))
        .extra(grok_extra(None));
    insta::assert_json_snapshot!(launch(&w, &[]));
}

#[test]
fn snapshot_all_kenari_pinned_on_the_live_catalog_with_a_stale_environment() {
    let mut w = World::new(catalog("live"))
        .roles(json!({"main": {"model": "grok-4-7", "effort": "high"}}))
        .extra(grok_extra(Some(CHAT_PROXY_ORIGIN)))
        .env("GROK_DEFAULT_MODEL", "grok-4-6");
    w.trace = true;
    insta::assert_json_snapshot!(launch(&w, &[]));
}

// R34 (harness side): Grok's native requests carry Grok's own credential.
#[test]
fn guide_and_errors_never_suggest_a_kenari_key_for_a_native_slot() {
    let w = World::new(vec![]).extra(json!({}));
    let text = Grok.guide(&w.shared()).steps.join("\n");
    assert!(!text.contains("KENARI_API_KEY"), "{text}");
    let error = World::new(vec![])
        .extra(json!({"native_override": null, "login": null, "native_base": null}))
        .launch(&Grok, &[])
        .unwrap_err()
        .to_string();
    assert!(error.contains("grok login"), "{error}");
    assert!(error.contains("not a Kenari key"), "{error}");
}

// R41: slots are compared by mode and model only, as `same_grok_slot` in core and the
// Node validator do. A migrated config can pin different efforts on the same model.
// Main's effort is the pin, and the dropped subagents effort is named.
#[test]
fn different_efforts_on_the_same_model_launch_with_mains_pin_and_a_notice() {
    let roles = json!({
        "main": {"model": "glm-5-2", "effort": "high"},
        "subagents": {"model": "glm-5-2", "effort": "low"},
    });
    let w = world(&["glm-5-2"], roles, None);
    let plan = w.launch(&Grok, &[]).expect("a migrated config must launch");
    let config = plan.router.as_ref().unwrap().hooks_config.clone();
    assert_eq!(config["roles"]["main"]["effort"], "high");
    assert_eq!(config["roles"]["subagents"]["effort"], "high");
    let warnings = notice_texts(&plan, NoticeLevel::Warning).join("\n");
    assert!(
        warnings.contains("subagents effort \"low\"") && warnings.contains("\"high\""),
        "{warnings}"
    );
}

#[test]
fn a_subagents_pin_alone_is_dropped_with_a_notice_and_main_stays_unpinned() {
    let roles = json!({
        "main": {"model": "glm-5-2"},
        "subagents": {"model": "glm-5-2", "effort": "low"},
    });
    let plan = world(&["glm-5-2"], roles, None)
        .launch(&Grok, &[])
        .expect("a migrated config must launch");
    let config = plan.router.as_ref().unwrap().hooks_config.clone();
    assert!(config["roles"]["subagents"].get("effort").is_none());
    assert!(
        notice_texts(&plan, NoticeLevel::Warning)
            .join("\n")
            .contains("subagents effort \"low\""),
        "{:?}",
        plan.notices
    );
}

#[test]
fn equal_slots_with_equal_efforts_say_nothing_and_a_different_model_is_still_refused() {
    let same = json!({
        "main": {"model": "glm-5-2", "effort": "high"},
        "subagents": {"model": "glm-5-2", "effort": "high"},
    });
    let plan = world(&["glm-5-2"], same, None).launch(&Grok, &[]).unwrap();
    assert!(!all_notice_text(&plan).contains("subagents"));
    let other = json!({
        "main": {"model": "glm-5-2", "effort": "high"},
        "subagents": {"model": "agnes-2-0-flash:free", "effort": "high"},
    });
    let err = world(&["glm-5-2", "agnes-2-0-flash:free"], other, None)
        .launch(&Grok, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("inherit the parent model"), "{err}");
}

// R45: Quick is the binary and the version; the login method is decided for a launch.
#[test]
fn quick_detection_runs_only_the_version_command_and_looks_at_no_login() {
    let p = FakeProbe::new()
        .with_binary("grok")
        .with_output("grok", "--version", "grok v0.9.2\n")
        .with_file("/home/u/.grok/auth.json", "{}")
        .with_env("XAI_API_KEY", "xai-x");
    let detection = Grok.detect(&p, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.9.2");
    assert!(detection.extra.is_null());
    assert_eq!(*p.asked.borrow(), ["which grok", "run grok --version"]);
    assert!(!Grok.detect(&p, Depth::Full).extra.is_null());
}

// R46: see the Claude test of the same name.
#[test]
fn hooks_config_carries_pins_in_roles_and_has_no_effort_pins() {
    let w = world(
        &["glm-5-2"],
        json!({"main": {"model": "glm-5-2", "effort": "xhigh"}}),
        None,
    );
    let config = launch(&w, &[]).router.unwrap().hooks_config;
    assert_eq!(config["roles"]["main"]["effort"], "xhigh");
    assert_eq!(config["roles"]["subagents"]["effort"], "xhigh");
    assert!(config.get("effort_pins").is_none(), "{config}");
}

// ---- R93: the authenticator a Kenari request carries ----

/// The overlay Grok reads from `GROK_CONFIG`, as the child would receive it.
fn overlay(w: &World, plan: &LaunchPlan) -> Value {
    let env = w.resolved_env(plan);
    serde_json::from_str(&env["GROK_CONFIG"]).unwrap_or_else(|e| panic!("{e}: {env:?}"))
}

fn headers(overlay: &Value) -> serde_json::Map<String, Value> {
    overlay["models"]["extra_headers"]
        .as_object()
        .cloned()
        .unwrap_or_else(|| panic!("no models.extra_headers in {overlay}"))
}

/// Grok 1.0.50 (`grok_cli` docs, tried against a capturing server): `GROK_CONFIG` is an
/// inline JSON overlay whose `models` table is allowed, and `models.extra_headers` ride on
/// every inference request, a header named `Authorization` replacing the credential Grok
/// would have sent (the API key or the session token of `grok login`, which the docs rank
/// above `XAI_API_KEY`).
#[test]
fn r93_a_grok_with_a_native_slot_sends_the_capability_header_through_the_overlay() {
    let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN));
    let plan = launch(&w, &[]);
    assert_eq!(
        plan.router.as_ref().unwrap().caller_auth,
        kenari_plan::CallerAuth::KenariCapability
    );
    let headers = headers(&overlay(&w, &plan));
    assert_eq!(headers.len(), 1, "{headers:?}");
    assert_eq!(
        headers[kenari_plan::CAPABILITY_HEADER],
        crate::testkit::TOKEN
    );
    // The native login is not touched, and nothing is on the command line.
    assert!(!w.resolved_env(&plan).contains_key("XAI_API_KEY"));
    assert!(render_args(&plan).is_empty());
}

#[test]
fn r93_a_grok_with_every_slot_on_kenari_sends_the_stand_in_as_its_credential() {
    let w = world(&["glm-5-2"], fixed("glm-5-2"), None);
    let plan = launch(&w, &[]);
    assert_eq!(
        plan.router.as_ref().unwrap().caller_auth,
        kenari_plan::CallerAuth::KenariStandIn
    );
    let env = w.resolved_env(&plan);
    // The model list is fetched with XAI_API_KEY alone.
    assert_eq!(env["XAI_API_KEY"], STAND_IN);
    // Inference would use a `grok login` session token before XAI_API_KEY, so the overlay
    // replaces the credential on every inference request too.
    let headers = headers(&overlay(&w, &plan));
    assert_eq!(headers.len(), 1, "{headers:?}");
    assert_eq!(headers["Authorization"], format!("Bearer {STAND_IN}"));
}

#[test]
fn r93_the_overlay_keeps_what_the_person_set_and_replaces_only_our_header() {
    let user = json!({
        "models": {
            "default_reasoning_effort": "high",
            "extra_headers": {"X-Team": "blue", "X-KENARI-Capability": "spoofed"},
        },
        "features": {"telemetry": false},
    });
    let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN)).env("GROK_CONFIG", &user.to_string());
    let plan = launch(&w, &[]);
    let merged = overlay(&w, &plan);
    assert_eq!(merged["models"]["default_reasoning_effort"], "high");
    assert_eq!(merged["features"]["telemetry"], false);
    let h = headers(&merged);
    assert_eq!(h["X-Team"], "blue");
    // The spelling the person used is gone with its value: one header, ours.
    assert_eq!(
        h.keys()
            .filter(|k| k.eq_ignore_ascii_case("x-kenari-capability"))
            .count(),
        1,
        "{h:?}"
    );
    assert_eq!(h[kenari_plan::CAPABILITY_HEADER], crate::testkit::TOKEN);
    assert!(!w.resolved_env(&plan)["GROK_CONFIG"].contains("spoofed"));
}

#[test]
fn r93_in_an_all_kenari_session_a_credential_header_of_theirs_gives_way_to_the_stand_in() {
    let user = json!({"models": {"extra_headers": {"authorization": "Bearer xai-theirs"}}});
    let w = world(&["glm-5-2"], fixed("glm-5-2"), None).env("GROK_CONFIG", &user.to_string());
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert!(!env["GROK_CONFIG"].contains("xai-theirs"));
    assert_eq!(
        headers(&overlay(&w, &plan))["Authorization"],
        format!("Bearer {STAND_IN}")
    );
}

#[test]
fn r93_a_config_overlay_that_is_not_an_object_is_set_aside_and_said() {
    for bad in ["not json", "[1,2]", "\"text\"", "{\"models\": 3"] {
        let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN)).env("GROK_CONFIG", bad);
        let plan = launch(&w, &[]);
        assert_eq!(
            headers(&overlay(&w, &plan)).len(),
            1,
            "{bad}: {:?}",
            w.resolved_env(&plan)
        );
        assert!(all_notice_text(&plan).contains("GROK_CONFIG"), "{bad}");
    }
}

#[test]
fn r93_an_overlay_file_of_theirs_is_set_aside_for_the_session_and_said() {
    let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN)).env("GROK_CONFIG_PATH", "/x/o.toml");
    let plan = launch(&w, &[]);
    let said = all_notice_text(&plan);
    assert!(said.contains("GROK_CONFIG_PATH"), "{said}");
    // And not said when they set none.
    let w = world(&[], json!({}), Some(CHAT_PROXY_ORIGIN));
    assert!(!all_notice_text(&launch(&w, &[])).contains("GROK_CONFIG"));
}

/// R98 on the new copier: the person's overlay is copied into a value the executor fills.
#[test]
fn r98_a_kenari_placeholder_in_the_users_overlay_is_left_out() {
    for plant in [
        "{{kenari:api-key}}",
        "{{kenari:stand-in}}",
        "{{kenari:router-url}}",
    ] {
        let user = json!({"models": {"extra_headers": {"X-A": format!("a{plant}b")}}});
        let w =
            world(&[], json!({}), Some(CHAT_PROXY_ORIGIN)).env("GROK_CONFIG", &user.to_string());
        let plan = launch(&w, &[]);
        let env = w.resolved_env(&plan);
        assert!(!env["GROK_CONFIG"].contains("{{kenari:"), "{plant}");
        assert_eq!(headers(&overlay(&w, &plan))["X-A"], "ab");
        assert!(all_notice_text(&plan).contains("GROK_CONFIG"));
    }
}
