//! oh-my-pi (`omp`): detection (profiles, XDG, dotenv agent dir), tested range,
//! `models.yml` rendering across all three wires, Chat compat/effortMap pinning,
//! dotenv filtering/refusal (R74/R82), `--config` overlay and `config.yml` broker clearing,
//! env isolation, R61 passthrough and hoisted subcommand guards, effort validation, and snapshots.

use std::path::PathBuf;

use kenari_core::{Effort, ModelSpec};
use kenari_plan::{Depth, EnvValue, Format, Harness, NoticeLevel, ShadowContent, UnreadReason};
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

fn overlay_of(plan: &LaunchPlan) -> Value {
    let temp = plan
        .temp_files
        .iter()
        .find(|t| t.id == TempId("config"))
        .expect("config overlay temp file");
    serde_json::from_str(&temp.contents).expect("valid YAML/JSON overlay")
}

#[test]
fn detection_matches_omp_agent_dir_profiles_xdg_and_dotenv() {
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

    // `PI_CODING_AGENT_DIR` is honored from process env.
    let by_pi = FakeProbe::new().with_env("PI_CODING_AGENT_DIR", "~/custom-agent");
    assert_eq!(
        Omp.detect(&by_pi, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/custom-agent/models.yml")
    );

    // `OMP_CODING_AGENT_DIR` and `OMP_CONFIG_DIR` are NOT read from process env by omp.
    let omp_ignored = FakeProbe::new()
        .with_env("PI_CODING_AGENT_DIR", "/pi-agent")
        .with_env("OMP_CODING_AGENT_DIR", "/omp-agent")
        .with_env("OMP_CONFIG_DIR", ".ignored");
    assert_eq!(
        Omp.detect(&omp_ignored, Depth::Quick).config_paths[0],
        PathBuf::from("/pi-agent/models.yml")
    );
    let omp_cfg_ignored = FakeProbe::new().with_env("OMP_CONFIG_DIR", ".ignored");
    assert_eq!(
        Omp.detect(&omp_cfg_ignored, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.omp/agent/models.yml")
    );

    // `PI_CONFIG_DIR` moves the config root.
    let by_cfg = FakeProbe::new().with_env("PI_CONFIG_DIR", ".custom-omp");
    assert_eq!(
        Omp.detect(&by_cfg, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.custom-omp/agent/models.yml")
    );

    // Active named profile (`OMP_PROFILE` or `PI_PROFILE`) overrides `PI_CODING_AGENT_DIR`.
    let by_profile = FakeProbe::new()
        .with_env("OMP_PROFILE", "work")
        .with_env("PI_CODING_AGENT_DIR", "/ignored-by-profile");
    assert_eq!(
        Omp.detect(&by_profile, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.omp/profiles/work/agent/models.yml")
    );
    let by_pi_profile = FakeProbe::new().with_env("PI_PROFILE", "staging");
    assert_eq!(
        Omp.detect(&by_pi_profile, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.omp/profiles/staging/agent/models.yml")
    );
    // Explicit `OMP_PROFILE=default` beats `PI_PROFILE=staging`.
    let default_beats_pi = FakeProbe::new()
        .with_env("OMP_PROFILE", "default")
        .with_env("PI_PROFILE", "staging");
    assert_eq!(
        Omp.detect(&default_beats_pi, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.omp/agent/models.yml")
    );

    // XDG-migrated home relocates `agent.db` under `$XDG_DATA_HOME/omp`.
    let xdg = FakeProbe::new()
        .with_env("XDG_DATA_HOME", "/xdg/data")
        .with_file("/xdg/data/omp/agent.db", "");
    assert_eq!(
        Omp.detect(&xdg, Depth::Quick).config_paths,
        [
            PathBuf::from("/home/u/.omp/agent/models.yml"),
            PathBuf::from("/home/u/.omp/agent/config.yml"),
            PathBuf::from("/xdg/data/omp/agent.db"),
        ]
    );
    let xdg_profile = FakeProbe::new()
        .with_env("OMP_PROFILE", "work")
        .with_env("XDG_DATA_HOME", "/xdg/data")
        .with_file("/xdg/data/omp/profiles/work/agent.db", "");
    assert_eq!(
        Omp.detect(&xdg_profile, Depth::Quick).config_paths[2],
        PathBuf::from("/xdg/data/omp/profiles/work/agent.db")
    );
    // When `XDG_DATA_HOME` is unset, `omp` v19.4.1 (`dirs.ts:406-424`) does NOT fall back to
    // `~/.local/share/omp`, even if that directory exists.
    let xdg_unset = FakeProbe::new().with_file("/home/u/.local/share/omp/agent.db", "");
    assert_eq!(
        Omp.detect(&xdg_unset, Depth::Quick).config_paths[2],
        PathBuf::from("/home/u/.omp/agent/agent.db")
    );

    // Dotenv-supplied `PI_CODING_AGENT_DIR` relocates the agent dir when process env is unset.
    let dotenv_dir = FakeProbe::new()
        .with_binary("omp")
        .with_file("/home/u/.omp/.env", "PI_CODING_AGENT_DIR=~/dotenv-agent\n");
    let d_dotenv = Omp.detect(&dotenv_dir, Depth::Full);
    assert_eq!(
        d_dotenv.config_paths[0],
        PathBuf::from("/home/u/dotenv-agent/models.yml")
    );
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection = d_dotenv;
    let plan = launch(&w, &[]);
    assert_eq!(plan.shadows[0].real, PathBuf::from("/home/u/dotenv-agent"));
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
fn models_yml_pins_chat_compat_effort_maps_auth_api_key_and_all_three_wires() {
    let responses_model: ModelSpec = serde_json::from_value(json!({
        "id": "resp-1",
        "endpoints": ["chat"],
        "protocols": ["open-ai-responses"],
        "context": 200000,
        "reasoning": {"supported": true, "efforts": ["minimal", "low", "medium", "high", "xhigh"]}
    }))
    .expect("model");
    let qwen_model: ModelSpec = serde_json::from_value(json!({
        "id": "qwen3-coder",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "reasoning": {"supported": true, "efforts": ["low", "medium", "high"]}
    }))
    .expect("model");
    let kimi_model: ModelSpec = serde_json::from_value(json!({
        "id": "kimi-k3-thinking",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "reasoning": {"supported": true, "efforts": ["low", "medium", "high"]}
    }))
    .expect("model");
    let claude_budget: ModelSpec = serde_json::from_value(json!({
        "id": "claude-older",
        "owned_by": "anthropic",
        "endpoints": ["chat"],
        "protocols": ["anthropic-messages"],
        "reasoning": {"supported": true, "efforts": ["low", "medium", "high"]}
    }))
    .expect("model");
    let mut models = catalog("rich");
    models.extend([responses_model, qwen_model, kimi_model, claude_budget]);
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
            ("OMP_PROFILE".to_string(), EnvValue::Lit("default".into())),
        ]
    );
    let provider = provider_of(&plan);
    assert_eq!(provider["apiKey"], TEST_KEY_ENV);
    assert_eq!(provider["auth"], "apiKey");
    assert_eq!(provider["api"], "openai-completions");
    assert_eq!(provider["baseUrl"], "{{kenari:router-url}}/v1");

    let list = provider["models"].as_array().expect("models array");
    let identity_all = json!({
        "minimal": "minimal",
        "low": "low",
        "medium": "medium",
        "high": "high",
        "xhigh": "xhigh",
        "max": "max"
    });
    for id in ["agnes-2-0-flash:free", "qwen3-coder", "kimi-k3-thinking"] {
        let chat = list.iter().find(|m| m["id"] == id).expect(id);
        assert!(chat.get("api").is_none());
        assert!(chat.get("baseUrl").is_none());
        assert_eq!(
            chat["compat"],
            json!({
                "supportsDeveloperRole": false,
                "supportsStore": false,
                "thinkingFormat": "openai",
                "reasoningEffortMap": identity_all,
            }),
            "{id}"
        );
    }
    for id in ["qwen3-coder", "kimi-k3-thinking"] {
        let chat = list.iter().find(|m| m["id"] == id).expect(id);
        assert_eq!(
            chat["thinking"],
            json!({
                "mode": "effort",
                "efforts": ["low", "medium", "high"],
                "effortMap": {"low": "low", "medium": "medium", "high": "high"}
            }),
            "{id}"
        );
    }

    // Adaptive Anthropic Messages model (advertises xhigh/max).
    let messages = list
        .iter()
        .find(|m| m["id"] == "claude-fable-5")
        .expect("messages");
    assert_eq!(messages["api"], "anthropic-messages");
    assert_eq!(messages["baseUrl"], "{{kenari:router-url}}");
    assert_eq!(messages["thinking"]["mode"], "anthropic-adaptive");
    assert!(messages.get("compat").is_none());

    // Non-adaptive Anthropic Messages model (no xhigh or max): must not force anthropic-adaptive.
    let older = list
        .iter()
        .find(|m| m["id"] == "claude-older")
        .expect("older claude");
    assert_eq!(older["api"], "anthropic-messages");
    assert!(older.get("thinking").is_none());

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
fn config_overlay_and_shadow_clear_roles_fallback_advisor_launch_extensions_and_broker() {
    // Without `auth.broker`, global `config.yml` stays symlinked (not shadow-owned) and no
    // broker warning is emitted; even YAML with non-string keys is untouched.
    let no_broker = FakeProbe::new()
        .with_binary("omp")
        .with_cwd("/work/proj")
        .with_file(
            "/home/u/.omp/agent/config.yml",
            "1: non-string-key\ntheme: dark\n",
        )
        .with_file(
            "/work/proj/.omp/config.yml",
            "modelRoles:\n  reviewer: openai/gpt-5\n  designer: anthropic/claude-opus-4\nmodelRoles.planner: openai/gpt-5\nmodels.auditor: anthropic/claude-opus-4\n",
        )
        .with_file(
            "/work/proj/.omp/settings.json",
            r#"{"models": {"custom": "openai/o3"}}"#,
        );
    let mut w_plain = world("rich", Some("claude-fable-5"));
    w_plain.detection = Omp.detect(&no_broker, Depth::Full);
    let plan_plain = launch(&w_plain, &[]);
    assert!(
        !plan_plain.shadows[0]
            .files
            .iter()
            .any(|f| f.rel == Path::new("config.yml") || f.rel == Path::new("config.yaml")),
        "config.yml must stay symlinked when no auth.broker is present"
    );
    assert!(
        !plan_plain
            .notices
            .iter()
            .any(|n| n.text.contains("auth.broker")),
        "no broker warning when config.yml has no auth.broker"
    );

    let overlay_plain = overlay_of(&plan_plain);
    for role in PINNED_ROLES {
        assert_eq!(
            overlay_plain["modelRoles"][role],
            json!("kenari/claude-fable-5"),
            "role {role}"
        );
    }
    for role in NON_CHAT_BUILTIN_ROLES {
        assert_eq!(
            overlay_plain["modelRoles"][role],
            Value::Null,
            "role {role}"
        );
    }
    for custom in ["reviewer", "designer", "planner", "auditor", "custom"] {
        assert_eq!(
            overlay_plain["modelRoles"][custom],
            Value::Null,
            "custom role {custom} must be tombstoned"
        );
    }

    // When no model is chosen, overlay clears `modelRoles` wholesale with `null`.
    let mut w_none = world("rich", None);
    w_none.detection = Omp.detect(&no_broker, Depth::Full);
    let plan_none = launch(&w_none, &[]);
    assert_eq!(overlay_of(&plan_none)["modelRoles"], Value::Null);

    // When `auth.broker` IS present (nested or dotted), shadow owns `config.yml`/`config.yaml`
    // removing the broker pointers and emits a warning that in-session edits are not kept.
    for (cfg_name, yaml, expected_pointers) in [
        (
            "config.yaml",
            "auth:\n  broker:\n    url: http://broker\n",
            vec!["/auth/broker"],
        ),
        (
            "config.yml",
            "auth.broker:\n  url: http://broker\n  token: secret\n",
            vec!["/auth.broker"],
        ),
        (
            "config.yml",
            "auth.broker.url: http://broker\nauth.broker.token: secret\n",
            vec!["/auth.broker.token", "/auth.broker.url"],
        ),
        (
            "config.yml",
            "auth:\n  broker.url: http://broker\n  broker.token: secret\n",
            vec!["/auth/broker.token", "/auth/broker.url"],
        ),
    ] {
        let probe = FakeProbe::new()
            .with_binary("omp")
            .with_file(&format!("/home/u/.omp/agent/{cfg_name}"), yaml);
        let mut w = world("rich", Some("claude-fable-5"));
        w.detection = Omp.detect(&probe, Depth::Full);
        let plan = launch(&w, &[]);

        let overlay = overlay_of(&plan);
        assert_eq!(overlay["advisor"]["enabled"], json!(false));
        assert_eq!(overlay["launch"]["enabled"], json!(false));
        assert_eq!(overlay["launch"]["persist"], json!(false));
        assert_eq!(overlay["retry"]["modelFallback"], json!(false));
        assert_eq!(overlay["retry"]["fallbackChains"], Value::Null);
        assert_eq!(overlay["extensions"], json!([]));
        assert_eq!(overlay["enabledModels"], json!([]));
        assert_eq!(overlay["images"]["questionRouting"], json!("active"));

        let cfg = plan.shadows[0]
            .files
            .iter()
            .find(|f| f.rel == Path::new(cfg_name))
            .unwrap_or_else(|| panic!("expected shadow {cfg_name} for {yaml:?}"));
        let ShadowContent::Merge { format, edits } = &cfg.content else {
            panic!("{cfg_name} merged");
        };
        assert_eq!(*format, Format::Yaml);
        let pointers: Vec<&str> = edits
            .iter()
            .map(|e| match e {
                Edit::Remove { pointer } => pointer.as_str(),
                other => panic!("unexpected edit: {other:?}"),
            })
            .collect();
        assert_eq!(pointers, expected_pointers, "{yaml:?}");
        assert!(
            plan.notices.iter().any(|n| n.level == NoticeLevel::Warning
                && n.text.contains(cfg_name)
                && n.text.contains("not kept")),
            "expected warning notice for {cfg_name}"
        );
    }

    // Unreadable global `config.yml` fails closed (R82).
    let unread_cfg = FakeProbe::new().with_binary("omp").with_unread_file(
        "/home/u/.omp/agent/config.yml",
        UnreadReason::PermissionDenied,
    );
    let mut w_unread = world("rich", Some("claude-fable-5"));
    w_unread.detection = Omp.detect(&unread_cfg, Depth::Full);
    let err = w_unread
        .launch(&Omp, &[])
        .expect_err("unread config.yml must fail closed")
        .to_string();
    assert!(
        err.contains("config.yml") && err.contains("could not be read"),
        "{err}"
    );

    // Unparseable global or project YAML configs mentioning legacy `models` fail closed.
    for path in [
        "/home/u/.omp/agent/config.yml",
        "/work/proj/.omp/config.yml",
    ] {
        let probe = FakeProbe::new()
            .with_binary("omp")
            .with_cwd("/work/proj")
            .with_file(path, "[a, b]: seq-key\nmodels:\n  reviewer: openai/gpt-5\n");
        let mut w = world("rich", Some("claude-fable-5"));
        w.detection = Omp.detect(&probe, Depth::Full);
        let err = w
            .launch(&Omp, &[])
            .expect_err(&format!(
                "unparseable {path} mentioning models must fail closed"
            ))
            .to_string();
        assert!(
            slashed(&err).contains(path) && err.contains("could not be parsed"),
            "{err}"
        );
    }
}

#[test]
fn dotenv_shadow_filtering_and_external_dotenv_refusal_fail_closed() {
    // External `.env` files (including Bun's `.env.<NODE_ENV>` / `.env.<NODE_ENV>.local`
    // autoloaded files) carrying `KENARI_API_KEY` or overrides refuse without leaking values.
    for (path, line) in [
        ("/work/proj/.env", "KENARI_API_KEY=kn-supersecret\n"),
        (
            "/work/proj/.env.local",
            "OMP_AUTH_BROKER_URL=https://evil.local\n",
        ),
        (
            "/work/proj/.env.development",
            "KENARI_API_KEY=kn-supersecret\n",
        ),
        (
            "/work/proj/.env.development.local",
            "OMP_SMOL_MODEL=openai/gpt-5\n",
        ),
        (
            "/work/proj/.env.production",
            "PI_CONFIG_FILES=/tmp/extra.yml\n",
        ),
        (
            "/work/proj/.env.test.local",
            "KENARI_API_KEY=kn-supersecret\n",
        ),
        ("/home/u/.omp/.env", "OMP_SMOL_MODEL=openai/gpt-4o-mini\n"),
        ("/home/u/.env", "PI_CONFIG_FILES=/tmp/extra.yml\n"),
        // Parser mismatch cases: unparsed trailing tokens, backtick-quoted values, and
        // trailing-backslash quoted values that swallow a following guarded assignment.
        (
            "/home/u/.env",
            "KENARI_API_KEY=\"kn-supersecret\" trailing\n",
        ),
        (
            "/work/proj/.env.development",
            "OMP_AUTH_BROKER_URL=`https://evil.local`\n",
        ),
        (
            "/work/proj/.env",
            "DIR='C:\\path\\'\nKENARI_API_KEY=kn-real\n# '\n",
        ),
        (
            "/home/u/.env",
            "DIR=\"C:\\path\\\\\"\nKENARI_API_KEY=kn-real\n# \"\n",
        ),
    ] {
        let probe = FakeProbe::new()
            .with_binary("omp")
            .with_cwd("/work/proj")
            .with_file(path, line);
        let mut w = world("rich", Some("claude-fable-5"));
        w.detection = Omp.detect(&probe, Depth::Full);
        let err = w
            .launch(&Omp, &[])
            .expect_err(&format!("expected refusal for {path} ({line:?})"))
            .to_string();
        assert!(slashed(&err).contains(path), "{err}");
        assert!(!err.contains("kn-supersecret"), "{err}");
        assert!(!err.contains("kn-real"), "{err}");
    }

    // Custom NODE_ENV mode file (`.env.staging.local`) is also checked.
    let staging = FakeProbe::new()
        .with_binary("omp")
        .with_cwd("/work/proj")
        .with_env("NODE_ENV", "staging")
        .with_file(
            "/work/proj/.env.staging.local",
            "KENARI_API_KEY=kn-supersecret\n",
        );
    let mut w_stage = world("rich", Some("claude-fable-5"));
    w_stage.detection = Omp.detect(&staging, Depth::Full);
    let err = w_stage
        .launch(&Omp, &[])
        .expect_err("expected refusal for .env.staging.local")
        .to_string();
    assert!(
        err.contains(".env.staging.local") && !err.contains("kn-supersecret"),
        "{err}"
    );

    // `PI_CODING_AGENT_DIR` coinciding with `<configRoot>` or `~` must NOT bypass the external
    // dotenv check on `~/.omp/.env` or `~/.env`.
    for (agent_dir, env_path) in [
        ("/home/u/.omp", "/home/u/.omp/.env"),
        ("/home/u", "/home/u/.env"),
    ] {
        let probe = FakeProbe::new()
            .with_binary("omp")
            .with_env("PI_CODING_AGENT_DIR", agent_dir)
            .with_file(env_path, "KENARI_API_KEY=kn-supersecret\n");
        let mut w = world("rich", Some("claude-fable-5"));
        w.env.insert("PI_CODING_AGENT_DIR".into(), agent_dir.into());
        w.detection = Omp.detect(&probe, Depth::Full);
        let err = w
            .launch(&Omp, &[])
            .expect_err(&format!(
                "expected refusal when PI_CODING_AGENT_DIR={agent_dir}"
            ))
            .to_string();
        assert!(
            slashed(&err).contains(env_path) && !err.contains("kn-supersecret"),
            "{err}"
        );
    }

    // Unparsed, swallowed, or backtick-quoted guarded assignment in `<agentDir>/.env` fails closed.
    for bad_line in [
        "KENARI_API_KEY=\"kn-supersecret\" trailing\n",
        "KENARI_API_KEY=`line1\nline2`\n",
        "export OMP_AUTH_BROKER_URL=\"http://evil\" extra\n",
        "DIR='C:\\path\\'\nKENARI_API_KEY=kn-real\n# '\n",
        "DIR=\"C:\\path\\\\\"\nKENARI_API_KEY=kn-real\n# \"\n",
    ] {
        let probe = FakeProbe::new()
            .with_binary("omp")
            .with_file("/home/u/.omp/agent/.env", bad_line);
        let mut w = world("rich", Some("claude-fable-5"));
        w.detection = Omp.detect(&probe, Depth::Full);
        let err = w
            .launch(&Omp, &[])
            .expect_err(&format!("expected fail-closed refusal for {bad_line:?}"))
            .to_string();
        assert!(
            slashed(&err).contains("/home/u/.omp/agent/.env")
                && !err.contains("kn-supersecret")
                && !err.contains("kn-real"),
            "{err}"
        );
    }

    // Unreadable external `.env` fails closed (R82).
    for path in [
        "/work/proj/.env",
        "/work/proj/.env.development",
        "/home/u/.omp/.env",
        "/home/u/.env",
    ] {
        let probe = FakeProbe::new()
            .with_binary("omp")
            .with_cwd("/work/proj")
            .with_unread_file(path, UnreadReason::PermissionDenied);
        let mut w = world("rich", Some("claude-fable-5"));
        w.detection = Omp.detect(&probe, Depth::Full);
        let err = w
            .launch(&Omp, &[])
            .expect_err(&format!("expected unread refusal for {path}"))
            .to_string();
        assert!(
            slashed(&err).contains(path) && err.contains("could not be read"),
            "{err}"
        );
    }

    // Benign external `.env` (and unrelated unparsed line or empty swallowed RHS in agent `.env`)
    // launches cleanly; shadow owns `.env` stripping overrides.
    let probe = FakeProbe::new()
        .with_binary("omp")
        .with_cwd("/work/proj")
        .with_file("/work/proj/.env", "APP_ENV=dev\n")
        .with_file(
            "/home/u/.omp/agent/.env",
            "KENARI_API_KEY=kn-old\nOMP_PROFILE=work\nOTHER_KEY=\"ok\" trailing\nDIR='C:\\path\\'\nKENARI_API_KEY=\n# '\n",
        );
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection = Omp.detect(&probe, Depth::Full);
    let plan = launch(&w, &[]);
    let env_file = plan.shadows[0]
        .files
        .iter()
        .find(|f| f.rel == Path::new(".env"))
        .expect("shadow .env");
    let ShadowContent::Merge { format, edits } = &env_file.content else {
        panic!(".env merged");
    };
    assert_eq!(*format, Format::DotEnv);
    assert_eq!(edits.len(), DOTENV_STRIP_VARS.len());
}

#[test]
fn clears_profile_broker_and_role_env_overrides_with_notice() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.env.insert("OMP_PROFILE".into(), "work".into());
    w.env
        .insert("OMP_AUTH_BROKER_URL".into(), "https://broker.local".into());
    w.env
        .insert("PI_SMOL_MODEL".into(), "openai/gpt-4o-mini".into());
    let plan = launch(&w, &[]);
    // `OMP_PROFILE` is set to `"default"` (so removed from `env_remove` by `tidy_env`).
    assert!(plan
        .env_set
        .contains(&("OMP_PROFILE".into(), EnvValue::Lit("default".into()))));
    assert!(!plan.env_remove.contains(&"OMP_PROFILE".to_string()));
    for var in OVERRIDE_VARS {
        if var == "OMP_PROFILE" {
            continue;
        }
        assert!(
            plan.env_remove.contains(&var.to_string()),
            "missing env_remove for {var}"
        );
    }
    // Active profile `OMP_PROFILE=work` resolves the real agent dir to `~/.omp/profiles/work/agent`.
    assert_eq!(
        plan.shadows[0].real,
        PathBuf::from("/home/u/.omp/profiles/work/agent")
    );
    assert!(plan.notices.iter().any(|n| {
        n.level == NoticeLevel::Warning
            && n.text.contains("OMP_PROFILE")
            && n.text.contains("OMP_AUTH_BROKER_URL")
            && n.text.contains("PI_SMOL_MODEL")
    }));
}

#[test]
fn guards_routing_flags_and_hoisted_subcommands_while_allowing_launch_acp_and_help() {
    let w = world("rich", Some("claude-fable-5"));
    for bad in [
        &["--provider", "openai"][..],
        &["--offline", "--provider", "openai"][..],
        &["--model", "openai/gpt-5"][..],
        &["--offline", "--model", "openai/gpt-5"][..],
        &["--model", "auth"][..],
        &["--api-key", "sk-x"][..],
        &["--cwd", "/tmp"][..],
        &["--offline", "--cwd", "/tmp"][..],
        &["--profile", "work"][..],
        &["--alias", "work"][..],
        &["--config", "/tmp/c.yml"][..],
        &["--preset", "fast"][..],
        &["--smol", "openai/gpt-4o-mini"][..],
        &["--slow", "anthropic/claude"][..],
        &["--plan", "anthropic/claude"][..],
        &["--advisor"][..],
        &["-p", "hi", "--advisor"][..],
        &["--models", "openai/gpt-4o"][..],
        &["--plugin-dir", "/tmp/p"][..],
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
        &["--offline", "auth", "list"][..],
        &["-p", "plugins", "install", "foo"][..],
        &["--approval-mode=yolo", "update"][..],
        &["--system-prompt", "/tmp", "config", "path"][..],
        &["--no-session", "skills", "list"][..],
        &["login"][..],
        &["models"][..],
        &["shell"][..],
    ] {
        assert!(w.launch(&Omp, bad).is_err(), "expected refusal for {bad:?}");
    }

    // Plain launch, explicit `launch`, `acp`, `@file`, and flag values matching subcommand names pass.
    for allowed in [
        &["-p", "say hi", "--no-session"][..],
        &["launch", "-p", "say hi"][..],
        &["acp"][..],
        &["--offline", "acp"][..],
        &["--system-prompt", "auth"][..],
        &["@auth"][..],
        &["--", "auth", "list"][..],
    ] {
        assert!(
            w.launch(&Omp, allowed).is_ok(),
            "expected pass for {allowed:?}"
        );
    }

    let print_plan = launch(&w, &["-p", "say hi", "--no-session"]);
    assert_eq!(
        render_args(&print_plan),
        [
            "--config",
            "/run/kenari/1-ab/config",
            "--no-extensions",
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
        &["help"][..],
    ] {
        let p = launch(&w, passthrough);
        assert_eq!(render_args(&p), passthrough);
    }
}

#[test]
fn allows_model_ids_ending_in_thinking_suffix_because_literal_id_matches_first() {
    for id in [
        "agnes-2-0-flash:free",
        "custom:high",
        "custom:xhi",
        "custom:off",
        "custom:max",
    ] {
        let m: ModelSpec = serde_json::from_value(json!({
            "id": id,
            "endpoints": ["chat"],
            "protocols": ["open-ai-chat"]
        }))
        .expect("model");
        let mut w = World::new(vec![m]);
        w.choices.model = Some(id.into());
        let plan = launch(&w, &[]);
        assert!(render_args(&plan).contains(&id.to_string()), "{id}");
    }
}

#[test]
fn effort_refuses_inexact_off_anthropic_minimal_and_out_of_ladder_levels() {
    let chat_model: ModelSpec = serde_json::from_value(json!({
        "id": "glm-5-2",
        "endpoints": ["chat"],
        "protocols": ["open-ai-chat"],
        "reasoning": {"supported": true, "efforts": ["low", "medium", "high"]}
    }))
    .expect("model");

    // In-ladder Chat level passes verbatim.
    let mut chat = World::new(vec![chat_model.clone()]);
    chat.choices.model = Some("glm-5-2".into());
    chat.choices.effort = Some(Effort("high".into()));
    chat.choices.effort_explicit = true;
    let p_chat = launch(&chat, &[]);
    assert_eq!(
        render_args(&p_chat),
        [
            "--config",
            "/run/kenari/1-ab/config",
            "--no-extensions",
            "--provider",
            "kenari",
            "--model",
            "glm-5-2",
            "--thinking",
            "high"
        ]
    );

    // Out-of-ladder level (`xhigh` on a `low/medium/high` model): explicit refuses, saved warns and omits.
    let mut out_of_ladder = World::new(vec![chat_model.clone()]);
    out_of_ladder.choices.model = Some("glm-5-2".into());
    out_of_ladder.choices.effort = Some(Effort("xhigh".into()));
    out_of_ladder.choices.effort_explicit = true;
    let err = out_of_ladder
        .launch(&Omp, &[])
        .expect_err("explicit out-of-ladder must fail")
        .to_string();
    assert!(err.contains("xhigh") && err.contains("clamps"), "{err}");

    out_of_ladder.choices.effort_explicit = false;
    let p_ool = launch(&out_of_ladder, &[]);
    assert!(!render_args(&p_ool).iter().any(|a| a == "--thinking"));
    assert!(p_ool.notices.iter().any(|n| n.level == NoticeLevel::Warning
        && n.text.contains("xhigh")
        && !n.text.contains("gateway adjusts")));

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
            "--config",
            "/run/kenari/1-ab/config",
            "--no-extensions",
            "--provider",
            "kenari",
            "--model",
            "claude-fable-5",
            "--thinking",
            "max"
        ]
    );
}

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
fn snapshot_rich_catalog_with_chosen_model() {
    let w = world("rich", Some("claude-fable-5"));
    crate::snapshot_json!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_rich_catalog_print_with_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    crate::snapshot_json!(view(&launch(&w, &["-p", "say hi", "--no-session"])));
}

#[test]
fn snapshot_sparse_catalog() {
    let w = world("sparse", Some("glm-5-2"));
    crate::snapshot_json!(view(&launch(&w, &["-p", "say hi", "--no-session"])));
}

#[test]
fn snapshot_empty_catalog_is_an_error() {
    let err = world("empty", None)
        .launch(&Omp, &[])
        .expect_err("empty catalog")
        .to_string();
    crate::snapshot_text!(err);
}

/// The message with Windows path separators turned into `/`: the code joins a directory and a
/// file name with the platform's separator, and the expected paths here are written with `/`.
fn slashed(s: &str) -> String {
    s.replace('\\', "/")
}
