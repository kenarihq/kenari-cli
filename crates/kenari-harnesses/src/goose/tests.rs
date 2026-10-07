//! Plan snapshots over the shared catalog fixtures, unit tests for the `ModelSpec`
//! renderer and the config-directory modes, and the key rules. Every behaviour named
//! here except the Windows mode was also run against the real binary
//! (`docs/smoke/goose.md`).

use std::path::PathBuf;

use kenari_core::{Effort, Preset};
use kenari_plan::{Depth, Harness, LaunchCx, Program};
use serde_json::{json, Value};

use super::*;
use crate::gwmodel::testing::{assert_key_discipline, view};
use crate::testkit::{all_notice_text, catalog, FakeProbe, World};

fn specs(values: Vec<Value>) -> Vec<ModelSpec> {
    kenari_core::catalog::parse_models_response(&json!({ "data": values })).expect("a catalog")
}

fn spec(value: Value) -> ModelSpec {
    specs(vec![value]).remove(0)
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Goose, args).expect("a valid launch")
}

/// The same launch as it would run on Windows.
fn launch_on(os: Os, w: &World) -> LaunchPlan {
    Goose
        .launch(&LaunchCx {
            shared: SharedCx { os, ..w.shared() },
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .expect("a valid launch")
}

fn with_model(catalog_name: &str, id: &str) -> World {
    let mut w = World::new(catalog(catalog_name));
    w.choices.model = Some(id.into());
    w
}

/// The owned provider files by file name, parsed.
fn files(plan: &LaunchPlan) -> Vec<(String, Value)> {
    plan.shadows
        .first()
        .expect("a shadow home")
        .files
        .iter()
        .map(|f| {
            let ShadowContent::Replace { contents } = &f.content else {
                panic!("an owned file is written whole")
            };
            (
                f.rel.to_string_lossy().replace('\\', "/"),
                serde_json::from_str(contents).unwrap(),
            )
        })
        .collect()
}

fn env_of<'a>(plan: &'a LaunchPlan, name: &str) -> Option<&'a EnvValue> {
    plan.env_set.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

fn gateway() -> Gateway {
    Gateway::default_gateway()
}

fn headers() -> Vec<(String, String)> {
    vec![("X-Kenari-Client".into(), "kenari/0.1.0 goose/1.53.0".into())]
}

// ---- where the config lives ----

fn mode(os: Os, env: &[(&str, &str)]) -> Mode {
    let env: std::collections::BTreeMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Mode::of(os, Path::new("/home/u"), &|name| env.get(name).cloned())
}

#[test]
fn on_linux_and_macos_only_the_config_directory_is_moved() {
    for os in [Os::Linux, Os::MacOs] {
        let m = mode(os, &[]);
        assert_eq!(
            m,
            Mode::XdgConfig {
                real: PathBuf::from("/home/u/.config")
            }
        );
        assert_eq!(m.env_name(), "XDG_CONFIG_HOME");
        assert_eq!(m.config_dir(), PathBuf::from("/home/u/.config/goose"));
        let m = mode(os, &[("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(m.real(), Path::new("/xdg"));
        assert_eq!(m.config_dir(), PathBuf::from("/xdg/goose"));
    }
}

#[test]
fn a_relative_directory_variable_is_ignored_as_goose_does() {
    let m = mode(
        Os::Linux,
        &[
            ("XDG_CONFIG_HOME", "rel/xdg"),
            ("GOOSE_PATH_ROOT", "rel/root"),
        ],
    );
    assert_eq!(m.real(), Path::new("/home/u/.config"));
    assert!(matches!(m, Mode::XdgConfig { .. }));
}

#[test]
fn a_users_goose_path_root_is_mirrored_whole_on_every_os() {
    for os in [Os::Linux, Os::MacOs, Os::Windows] {
        let m = mode(
            os,
            &[
                ("GOOSE_PATH_ROOT", "/data/goose"),
                ("XDG_CONFIG_HOME", "/xdg"),
            ],
        );
        assert_eq!(
            m,
            Mode::PathRoot {
                real: PathBuf::from("/data/goose")
            }
        );
        assert_eq!(m.env_name(), "GOOSE_PATH_ROOT");
        assert_eq!(m.config_dir(), PathBuf::from("/data/goose/config"));
    }
}

#[test]
fn on_windows_goose_is_moved_as_a_whole_under_appdata() {
    let m = mode(Os::Windows, &[("APPDATA", "/win/AppData/Roaming")]);
    assert_eq!(
        m,
        Mode::PathRoot {
            real: PathBuf::from("/win/AppData/Roaming/Block/goose")
        }
    );
    // Without APPDATA the conventional location under the home directory is used.
    let m = mode(Os::Windows, &[]);
    assert_eq!(m.real(), Path::new("/home/u/AppData/Roaming/Block/goose"));
}

// ---- detection ----

#[test]
fn detection_finds_the_binary_the_version_and_the_config_file() {
    let bare = FakeProbe::new();
    let detection = Goose.detect(&bare, Depth::Full);
    assert!(!detection.installed);
    assert_eq!(
        detection.config_paths,
        vec![PathBuf::from("/home/u/.config/goose/config.yaml")]
    );
    let moved = FakeProbe::new().with_env("GOOSE_PATH_ROOT", "/data/goose");
    assert_eq!(
        Goose.detect(&moved, Depth::Quick).config_paths,
        vec![PathBuf::from("/data/goose/config/config.yaml")]
    );

    // `goose --version` prints a leading space.
    let found =
        FakeProbe::new()
            .with_binary("goose")
            .with_output("goose", "--version", " 1.53.0\n");
    for depth in [Depth::Quick, Depth::Full] {
        let detection = Goose.detect(&found, depth);
        assert!(detection.installed && detection.extra.is_null());
        assert_eq!(detection.version.unwrap().to_string(), "1.53.0");
    }
    assert!(!found.asked.borrow().iter().any(|q| q.starts_with("read ")));
}

#[test]
fn the_tested_range_is_the_release_the_module_ran_against_and_stops_below_the_next_minor() {
    let range = Goose.tested().expect("a range");
    assert!(range.matches(&"1.53.0".parse().unwrap()));
    assert!(range.matches(&"1.53.9".parse().unwrap()));
    assert!(!range.matches(&"1.54.0".parse().unwrap()));
    assert!(!range.matches(&"1.52.9".parse().unwrap()));
    // Env for the key and the provider variables, ShadowHome for the config (R68).
    assert_eq!(
        Goose.strategies(None),
        [Strategy::Env, Strategy::ShadowHome]
    );
}

// ---- the plan ----

#[test]
fn the_plan_adds_an_owned_provider_file_to_a_mirror_of_the_config_directory() {
    let w = with_model("live", "glm-5-2");
    let plan = launch(&w, &["session", "--name", "x"]);
    assert_eq!(plan.program, Program::Name("goose"));
    // Arguments are the user's, untouched: no `--provider` flag is needed.
    assert_eq!(
        crate::testkit::render_args(&plan),
        ["session", "--name", "x"]
    );
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(shadow.real, PathBuf::from("/home/u/.config"));
    let files = files(&plan);
    // The live catalog has Anthropic's models, which get their own provider.
    assert_eq!(files.len(), 2);
    assert_eq!(
        env_of(&plan, "XDG_CONFIG_HOME"),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    assert!(env_of(&plan, "GOOSE_PATH_ROOT").is_none());
    assert_eq!(
        env_of(&plan, "GOOSE_PROVIDER"),
        Some(&EnvValue::Lit("kenari".into()))
    );
    assert_eq!(
        env_of(&plan, "GOOSE_MODEL"),
        Some(&EnvValue::Lit("glm-5-2".into()))
    );
    assert!(plan.temp_files.is_empty() && plan.router.is_none());
    assert_key_discipline(&plan);
}

#[test]
fn the_owned_file_sits_where_goose_looks_for_custom_providers() {
    let plan = launch(&with_model("rich", "agnes-2-0-flash:free"), &[]);
    let names: Vec<String> = files(&plan).into_iter().map(|(n, _)| n).collect();
    assert_eq!(
        names,
        [
            "goose/custom_providers/kenari.json",
            "goose/custom_providers/kenari-messages.json"
        ]
    );
    // With the user's own GOOSE_PATH_ROOT the directory is `config/`, and that root is
    // what is mirrored and handed back.
    let w = with_model("rich", "agnes-2-0-flash:free").env("GOOSE_PATH_ROOT", "/data/goose");
    let plan = launch(&w, &[]);
    let names: Vec<String> = files(&plan).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names[0], "config/custom_providers/kenari.json");
    assert_eq!(
        plan.shadows.first().unwrap().real,
        PathBuf::from("/data/goose")
    );
    assert_eq!(
        env_of(&plan, "GOOSE_PATH_ROOT"),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    assert!(env_of(&plan, "XDG_CONFIG_HOME").is_none());
    // Both reach the user's own settings of the same variable only through the mirror,
    // so neither is reported as ignored.
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);
}

#[test]
fn an_anthropic_default_starts_on_the_messages_provider() {
    let plan = launch(&with_model("rich", "claude-fable-5"), &[]);
    assert_eq!(
        env_of(&plan, "GOOSE_PROVIDER"),
        Some(&EnvValue::Lit("kenari-messages".into()))
    );
    let files = files(&plan);
    let messages = &files
        .iter()
        .find(|(n, _)| n.ends_with("kenari-messages.json"))
        .unwrap()
        .1;
    let ids: Vec<&str> = messages["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["claude-fable-5"]);
    let chat = &files
        .iter()
        .find(|(n, _)| n.ends_with("/kenari.json"))
        .unwrap()
        .1;
    // A model is in one provider only.
    assert!(!chat["models"].to_string().contains("claude-fable-5"));
}

#[test]
fn a_provider_with_no_models_is_not_written() {
    let mut w = World::new(specs(vec![json!({"id": "g", "endpoints": ["chat"]})]));
    w.choices.model = Some("g".into());
    let files = files(&launch(&w, &[]));
    assert_eq!(files.len(), 1);
    assert!(files[0].0.ends_with("/kenari.json"));
}

#[test]
fn responses_only_models_are_left_out_with_a_note_and_refused_as_the_default() {
    let w = World::new(specs(vec![
        json!({"id": "g", "endpoints": ["chat"], "protocols": ["openai-chat"]}),
        json!({"id": "r", "endpoints": ["chat"], "protocols": ["openai-responses"]}),
    ]));
    let plan = launch(&w, &[]);
    let listed = files(&plan)[0].1["models"].to_string();
    assert!(
        listed.contains("\"g\"") && !listed.contains("\"r\""),
        "{listed}"
    );
    assert!(
        all_notice_text(&plan).contains(
            "1 Kenari model left out: r offers no protocol Goose speaks (openai-chat or anthropic-messages)"
        ),
        "{}",
        all_notice_text(&plan)
    );

    let mut w = w;
    w.choices.model = Some("r".into());
    let err = w.launch(&Goose, &[]).unwrap_err().to_string();
    assert!(
        err.contains("model `r` cannot be used with Goose: it is served over openai-responses, and Goose speaks openai-chat or anthropic-messages"),
        "{err}"
    );
}

#[test]
fn without_a_chosen_model_the_first_one_starts_with_a_note() {
    let plan = launch(&World::new(catalog("rich")), &[]);
    assert_eq!(
        env_of(&plan, "GOOSE_MODEL"),
        Some(&EnvValue::Lit("claude-fable-5".into()))
    );
    assert!(all_notice_text(&plan).contains("starting goose on kenari/claude-fable-5"));
    let err = World::new(catalog("bare"))
        .launch(&Goose, &[])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("no Kenari model is available for Goose"),
        "{err}"
    );
    let err = with_model("rich", "nope")
        .launch(&Goose, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("not in Kenari's catalog"), "{err}");
}

#[test]
fn the_users_provider_and_model_variables_are_reported_as_replaced() {
    let w = with_model("rich", "claude-fable-5")
        .env("GOOSE_PROVIDER", "openai")
        .env("GOOSE_MODEL", "gpt-x");
    let notes = all_notice_text(&launch(&w, &[]));
    assert!(
        notes.contains("ignoring GOOSE_PROVIDER and GOOSE_MODEL from your environment"),
        "{notes}"
    );
}

#[test]
fn effort_becomes_goose_thinking_effort_and_an_unknown_level_is_dropped_with_a_warning() {
    let mut w = with_model("rich", "claude-fable-5");
    w.choices.effort = Some(Effort("high".into()));
    let plan = launch(&w, &[]);
    assert_eq!(
        env_of(&plan, "GOOSE_THINKING_EFFORT"),
        Some(&EnvValue::Lit("high".into()))
    );
    assert!(plan.notices.is_empty());

    // Goose has no `xhigh`: dropped, said, nothing set.
    w.choices.effort = Some(Effort("xhigh".into()));
    let plan = launch(&w, &[]);
    assert!(env_of(&plan, "GOOSE_THINKING_EFFORT").is_none());
    assert!(all_notice_text(&plan).contains("ignoring effort \"xhigh\": goose accepts off, low"));

    // A level Goose has and the model's list lacks is sent and said.
    let mut w = with_model("rich", "claude-fable-5");
    w.choices.effort = Some(Effort("off".into()));
    let plan = launch(&w, &[]);
    assert_eq!(
        env_of(&plan, "GOOSE_THINKING_EFFORT"),
        Some(&EnvValue::Lit("off".into()))
    );
    assert!(all_notice_text(&plan).contains("does not advertise off, only low, medium"));
    w.env.insert("GOOSE_THINKING_EFFORT".into(), "max".into());
    assert!(all_notice_text(&launch(&w, &[])).contains("ignoring GOOSE_THINKING_EFFORT"));

    // A model that does not reason is sent no level, and the warning names it (R62).
    let mut w = with_model("rich", "agnes-2-0-flash:free");
    w.choices.effort = Some(Effort("low".into()));
    let plan = launch(&w, &[]);
    assert!(env_of(&plan, "GOOSE_THINKING_EFFORT").is_none());
    assert!(
        all_notice_text(&plan).contains(
            "agnes-2-0-flash:free advertises no reasoning levels, so effort \"low\" is not sent."
        ),
        "{}",
        all_notice_text(&plan)
    );
}

#[test]
fn on_windows_the_whole_goose_directory_moves_and_the_agents_directory_is_said_to_be_hidden() {
    let w = with_model("rich", "agnes-2-0-flash:free").env("APPDATA", "/win/AppData/Roaming");
    let plan = launch_on(Os::Windows, &w);
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(
        shadow.real,
        PathBuf::from("/win/AppData/Roaming/Block/goose")
    );
    assert_eq!(
        env_of(&plan, "GOOSE_PATH_ROOT"),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    assert!(all_notice_text(&plan).contains("skills and plugins under ~/.agents are not visible"));
    assert_key_discipline(&plan);
    // A user's own GOOSE_PATH_ROOT already contains `.agents`, so nothing is hidden.
    let w = w.env("GOOSE_PATH_ROOT", "/data/goose");
    let plan = launch_on(Os::Windows, &w);
    assert!(!all_notice_text(&plan).contains(".agents"));
}

// ---- the renderer, cell by cell ----

#[test]
fn the_openai_engine_gets_the_v1_base_the_anthropic_engine_the_root() {
    let m = spec(json!({"id": "m"}));
    let chat = render_provider(
        &gateway(),
        "kenari",
        "Kenari",
        Protocol::OpenAiChat,
        &[&m],
        &[],
    );
    assert_eq!(chat["engine"], "openai");
    assert_eq!(chat["base_url"], "https://kenari.id/v1");
    let messages = render_provider(
        &gateway(),
        "kenari-messages",
        "Kenari (Messages)",
        Protocol::AnthropicMessages,
        &[&m],
        &[],
    );
    assert_eq!(messages["engine"], "anthropic");
    assert_eq!(messages["base_url"], "https://kenari.id");
    let local = Gateway::parse("http://127.0.0.1:8123", true).unwrap();
    let v = render_provider(&local, "kenari", "Kenari", Protocol::OpenAiChat, &[&m], &[]);
    assert_eq!(v["base_url"], "http://127.0.0.1:8123/v1");
}

#[test]
fn the_provider_names_the_key_by_reference_and_lists_exactly_its_models() {
    let a = spec(json!({"id": "a"}));
    let b = spec(json!({"id": "b"}));
    let v = render_provider(
        &gateway(),
        "kenari",
        "Kenari",
        Protocol::OpenAiChat,
        &[&a, &b],
        &headers(),
    );
    assert_eq!(v["name"], "kenari");
    assert_eq!(v["display_name"], "Kenari");
    assert_eq!(v["api_key_env"], "KENARI_API_KEY");
    assert_eq!(v["requires_auth"], true);
    // Goose would add every model the gateway serves otherwise, image and video included.
    assert_eq!(v["dynamic_models"], false);
    assert_eq!(
        v["headers"],
        json!({"X-Kenari-Client": "kenari/0.1.0 goose/1.53.0"})
    );
    assert_eq!(v["models"].as_array().unwrap().len(), 2);
    let off = render_provider(
        &gateway(),
        "kenari",
        "Kenari",
        Protocol::OpenAiChat,
        &[&a],
        &[],
    );
    assert!(off.get("headers").is_none());
}

#[test]
fn context_and_reasoning_are_written_when_known() {
    let v = render_model(&spec(
        json!({"id": "m", "context_length": 200000, "reasoning": true}),
    ));
    assert_eq!(
        v,
        json!({"name": "m", "context_limit": 200000, "reasoning": true})
    );
    // Levels without the flag still mean the model reasons.
    let v = render_model(&spec(json!({"id": "m", "reasoning_options": ["low"]})));
    assert_eq!(v["reasoning"], true);
    // Not published, flagged off (whatever else it says), or published empty: Goose's
    // default (off).
    for m in [
        json!({"id": "m"}),
        json!({"id": "m", "reasoning": false, "reasoning_options": ["low"]}),
        json!({"id": "m", "reasoning_options": []}),
    ] {
        assert!(
            render_model(&spec(m.clone())).get("reasoning").is_none(),
            "{m}"
        );
    }
}

#[test]
fn nothing_goose_has_no_field_for_is_written() {
    // Images, output limit, tools and documents have no place in Goose's model entry.
    let m = spec(json!({
        "id": "m", "max_output_tokens": 64000, "tool_call": true,
        "modalities": {"input": ["text", "image", "file"]},
    }));
    let v = render_model(&m);
    assert_eq!(v, json!({"name": "m"}));
}

// ---- options and guide ----

#[test]
fn the_options_are_the_ones_the_plan_reads() {
    let keys: Vec<&str> = Goose.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model", "preset", "effort"]);
}

#[test]
fn the_guide_documents_the_env_only_fallback_and_the_owned_file() {
    let w = World::new(catalog("rich"));
    let guide = Goose.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("GOOSE_PROVIDER=openai GOOSE_MODEL=<id> OPENAI_BASE_URL=https://kenari.id/v1 OPENAI_API_KEY=\"$KENARI_API_KEY\" goose session"),
        "{text}"
    );
    assert!(text.contains("custom_providers/kenari.json"));
    assert!(text.contains("\"base_url\": \"https://kenari.id/v1\""));
    assert!(!text.contains("kn-"));
    assert!(!guide.links.is_empty());
}

// ---- snapshots ----

#[test]
fn snapshot_rich_catalog_with_a_messages_default() {
    let w = with_model("rich", "claude-fable-5");
    insta::assert_json_snapshot!(view(&launch(&w, &["session"])));
}

#[test]
fn snapshot_rich_catalog_on_a_users_goose_path_root() {
    let w = with_model("rich", "agnes-2-0-flash:free").env("GOOSE_PATH_ROOT", "/data/goose");
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_sparse_catalog_listed_by_id() {
    let mut w = with_model("sparse", "glm-5-2");
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_live_catalog_with_an_effort_and_a_local_gateway() {
    let mut w = with_model("live", "claude-sonnet-5");
    w.choices.effort = Some(Effort("high".into()));
    w.gateway = Gateway::parse("http://127.0.0.1:8123", true).unwrap();
    w.detection.version = Some("1.53.0".parse().unwrap());
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_windows() {
    let w = with_model("rich", "agnes-2-0-flash:free").env("APPDATA", "/win/AppData/Roaming");
    insta::assert_json_snapshot!(view(&launch_on(Os::Windows, &w)));
}

#[test]
fn every_catalog_keeps_the_key_discipline() {
    for name in ["rich", "sparse", "live"] {
        let mut w = World::new(catalog(name));
        if name == "sparse" {
            w.choices.preset = Preset::Ids(vec!["glm-5-2".into()]);
        }
        assert_key_discipline(&launch(&w, &["session"]));
    }
}
