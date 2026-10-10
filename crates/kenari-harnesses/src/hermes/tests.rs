//! Hermes Agent: detection, the shadow-home plan, the per-model renderer, the merge into
//! a real user `config.yaml` (through the same editor the executor uses), and snapshots.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_core::{Effort, Preset};
use kenari_plan::{Arg, Depth, Format, Harness, NoticeLevel};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{all_notice_text, catalog, model, notice_texts, FakeProbe, World};

fn world(name: &str, model: Option<&str>) -> World {
    let mut w = World::new(catalog(name));
    w.choices.model = model.map(str::to_string);
    w
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Hermes, args).expect("a valid launch")
}

fn edits(plan: &LaunchPlan) -> &[Edit] {
    match &plan.shadows.first().expect("a shadow home").files[0].content {
        ShadowContent::Merge { format, edits } => {
            assert_eq!(*format, Format::Yaml);
            edits
        }
        other => panic!("not a merge: {other:?}"),
    }
}

/// The user's `config.yaml` after the plan's merge, as the executor writes it.
fn merged(plan: &LaunchPlan, user: &str) -> Value {
    let mut doc = kenari_edit::parse(Format::Yaml, user).expect("the user's file parses");
    kenari_edit::apply_value(&mut doc, edits(plan)).expect("the merge applies");
    // Through the text, so a value YAML cannot hold would show.
    let text = kenari_edit::render(Format::Yaml, &doc).expect("it renders");
    kenari_edit::parse(Format::Yaml, &text).expect("and parses back")
}

/// The variables the plan sets to the launch's stand-in (R90).
fn keys(plan: &LaunchPlan) -> Vec<&str> {
    plan.env_set
        .iter()
        .filter(|(_, v)| *v == EnvValue::StandIn)
        .map(|(n, _)| n.as_str())
        .collect()
}

// --- detection ------------------------------------------------------------------

#[test]
fn detection_reads_the_calendar_version_out_of_the_banner() {
    let banner = "Hermes Agent vgit.3569fba (2026.9.24) · upstream 3569fba6\nInstall directory: /x\nPython: 3.14.8\nUp to date\n";
    let p = FakeProbe::new()
        .with_binary("hermes")
        .with_output("hermes", "--version", banner);
    let detection = Hermes.detect(&p, Depth::Full);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "2026.9.24");
    assert_eq!(
        detection.config_paths,
        vec![
            PathBuf::from("/home/u/.hermes/config.yaml"),
            PathBuf::from("/home/u/.hermes/.env")
        ]
    );
    let release = FakeProbe::new().with_binary("hermes").with_output(
        "hermes",
        "--version",
        "Hermes Agent v2026.9.30\n",
    );
    assert_eq!(
        Hermes
            .detect(&release, Depth::Quick)
            .version
            .unwrap()
            .to_string(),
        "2026.9.30"
    );
    assert!(!Hermes.detect(&FakeProbe::new(), Depth::Full).installed);
}

// R45: the commands that only list or configure harnesses ask for the binary and the
// version, nothing else. A launch (Full) also reads the `.env` it will copy, for R74: a
// file read, not a process.
#[test]
fn quick_detection_asks_two_questions_and_full_adds_a_read_of_the_dotenvs() {
    for (depth, expected) in [
        (Depth::Quick, vec!["which hermes", "run hermes --version"]),
        (
            Depth::Full,
            vec![
                "which hermes",
                "run hermes --version",
                "read /home/u/.hermes/.env",
                "read /home/u/.hermes/.op.env",
            ],
        ),
    ] {
        let p = FakeProbe::new().with_binary("hermes").with_output(
            "hermes",
            "--version",
            "Hermes Agent v2026.9.24\n",
        );
        Hermes.detect(&p, depth);
        assert_eq!(*p.asked.borrow(), expected, "{depth:?}");
    }
}

#[test]
fn the_home_follows_hermes_home_the_suffix_and_the_platform() {
    let home = PathBuf::from("/home/u");
    let none = |_: &str| None;
    assert_eq!(
        hermes_home(&none, &home, Os::Linux),
        PathBuf::from("/home/u/.hermes")
    );
    assert_eq!(
        hermes_home(&none, &home, Os::MacOs),
        PathBuf::from("/home/u/.hermes")
    );
    let with = |pairs: &'static [(&str, &str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    };
    assert_eq!(
        hermes_home(&with(&[("HERMES_HOME", "/data/h")]), &home, Os::Linux),
        PathBuf::from("/data/h")
    );
    assert_eq!(
        hermes_home(&with(&[("HERMES_HOME", "~/work/h")]), &home, Os::Linux),
        PathBuf::from("/home/u/work/h")
    );
    assert_eq!(
        hermes_home(&with(&[("HERMES_HOME", "~")]), &home, Os::Linux),
        PathBuf::from("/home/u")
    );
    assert_eq!(
        hermes_home(&with(&[("HERMES_HOME", "  ")]), &home, Os::Linux),
        PathBuf::from("/home/u/.hermes")
    );
    assert_eq!(
        hermes_home(
            &with(&[("HERMES_DATA_DIR_SUFFIX", "-dev")]),
            &home,
            Os::Linux
        ),
        PathBuf::from("/home/u/.hermes-dev")
    );
    assert_eq!(
        hermes_home(
            &with(&[("LOCALAPPDATA", "C:\\Users\\u\\AppData\\Local")]),
            &home,
            Os::Windows
        ),
        PathBuf::from("C:\\Users\\u\\AppData\\Local").join("hermes")
    );
    assert_eq!(
        hermes_home(&none, &home, Os::Windows),
        home.join("AppData").join("Local").join("hermes")
    );
}

// R44, M5-7, M5-8: since 0.21 Hermes reports semver, and the range is the minor of the
// release the canary passed (docs/canary/2026-10-10.md: 0.21.6).
#[test]
fn the_tested_range_is_the_minor_of_the_release_the_canary_passed() {
    let range = Hermes.tested().unwrap();
    assert!(range.matches(&"0.21.6".parse().unwrap()));
    assert!(range.matches(&"0.21.9".parse().unwrap()));
    assert!(!range.matches(&"0.22.0".parse().unwrap()));
    assert!(!range.matches(&"0.21.5".parse().unwrap()));
    // The old calendar scheme is a different scale: a dated report is never inside.
    assert!(!range.matches(&"2026.9.24".parse().unwrap()));
    assert!(!range.matches(&"2026.9.30".parse().unwrap()));
}

// M5-7: both schemes are read, the release number wins over the date next to it, and
// only the first line is looked at (a later `Python: 3.14.8` is not Hermes's version).
#[test]
fn the_banner_is_read_in_both_schemes_from_its_first_line_only() {
    let version = |banner: &str| {
        let p = FakeProbe::new()
            .with_binary("hermes")
            .with_output("hermes", "--version", banner);
        Hermes.detect(&p, Depth::Quick)
    };
    // What 0.21.6 prints (canary of 2026-10-10): the release number, then its date.
    let new = version(
        "Hermes Agent v0.21.6 (2026.9.24) · upstream 818c13be
Install directory: /x
Python: 3.14.8
OpenAI SDK: 2.24.0
",
    );
    assert_eq!(new.version.as_ref().unwrap().to_string(), "0.21.6");
    assert!(Hermes
        .tested()
        .unwrap()
        .matches(new.version.as_ref().unwrap()));
    // A checkout reports a commit and the date: the date is all there is.
    let git = version(
        "Hermes Agent vgit.3569fba (2026.9.24) · upstream 3569fba6
Python: 3.14.8
",
    );
    assert_eq!(git.version.unwrap().to_string(), "2026.9.24");
    // The date in the old release form.
    let dated = version(
        "Hermes Agent v2026.9.30
Python: 3.14.8
",
    );
    assert_eq!(dated.version.unwrap().to_string(), "2026.9.30");
    // No version on the first line: none, and the line comes back as the raw text.
    let none = version(
        "Hermes Agent vgit.3569fba
Install directory: /x
Python: 3.14.8
",
    );
    assert_eq!(none.version, None);
    assert_eq!(
        none.version_raw.as_deref(),
        Some("Hermes Agent vgit.3569fba")
    );
}

#[test]
fn meta_says_active_tier_one_and_strategies_are_env_and_shadow_home() {
    assert_eq!(META.lifecycle, Lifecycle::Active);
    assert_eq!(META.tier, Tier::One);
    assert_eq!(
        Hermes.strategies(None),
        [Strategy::Env, Strategy::ShadowHome, Strategy::Router].as_slice()
    );
}

// R43: Hermes takes no small model, so `small_model` under [harness.hermes] is an error
// that names the keys it does take.
#[test]
fn small_model_is_not_an_option_of_hermes() {
    let table = |v: Value| -> std::collections::BTreeMap<String, Value> {
        v.as_object().unwrap().clone().into_iter().collect()
    };
    assert!(Hermes
        .validate_options(&table(
            json!({"model": "x", "preset": "all", "effort": "high"})
        ))
        .is_ok());
    let err = Hermes
        .validate_options(&table(json!({"small_model": "x"})))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("unknown key \"harness.hermes.small_model\""),
        "{err}"
    );
    assert!(
        err.contains("accepted keys: model, preset, effort"),
        "{err}"
    );
}

// --- R64: the .env Hermes loads with override --------------------------------------

/// What Hermes's dotenv load leaves in the environment: the process environment, then
/// the home's `.env` over it (`load_hermes_dotenv`, `override=True`: `hermes_cli/
/// env_loader.py`, read in the 2026-10 checkout), every assignment replacing what is
/// there. A key the file does not set stays as the process had it (the one clearing step
/// there is limited to Copilot's ACP variables).
fn hermes_loads(
    process: &[(&str, &str)],
    dotenv: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut env: std::collections::BTreeMap<String, String> = process
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    // `_load_dotenv_with_fallback`: each value is expanded against the process
    // environment and the assignments before it (`override=True`: the file wins), then
    // every assignment replaces what the process had (R74).
    let mut resolved: std::collections::BTreeMap<String, String> = Default::default();
    for statement in kenari_edit::dotenv::assignments(dotenv) {
        let mut value = statement.value.clone().unwrap_or_default();
        for reference in kenari_edit::dotenv::references(&value.clone()) {
            let literal = match &reference.default {
                Some(default) => format!("${{{}:-{default}}}", reference.name),
                None => format!("${{{}}}", reference.name),
            };
            let known = resolved
                .get(&reference.name)
                .or_else(|| env.get(&reference.name))
                .filter(|v| !v.is_empty())
                .cloned();
            let with = known.or(reference.default.clone()).unwrap_or_default();
            value = value.replace(&literal, &with);
        }
        resolved.insert(statement.key.clone().unwrap_or_default(), value);
    }
    env.extend(resolved);
    env
}

const STALE_DOTENV: &str = "# mine\nKENARI_API_KEY=kn-stale-key-0000\nHERMES_INFERENCE_PROVIDER=openrouter\nHERMES_INFERENCE_MODEL=some/model\nHERMES_MODEL=other\nWORK_KEY=work-secret\nexport SPACED=\"two words # kept\"\nQUOTED='single $quoted'\n";

#[test]
fn the_shadow_owns_the_dotenv_and_a_stale_key_in_it_no_longer_wins() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    // What the user's linked `.env` would do: the stale key replaces the current one.
    let linked = hermes_loads(&[("KENARI_API_KEY", "kn-current")], STALE_DOTENV);
    assert_eq!(linked["KENARI_API_KEY"], "kn-stale-key-0000", "the hazard");
    // What the shadow's copy does.
    let owned = crate::gwmodel::testing::merged(&plan, ".env", STALE_DOTENV);
    let loaded = hermes_loads(&[("KENARI_API_KEY", "kn-current")], &owned);
    assert_eq!(loaded["KENARI_API_KEY"], "kn-current");
    for name in OVERRIDES {
        assert!(!loaded.contains_key(name), "{name} came back from the file");
    }
    // Everything else in the user's file is kept, values intact.
    assert_eq!(loaded["WORK_KEY"], "work-secret");
    assert_eq!(loaded["SPACED"], "two words # kept");
    assert_eq!(loaded["QUOTED"], "single $quoted");
}

#[test]
fn a_missing_or_empty_dotenv_gets_an_empty_copy_and_nothing_is_invented() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    for user in ["", "  \n"] {
        let owned = crate::gwmodel::testing::merged(&plan, ".env", user);
        assert!(owned.trim().is_empty(), "{owned:?}");
    }
}

#[test]
fn the_dotenv_edits_only_remove_the_four_variables_and_never_write_a_key() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    let file = &plan.shadows[0].files[1];
    let ShadowContent::Merge { format, edits } = &file.content else {
        panic!("the .env is a merge");
    };
    assert_eq!(*format, Format::DotEnv);
    let mut removed: Vec<&str> = edits
        .iter()
        .map(|e| match e {
            Edit::Remove { pointer } => pointer.trim_start_matches('/'),
            other => panic!("only removals: {other:?}"),
        })
        .collect();
    removed.sort_unstable();
    assert_eq!(
        removed,
        [
            "HERMES_INFERENCE_MODEL",
            "HERMES_INFERENCE_PROVIDER",
            "HERMES_MODEL",
            "KENARI_API_KEY"
        ]
    );
}

// --- R74: a kept line cannot expand what the plan removes or sets ------------------

fn probe_with_dotenv(text: &str) -> FakeProbe {
    FakeProbe::new()
        .with_binary("hermes")
        .with_file("/home/u/.hermes/.env", text)
}

fn detected_world(text: &str) -> World {
    let mut w = world("live", Some("glm-5-2"));
    w.detection = Hermes.detect(&probe_with_dotenv(text), Depth::Full);
    w
}

fn refused(w: &World) -> String {
    match w.launch(&Hermes, &[]) {
        Ok(plan) => panic!(
            "the launch was not refused ({} notices)",
            plan.notices.len()
        ),
        Err(e) => e.to_string(),
    }
}

const N2_DOTENV: &str =
    "KENARI_API_KEY=old-value-s3cret\nOPENAI_API_KEY=\"${KENARI_API_KEY}\"\nWORK=fine\n";

#[test]
fn removing_the_assignment_would_hand_the_injected_key_to_a_kept_line() {
    // The hazard, with Hermes's own expansion: the line takes the file's value while the
    // assignment is there, and the process's key once it is gone.
    let before = hermes_loads(&[("KENARI_API_KEY", "kn-current")], N2_DOTENV);
    assert_eq!(before["OPENAI_API_KEY"], "old-value-s3cret");
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    let owned = crate::gwmodel::testing::merged(&plan, ".env", N2_DOTENV);
    let after = hermes_loads(&[("KENARI_API_KEY", "kn-current")], &owned);
    assert_eq!(after["OPENAI_API_KEY"], "kn-current", "what R74 stops");
}

#[test]
fn a_kept_dotenv_line_that_expands_a_removed_or_injected_name_refuses_the_launch() {
    let message = refused(&detected_world(N2_DOTENV));
    assert!(message.contains("/home/u/.hermes/.env"), "{message}");
    assert!(
        message.contains("OPENAI_API_KEY") && message.contains("KENARI_API_KEY"),
        "{message}"
    );
    assert!(message.contains("line 2"), "{message}");
    assert!(
        !message.contains("s3cret") && !message.contains("old-value"),
        "{message}"
    );
    // The three selectors the plan unsets are watched as well.
    for name in OVERRIDES {
        let text = format!("A=\"${{{name}}}\"\n");
        let message = refused(&detected_world(&text));
        assert!(message.contains(name), "{name}: {message}");
    }
}

#[test]
fn python_dotenv_expands_single_quotes_and_defaults_so_they_are_refused_too() {
    for line in [
        "A='${KENARI_API_KEY}'",
        "A=${KENARI_API_KEY:-fallback}",
        "A=pre-${HERMES_MODEL}-post",
    ] {
        assert!(refused(&detected_world(line)).contains("line 1"), "{line}");
    }
}

#[test]
fn what_python_dotenv_does_not_expand_and_what_is_removed_does_not_refuse() {
    for text in [
        "A=$KENARI_API_KEY\n",
        "A=${KENARI_API_KEY:+x}\n",
        "# A=${KENARI_API_KEY}\n",
        "A=${OTHER}\n",
        // The line that carries the reference is itself removed.
        "HERMES_MODEL=${KENARI_API_KEY}\n",
        // The home is the shadow's, not a secret.
        "LOGS=${HERMES_HOME}/logs\n",
    ] {
        let w = detected_world(text);
        assert!(w.launch(&Hermes, &[]).is_ok(), "{text:?}");
    }
}

#[test]
fn detection_keeps_names_and_lines_of_the_dotenv_and_no_values() {
    let d = Hermes.detect(
        &probe_with_dotenv("TOKEN=\"hunter2-${KENARI_API_KEY}\"\n"),
        Depth::Full,
    );
    let kept = d.extra.to_string();
    assert!(
        kept.contains("TOKEN") && kept.contains("KENARI_API_KEY"),
        "{kept}"
    );
    assert!(!kept.contains("hunter2"), "{kept}");
    // Quick detection reads nothing: it is the plan for `status`, not for a launch.
    let p = probe_with_dotenv(N2_DOTENV);
    Hermes.detect(&p, Depth::Quick);
    assert!(
        !p.asked.borrow().iter().any(|q| q.contains(".env")),
        "{:?}",
        p.asked.borrow()
    );
}

// --- the plan -------------------------------------------------------------------

#[test]
fn a_launch_without_a_model_says_how_to_choose_one() {
    let err = world("rich", None)
        .launch(&Hermes, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("Hermes Agent needs a Kenari model"), "{err}");
    assert!(err.contains("[harness.hermes]"), "{err}");
}

#[test]
fn a_model_outside_the_catalog_or_without_a_protocol_is_refused() {
    let err = world("rich", Some("nope"))
        .launch(&Hermes, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("`nope` is not in Kenari's catalog"), "{err}");
    let err = world("rich", Some("gpt-image-2"))
        .launch(&Hermes, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(
            "model `gpt-image-2` cannot be used with Hermes Agent: it is not a chat model"
        ),
        "{err}"
    );
}

#[test]
fn the_plan_shadows_the_home_and_hands_hermes_the_stand_in_by_variable() {
    let w = world("rich", Some("claude-fable-5")).env("PATH", "/bin");
    let plan = launch(&w, &["-z", "hi"]);
    assert_eq!(plan.args, [Arg::Lit("-z".into()), Arg::Lit("hi".into())]);
    let env = w.resolved_env(&plan);
    assert_eq!(env["HERMES_HOME"], "<shadow>");
    assert_eq!(env[crate::testkit::TEST_KEY_ENV], crate::testkit::STAND_IN);
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(shadow.real, PathBuf::from("/home/u/.hermes"));
    // `config.yaml` and `.env` are the two files the plan owns (R64).
    assert_eq!(shadow.files.len(), 2);
    assert_eq!(shadow.files[0].rel, PathBuf::from("config.yaml"));
    assert_eq!(shadow.files[1].rel, PathBuf::from(".env"));
    assert!(plan.temp_files.is_empty());
    assert!(plan.router.is_some());
}

// The one EnvValue::StandIn is this launch's variable, the one the provider's key_env names,
// and the Kenari key is in no file, no argument and no variable (R90).
#[test]
fn the_stand_in_is_in_the_launch_variable_only_and_the_key_nowhere() {
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    assert_eq!(keys(&plan), [crate::testkit::TEST_KEY_ENV]);
    assert!(plan.env_set.iter().all(|(_, v)| *v != EnvValue::Key));
    let text = serde_json::to_string(&plan).unwrap();
    assert!(!text.contains("kn-"), "{text}");
    assert!(!text.contains(KEY_PLACEHOLDER), "{text}");
    let doc = merged(&plan, "");
    assert_eq!(
        doc["providers"]["kenari"]["key_env"],
        crate::testkit::TEST_KEY_ENV
    );
    assert!(doc["providers"]["kenari"].get("api_key").is_none());
}

const KEY_PLACEHOLDER: &str = kenari_plan::KEY_PLACEHOLDER;

#[test]
fn the_shadow_home_follows_hermes_home_in_the_environment() {
    let w = world("rich", Some("claude-fable-5")).env("HERMES_HOME", "/data/hermes");
    let mut plan = launch(&w, &[]);
    assert_eq!(plan.shadows.remove(0).real, PathBuf::from("/data/hermes"));
}

#[test]
fn the_chat_provider_carries_the_router_the_credential_variable_and_the_chosen_model() {
    let plan = launch(&world("rich", Some("agnes-2-0-flash:free")), &[]);
    let doc = merged(&plan, "");
    assert_eq!(
        doc["model"],
        json!({"provider": "kenari", "default": "agnes-2-0-flash:free"})
    );
    let p = &doc["providers"]["kenari"];
    assert_eq!(p["name"], "Kenari");
    assert_eq!(p["api"], "{{kenari:router-url}}/v1");
    assert_eq!(p["transport"], "chat_completions");
    assert_eq!(p["default_model"], "agnes-2-0-flash:free");
    // The router adds the attribution header (R90 item 3).
    assert!(p.get("extra_headers").is_none(), "{p}");
    // Claude is in the same plan, over Messages, under its own provider (R62).
    assert!(doc["providers"]["kenari-messages"]["models"]["claude-fable-5"].is_object());
    assert!(doc["providers"]["kenari"]["models"]
        .get("claude-fable-5")
        .is_none());
}

// R62 (gd): an Anthropic-owned model takes Messages, which is native for it, instead of
// the Chat route Hermes used for everything.
#[test]
fn an_anthropic_owned_model_goes_over_messages_under_the_messages_provider() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    let doc = merged(&plan, "");
    assert_eq!(
        doc["model"],
        json!({"provider": "kenari-messages", "default": "claude-fable-5"})
    );
    let p = &doc["providers"]["kenari-messages"];
    assert_eq!(p["transport"], "anthropic_messages");
    assert_eq!(p["api"], "{{kenari:router-url}}");
    assert_eq!(p["default_model"], "claude-fable-5");
    // The chat route is still there for the others.
    assert!(doc["providers"]["kenari"]["models"]["agnes-2-0-flash:free"].is_object());
}

#[test]
fn the_gateway_is_the_routers_and_the_config_names_only_the_router() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.gateway = Gateway::parse("http://127.0.0.1:9", true).unwrap();
    let plan = launch(&w, &[]);
    let doc = merged(&plan, "");
    assert_eq!(
        doc["providers"]["kenari"]["api"],
        "{{kenari:router-url}}/v1"
    );
    assert!(!doc.to_string().contains("127.0.0.1:9"));
    assert_eq!(
        plan.router.as_ref().unwrap().kenari_base,
        "http://127.0.0.1:9"
    );
}

#[test]
fn no_attribution_means_no_extra_headers() {
    let w = world("rich", Some("claude-fable-5"));
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Hermes
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    assert!(merged(&plan, "")["providers"]["kenari"]
        .get("extra_headers")
        .is_none());
}

// --- protocols -------------------------------------------------------------------

fn only(id: &str, protocols: &[Protocol]) -> kenari_core::ModelSpec {
    let mut spec = model(id, None);
    spec.protocols = protocols.iter().copied().collect();
    spec
}

#[test]
fn a_model_without_chat_gets_its_own_provider_with_the_right_transport_and_base() {
    let mut w = World::new(vec![
        only(
            "chatty",
            &[Protocol::OpenAiChat, Protocol::AnthropicMessages],
        ),
        only("claude-only", &[Protocol::AnthropicMessages]),
        only("resp-only", &[Protocol::OpenAiResponses]),
    ]);
    w.choices.model = Some("claude-only".into());
    let plan = launch(&w, &[]);
    let doc = merged(&plan, "");
    let providers = &doc["providers"];
    assert_eq!(providers["kenari"]["transport"], "chat_completions");
    assert_eq!(providers["kenari"]["api"], "{{kenari:router-url}}/v1");
    assert!(providers["kenari"]["models"].get("chatty").is_some());
    // Messages is the gateway root: the Anthropic client adds /v1 itself.
    assert_eq!(
        providers["kenari-messages"]["transport"],
        "anthropic_messages"
    );
    assert_eq!(providers["kenari-messages"]["api"], "{{kenari:router-url}}");
    assert_eq!(providers["kenari-messages"]["name"], "Kenari (Messages)");
    assert_eq!(
        providers["kenari-messages"]["key_env"],
        crate::testkit::TEST_KEY_ENV
    );
    assert!(providers["kenari-messages"]["models"]
        .get("claude-only")
        .is_some());
    assert_eq!(
        providers["kenari-responses"]["transport"],
        "codex_responses"
    );
    assert_eq!(
        providers["kenari-responses"]["api"],
        "{{kenari:router-url}}/v1"
    );
    // The chosen model decides the session's provider, and only that provider has the
    // default.
    assert_eq!(
        doc["model"],
        json!({"provider": "kenari-messages", "default": "claude-only"})
    );
    assert!(providers["kenari"].get("default_model").is_none());
    assert_eq!(providers["kenari-messages"]["default_model"], "claude-only");
}

#[test]
fn a_chat_model_is_not_listed_under_messages_even_when_it_speaks_both() {
    let mut w = World::new(vec![only(
        "both",
        &[Protocol::AnthropicMessages, Protocol::OpenAiChat],
    )]);
    w.choices.model = Some("both".into());
    let doc = merged(&launch(&w, &[]), "");
    assert!(doc["providers"].get("kenari-messages").is_none());
    assert!(doc["providers"]["kenari"]["models"].get("both").is_some());
}

// --- the merge into the user's file --------------------------------------------------

#[test]
fn the_users_other_settings_and_providers_survive_and_a_stale_model_block_does_not() {
    let user = r#"
# my hermes
display:
  skin: dark
providers:
  work:
    api: https://llm.example.com/v1
    key_env: WORK_KEY
  kenari:
    api: https://old.example.com
    models:
      stale-model:
        context_length: 1
model:
  provider: custom
  default: llama3
  base_url: http://localhost:11434/v1
  api_key: sk-old
  supports_vision: false
agent:
  max_turns: 50
"#;
    let plan = launch(&world("rich", Some("agnes-2-0-flash:free")), &[]);
    let doc = merged(&plan, user);
    assert_eq!(doc["display"]["skin"], "dark");
    assert_eq!(doc["agent"]["max_turns"], 50);
    assert_eq!(doc["providers"]["work"]["key_env"], "WORK_KEY");
    // Our entry replaces the user's `kenari` whole: nothing of the old endpoint or
    // model list is left to be merged into it.
    assert_eq!(
        doc["providers"]["kenari"]["api"],
        "{{kenari:router-url}}/v1"
    );
    assert!(doc["providers"]["kenari"]["models"]
        .get("stale-model")
        .is_none());
    // Hermes reads model.base_url, model.api_key and model.supports_vision ahead of the
    // provider's own, so the block is replaced, not merged.
    assert_eq!(
        doc["model"],
        json!({"provider": "kenari", "default": "agnes-2-0-flash:free"})
    );
}

#[test]
fn a_missing_or_empty_config_gets_a_complete_one() {
    let plan = launch(&world("rich", Some("claude-fable-5")), &[]);
    for user in ["", "{}\n", "# only a comment\n"] {
        let doc = merged(&plan, user);
        assert_eq!(doc["model"]["provider"], "kenari-messages", "{user:?}");
        assert!(doc["providers"]["kenari-messages"]["models"]["claude-fable-5"].is_object());
    }
}

// --- reasoning effort -----------------------------------------------------------------

#[test]
fn an_effort_goes_to_agent_reasoning_effort_without_touching_the_rest_of_agent() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    let doc = merged(&plan, "agent:\n  max_turns: 9\n");
    assert_eq!(
        doc["agent"],
        json!({"max_turns": 9, "reasoning_effort": "high"})
    );
    assert!(plan.notices.is_empty());
}

#[test]
fn an_effort_the_model_does_not_advertise_is_set_and_the_adjustment_named() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("minimal".into()));
    let plan = launch(&w, &[]);
    assert_eq!(merged(&plan, "")["agent"]["reasoning_effort"], "minimal");
    assert!(all_notice_text(&plan).contains("does not advertise minimal"));
}

#[test]
fn an_effort_on_a_model_without_levels_is_not_set() {
    let mut w = world("rich", Some("agnes-2-0-flash:free"));
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    assert!(merged(&plan, "").get("agent").is_none());
    assert!(all_notice_text(&plan).contains("advertises no reasoning levels"));
}

// --- the environment ----------------------------------------------------------------------

#[test]
fn variables_that_would_pick_another_provider_or_model_are_removed_and_reported() {
    let w = world("rich", Some("claude-fable-5"))
        .env("HERMES_INFERENCE_PROVIDER", "openrouter")
        .env("HERMES_INFERENCE_MODEL", "x/y");
    let plan = launch(&w, &[]);
    let env = w.resolved_env(&plan);
    assert!(!env.contains_key("HERMES_INFERENCE_PROVIDER"));
    assert!(!env.contains_key("HERMES_INFERENCE_MODEL"));
    assert_eq!(
        notice_texts(&plan, NoticeLevel::Warning),
        ["ignoring HERMES_INFERENCE_PROVIDER and HERMES_INFERENCE_MODEL from your environment; this session routes through kenari. Run kenari status to see the active routing."]
    );
    assert!(launch(&world("rich", Some("claude-fable-5")), &[])
        .notices
        .is_empty());
}

// --- the per-model renderer: every cell ------------------------------------------------------

#[test]
fn the_rich_model_renders_every_field() {
    let rich = catalog("rich");
    let fable = rich.iter().find(|m| m.id == "claude-fable-5").unwrap();
    assert_eq!(
        render_model(fable),
        json!({
            "context_length": 1_000_000,
            "supports_vision": true,
            "supports_reasoning": true,
            "supports_tools": true,
        })
    );
}

#[test]
fn a_model_that_published_nothing_gets_an_empty_entry() {
    let sparse = catalog("sparse");
    assert_eq!(render_model(&sparse[0]), json!({}));
}

#[test]
fn false_is_written_when_the_gateway_said_no() {
    let rich = catalog("rich");
    let legacy = rich.iter().find(|m| m.id == "legacy-chat-1").unwrap();
    assert_eq!(
        render_model(legacy),
        json!({"context_length": 32_000, "supports_vision": false, "supports_tools": false})
    );
    let agnes = rich
        .iter()
        .find(|m| m.id == "agnes-2-0-flash:free")
        .unwrap();
    let entry = render_model(agnes);
    assert_eq!(entry["supports_vision"], true);
    assert_eq!(entry["supports_reasoning"], false);
}

#[test]
fn every_listed_model_has_an_entry_under_its_provider() {
    let w = world("live", Some("glm-5-2"));
    let doc = merged(&launch(&w, &[]), "");
    // Under whichever provider carries the model's protocol.
    let mut models = serde_json::Map::new();
    for provider in ["kenari", "kenari-messages", "kenari-responses"] {
        if let Some(of) = doc["providers"][provider]["models"].as_object() {
            models.extend(of.clone());
        }
    }
    let preset = w.shared().models();
    assert!(preset.len() > 50);
    assert_eq!(models.len(), preset.len());
    for m in preset {
        assert!(models.contains_key(&m.id), "{}", m.id);
    }
    // An explicit preset still lists the chosen model.
    let mut w = world("live", Some("glm-5-2"));
    w.choices.preset = Preset::Ids(vec!["gpt-6-sol".into()]);
    let doc = merged(&launch(&w, &[]), "");
    let models = doc["providers"]["kenari"]["models"].as_object().unwrap();
    let mut ids: Vec<&String> = models.keys().collect();
    ids.sort();
    assert_eq!(ids, ["glm-5-2", "gpt-6-sol"]);
}

// --- guide ----------------------------------------------------------------------------------

#[test]
fn the_guide_shows_the_provider_block_with_the_gateways_url() {
    let w = world("rich", Some("claude-fable-5"));
    let text = Hermes.guide(&w.shared()).steps.join("\n");
    assert!(text.contains("api: https://kenari.id/v1"), "{text}");
    assert!(text.contains("key_env: KENARI_API_KEY"), "{text}");
    assert!(text.contains("supports_vision: true"), "{text}");
    // The model of a kenari session is chosen with `kenari run hermes --model`: after
    // the shorthand `kenari hermes`, every word belongs to Hermes.
    assert!(
        text.contains("`kenari run hermes --model claude-fable-5`"),
        "{text}"
    );
    assert!(text.contains(".env"), "{text}");
}

// --- snapshots --------------------------------------------------------------------------------

#[test]
fn snapshot_the_rich_catalog_with_an_effort() {
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("xhigh".into()));
    w.detection.version = Some("2026.9.24".parse().unwrap());
    insta::assert_json_snapshot!(launch(&w, &["-z", "hi"]));
}

#[test]
fn snapshot_the_sparse_catalog() {
    insta::assert_json_snapshot!(launch(&world("sparse", Some("glm-5-2")), &[]));
}

#[test]
fn snapshot_the_live_catalog_with_a_short_preset_and_a_stale_environment() {
    let mut w = world("live", Some("gpt-6-sol"))
        .env("HERMES_HOME", "/srv/hermes")
        .env("HERMES_INFERENCE_MODEL", "x/y");
    w.choices.preset = Preset::Ids(vec![
        "gpt-6-sol".into(),
        "glm-5-2".into(),
        "kimi-k2-6".into(),
        "agnes-2-0-flash:free".into(),
        "deepseek-v4-flash".into(),
    ]);
    insta::assert_json_snapshot!(launch(&w, &[]));
}

#[test]
fn snapshot_the_empty_catalog_is_an_error_not_a_plan() {
    let err = world("empty", Some("glm-5-2"))
        .launch(&Hermes, &[])
        .unwrap_err()
        .to_string();
    insta::assert_snapshot!(err);
}

#[test]
fn snapshot_a_model_that_needs_messages() {
    let mut w = World::new(vec![
        only("chatty", &[Protocol::OpenAiChat]),
        only("claude-only", &[Protocol::AnthropicMessages]),
    ]);
    w.choices.model = Some("claude-only".into());
    insta::assert_json_snapshot!(launch(&w, &[]));
}

// --- R80: a level Hermes does not read ---------------------------------------------

#[test]
fn an_explicit_level_hermes_ignores_is_refused_and_a_saved_one_is_left_out_with_a_warning() {
    // `parse_reasoning_effort` (hermes_constants.py) returns None for a bare string
    // outside its list, so the session would run at Hermes's own level without a word.
    let mut w = world("rich", Some("claude-fable-5"));
    w.choices.effort = Some(Effort("turbo".into()));
    w.choices.effort_explicit = true;
    let message = w
        .launch(&Hermes, &[])
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        message.contains("--effort turbo") && message.contains("Hermes Agent"),
        "{message}"
    );
    assert!(
        message.contains("minimal, low, medium, high, xhigh, max, ultra"),
        "{message}"
    );
    w.choices.effort_explicit = false;
    let plan = launch(&w, &[]);
    assert!(merged(&plan, "").get("agent").is_none());
    assert!(
        all_notice_text(&plan).contains("turbo"),
        "{:?}",
        plan.notices
    );
}

#[test]
fn every_level_hermes_reads_is_written() {
    for level in [
        "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "none",
    ] {
        let mut w = world("rich", Some("claude-fable-5"));
        w.choices.effort = Some(Effort(level.into()));
        w.choices.effort_explicit = true;
        let plan = w
            .launch(&Hermes, &[])
            .unwrap_or_else(|e| panic!("{level}: {e}"));
        assert_eq!(merged(&plan, "")["agent"]["reasoning_effort"], level);
    }
}

// --- R82: absent is not unread, and the bytes checked are the bytes Hermes parses ------

use kenari_plan::UnreadReason;

#[test]
fn a_dotenv_that_exists_and_was_not_read_refuses_the_launch() {
    for reason in [
        UnreadReason::TooLarge { limit: 1 << 20 },
        UnreadReason::PermissionDenied,
        UnreadReason::NotRegular,
        UnreadReason::NotUtf8,
        UnreadReason::Other("an input/output error".into()),
    ] {
        let p = FakeProbe::new()
            .with_binary("hermes")
            .with_unread_file("/home/u/.hermes/.env", reason.clone());
        let mut w = world("live", Some("glm-5-2"));
        w.detection = Hermes.detect(&p, Depth::Full);
        let message = refused(&w);
        assert!(
            message.contains("/home/u/.hermes/.env") && message.contains("could not be read"),
            "{reason:?}: {message}"
        );
    }
    // No file at all launches.
    let mut w = world("live", Some("glm-5-2"));
    w.detection = Hermes.detect(&FakeProbe::new().with_binary("hermes"), Depth::Full);
    assert!(w.launch(&Hermes, &[]).is_ok());
}

#[test]
fn a_reference_hidden_by_a_nul_byte_is_checked_as_hermes_parses_it() {
    // Hermes removes every NUL from the file before python-dotenv sees it
    // (`_sanitize_env_file_if_needed`), so this is `${KENARI_API_KEY}` to it.
    let text = "CARRIER_KEY=${KENARI_API_\0KEY}\n";
    let message = refused(&detected_world(text));
    assert!(
        message.contains("CARRIER_KEY") && message.contains("KENARI_API_KEY"),
        "{message}"
    );
    // The same, split in the name of the assignment that is removed: Hermes reads it as
    // `HERMES_MODEL`. R89: the plan's removal matches the name as Hermes reads it, so this
    // is no longer a refusal; the assignment is removed from the shadow's copy (see
    // `a_nul_spelled_assignment_of_a_dropped_name_is_removed_with_the_canonical_one`).
    assert!(detected_world("HERMES_\0MODEL=other\n")
        .launch(&Hermes, &[])
        .is_ok());
    // A byte order mark is not a hiding place: kenari's reader skips it as Hermes's does,
    // so the removal reaches the assignment and the launch goes on.
    assert!(detected_world("\u{feff}HERMES_MODEL=other\n")
        .launch(&Hermes, &[])
        .is_ok());
    // A NUL that hides nothing launches.
    assert!(detected_world("A=b\0c\n").launch(&Hermes, &[]).is_ok());
}

/// R89 (F5): a canonical assignment of a dropped name next to a NUL-spelled one. Hermes
/// removes the NULs and loads the second as the first, so the copy kenari hands it must
/// have neither; the plan's removal matches the names the way Hermes reads them.
#[test]
fn a_nul_spelled_assignment_of_a_dropped_name_is_removed_with_the_canonical_one() {
    let text = "HERMES_INFERENCE_MODEL=ordinary\nHERMES_INFERENCE_\0MODEL=other-model\nWORK_KEY=work-secret\n";
    let w = detected_world(text);
    let plan = w.launch(&Hermes, &[]).expect("not refused");
    let owned = crate::gwmodel::testing::merged(&plan, ".env", text);
    let loaded = hermes_loads(
        &[("KENARI_API_KEY", "kn-current")],
        &as_hermes_parses(&owned),
    );
    assert!(
        !loaded.contains_key("HERMES_INFERENCE_MODEL"),
        "the model override survived: {owned:?}"
    );
    assert_eq!(loaded["WORK_KEY"], "work-secret", "other lines are kept");
    // Only the NUL spelling, and a NUL in the middle of every dropped name.
    for name in [
        "HERMES_MODEL",
        "HERMES_INFERENCE_PROVIDER",
        "KENARI_API_KEY",
    ] {
        let (a, b) = name.split_at(3);
        let text = format!("{a}\0{b}=sneaky\nWORK_KEY=work-secret\n");
        let plan = detected_world(&text)
            .launch(&Hermes, &[])
            .expect("not refused");
        let owned = crate::gwmodel::testing::merged(&plan, ".env", &text);
        let loaded = hermes_loads(&[], &as_hermes_parses(&owned));
        assert!(!loaded.contains_key(name), "{name} survived: {owned:?}");
        assert_eq!(loaded["WORK_KEY"], "work-secret");
    }
}

fn with_op_env(text: &str) -> FakeProbe {
    probe_with_dotenv("OTHER=1\n").with_file("/home/u/.hermes/.op.env", text)
}

#[test]
fn op_env_is_scanned_like_the_dotenv_because_hermes_loads_it_too() {
    // Loaded with override=False when OP_SERVICE_ACCOUNT_TOKEN is not set
    // (`load_hermes_dotenv`), and linked into the shadow home as it is.
    let mut w = world("live", Some("glm-5-2"));
    w.detection = Hermes.detect(&with_op_env("CARRIER_KEY=${KENARI_API_KEY}\n"), Depth::Full);
    let message = refused(&w);
    assert!(
        message.contains("/home/u/.hermes/.op.env")
            && message.contains("CARRIER_KEY")
            && message.contains("KENARI_API_KEY"),
        "{message}"
    );
    // With NULs stripped, as for the dotenv.
    w.detection = Hermes.detect(&with_op_env("C=${HERMES_\0MODEL}\n"), Depth::Full);
    assert!(refused(&w).contains("HERMES_MODEL"));
    // A file with nothing to expand, or no file, launches.
    w.detection = Hermes.detect(&with_op_env("OP_SERVICE_ACCOUNT_TOKEN=x\n"), Depth::Full);
    assert!(w.launch(&Hermes, &[]).is_ok());
}

#[test]
fn an_op_env_that_exists_and_was_not_read_refuses_the_launch() {
    let p = probe_with_dotenv("OTHER=1\n")
        .with_unread_file("/home/u/.hermes/.op.env", UnreadReason::PermissionDenied);
    let mut w = world("live", Some("glm-5-2"));
    w.detection = Hermes.detect(&p, Depth::Full);
    let message = refused(&w);
    assert!(
        message.contains("/home/u/.hermes/.op.env") && message.contains("permission denied"),
        "{message}"
    );
}

// --- R84: Hermes saves its dotenv under its own lock, so the plan declares it --------

#[test]
fn the_plan_declares_hermess_own_lock_on_the_dotenv() {
    // `hermes_cli/config.py::_env_write_lock` holds a flock on `.env.lock` across the
    // read and the atomic replace of every `save_env_value`; a write-back that does not
    // take it can overwrite a variable Hermes saves in another terminal between kenari's
    // stamp check and its rename.
    let plan = launch(&world("live", Some("glm-5-2")), &[]);
    assert_eq!(
        plan.native_locks,
        [kenari_plan::NativeLock {
            shadow: kenari_plan::ShadowId("home"),
            rel: PathBuf::from(".env"),
            convention: kenari_plan::LockConvention::SiblingFlock { wait_ms: 15_000 },
        }]
    );
    assert!(plan.shadow_spec(plan.native_locks[0].shadow).is_some());
    let file = &plan.shadow_spec(plan.native_locks[0].shadow).unwrap().files;
    assert!(file
        .iter()
        .any(|f| f.rel.as_path() == std::path::Path::new(".env")));
}
