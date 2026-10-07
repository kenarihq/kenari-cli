//! Aider: detection, the launch plan, the litellm metadata renderer, and plan snapshots
//! over the shared catalog fixtures.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, Preset};
use kenari_plan::{Depth, EnvValue, Harness, NoticeLevel, KEY_PLACEHOLDER};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{
    all_notice_text, catalog, model, notice_texts, render_args, FakeProbe, World, RUN_DIR,
};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Aider, args).expect("a valid launch")
}

fn temp<'a>(plan: &'a LaunchPlan, id: &str) -> &'a str {
    &plan
        .temp_files
        .iter()
        .find(|t| t.id.0 == id)
        .unwrap_or_else(|| panic!("no temp file {id}"))
        .contents
}

fn metadata(plan: &LaunchPlan) -> Value {
    serde_json::from_str(temp(plan, "aider-metadata")).expect("the metadata is JSON")
}

/// The plan with each temp file's text parsed, so a snapshot shows the metadata as data.
fn readable(plan: &LaunchPlan) -> Value {
    let files: serde_json::Map<String, Value> = plan
        .temp_files
        .iter()
        .map(|t| {
            let value = serde_json::from_str(&t.contents).unwrap_or(json!(t.contents));
            (t.name.clone(), value)
        })
        .collect();
    json!({ "plan": plan, "files": files })
}

fn keys(plan: &LaunchPlan) -> Vec<&str> {
    plan.env_set
        .iter()
        .filter(|(_, v)| *v == EnvValue::Key)
        .map(|(n, _)| n.as_str())
        .collect()
}

// --- detection ------------------------------------------------------------------

#[test]
fn detection_finds_the_binary_and_reads_the_version() {
    let p =
        FakeProbe::new()
            .with_binary("aider")
            .with_output("aider", "--version", "aider 0.86.2\n");
    let detection = Aider.detect(&p, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.86.2");
    assert_eq!(
        detection.config_paths[0],
        PathBuf::from("/home/u/.aider.conf.yml")
    );
    assert!(!Aider.detect(&FakeProbe::new(), Depth::Full).installed);
}

// R45: Quick asks only for the binary and the version, and reads no file.
#[test]
fn quick_detection_asks_two_questions_and_reads_no_file() {
    let p = FakeProbe::new()
        .with_binary("aider")
        .with_output("aider", "--version", "aider 0.86.2\n")
        .with_file("/home/u/.aider.conf.yml", "set-env: [OPENAI_API_KEY=x]\n");
    let d = Aider.detect(&p, Depth::Quick);
    assert_eq!(*p.asked.borrow(), ["which aider", "run aider --version"]);
    assert!(d.extra.is_null());
}

// --- R69: layers that can beat the plan --------------------------------------------

/// The key a launch gives Aider, as the tests read it (`EnvValue::Key` renders `<key>`).
const KENARI_KEY: &str = "<key>";

/// A machine with Aider installed and `files` (absolute path, text) on it.
fn machine(files: &[(&str, &str)]) -> FakeProbe {
    let mut p =
        FakeProbe::new()
            .with_binary("aider")
            .with_output("aider", "--version", "aider 0.86.2\n");
    for (path, text) in files {
        p = p.with_file(path, text);
    }
    p
}

/// A world whose detection is what `probe` finds at Full depth, as `kenari run` has it.
fn detected(probe: &FakeProbe) -> World {
    let mut w = world("rich", Some("agnes-2-0-flash:free"));
    w.detection = Aider.detect(probe, Depth::Full);
    w
}

/// Aider 0.86.2's order (`aider/main.py` and `args.py` of the wheel, read, not run): the
/// process environment; then each `.env` (home, git root, cwd, `--env-file`) over it with
/// override; then the options, a command-line flag over the `AIDER_*` variable over the
/// config files; then `set-env`, `api-key`, `openai-api-key`, `openai-api-base` and
/// `openai-organization-id` written into the environment, in that order, unconditionally.
/// Returns the environment litellm reads.
fn aider_session(
    w: &World,
    plan: &LaunchPlan,
    dotenvs: &[&str],
    config: &[&str],
) -> std::collections::BTreeMap<String, String> {
    let kenari_key = "kn-current";
    let mut env: std::collections::BTreeMap<String, String> = w
        .resolved_env(plan)
        .into_iter()
        .map(|(k, v)| (k, v.replace(KENARI_KEY, kenari_key)))
        .collect();
    let env_file = temp(plan, "aider-env").replace(KEY_PLACEHOLDER, kenari_key);
    let mut files: Vec<String> = dotenvs.iter().map(|s| s.to_string()).collect();
    files.push(env_file);
    for text in &files {
        let parsed = kenari_edit::parse(kenari_plan::Format::DotEnv, text).expect("a dotenv");
        for (k, v) in parsed.as_object().unwrap() {
            env.insert(k.clone(), v.as_str().unwrap().to_string());
        }
    }
    // Config files, nearest first: the first that sets an option wins.
    let configs: Vec<Value> = config
        .iter()
        .map(|c| kenari_edit::parse(kenari_plan::Format::Yaml, c).expect("a yaml config"))
        .collect();
    let option = |name: &str| -> Option<Value> {
        let var = format!("AIDER_{}", name.to_uppercase().replace('-', "_"));
        env.get(&var)
            .map(|v| json!(v))
            .or_else(|| configs.iter().find_map(|c| c.get(name).cloned()))
    };
    let list = |name: &str| -> Vec<String> {
        match option(name) {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            Some(Value::String(s)) => vec![s],
            _ => Vec::new(),
        }
    };
    let flag_base = render_args(plan)
        .windows(2)
        .find(|p| p[0] == "--openai-api-base")
        .map(|p| p[1].clone());
    let mut out = env.clone();
    for setting in list("set-env") {
        if let Some((k, v)) = setting.split_once('=') {
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    for setting in list("api-key") {
        if let Some((provider, key)) = setting.split_once('=') {
            out.insert(
                format!("{}_API_KEY", provider.trim().to_uppercase()),
                key.trim().to_string(),
            );
        }
    }
    if let Some(Value::String(key)) = option("openai-api-key") {
        out.insert("OPENAI_API_KEY".into(), key);
    }
    if let Some(base) =
        flag_base.or_else(|| option("openai-api-base").and_then(|v| v.as_str().map(str::to_string)))
    {
        out.insert("OPENAI_API_BASE".into(), base);
    }
    if let Some(Value::String(org)) = option("openai-organization-id") {
        if !org.is_empty() {
            out.insert("OPENAI_ORGANIZATION".into(), org);
        }
    }
    out
}

fn reaches_kenari(env: &std::collections::BTreeMap<String, String>) -> bool {
    env.get("OPENAI_API_KEY").map(String::as_str) == Some("kn-current")
        && env.get("OPENAI_API_BASE").map(String::as_str) == Some("https://kenari.id/v1")
        && env.get("OPENAI_ORGANIZATION").is_none_or(|o| o.is_empty())
        && env.get("OPENAI_ORG_ID").is_none_or(|o| o.is_empty())
}

#[test]
fn the_env_file_empties_the_organization_so_a_dotenv_one_is_not_sent_to_kenari() {
    let w = world("rich", Some("agnes-2-0-flash:free"));
    let plan = launch(&w, &[]);
    let env_file = temp(&plan, "aider-env");
    for name in ["OPENAI_ORGANIZATION", "OPENAI_ORG_ID"] {
        assert!(
            env_file.lines().any(|l| l == format!("{name}=")),
            "{env_file}"
        );
    }
    // A `.env` of the user's with an organization: the plan's file comes last and empties it.
    let session = aider_session(
        &w,
        &plan,
        &["OPENAI_ORGANIZATION=org-theirs\nOPENAI_ORG_ID=org-theirs\nOPENAI_API_KEY=sk-theirs\n"],
        &[],
    );
    assert!(reaches_kenari(&session), "{session:?}");
}

#[test]
fn layers_the_plan_overrides_leave_the_session_on_kenari() {
    // Each of these loses to a flag, an AIDER_* variable or the last env file (smoked,
    // docs/smoke/aider.md), so launching is fine.
    let w = world("rich", Some("agnes-2-0-flash:free"));
    let plan = launch(&w, &[]);
    for (dotenv, config) in [
        (
            "OPENAI_API_KEY=sk-theirs\nOPENAI_API_BASE=http://127.0.0.1:9/v1\n",
            "",
        ),
        (
            "",
            "openai-api-key: sk-conf\nopenai-api-base: http://127.0.0.1:9/v1\n",
        ),
        (
            "",
            "set-env:\n  - ANTHROPIC_API_KEY=sk-ant\n  - GEMINI_API_KEY=g\n",
        ),
        ("", "api-key:\n  - anthropic=sk-ant\n"),
        ("", "model: sonnet\nauto-commits: false\n"),
        // Applied before the key and base options the plan sets, which restore them
        // (aider/main.py: set-env, then api-key, then openai-api-key, then openai-api-base).
        (
            "",
            "set-env:\n  - OPENAI_API_KEY=sk-theirs\n  - OPENAI_API_BASE=http://127.0.0.1:9/v1\n",
        ),
        ("", "api-key:\n  - openai=sk-theirs\n"),
        ("AIDER_SET_ENV=OPENAI_API_KEY=sk-theirs\n", ""),
    ] {
        let probe = machine(&[
            ("/home/u/.aider.conf.yml", config),
            ("/home/u/.env", dotenv),
        ]);
        let w = detected(&probe);
        let plan2 = launch(&w, &[]);
        let session = aider_session(&w, &plan2, &[dotenv], &[config]);
        assert!(
            reaches_kenari(&session),
            "{dotenv:?} {config:?}: {session:?}"
        );
    }
    drop(plan);
}

// What the plan cannot override. `set-env` and `openai-organization-id` are applied after
// every `.env`, so they beat the empty organization of the plan's env file, and nothing
// is applied after them but the key and base options the plan itself sets. Aider applies
// these last, so the only safe answer is to say so and not start (R69).
const BEATS_THE_PLAN: &[(&str, &str, &str)] = &[
    // (path, text, what the message names)
    (
        "/home/u/.aider.conf.yml",
        "set-env:\n  - OPENAI_ORGANIZATION=org-1\n",
        "set-env",
    ),
    (
        "/home/u/.aider.conf.yml",
        "set-env: [OPENAI_ORG_ID=org-1, FOO=bar]\n",
        "set-env",
    ),
    (
        "/home/u/.aider.conf.yml",
        "set-env: OPENAI_ORGANIZATION=org-1\n",
        "set-env",
    ),
    (
        "/home/u/.aider.conf.yml",
        "openai-organization-id: org-1\n",
        "openai-organization-id",
    ),
    (
        "/work/proj/.aider.conf.yml",
        "set-env: [OPENAI_ORGANIZATION=org-1]\n",
        "set-env",
    ),
    (
        "/work/.aider.conf.yml",
        "openai-organization-id: org-1\n",
        "openai-organization-id",
    ),
    (
        "/home/u/.env",
        "AIDER_SET_ENV=OPENAI_ORGANIZATION=org-1\n",
        "AIDER_SET_ENV",
    ),
    (
        "/work/proj/.env",
        "AIDER_OPENAI_ORGANIZATION_ID=org-1\n",
        "AIDER_OPENAI_ORGANIZATION_ID",
    ),
];

#[test]
fn a_config_or_dotenv_that_aider_applies_after_the_plan_refuses_the_launch_naming_it() {
    for (path, text, names) in BEATS_THE_PLAN {
        let probe = machine(&[(path, text)]).with_binary("git").with_output(
            "git",
            "rev-parse --show-toplevel",
            "/work\n",
        );
        let w = detected(&probe);
        let err = w
            .launch(&Aider, &[])
            .err()
            .unwrap_or_else(|| panic!("{path}: {text:?} launched"))
            .to_string();
        assert!(err.contains(path) && err.contains(names), "{err}");
        // The message names the file and the setting, never what is in it.
        for secret in ["org-1"] {
            assert!(!err.contains(secret), "{err}");
        }
        assert!(err.contains("kenari does not modify"), "{err}");
    }
}

#[test]
fn without_the_refusal_those_layers_would_have_sent_the_session_elsewhere() {
    // The necessity of the refusal, by the model of Aider's order: each of these beats the
    // endpoint, the key or the organization the plan set.
    let w = world("rich", Some("agnes-2-0-flash:free"));
    let plan = launch(&w, &[]);
    for (path, text, _) in BEATS_THE_PLAN {
        let (dotenvs, configs): (Vec<&str>, Vec<&str>) = if path.ends_with(".env") {
            (vec![text], vec![])
        } else {
            (vec![], vec![text])
        };
        let session = aider_session(&w, &plan, &dotenvs, &configs);
        assert!(!reaches_kenari(&session), "{path}: {text:?}: {session:?}");
    }
}

#[test]
fn the_variables_aider_reads_as_options_are_removed_from_the_environment() {
    let w = world("rich", Some("agnes-2-0-flash:free"))
        .env("AIDER_SET_ENV", "OPENAI_ORGANIZATION=org-1")
        .env("AIDER_OPENAI_ORGANIZATION_ID", "org-1");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    for name in ["AIDER_SET_ENV", "AIDER_OPENAI_ORGANIZATION_ID"] {
        assert!(!env.contains_key(name), "{name}");
    }
    let warning = notice_texts(&plan, NoticeLevel::Warning).join("\n");
    for name in ["AIDER_SET_ENV", "AIDER_OPENAI_ORGANIZATION_ID"] {
        assert!(warning.contains(name), "{warning}");
    }
    assert!(!warning.contains("org-1"), "{warning}");
}

#[test]
fn a_file_that_cannot_be_read_is_a_warning_naming_it_and_a_clean_machine_says_nothing() {
    let probe = machine(&[("/home/u/.aider.conf.yml", "set-env: [unclosed\n")]);
    let plan = launch(&detected(&probe), &[]);
    let warning = notice_texts(&plan, NoticeLevel::Warning).join("\n");
    assert!(
        warning.contains("/home/u/.aider.conf.yml could not be read"),
        "{warning}"
    );
    let plan = launch(&detected(&machine(&[])), &[]);
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn detection_reads_the_config_and_dotenv_of_the_home_the_launch_directory_and_the_git_root() {
    let probe = machine(&[
        ("/home/u/.aider.conf.yml", "model: x\n"),
        ("/work/.env", "A=1\n"),
    ])
    .with_binary("git")
    .with_output("git", "rev-parse --show-toplevel", "/work\n");
    Aider.detect(&probe, Depth::Full);
    let asked = probe.asked.borrow();
    for want in [
        "read /home/u/.aider.conf.yml",
        "read /home/u/.env",
        "read /work/proj/.aider.conf.yml",
        "read /work/proj/.env",
        "read /work/.aider.conf.yml",
        "read /work/.env",
    ] {
        assert!(asked.iter().any(|q| q == want), "{want} in {asked:?}");
    }
}

// R44
#[test]
fn the_tested_range_is_the_release_the_module_was_smoked_against() {
    let range = Aider.tested().unwrap();
    assert!(range.matches(&"0.86.2".parse().unwrap()));
    assert!(!range.matches(&"0.87.0".parse().unwrap()));
    assert!(!range.matches(&"0.85.9".parse().unwrap()));
}

#[test]
fn meta_says_maintenance_tier_one_and_strategies_are_env_flags_and_overlay() {
    assert_eq!(META.lifecycle, Lifecycle::Maintenance);
    assert_eq!(META.tier, Tier::One);
    // Overlay: the metadata, settings and env files are launch temp files (R68).
    assert_eq!(
        Aider.strategies(None),
        [Strategy::Env, Strategy::Flags, Strategy::Overlay].as_slice()
    );
}

// --- the plan -------------------------------------------------------------------

#[test]
fn a_launch_without_a_model_says_how_to_choose_one() {
    let err = world("rich", None)
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("Aider needs a Kenari model"), "{err}");
    assert!(err.contains("--model <id>"), "{err}");
    assert!(err.contains("[harness.aider]"), "{err}");
}

#[test]
fn a_model_outside_the_catalog_is_refused_by_name() {
    let err = world("rich", Some("nope"))
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("`nope` is not in Kenari's catalog"), "{err}");
}

#[test]
fn the_plan_points_aider_at_the_gateway_with_the_model_and_metadata_flags() {
    let w = world("rich", Some("claude-fable-5"));
    let plan = launch(&w, &["--message", "hi"]);
    let args = render_args(&plan);
    assert_eq!(
        args,
        [
            "--model",
            "openai/claude-fable-5",
            "--model-metadata-file",
            &format!("{RUN_DIR}/aider-metadata"),
            "--env-file",
            &format!("{RUN_DIR}/aider-env"),
            "--openai-api-base",
            "https://kenari.id/v1",
            "--model-settings-file",
            &format!("{RUN_DIR}/aider-settings"),
            "--message",
            "hi",
        ]
    );
    let env = w.resolved_env(&plan);
    assert_eq!(env["OPENAI_API_BASE"], "https://kenari.id/v1");
    assert_eq!(env["OPENAI_API_KEY"], "<key>");
}

// The base URL is derived from the gateway and the URL style, never assembled by hand:
// a local gateway (KENARI_BASE_URL) flows into the variable, the flag and the env file.
#[test]
fn the_base_url_follows_the_gateway() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.gateway = Gateway::parse("http://127.0.0.1:9", true).unwrap();
    let plan = launch(&w, &[]);
    assert_eq!(
        w.resolved_env(&plan)["OPENAI_API_BASE"],
        "http://127.0.0.1:9/v1"
    );
    assert!(render_args(&plan).contains(&"http://127.0.0.1:9/v1".to_string()));
    assert!(temp(&plan, "aider-env").contains("OPENAI_API_BASE=http://127.0.0.1:9/v1\n"));
}

// Aider reads the key from OPENAI_API_KEY, and its own --openai-api-key option (which
// beats a config file) from AIDER_OPENAI_API_KEY: those are the two EnvValue::Keys, and
// KENARI_API_KEY (which Aider never reads) is not set at all.
#[test]
fn the_key_is_in_aiders_two_key_variables_and_never_in_kenari_api_key() {
    let w = world("rich", Some("claude-fable-5"));
    let plan = launch(&w, &[]);
    assert_eq!(keys(&plan), ["OPENAI_API_KEY", "AIDER_OPENAI_API_KEY"]);
    assert!(!plan.env_set.iter().any(|(n, _)| n == "KENARI_API_KEY"));
    assert!(!w.resolved_env(&plan).contains_key("KENARI_API_KEY"));
}

// The key is never a literal anywhere in a plan: only the env references and the two
// placeholders (one per variable), which sit in the env file and nowhere else.
#[test]
fn the_placeholder_is_only_in_the_env_file_and_no_key_is_a_literal() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    for file in &plan.temp_files {
        let has = file.contents.contains(KEY_PLACEHOLDER);
        assert_eq!(has, file.id.0 == "aider-env", "{}", file.name);
        assert!(!file.contents.contains("kn-"), "{}", file.name);
    }
    assert_eq!(temp(&plan, "aider-env").matches(KEY_PLACEHOLDER).count(), 2);
    let text = serde_json::to_string(&plan).unwrap();
    assert!(!text.contains("kn-"), "{text}");
    for arg in render_args(&plan) {
        assert!(
            !arg.contains(KEY_PLACEHOLDER) && !arg.contains("kn-"),
            "{arg}"
        );
    }
}

#[test]
fn the_env_file_restores_kenaris_values_after_any_dotenv_file() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert_eq!(
        temp(&plan, "aider-env"),
        format!(
            "OPENAI_API_BASE=https://kenari.id/v1\nOPENAI_API_KEY={KEY_PLACEHOLDER}\nAIDER_OPENAI_API_BASE=https://kenari.id/v1\nAIDER_OPENAI_API_KEY={KEY_PLACEHOLDER}\nOPENAI_ORGANIZATION=\nOPENAI_ORG_ID=\n"
        )
    );
}

#[test]
fn the_users_own_values_are_replaced_and_reported_and_their_organization_is_dropped() {
    let w = world("rich", Some("claude-fable-5"))
        .env("AIDER_OPENAI_API_KEY", "sk-mine")
        .env("OPENAI_ORGANIZATION", "org-1")
        .env("OPENAI_API_KEY", "sk-theirs");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert!(!env.contains_key("OPENAI_ORGANIZATION"));
    assert_eq!(env["OPENAI_API_KEY"], "<key>");
    assert_eq!(env["AIDER_OPENAI_API_KEY"], "<key>");
    assert_eq!(env["AIDER_OPENAI_API_BASE"], "https://kenari.id/v1");
    let warning = notice_texts(&plan, NoticeLevel::Warning).join("\n");
    assert!(
        warning.starts_with("ignoring OPENAI_API_KEY, OPENAI_ORGANIZATION and AIDER_OPENAI_API_KEY from your environment"),
        "{warning}"
    );
}

#[test]
fn a_clean_environment_gets_no_notice() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn a_small_model_becomes_the_weak_model() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("agnes-2-0-flash:free".into());
    let plan = launch(&w, &[]);
    let args = render_args(&plan);
    let at = args.iter().position(|a| a == "--weak-model").unwrap();
    assert_eq!(args[at + 1], "openai/agnes-2-0-flash:free");
    // Both models are in the metadata, even though the preset would list both anyway.
    let meta = metadata(&plan);
    assert!(meta.get("openai/agnes-2-0-flash:free").is_some());
    assert!(meta.get("openai/claude-fable-5").is_some());
    // Without one there is no flag.
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    assert!(!render_args(&plan).contains(&"--weak-model".to_string()));
}

#[test]
fn an_unknown_small_model_is_refused() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("nope".into());
    let err = w.launch(&Aider, &[]).unwrap_err().to_string();
    assert!(err.contains("`nope` is not in Kenari's catalog"), "{err}");
}

#[test]
fn a_model_aider_cannot_speak_to_is_refused_as_main_and_as_weak() {
    let err = world("rich", Some("gpt-image-2"))
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("model `gpt-image-2` cannot be used with Aider: it is not a chat model"),
        "{err}"
    );
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("gpt-image-2".into());
    assert!(w.launch(&Aider, &[]).is_err());
    // A gateway that lists a model over Messages alone has nothing Aider can use.
    let mut only_messages = model("m", None);
    only_messages.protocols = [Protocol::AnthropicMessages].into_iter().collect();
    let mut w = World::new(vec![only_messages]);
    w.choices.model = Some("m".into());
    assert!(w.launch(&Aider, &[]).is_err());
}

#[test]
fn the_models_listed_are_the_preset_plus_the_chosen_ones_and_only_chat_models() {
    let mut w = world("rich", Some("legacy-chat-1"));
    w.choices.preset = Preset::Ids(vec!["claude-fable-5".into()]);
    let meta = metadata(&launch(&w, &[]));
    let ids: Vec<&String> = meta.as_object().unwrap().keys().collect();
    assert_eq!(ids, ["openai/claude-fable-5", "openai/legacy-chat-1"]);
    // The `all` preset still leaves out the image model: Aider cannot chat with it.
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.preset = Preset::Named(kenari_core::model::PresetName::All);
    let meta = metadata(&launch(&w, &[]));
    assert!(meta.get("openai/gpt-image-2").is_none());
    assert_eq!(meta.as_object().unwrap().len(), 3);
}

#[test]
fn every_live_chat_model_gets_an_entry() {
    let w = world("live", Some("glm-5-2"));
    let plan = launch(&w, &[]);
    let meta = metadata(&plan);
    let chat: Vec<_> = w
        .shared()
        .models()
        .into_iter()
        .map(|m| format!("openai/{}", m.id))
        .collect();
    assert!(chat.len() > 50);
    for id in &chat {
        assert!(meta.get(id).is_some(), "{id}");
    }
    assert_eq!(meta.as_object().unwrap().len(), chat.len());
}

// --- attribution ------------------------------------------------------------------

#[test]
fn the_attribution_header_travels_in_the_model_settings_file() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.detection.version = Some("0.86.2".parse().unwrap());
    let plan = launch(&w, &[]);
    let settings: Value = serde_json::from_str(temp(&plan, "aider-settings")).unwrap();
    assert_eq!(
        settings,
        json!([{
            "name": "aider/extra_params",
            "extra_params": {"extra_headers": {"X-Kenari-Client": "kenari/0.1.0 aider/0.86.2"}}
        }])
    );
}

#[test]
fn no_attribution_means_no_settings_file_and_no_flag() {
    let w = world("rich", Some("claude-fable-5"));
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Aider
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    assert!(plan.temp_files.iter().all(|t| t.id.0 != "aider-settings"));
    assert!(!render_args(&plan).contains(&"--model-settings-file".to_string()));
}

// --- effort -----------------------------------------------------------------------

#[test]
fn an_effort_is_sent_with_the_check_turned_off() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    let args = render_args(&plan);
    let at = args.iter().position(|a| a == "--reasoning-effort").unwrap();
    assert_eq!(args[at + 1], "high");
    assert_eq!(args[at + 2], "--no-check-model-accepts-settings");
    assert!(plan.notices.is_empty());
}

#[test]
fn an_effort_the_model_does_not_advertise_is_sent_and_the_adjustment_named() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("minimal".into()));
    let plan = launch(&w, &[]);
    assert!(render_args(&plan).contains(&"--reasoning-effort".to_string()));
    let text = all_notice_text(&plan);
    assert!(
        text.contains(
            "claude-fable-5 does not advertise minimal, only low, medium, high, xhigh, max"
        ),
        "{text}"
    );
}

#[test]
fn an_effort_on_a_model_without_levels_is_not_sent() {
    let mut w = world("rich", Some("agnes-2-0-flash:free"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    assert!(!render_args(&plan).contains(&"--reasoning-effort".to_string()));
    assert!(all_notice_text(&plan).contains("advertises no reasoning levels"));
    // A model whose levels the gateway never published gets the effort.
    let mut w = world("live", Some("kimi-k2-6"));
    w.choices.effort = Some(Effort("high".into()));
    assert!(render_args(&launch(&w, &[])).contains(&"--reasoning-effort".to_string()));
}

// --- the renderer: every cell ------------------------------------------------------

#[test]
fn the_rich_model_renders_every_field() {
    let rich = catalog("rich");
    let fable = rich.iter().find(|m| m.id == "claude-fable-5").unwrap();
    let entry = &Value::Object(render_metadata(&[fable]))["openai/claude-fable-5"];
    assert_eq!(
        *entry,
        json!({
            "litellm_provider": "openai",
            "mode": "chat",
            "max_input_tokens": 1_000_000,
            "max_output_tokens": 128_000,
            "max_tokens": 128_000,
            "supports_vision": true,
            "supports_pdf_input": true,
            "supports_function_calling": true,
            "supports_reasoning": true,
        })
    );
}

#[test]
fn a_model_that_published_nothing_gets_no_claims() {
    let sparse = catalog("sparse");
    let spec = &sparse[0];
    let entry = &Value::Object(render_metadata(&[spec]))["openai/glm-5-2"];
    assert_eq!(
        *entry,
        json!({"litellm_provider": "openai", "mode": "chat"})
    );
}

#[test]
fn no_image_and_no_tools_are_stated_as_false_not_left_out() {
    let rich = catalog("rich");
    let legacy = rich.iter().find(|m| m.id == "legacy-chat-1").unwrap();
    let entry = &Value::Object(render_metadata(&[legacy]))["openai/legacy-chat-1"];
    assert_eq!(entry["supports_vision"], false);
    assert_eq!(entry["supports_pdf_input"], false);
    assert_eq!(entry["supports_function_calling"], false);
    assert_eq!(entry["max_input_tokens"], 32_000);
    // `max_completion_tokens` is the gateway's older spelling of the output limit.
    assert_eq!(entry["max_output_tokens"], 4096);
    assert!(entry.get("supports_reasoning").is_none());
}

// File (Kenari converts documents) is not Pdf (the model reads them): only the second
// marks supports_pdf_input.
#[test]
fn a_document_converting_gateway_does_not_make_a_model_read_pdfs() {
    let rich = catalog("rich");
    let agnes = rich
        .iter()
        .find(|m| m.id == "agnes-2-0-flash:free")
        .unwrap();
    let entry = &Value::Object(render_metadata(&[agnes]))["openai/agnes-2-0-flash:free"];
    assert_eq!(entry["supports_vision"], true);
    assert_eq!(entry["supports_pdf_input"], false);
    assert_eq!(entry["supports_reasoning"], false);
}

#[test]
fn prices_are_never_written_because_the_units_differ() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    assert!(!temp(&plan, "aider-metadata").contains("cost"));
}

#[test]
fn model_ids_with_a_colon_are_keyed_under_the_provider_prefix() {
    let plan = launch(&world("live", Some("hy3:free")), &[]);
    assert!(metadata(&plan).get("openai/hy3:free").is_some());
    assert_eq!(render_args(&plan)[1], "openai/hy3:free");
}

// --- guide ------------------------------------------------------------------------

#[test]
fn the_guide_shows_the_manual_setup_with_the_gateways_base_url() {
    let w = world("rich", Some("claude-fable-5"));
    let guide = Aider.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("export OPENAI_API_BASE=https://kenari.id/v1"),
        "{text}"
    );
    assert!(
        text.contains("aider --model openai/claude-fable-5"),
        "{text}"
    );
    assert!(text.contains(".env"), "{text}");
    // The model of a kenari session is chosen with `kenari run aider --model`: after the
    // shorthand `kenari aider`, every word belongs to Aider (gd F5).
    assert!(
        text.contains("`kenari run aider --model claude-fable-5`"),
        "{text}"
    );
    assert!(!text.contains("`kenari aider --model"), "{text}");
    assert!(text.contains("organization id"), "{text}");
}

// --- snapshots ---------------------------------------------------------------------

#[test]
fn snapshot_the_rich_catalog_with_a_small_model_and_an_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.small_model = Some("agnes-2-0-flash:free".into());
    w.choices.effort = Some(Effort("xhigh".into()));
    w.detection.version = Some("0.86.2".parse().unwrap());
    insta::assert_json_snapshot!(readable(&launch(&w, &["--message", "hi"])));
}

#[test]
fn snapshot_the_sparse_catalog() {
    insta::assert_json_snapshot!(readable(&launch(&world("sparse", Some("glm-5-2")), &[])));
}

#[test]
fn snapshot_the_live_catalog_with_a_short_preset_and_a_stale_environment() {
    let mut w = world("live", Some("gpt-6-sol"))
        .env("OPENAI_API_KEY", "sk-theirs")
        .env("OPENAI_API_BASE", "https://api.openai.com/v1");
    w.choices.preset = Preset::Ids(vec![
        "gpt-6-sol".into(),
        "glm-5-2".into(),
        "kimi-k2-6".into(),
        "agnes-2-0-flash:free".into(),
        "deepseek-v4-flash".into(),
    ]);
    insta::assert_json_snapshot!(readable(&launch(&w, &[])));
}

#[test]
fn snapshot_the_empty_catalog_is_an_error_not_a_plan() {
    let err = world("empty", Some("glm-5-2"))
        .launch(&Aider, &[])
        .unwrap_err()
        .to_string();
    insta::assert_snapshot!(err);
}

#[test]
fn snapshot_without_attribution_on_the_rich_catalog() {
    let w = world("rich", Some("legacy-chat-1"));
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Aider
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    insta::assert_json_snapshot!(readable(&plan));
}
