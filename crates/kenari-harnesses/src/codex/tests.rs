//! Ports of the Codex cases of `codex.test.js`, `v2-runtime-supervisor.test.js` and
//! `cli.test.js` (kenarihq/cli), same names in snake_case with their lesson comments,
//! plus plan snapshots over the shared catalog fixtures.
//!
//! The Node CLI resolved the login method and read the native catalog at launch, with
//! `spawnSync`. Here that is `detect` (through the probe) and the launch reads the
//! result from `Detection::extra`, so those cases are ported against `detect`.

use std::path::PathBuf;

use kenari_core::{ModelSpec, Preset};
use kenari_plan::{Depth, Harness, NoticeLevel};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{
    all_notice_text, catalog, model, notice_texts, render_args, FakeProbe, World,
};

fn native_models() -> Value {
    json!([
        {
            "slug": "gpt-5.6-sol",
            "display_name": "GPT-5.6 Sol",
            "tool_mode": "code_mode",
            "use_responses_lite": true,
            "multi_agent_version": "v2",
            "default_reasoning_level": "low",
            "supported_reasoning_levels": [{"effort": "low", "description": "Low"}],
            "context_window": 100000,
            "max_context_window": 100000,
            "priority": 10,
            "base_instructions": "You are Codex."
        },
        {
            "slug": "gpt-5.5",
            "default_reasoning_level": "low",
            "supported_reasoning_levels": [{"effort": "low", "description": "Low"}],
            "context_window": 100000,
            "max_context_window": 100000,
            "priority": 5,
            "base_instructions": "You are Codex."
        }
    ])
}

fn extra(base: Option<&str>) -> Value {
    json!({ "native_base": base, "login": base.map(|_| "chatgpt"), "models": native_models() })
}

fn world(catalog: Vec<ModelSpec>, roles: Value) -> World {
    World::new(catalog)
        .roles(roles)
        .extra(extra(Some(CHATGPT_BASE_URL)))
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Codex, args).expect("a valid launch")
}

fn spec(value: Value) -> ModelSpec {
    serde_json::from_value(value).expect("a model")
}

fn probe() -> FakeProbe {
    FakeProbe::new().with_binary("codex")
}

#[test]
fn codex_adapter_only_detects_installation_and_never_edits_config() {
    // The JS adapter looked at the home directory; detection now looks for the binary,
    // and CODEX_HOME only locates the config file. The probe cannot write, so the file
    // is checked to be what it was.
    let config = "/home/u/codex/config.toml";
    let bare = FakeProbe::new().with_env("CODEX_HOME", "/home/u/codex");
    let detection = Codex.detect(&bare, Depth::Full);
    assert!(!detection.installed);
    assert!(
        detection.extra.is_null(),
        "nothing is probed without a binary"
    );
    assert_eq!(detection.config_paths, vec![PathBuf::from(config)]);

    let found = bare
        .with_binary("codex")
        .with_file(config, "approval_policy = \"never\"\n")
        .with_output("codex", "--version", "codex-cli 0.144.1\n");
    let detection = Codex.detect(&found, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.config_paths, vec![PathBuf::from(config)]);
    assert_eq!(detection.version.unwrap().to_string(), "0.144.1");
    assert_eq!(
        found.files[&PathBuf::from(config)],
        "approval_policy = \"never\"\n"
    );
}

#[test]
fn detection_without_codex_home_looks_in_the_home_directory() {
    assert_eq!(
        Codex.detect(&FakeProbe::new(), Depth::Full).config_paths,
        vec![PathBuf::from("/home/u/.codex/config.toml")]
    );
}

#[test]
fn codex_catalog_uses_gateway_reasoning_options_including_explicit_empty_options() {
    let native = vec![json!({
        "slug": "native",
        "default_reasoning_level": "medium",
        "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}],
    })];
    let models = [
        model(
            "gemini-3-6-flash",
            Some(&["minimal", "low", "medium", "high"]),
        ),
        model("gemini-2-5-flash", None),
        model("gpt-image-2", Some(&[])),
    ];
    let refs: Vec<&ModelSpec> = models.iter().collect();
    let entries = kenari_entries(&refs, &native).unwrap();

    assert_eq!(
        entries[0]["supported_reasoning_levels"],
        json!([
            {"effort": "minimal", "description": "minimal reasoning"},
            {"effort": "low", "description": "low reasoning"},
            {"effort": "medium", "description": "medium reasoning"},
            {"effort": "high", "description": "high reasoning"},
        ])
    );
    assert_eq!(entries[0]["default_reasoning_level"], "minimal");
    // Not published: the template's levels stand.
    assert_eq!(
        entries[1]["supported_reasoning_levels"],
        json!([
            {"effort": "low", "description": "low reasoning"},
            {"effort": "medium", "description": "medium reasoning"},
        ])
    );
    assert_eq!(entries[1]["default_reasoning_level"], "low");
    // Published as empty: the model has no levels, and no default.
    assert_eq!(entries[2]["supported_reasoning_levels"], json!([]));
    assert!(entries[2].get("default_reasoning_level").is_none());
}

macro_rules! role_maps_independently {
    ($($test:ident: $role:literal => $flag:literal),* $(,)?) => {$(
        #[test]
        fn $test() {
            let w = world(
                vec![model(concat!($role, "-model"), None)],
                json!({ $role: { "model": concat!($role, "-model") } }),
            );
            let args = render_args(&launch(&w, &[]));
            let wanted = format!("{}=\"kenari/{}-model\"", $flag, $role);
            assert!(args.contains(&wanted), "{wanted} in {args:?}");
        }
    )*};
}

role_maps_independently! {
    codex_main_role_maps_independently: "main" => "model",
    codex_review_role_maps_independently: "review" => "review_model",
    codex_subagents_role_maps_independently: "subagents" => "agents.default_subagent_model",
}

#[test]
fn codex_launch_injects_temporary_controls_before_original_args() {
    let w = world(
        vec![model("reviewer", None), model("gpt-5", None)],
        json!({"main": "picker", "review": {"model": "reviewer"}, "subagents": "inherit"}),
    )
    .env("OPENAI_API_KEY", "secret")
    .env("KEEP", "yes");
    let plan = launch(
        &w,
        &["exec", "-c", "review_model=\"native-review\"", "hello"],
    );
    let args = render_args(&plan);
    assert_eq!(
        args[args.len() - 4..],
        ["exec", "-c", "review_model=\"native-review\"", "hello"]
    );
    let position = |text: &str| {
        args.iter()
            .position(|a| a == text)
            .unwrap_or_else(|| panic!("{text} missing from {args:?}"))
    };
    assert!(position("review_model=\"kenari/reviewer\"") < position("exec"));
    for needle in [
        "model_provider=\"kenari_router\"",
        "model_providers.kenari_router.base_url=\"http://127.0.0.1:9\"",
        "model_providers.kenari_router.requires_openai_auth=true",
        "model_providers.kenari_router.supports_websockets=false",
        "features.enable_request_compression=false",
        "model_providers.kenari_router.wire_api=\"responses\"",
        "model_catalog_json=\"/run/kenari/1-ab/codex-catalog\"",
    ] {
        assert!(args.contains(&needle.to_string()), "{needle} in {args:?}");
    }
    // Every override is a `-c <value>` pair, in front of the person's own arguments.
    assert!(args[..args.len() - 4].chunks(2).all(|pair| pair[0] == "-c"));
    // The person's own credentials and variables are not touched.
    let env = w.resolved_env(&plan);
    assert_eq!(env["OPENAI_API_KEY"], "secret");
    assert_eq!(env["KEEP"], "yes");
    // A picker lists Kenari models, so the generated catalog is a temp file.
    assert_eq!(plan.temp_files.len(), 1);
    assert_eq!(plan.temp_files[0].name, "models.json");

    let native = vec![json!({
        "slug": "gpt-native",
        "supported_reasoning_levels": [{"effort": "low", "description": "Low"}],
        "context_window": 100000,
        "max_context_window": 100000,
    })];
    let gpt5 = spec(json!({"id": "gpt-5", "context": 200000}));
    let entries = kenari_entries(&[&gpt5], &native).unwrap();
    assert_eq!(entries[0]["slug"], "kenari/gpt-5");
    assert_eq!(entries[0]["context_window"], 200000);
}

#[test]
fn unsafe_routing_overrides_are_refused() {
    let w = world(vec![], json!({}));
    for args in [
        &["-c", "openai_base_url=\"https://bypass.example\""][..],
        &["-c", "features.enable_request_compression=true"],
        &["--config=features.enable_request_compression=true"],
        &["--enable", "enable_request_compression"],
        &["--enable=enable_request_compression"],
        &["-c", "model_provider=\"openai\""],
        &["--config", "model_providers.x.base_url=\"u\""],
        &["--config=model_catalog_json=\"/x\""],
        &["--oss"],
        &["--local-provider", "ollama"],
        &["--local-provider=ollama"],
        // The attached short form, which clap accepts and the Node CLI never looked for.
        &["-cmodel_provider=\"openai\""],
        &["exec", "-c", "  model_provider =\"openai\""],
    ] {
        let err = w.launch(&Codex, args).unwrap_err().to_string();
        assert!(
            err.contains("unsafe Codex routing override"),
            "{args:?}: {err}"
        );
    }
}

#[test]
fn ordinary_overrides_and_flags_pass_through() {
    let w = world(vec![], json!({}));
    for args in [
        &["-c", "model_reasoning_effort=\"high\""][..],
        &["--config=sandbox_mode=\"read-only\""],
        &["--enable", "web_search"],
        &["-c"],
        &["exec", "--model", "gpt-5.5", "-C", "/tmp"],
        // The value of --enable is skipped, whatever it is.
        &["--enable", "--oss-looking-value", "hello"],
    ] {
        let plan = w
            .launch(&Codex, args)
            .unwrap_or_else(|e| panic!("{args:?}: {e}"));
        let rendered = render_args(&plan);
        assert_eq!(rendered[rendered.len() - args.len()..], *args);
    }
}

#[test]
fn codex_kenari_models_removes_openai_private_mode_fields_and_matches_dotted_native_slugs() {
    let native: Vec<Value> = native_models().as_array().unwrap().clone();
    let sol = spec(json!({"id": "gpt-5-6-sol", "context": 200000,
        "reasoning": {"efforts": ["medium", "high"]}}));
    let glm = spec(json!({"id": "glm-5-2", "context": 128000}));
    let entries = kenari_entries(&[&sol, &glm], &native).unwrap();
    let find = |slug: &str| entries.iter().find(|m| m["slug"] == slug).unwrap();

    let sol = find("kenari/gpt-5-6-sol");
    assert_eq!(sol["context_window"], 200000);
    assert_eq!(sol["priority"], 11);
    assert!(sol.get("tool_mode").is_none());
    assert!(sol.get("multi_agent_version").is_none());
    assert_eq!(sol["use_responses_lite"], false);
    assert_eq!(
        sol["supported_reasoning_levels"],
        json!([
            {"effort": "medium", "description": "medium reasoning"},
            {"effort": "high", "description": "high reasoning"},
        ])
    );
    assert_eq!(sol["max_context_window"], 200000);
    // The dotted native slug is the template: its own instructions come along.
    assert_eq!(sol["display_name"], "Kenari gpt-5-6-sol");
    assert_eq!(sol["base_instructions"], "You are Codex.");

    let glm = find("kenari/glm-5-2");
    assert_eq!(glm["context_window"], 128000);
    assert_eq!(glm["priority"], 12);
    assert!(glm.get("tool_mode").is_none());
    assert!(glm.get("multi_agent_version").is_none());
    assert_eq!(glm["use_responses_lite"], false);
}

#[test]
fn a_model_with_no_published_context_keeps_the_templates_window() {
    let native: Vec<Value> = native_models().as_array().unwrap().clone();
    let bare = model("glm-5-2", None);
    let entries = kenari_entries(&[&bare], &native).unwrap();
    assert_eq!(entries[0]["context_window"], 100000);
    assert_eq!(entries[0]["max_context_window"], 100000);
    let zero = spec(json!({"id": "glm-5-2", "context": 0}));
    assert_eq!(
        kenari_entries(&[&zero], &native).unwrap()[0]["context_window"],
        100000
    );
}

#[test]
fn a_catalog_with_kenari_models_needs_a_native_model_to_copy() {
    let bare = model("glm-5-2", None);
    let err = kenari_entries(&[&bare], &[]).unwrap_err().to_string();
    assert!(
        err.contains("cannot read the Codex native model catalog"),
        "{err}"
    );
    // Nothing to add changes nothing: without a native entry there is no catalog (R42).
    assert!(kenari_entries(&[], &[]).is_err());
    // Through a launch: the picker needs the catalog, so no native models is an error.
    let w = World::new(vec![model("glm-5-2", None)])
        .roles(json!({"main": "picker"}))
        .extra(json!({"native_base": CHATGPT_BASE_URL, "models": []}));
    assert!(w
        .launch(&Codex, &[])
        .unwrap_err()
        .to_string()
        .contains("native model catalog"));
    // An all-native session needs no catalog, so it still starts.
    let w = World::new(vec![]).extra(json!({"native_base": CHATGPT_BASE_URL, "models": []}));
    assert!(w.launch(&Codex, &[]).is_ok());
}

#[test]
fn codex_native_upstream_follows_the_active_login_method() {
    // Through the same interpreter hop as the launch itself: the probe resolves the
    // binary the way the launcher will (on Windows an npm install is codex.cmd).
    for (name, output, expected) in [
        (
            "ChatGPT stdout",
            "Logged in using ChatGPT\n",
            CHATGPT_BASE_URL,
        ),
        (
            "ChatGPT after warning",
            "Logged in using ChatGPT\nWARNING: could not create PATH aliases\n",
            CHATGPT_BASE_URL,
        ),
        ("API key", "Logged in using an API key\n", API_BASE_URL),
    ] {
        let p = probe().with_output("codex", "login status", output);
        let detection = Codex.detect(&p, Depth::Full);
        assert_eq!(detection.extra["native_base"], expected, "{name}");
        assert!(
            p.asked
                .borrow()
                .contains(&"run codex login status".to_string()),
            "{name}"
        );
    }
}

#[test]
fn codex_native_upstream_override_and_api_key_fallback_are_deterministic() {
    let p = probe().with_env("KENARI_CODEX_NATIVE_BASE_URL", "https://proxy.example/v1");
    let detection = Codex.detect(&p, Depth::Full);
    assert_eq!(detection.extra["native_base"], "https://proxy.example/v1");
    assert_eq!(detection.extra["login"], "override");
    assert!(
        !p.asked.borrow().iter().any(|q| q.contains("login status")),
        "the override is decided without asking Codex"
    );

    let p = probe().with_env("OPENAI_API_KEY", "sk-test").with_output(
        "codex",
        "login status",
        "Not logged in",
    );
    assert_eq!(
        Codex.detect(&p, Depth::Full).extra["native_base"],
        API_BASE_URL
    );
}

#[test]
fn codex_native_upstream_fails_closed_when_login_method_is_unknown() {
    let p = probe().with_output("codex", "login status", "Not logged in");
    let detection = Codex.detect(&p, Depth::Full);
    assert!(detection.extra["native_base"].is_null());
    let w = World::new(vec![]).detection(detection);
    let err = w.launch(&Codex, &[]).unwrap_err().to_string();
    assert!(err.contains("cannot determine Codex login method"), "{err}");
}

#[test]
fn the_native_catalog_is_read_from_debug_models_then_the_bundled_one() {
    // `codex debug models` prints {"models": [...]}, sometimes after a warning, and the
    // probe hands back stdout and stderr together.
    let wrapped = format!("{{\"models\":{}}}", native_models());
    let live = probe().with_output("codex", "debug models", &format!("WARNING: x\n{wrapped}\n"));
    assert_eq!(
        Codex.detect(&live, Depth::Full).extra["models"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // The live catalog wins when it works, and the bundled one is then never asked for.
    let both = probe()
        .with_output("codex", "debug models", &wrapped)
        .with_output(
            "codex",
            "debug models --bundled",
            "{\"models\":[{\"slug\":\"x\"}]}",
        );
    assert_eq!(
        Codex.detect(&both, Depth::Full).extra["models"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!both.asked.borrow().iter().any(|q| q.ends_with("--bundled")));

    // When it does not work (no output, an error, an empty list), the one bundled in
    // the binary is tried.
    for failing in [
        None,
        Some("error: unknown command"),
        Some("{\"models\":[]}"),
    ] {
        let mut p = probe().with_output("codex", "debug models --bundled", &wrapped);
        if let Some(text) = failing {
            p = p.with_output("codex", "debug models", text);
        }
        assert_eq!(
            Codex.detect(&p, Depth::Full).extra["models"]
                .as_array()
                .unwrap()
                .len(),
            2,
            "{failing:?}"
        );
        assert!(p.asked.borrow().iter().any(|q| q.ends_with("--bundled")));
    }

    // Neither: no models, which only matters once a catalog is needed.
    assert_eq!(
        Codex.detect(&probe(), Depth::Full).extra["models"],
        json!([])
    );
}

#[test]
fn the_narrowing_warning_names_codex_when_codex_is_what_is_launching() {
    let w = world(
        vec![model("narrow", Some(&["high", "xhigh"]))],
        json!({"main": {"model": "narrow"}}),
    );
    let plan = launch(&w, &["--version"]);
    // The launch serves both tools. Telling a Codex user what Claude Code offers is
    // describing a control they are not looking at.
    assert!(!all_notice_text(&plan).contains("Claude Code offers"));
    assert_eq!(
        notice_texts(&plan, NoticeLevel::Info),
        ["main -> kenari/narrow  effort high, xhigh"]
    );
    assert!(notice_texts(&plan, NoticeLevel::Warning).is_empty());
}

#[test]
fn a_fixed_model_the_preset_leaves_out_is_still_in_the_catalog() {
    // The sparse catalog lists no `chat` endpoint, so the agentic preset is empty, but
    // a slot fixed to glm-5-2 has to resolve in Codex's picker.
    let w = world(catalog("sparse"), json!({"main": {"model": "glm-5-2"}}));
    let plan = launch(&w, &[]);
    let file: Value = serde_json::from_str(&plan.temp_files[0].contents).unwrap();
    let slugs: Vec<&str> = file["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["gpt-5.6-sol", "gpt-5.5", "kenari/glm-5-2"]);
}

#[test]
fn a_native_only_session_generates_no_catalog_and_names_no_model() {
    let w = world(catalog("rich"), json!({}));
    let plan = launch(&w, &["exec", "hi"]);
    assert!(plan.temp_files.is_empty());
    let args = render_args(&plan);
    assert!(!args.iter().any(|a| a.starts_with("model_catalog_json")));
    assert!(!args.iter().any(|a| a.starts_with("model=")));
    assert!(plan.notices.is_empty());
}

#[test]
fn codex_roles_default_review_and_subagents_to_inherit_and_reject_other_words() {
    let w = world(vec![], json!({}));
    let config = launch(&w, &[]).router.unwrap().hooks_config;
    assert_eq!(
        config["roles"],
        json!({"main": {"mode": "native"}, "review": {"mode": "inherit"}, "subagents": {"mode": "inherit"}})
    );
    for (roles, needle) in [
        (
            json!({"review": "picker"}),
            "unsupported codex.review value \"picker\"",
        ),
        (
            json!({"main": "inherit"}),
            "unsupported codex.main value \"inherit\"",
        ),
        (json!({"fable": "native"}), "unknown role \"codex.fable\""),
    ] {
        let err = world(vec![], roles)
            .launch(&Codex, &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains(needle), "{err}");
    }
    let w = world(
        vec![],
        json!({"main": "picker", "review": "native", "subagents": "native"}),
    );
    assert_eq!(
        launch(&w, &[]).router.unwrap().hooks_config["roles"]["main"],
        json!({"mode": "picker"})
    );
}

#[test]
fn the_router_is_told_where_native_and_kenari_requests_go() {
    let w = world(vec![], json!({}));
    let spec = launch(&w, &[]).router.unwrap();
    assert_eq!(spec.hooks, "codex");
    assert_eq!(spec.kenari_base, "https://kenari.id/v1");
    assert_eq!(spec.native_base.as_deref(), Some(CHATGPT_BASE_URL));
    // R93: a Kenari request must prove it comes from this launch.
    assert_eq!(spec.caller_auth, kenari_plan::CallerAuth::KenariCapability);
}

/// R93. Codex sends its own login on a native request, so the router cannot ask for the
/// stand-in; it asks for a capability header instead. Codex builds that header from a
/// variable the provider names (`env_http_headers`, verified against 0.144.1), so the
/// token is in a per-launch variable and never on the command line.
#[test]
fn r93_codex_sends_the_capability_header_from_a_variable_and_never_on_argv() {
    let w = world(vec![], json!({}));
    let plan = launch(&w, &[]);
    let args = render_args(&plan);
    let want = format!(
        "model_providers.kenari_router.env_http_headers={{ \"{}\" = \"{}\" }}",
        kenari_plan::CAPABILITY_HEADER,
        crate::testkit::TEST_KEY_ENV
    );
    assert!(args.contains(&want), "{want} missing from {args:?}");
    // The variable the provider names holds the token; the value is not an argument.
    let env = w.resolved_env(&plan);
    assert_eq!(env[crate::testkit::TEST_KEY_ENV], crate::testkit::TOKEN);
    let on_argv = |a: &Arg| match a {
        Arg::Concat(parts) => parts.iter().any(|p| matches!(p, Part::RouterToken)),
        _ => false,
    };
    assert!(
        !plan.args.iter().any(on_argv),
        "the token is on the command line: {:?}",
        plan.args
    );
    // The override is one of ours, in front of the person's own arguments.
    let args = render_args(&launch(&w, &["exec", "hi"]));
    let at = args.iter().position(|a| *a == want).unwrap();
    assert!(at < args.iter().position(|a| a == "exec").unwrap());
}

#[test]
fn meta_options_and_guide_describe_codex() {
    assert_eq!(Codex.meta().id, "codex");
    let keys: Vec<_> = Codex.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(
        keys,
        ["roles.main", "roles.review", "roles.subagents", "preset"]
    );
    assert!(Codex.tested().unwrap().matches(&"0.144.1".parse().unwrap()));
    assert!(!Codex.tested().unwrap().matches(&"0.143.0".parse().unwrap()));
    let w = world(vec![], json!({}));
    let text = Codex.guide(&w.shared()).steps.join("\n");
    assert!(
        text.contains("base_url = \"https://kenari.id/v1\"\n"),
        "{text}"
    );
    assert!(text.contains("wire_api = \"responses\""));
    assert!(text.contains("env_key = \"KENARI_API_KEY\""));
}

#[test]
fn snapshot_native_only_on_every_catalog() {
    for name in ["rich", "sparse", "empty"] {
        let w = world(catalog(name), json!({}));
        insta::assert_json_snapshot!(format!("native_only_{name}"), launch(&w, &["exec", "hi"]));
    }
}

#[test]
fn snapshot_picker_with_a_fixed_subagent_on_the_rich_catalog() {
    let w = world(
        catalog("rich"),
        json!({"main": "picker", "subagents": {"model": "agnes-2-0-flash:free", "effort": "low"}}),
    );
    insta::assert_json_snapshot!(launch(&w, &[]));
}

#[test]
fn snapshot_fixed_main_on_the_sparse_catalog() {
    let w = world(catalog("sparse"), json!({"main": {"model": "glm-5-2"}}));
    insta::assert_json_snapshot!(launch(&w, &["exec", "hi"]));
}

#[test]
fn snapshot_an_explicit_preset_on_the_live_catalog_with_the_api_key_upstream() {
    let mut w = world(
        catalog("live"),
        json!({"main": "picker", "review": {"model": "gpt-6-sol", "effort": "high"}}),
    )
    .extra(json!({
        "native_base": API_BASE_URL,
        "login": "api-key",
        "models": native_models(),
    }));
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "gpt-6-sol".into()]);
    w.trace = true;
    insta::assert_json_snapshot!(launch(&w, &[]));
}

// R34 (harness side): while a slot stays native the router refuses a Kenari key on a
// native route, so nothing a guide or an error says may point a person at logging Codex
// in with one. Logging in with a Kenari key was the only advice the guide gave for
// keeping the key in auth.json.
#[test]
fn guide_and_errors_never_suggest_logging_codex_in_with_a_kenari_key() {
    let w = world(vec![], json!({}));
    let guide = Codex.guide(&w.shared());
    for step in &guide.steps {
        assert!(
            !(step.contains("codex login") && step.contains("KENARI_API_KEY")),
            "a step logs Codex in with a Kenari key: {step}"
        );
    }
    let text = guide.steps.join("\n");
    assert!(
        text.contains("kenari configure codex"),
        "the guide must name how to route a slot to Kenari: {text}"
    );
    assert!(
        text.contains("its own") && text.contains("not a Kenari key"),
        "the guide must say Codex keeps its own login under `kenari codex`: {text}"
    );

    let no_login = World::new(vec![]).roles(json!({})).extra(extra(None));
    let error = no_login.launch(&Codex, &[]).unwrap_err().to_string();
    assert!(error.contains("codex login"), "{error}");
    assert!(error.contains("not a Kenari key"), "{error}");
}

// R42: clap strips the optional `=` after a short option, so `-c=key=value` is the
// override `key=value`. The guard kept the leading `=` and read an empty key.
#[test]
fn the_equals_spellings_of_the_short_and_long_config_flags_are_refused_too() {
    let w = world(vec![], json!({}));
    for args in [
        &["-c=model_providers.kenari_router.base_url=\"https://other.example/v1\""][..],
        &["-c=features.enable_request_compression=true"],
        &["-c=model_provider=\"openai\""],
        &["-c=openai_base_url=\"https://x\""],
        &["-c=model_catalog_json=\"/x\""],
        &["-c= model_provider =\"openai\""],
        &["exec", "-c=model_provider=\"openai\""],
        &["--config=model_providers.kenari_router.base_url=\"u\""],
        &["--config= features.enable_request_compression=true"],
        // A quoted TOML key is the same key.
        &["-c", "\"model_provider\"=\"openai\""],
        &["--config=model_providers.\"kenari_router\".base_url=\"u\""],
    ] {
        let err = match w.launch(&Codex, args) {
            Ok(_) => panic!("{args:?} was accepted"),
            Err(e) => e.to_string(),
        };
        assert!(
            err.contains("unsafe Codex routing override"),
            "{args:?}: {err}"
        );
    }
    // Ordinary settings still pass in the same spellings.
    for args in [
        &["-c=sandbox_mode=\"read-only\""][..],
        &["--config=sandbox_mode=\"read-only\""],
        &["-c=model_reasoning_effort=\"high\""],
    ] {
        w.launch(&Codex, args)
            .unwrap_or_else(|e| panic!("{args:?}: {e}"));
    }
}

// R42: a picker or fixed slot needs the native catalog to clone entries from. With no
// Kenari model to add and no native entry, the generated file was `{"models":[]}`,
// which Codex then reads as "no models at all". The Node CLI refused.
#[test]
fn a_picker_with_no_native_catalog_fails_closed_even_when_there_is_nothing_to_add() {
    let w = World::new(vec![])
        .roles(json!({"main": "picker"}))
        .extra(json!({"native_base": CHATGPT_BASE_URL, "login": "chatgpt", "models": []}));
    let err = w
        .launch(&Codex, &[])
        .expect_err("an empty catalog must not launch")
        .to_string();
    assert!(
        err.contains("cannot read the Codex native model catalog. Run: codex debug models"),
        "{err}"
    );
}

// R45: the catalog is far bigger than a version banner. The probe keeps only what the
// limit allows, so asking for it with the small limit cut a valid document in half and
// reported "no catalog".
#[test]
fn a_catalog_bigger_than_the_small_probe_limit_is_read_whole() {
    let big = "x".repeat(300_000);
    let models = json!([{
        "slug": "gpt-5.5",
        "base_instructions": big,
        "default_reasoning_level": "low",
        "supported_reasoning_levels": [{"effort": "low", "description": "Low"}],
        "priority": 5
    }]);
    let text = format!("{{\"models\":{models}}}");
    assert!(text.len() > 256 * 1024);
    let p = probe().with_output("codex", "debug models", &text);
    let detection = Codex.detect(&p, Depth::Full);
    assert_eq!(detection.extra["models"].as_array().unwrap().len(), 1);
    assert!(detection.extra["models_error"].is_null());
}

#[test]
fn a_catalog_past_the_catalog_limit_is_an_error_that_says_so() {
    let text = format!(
        "{{\"models\":[{{\"slug\":\"a\",\"pad\":\"{}\"}}]}}",
        "x".repeat(17 * 1024 * 1024)
    );
    let p = probe()
        .with_env("OPENAI_API_KEY", "sk-test")
        .with_output("codex", "debug models", &text)
        .with_output("codex", "debug models --bundled", &text);
    let detection = Codex.detect(&p, Depth::Full);
    assert_eq!(detection.extra["models"], json!([]));
    let reason = detection.extra["models_error"].as_str().expect("an error");
    assert!(reason.contains("16 MiB"), "{reason}");

    // The launch that needs the catalog repeats it instead of "no catalog".
    let w = World::new(vec![model("glm-5-2", None)])
        .roles(json!({"main": "picker"}))
        .detection(detection);
    let err = w.launch(&Codex, &[]).unwrap_err().to_string();
    assert!(err.contains("16 MiB"), "{err}");
    assert!(!err.contains("Run: codex debug models"), "{err}");
}

// R45: Quick is the binary and the version, with nothing else asked of the machine.
#[test]
fn quick_detection_runs_only_the_version_command() {
    let p = probe()
        .with_output("codex", "--version", "codex-cli 0.144.1\n")
        .with_output("codex", "login status", "Logged in using ChatGPT")
        .with_output(
            "codex",
            "debug models",
            &format!("{{\"models\":{}}}", native_models()),
        );
    let detection = Codex.detect(&p, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.144.1");
    assert!(detection.binary.is_some());
    assert!(detection.extra.is_null());
    assert_eq!(
        *p.asked.borrow(),
        ["which codex", "run codex --version"],
        "quick detection must not ask for the login or the catalog"
    );
    // Full still fills it.
    assert!(!Codex.detect(&p, Depth::Full).extra.is_null());
}

// R46: see the Claude test of the same name.
#[test]
fn hooks_config_carries_pins_in_roles_and_has_no_effort_pins() {
    let w = world(
        catalog("rich"),
        json!({"main": {"model": "agnes-2-0-flash:free", "effort": "low"}}),
    );
    let config = launch(&w, &[]).router.unwrap().hooks_config;
    assert_eq!(config["roles"]["main"]["effort"], "low");
    assert!(config.get("effort_pins").is_none(), "{config}");
}

// ---- R73: the native catalog is copied into the models file the key is filled into ----

#[test]
fn a_placeholder_in_the_native_catalog_never_reaches_the_models_file() {
    // `codex debug models` is the Codex install's output, which carries text the account
    // and the server supplied. It is copied into a file the executor fills the key into.
    let mut native = native_models();
    for entry in native.as_array_mut().unwrap() {
        entry["display_name"] = json!("{{kenari:api-key}}");
        entry["description"] = json!("x{{kenari:{{kenari:api-key}}api-key}}y");
        entry["{{kenari:api-key}}"] = json!(1);
        entry["supported_reasoning_levels"][0]["description"] = json!("{{kenari:api-key}}");
    }
    let wrapped = format!("{{\"models\":{native}}}");
    let found = Codex.detect(
        &probe()
            .with_output("codex", "debug models", &wrapped)
            .with_output("codex", "login status", "Logged in using ChatGPT\n"),
        Depth::Full,
    );
    let w = World::new(catalog("sparse"))
        .roles(json!({"main": {"model": "glm-5-2"}}))
        .detection(found);
    let plan = launch(&w, &[]);
    let file = &plan.temp_files[0];
    assert_eq!(file.key_slots, 0);
    assert_eq!(
        kenari_plan::count_key_slots(&file.contents),
        0,
        "{}",
        file.contents
    );
    // The entries are still there, and the person is told, naming where it came from.
    assert!(file.contents.contains("kenari/glm-5-2") && file.contents.contains("gpt-5.6-sol"));
    let said = all_notice_text(&plan);
    assert!(said.contains("codex debug models"), "{said}");
}

#[test]
fn a_clean_native_catalog_gives_no_placeholder_notice() {
    let w = world(catalog("sparse"), json!({"main": {"model": "glm-5-2"}}));
    assert!(!all_notice_text(&launch(&w, &[])).contains("reserves"));
}
