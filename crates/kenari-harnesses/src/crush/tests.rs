//! Crush: detection, the crushrc each catalog produces, the shell quoting of what the
//! gateway sends, and the shadow home and data isolation around it.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::{Effort, ModelSpec, Preset};
use kenari_plan::{Depth, EnvValue, Harness, LaunchCx, NoticeLevel, Strategy};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{all_notice_text, catalog, notice_texts, FakeProbe, World};

fn launch(w: &World) -> LaunchPlan {
    w.launch(&Crush, &[]).expect("a valid launch")
}

fn spec(value: Value) -> ModelSpec {
    let mut value = value;
    if value.get("endpoints").is_none() {
        value["endpoints"] = json!(["chat"]);
    }
    serde_json::from_value(value).expect("a model")
}

/// The commands appended to the user's crushrc.
fn rc(plan: &LaunchPlan) -> String {
    let files = &plan.shadows.first().expect("a shadow home").files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].rel, PathBuf::from("crushrc"));
    match &files[0].content {
        ShadowContent::ShellAppend { append } => append.clone(),
        other => panic!("{other:?}"),
    }
}

/// What the shell would make of one line: single quotes, double quotes and the `'\''`
/// idiom, nothing else (the module only ever writes those). `$` is kept as text so a test
/// can see an expansion that was left in.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut live = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                live = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    cur.push(q);
                }
            }
            '"' => {
                live = true;
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                    cur.push(q);
                }
            }
            '\\' => {
                live = true;
                cur.push(chars.next().expect("a character after a backslash"));
            }
            c if c.is_whitespace() => {
                if live {
                    out.push(std::mem::take(&mut cur));
                    live = false;
                }
            }
            c => {
                live = true;
                cur.push(c);
            }
        }
    }
    if live {
        out.push(cur);
    }
    out
}

fn lines(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(words)
        .collect()
}

fn flag<'a>(line: &'a [String], name: &str) -> Option<&'a str> {
    line.iter()
        .position(|w| w == name)
        .and_then(|i| line.get(i + 1))
        .map(String::as_str)
}

fn model_lines(text: &str) -> Vec<Vec<String>> {
    lines(text)
        .into_iter()
        .filter(|l| l[..2] == ["model", "add"])
        .collect()
}

fn view(plan: &LaunchPlan) -> Value {
    let shadow = plan.shadows.first().unwrap();
    json!({
        "program": plan.program,
        "args": plan.args,
        "env_set": plan.env_set,
        "env_remove": plan.env_remove,
        "temp_files": plan.temp_files,
        "shadow_real": shadow.real,
        "data_shadow": plan.shadow_spec(ShadowId("data")),
        "crushrc_appended": rc(plan).lines().collect::<Vec<_>>(),
        "notices": plan.notices,
    })
}

// --- detection and identity --------------------------------------------------------------

#[test]
fn the_module_identifies_itself() {
    let meta = Crush.meta();
    assert_eq!((meta.id, meta.name), ("crush", "Crush"));
    assert_eq!(meta.tier, kenari_plan::Tier::One);
    // Env for the stand-in, ShadowHome for the config directory and the data directory
    // (R68), the Router for the key (R90). No temp file any more, so no Overlay.
    assert_eq!(
        Crush.strategies(None),
        &[Strategy::Env, Strategy::ShadowHome, Strategy::Router]
    );
    assert!(Crush.strategies(None).iter().all(|s| s.is_launch()));
}

#[test]
fn detection_finds_the_binary_and_reads_the_version_out_of_its_banner() {
    let p = FakeProbe::new().with_binary("crush").with_output(
        "crush",
        "--version",
        "crush version v0.97.1\n",
    );
    let detection = Crush.detect(&p, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version.unwrap().to_string(), "0.97.1");
    assert!(Crush.detect(&p, Depth::Full).extra.is_null());
}

#[test]
fn detection_names_the_config_files_where_crush_looks_for_them() {
    let at = |p: &FakeProbe| Crush.detect(p, Depth::Quick).config_paths;
    assert_eq!(
        at(&FakeProbe::new()),
        [
            PathBuf::from("/home/u/.config/crush/crushrc"),
            PathBuf::from("/home/u/.config/crush/crush.json")
        ]
    );
    assert_eq!(
        at(&FakeProbe::new().with_env("XDG_CONFIG_HOME", "/x")),
        [
            PathBuf::from("/x/crush/crushrc"),
            PathBuf::from("/x/crush/crush.json")
        ]
    );
    // Crush's own variable wins, and it is the directory itself.
    assert_eq!(
        at(&FakeProbe::new()
            .with_env("XDG_CONFIG_HOME", "/x")
            .with_env("CRUSH_GLOBAL_CONFIG", "/mine")),
        [
            PathBuf::from("/mine/crushrc"),
            PathBuf::from("/mine/crush.json")
        ]
    );
}

#[test]
fn the_tested_range_has_an_upper_bound_below_the_next_minor() {
    let range = Crush.tested().unwrap();
    // M5-8: 0.98.1 passed the canary of 2026-10-10, so the range runs to its next minor.
    for ok in ["0.97.1", "0.97.9", "0.98.1", "0.98.9"] {
        assert!(range.matches(&ok.parse().unwrap()), "{ok}");
    }
    for bad in ["0.97.0", "0.99.0", "1.0.0"] {
        assert!(!range.matches(&bad.parse().unwrap()), "{bad}");
    }
}

#[test]
fn options_are_the_default_model_keys() {
    let keys: Vec<&str> = Crush.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model", "small_model", "preset", "effort"]);
    let mut table = std::collections::BTreeMap::new();
    table.insert("modle".to_string(), json!("x"));
    let err = Crush.validate_options(&table).unwrap_err().to_string();
    assert!(err.contains("unknown key \"harness.crush.modle\""), "{err}");
}

// --- the plan ----------------------------------------------------------------------------

#[test]
fn the_plan_moves_the_config_directory_and_leaves_the_data_directory_alone_without_a_pin() {
    let plan = launch(&World::new(catalog("rich")));
    assert_eq!(plan.shadows.len(), 1);
    let shadow = plan.shadows.first().unwrap();
    assert_eq!(shadow.id, ShadowId("home"));
    assert_eq!(shadow.real, PathBuf::from("/home/u/.config/crush"));
    let get = |name: &str| plan.env_set.iter().find(|(n, _)| n == name);
    assert_eq!(
        get("CRUSH_GLOBAL_CONFIG").map(|(_, v)| v),
        Some(&EnvValue::ShadowPath(ShadowId("home")))
    );
    // Nothing chooses a model, so nothing in the data file can override it: the real data
    // directory is used as it is, and Crush's own migrations write where they always do.
    assert!(get("CRUSH_GLOBAL_DATA").is_none());
    assert!(plan.temp_files.is_empty());
    assert!(plan.router.is_some());
}

#[test]
fn a_pinned_model_mirrors_the_data_directory_and_hides_only_the_two_model_picks() {
    for pins in [
        (Some("glm-5-2"), None),
        (None, Some("glm-5-2")),
        (Some("glm-5-2"), Some("gemini-3-7-flash")),
    ] {
        let mut w = World::new(catalog("live"));
        w.choices.model = pins.0.map(str::to_string);
        w.choices.small_model = pins.1.map(str::to_string);
        let plan = launch(&w);
        let ids: Vec<&str> = plan.shadows.iter().map(|s| s.id.0).collect();
        assert_eq!(ids, ["home", "data"], "{pins:?}");
        let data = plan.shadow_spec(ShadowId("data")).unwrap();
        assert_eq!(data.real, PathBuf::from("/home/u/.local/share/crush"));
        // One owned file, which keeps everything but the two picks and keeps what the
        // session saves: provider keys typed into a dialog, a refreshed login, a theme.
        assert_eq!(data.files.len(), 1);
        assert_eq!(data.files[0].rel, PathBuf::from("crush.json"));
        match &data.files[0].content {
            ShadowContent::MergeBack { format, edits } => {
                assert_eq!(*format, kenari_plan::Format::Json);
                assert_eq!(
                    edits,
                    &vec![
                        kenari_plan::Edit::Remove {
                            pointer: "/models/large".into()
                        },
                        kenari_plan::Edit::Remove {
                            pointer: "/models/small".into()
                        },
                    ]
                );
            }
            other => panic!("{other:?}"),
        }
        let get = |name: &str| plan.env_set.iter().find(|(n, _)| n == name).unwrap();
        assert_eq!(
            get("CRUSH_GLOBAL_DATA").1,
            EnvValue::ShadowPath(ShadowId("data"))
        );
        // The one-line temp-file workaround is gone.
        assert!(plan.temp_files.is_empty());
    }
}

#[test]
fn the_real_data_directory_follows_crushs_own_rules() {
    let real = |w: World| {
        let mut w = w;
        w.choices.model = Some("glm-5-2".into());
        launch(&w)
            .shadow_spec(ShadowId("data"))
            .unwrap()
            .real
            .clone()
    };
    let rich = || World::new(catalog("live"));
    assert_eq!(
        real(rich().env("XDG_DATA_HOME", "/xdg")),
        PathBuf::from("/xdg/crush")
    );
    // Crush's own variable names the directory itself and wins.
    assert_eq!(
        real(
            rich()
                .env("XDG_DATA_HOME", "/xdg")
                .env("CRUSH_GLOBAL_DATA", "/own/data")
        ),
        PathBuf::from("/own/data")
    );
    // Windows: %LOCALAPPDATA%\crush, else under the profile (pure, so it runs everywhere).
    let home = Path::new("/home/u");
    assert_eq!(
        data_dir(None, None, Some("/local"), home, true),
        PathBuf::from("/local/crush")
    );
    assert_eq!(
        data_dir(None, None, None, home, true),
        PathBuf::from("/home/u/AppData/Local/crush")
    );
    assert_eq!(
        data_dir(None, Some("/xdg"), Some("/local"), home, true),
        PathBuf::from("/xdg/crush")
    );
}

#[test]
fn the_real_config_directory_follows_crushs_own_rules() {
    let real = |w: World| launch(&w).shadows.remove(0).real;
    assert_eq!(
        real(World::new(catalog("rich")).env("XDG_CONFIG_HOME", "/xdg")),
        PathBuf::from("/xdg/crush")
    );
    assert_eq!(
        real(
            World::new(catalog("rich"))
                .env("XDG_CONFIG_HOME", "/xdg")
                .env("CRUSH_GLOBAL_CONFIG", "/own/crush")
        ),
        PathBuf::from("/own/crush")
    );
}

#[test]
fn the_stand_in_is_in_the_environment_by_name_and_the_script_only_refers_to_it() {
    let secret = "kn-0123456789abcdef0123456789abcdef";
    let w = World::new(catalog("live")).env("KENARI_API_KEY", secret);
    let plan = launch(&w);
    let keys: Vec<&str> = plan
        .env_set
        .iter()
        .filter(|(_, v)| *v == EnvValue::StandIn)
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(keys, [crate::testkit::TEST_KEY_ENV]);
    assert!(plan.env_set.iter().all(|(_, v)| *v != EnvValue::Key));
    let text = serde_json::to_string(&plan).unwrap();
    assert!(!text.contains(secret));
    assert_eq!(
        kenari_core::redact::redact(&text),
        text,
        "a key-shaped string"
    );
    let providers: Vec<Vec<String>> = lines(&rc(&plan))
        .into_iter()
        .filter(|l| l[..2] == ["provider", "add"])
        .collect();
    assert!(!providers.is_empty());
    for line in providers {
        assert_eq!(
            flag(&line, "--api-key"),
            Some(format!("${}", crate::testkit::TEST_KEY_ENV).as_str()),
            "{line:?}"
        );
    }
}

#[test]
fn the_users_arguments_pass_through_untouched() {
    let w = World::new(catalog("rich"));
    let plan = w
        .launch(&Crush, &["run", "-m", "other/x", "say hi"])
        .unwrap();
    let args: Vec<String> = crate::testkit::render_args(&plan);
    assert_eq!(args, ["run", "-m", "other/x", "say hi"]);
}

#[test]
fn client_server_mode_is_switched_off_because_the_server_would_not_see_kenari() {
    let w = World::new(catalog("rich")).env("CRUSH_CLIENT_SERVER", "1");
    let plan = launch(&w);
    assert_eq!(plan.env_remove, ["CRUSH_CLIENT_SERVER"]);
    assert!(all_notice_text(&plan).contains("CRUSH_CLIENT_SERVER is switched off"));
    let plan = launch(&World::new(catalog("rich")).env("CRUSH_CLIENT_SERVER", "0"));
    assert!(plan.env_remove.is_empty());
    assert!(launch(&World::new(catalog("rich"))).env_remove.is_empty());
}

#[test]
fn an_ambient_data_directory_is_used_and_not_called_replaced() {
    // Without a pin nothing touches it. With one it is the directory that is mirrored.
    let w = World::new(catalog("rich")).env("CRUSH_GLOBAL_DATA", "/mine");
    let plan = launch(&w);
    assert!(plan.env_set.iter().all(|(n, _)| n != "CRUSH_GLOBAL_DATA"));
    assert!(!all_notice_text(&plan).contains("CRUSH_GLOBAL_DATA"));
    let mut w = World::new(catalog("live")).env("CRUSH_GLOBAL_DATA", "/mine");
    w.choices.model = Some("glm-5-2".into());
    assert!(!all_notice_text(&launch(&w)).contains("CRUSH_GLOBAL_DATA"));
}

#[test]
fn a_session_pick_is_kept_so_the_notice_does_not_say_otherwise() {
    let plan = launch(&World::new(catalog("rich")));
    assert!(!all_notice_text(&plan).contains("not kept"));
}

// --- the crushrc -------------------------------------------------------------------------

#[test]
fn chat_models_go_to_an_openai_compat_provider_at_v1_and_claude_to_a_messages_one_at_the_root() {
    let plan = launch(&World::new(catalog("rich")));
    let all = lines(&rc(&plan));
    let providers: Vec<&Vec<String>> = all
        .iter()
        .filter(|l| l[..2] == ["provider", "add"])
        .collect();
    assert_eq!(providers.len(), 2);
    let chat = providers.iter().find(|l| l[2] == "kenari").unwrap();
    assert_eq!(flag(chat, "--type"), Some("openai-compat"));
    assert_eq!(flag(chat, "--base-url"), Some("{{kenari:router-url}}/v1"));
    assert_eq!(flag(chat, "--discover-models"), Some("false"));
    let messages = providers
        .iter()
        .find(|l| l[2] == "kenari-anthropic")
        .unwrap();
    assert_eq!(flag(messages, "--type"), Some("anthropic"));
    // The Anthropic client adds /v1/messages itself: a /v1 here is a 405 (docs, smoke).
    assert_eq!(flag(messages, "--base-url"), Some("{{kenari:router-url}}"));
    let models = model_lines(&rc(&plan));
    assert_eq!(models.len(), 2);
    assert_eq!(models[0][2], "kenari/agnes-2-0-flash:free");
    assert_eq!(models[1][2], "kenari-anthropic/claude-fable-5");
}

// R90: a staging gateway is the router's business; both providers point at the router.
#[test]
fn a_staging_gateway_is_the_routers_and_both_providers_point_at_the_router() {
    let mut w = World::new(catalog("rich"));
    w.gateway = Gateway::parse("http://127.0.0.1:4010", true).unwrap();
    let plan = launch(&w);
    let text = rc(&plan);
    // Quoted for the shell like any word with braces; the executor fills the address in
    // inside the quotes.
    assert!(text.contains("--base-url '{{kenari:router-url}}/v1'"));
    assert!(text.contains("--base-url '{{kenari:router-url}}' "));
    assert!(!text.contains("kenari.id") && !text.contains("/v1/v1"));
    assert!(!text.contains("127.0.0.1:4010"));
    assert_eq!(
        plan.router.as_ref().unwrap().kenari_base,
        "http://127.0.0.1:4010"
    );
}

#[test]
fn a_provider_is_only_added_when_it_has_a_model() {
    let mut w = World::new(catalog("rich"));
    w.choices.preset = Preset::Ids(vec!["agnes-2-0-flash:free".into()]);
    let text = rc(&launch(&w));
    assert!(text.contains("provider add kenari ") && !text.contains("kenari-anthropic"));
}

// R90 item 3: the router adds the attribution header, so no provider carries it.
#[test]
fn the_router_adds_attribution_so_no_provider_carries_an_extra_header() {
    let mut w = World::new(catalog("rich"));
    w.detection.version = Some("0.97.1".parse().unwrap());
    let plan = launch(&w);
    assert!(!rc(&plan).contains("--extra-header"));
    assert!(!rc(&plan).contains("X-Kenari-Client"));
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Crush
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    assert!(!rc(&plan).contains("X-Kenari-Client"));
}

#[test]
fn model_cells() {
    let one = |value: Value, wire| model_add(&spec(value), wire);
    let line = |text: String| words(text.trim());

    let rich = line(one(
        json!({
            "id": "m", "name": "A Model", "context": 400000, "max_output": 16384,
            "input": ["text", "image", "file"], "reasoning": {"supported": true, "efforts": ["low"]}
        }),
        Wire::Chat,
    ));
    assert_eq!(rich[..3], ["model", "add", "kenari/m"]);
    assert_eq!(flag(&rich, "--name"), Some("A Model"));
    assert_eq!(flag(&rich, "--context-window"), Some("400000"));
    assert_eq!(flag(&rich, "--default-max-tokens"), Some("16384"));
    assert_eq!(flag(&rich, "--can-reason"), Some("true"));
    assert_eq!(flag(&rich, "--supports-images"), Some("true"));

    // A text-only model says so; one with no input list says nothing.
    let text_only = line(one(json!({"id": "m", "input": ["text"]}), Wire::Chat));
    assert_eq!(flag(&text_only, "--supports-images"), Some("false"));
    let unknown = line(one(json!({"id": "m"}), Wire::Chat));
    for absent in ["--supports-images", "--can-reason", "--context-window"] {
        assert_eq!(flag(&unknown, absent), None, "{absent}");
    }
    // Documents alone are not images: Crush has no flag for them.
    let docs = line(one(
        json!({"id": "m", "input": ["text", "pdf", "file"]}),
        Wire::Chat,
    ));
    assert_eq!(flag(&docs, "--supports-images"), Some("false"));

    // Reasoning levels with no flag imply reasoning; an explicit false stays false.
    let levels = line(one(
        json!({"id": "m", "reasoning": {"efforts": ["low"]}}),
        Wire::Chat,
    ));
    assert_eq!(flag(&levels, "--can-reason"), Some("true"));
    let no = line(one(
        json!({"id": "m", "reasoning": {"supported": false}}),
        Wire::Chat,
    ));
    assert_eq!(flag(&no, "--can-reason"), Some("false"));
}

#[test]
fn the_per_request_token_default_is_capped_and_never_left_unset() {
    let cap = |value: Value, wire| {
        let line = words(model_add(&spec(value), wire).trim());
        flag(&line, "--default-max-tokens").map(str::to_string)
    };
    // Smaller than the cap: the model's own.
    assert_eq!(
        cap(json!({"id": "m", "max_output": 8192}), Wire::Chat).as_deref(),
        Some("8192")
    );
    // Larger: what a coding session asks for each turn.
    assert_eq!(
        cap(json!({"id": "m", "max_output": 128000}), Wire::Chat).as_deref(),
        Some("32000")
    );
    // Unknown: the cap, on both wires. Crush would send 0 (chat title requests) or 4096
    // (the Anthropic wire) for an unset one.
    assert_eq!(
        cap(json!({"id": "m"}), Wire::Chat).as_deref(),
        Some("32000")
    );
    assert_eq!(
        cap(json!({"id": "m"}), Wire::Messages).as_deref(),
        Some("32000")
    );
    // Never above the context.
    assert_eq!(
        cap(json!({"id": "m", "context": 8000}), Wire::Chat).as_deref(),
        Some("8000")
    );
    assert_eq!(
        cap(
            json!({"id": "m", "context": 8000, "max_output": 128000}),
            Wire::Messages
        )
        .as_deref(),
        Some("8000")
    );
}

#[test]
fn the_wire_follows_the_owner_and_the_protocols() {
    let order = [Protocol::OpenAiChat, Protocol::AnthropicMessages];
    let wire = |v: Value| crate::gwmodel::pick_protocol(&spec(v), &order).map(Wire::of);
    let all = json!(["anthropic-messages", "open-ai-chat", "open-ai-responses"]);
    assert_eq!(
        wire(json!({"id": "c", "owned_by": "anthropic", "protocols": all})),
        Some(Wire::Messages)
    );
    assert_eq!(
        wire(json!({"id": "g", "owned_by": "openai", "protocols": all})),
        Some(Wire::Chat)
    );
    assert_eq!(
        wire(json!({"id": "c", "owned_by": "anthropic", "protocols": ["open-ai-chat"]})),
        Some(Wire::Chat)
    );
    assert_eq!(
        wire(json!({"id": "m", "protocols": ["anthropic-messages"]})),
        Some(Wire::Messages)
    );
    // Published nothing: the catalog infers the protocols of a chat model, and Crush gets
    // Chat; a model with no chat endpoint, or whose list is empty, gets nothing (R62).
    let inferred = |mut m: ModelSpec| {
        m.protocols = kenari_core::catalog::infer_protocols(&m);
        m
    };
    assert_eq!(
        crate::gwmodel::pick_protocol(&inferred(spec(json!({"id": "x"}))), &order).map(Wire::of),
        Some(Wire::Chat)
    );
    assert_eq!(wire(json!({"id": "x"})), None);
    assert_eq!(wire(json!({"id": "x", "protocols": []})), None);
    assert_eq!(
        wire(json!({"id": "x", "endpoints": ["images"], "protocols": ["open-ai-chat"]})),
        None
    );
    // Crush's `openai` type picks Responses by model id, not by what the gateway offers.
    assert_eq!(
        wire(json!({"id": "r", "protocols": ["open-ai-responses"]})),
        None
    );
}

#[test]
fn a_model_that_speaks_only_responses_is_left_out_and_counted() {
    let mut w = World::new(catalog("empty"));
    w.catalog = vec![
        spec(json!({"id": "r1", "protocols": ["open-ai-responses"], "tool_call": true})),
        spec(json!({"id": "r2", "protocols": ["open-ai-responses"], "tool_call": true})),
        spec(json!({"id": "c", "protocols": ["open-ai-chat"], "tool_call": true})),
    ];
    let plan = launch(&w);
    let models = model_lines(&rc(&plan));
    assert_eq!(models.len(), 1);
    assert!(
        all_notice_text(&plan).contains(
            "2 Kenari models left out: r1, r2 offer no protocol Crush speaks (openai-chat or anthropic-messages)"
        ),
        "{}",
        all_notice_text(&plan)
    );
    // Picked by name, it is an error that says what to do.
    w.choices.model = Some("r1".into());
    let err = w.launch(&Crush, &[]).unwrap_err().to_string();
    assert!(
        err.contains("model `r1` cannot be used with Crush: it is served over openai-responses, and Crush speaks openai-chat or anthropic-messages"),
        "{err}"
    );
    assert!(err.contains("Choose another model: kenari models"), "{err}");
}

#[test]
fn nothing_usable_is_an_error_and_an_unknown_model_is_named() {
    let err = World::new(catalog("empty"))
        .launch(&Crush, &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("no model Crush can use"), "{err}");
    let mut w = World::new(catalog("rich"));
    w.choices.small_model = Some("nope".into());
    let err = w.launch(&Crush, &[]).unwrap_err().to_string();
    assert!(
        err.contains("small model `nope` is not in Kenari's catalog. Run: kenari models"),
        "{err}"
    );
}

#[test]
fn the_chosen_models_are_selected_under_the_provider_of_their_wire() {
    let mut w = World::new(catalog("rich"));
    w.choices.model = Some("claude-fable-5".into());
    w.choices.small_model = Some("agnes-2-0-flash:free".into());
    let plan = launch(&w);
    let all = lines(&rc(&plan));
    let large = all.iter().find(|l| l[..2] == ["model", "large"]).unwrap();
    let small = all.iter().find(|l| l[..2] == ["model", "small"]).unwrap();
    assert_eq!(large[2], "kenari-anthropic/claude-fable-5");
    assert_eq!(small[2], "kenari/agnes-2-0-flash:free");
    assert!(notice_texts(&plan, NoticeLevel::Info).is_empty());
}

#[test]
fn a_model_outside_the_preset_is_added_when_it_is_chosen() {
    let mut w = World::new(catalog("rich"));
    w.choices.model = Some("legacy-chat-1".into());
    let text = rc(&launch(&w));
    assert!(text.contains("model add kenari/legacy-chat-1 "));
    assert!(text.contains("model large kenari/legacy-chat-1"));
}

#[test]
fn without_a_chosen_model_crush_picks_and_the_person_hears_it() {
    let plan = launch(&World::new(catalog("rich")));
    assert!(!rc(&plan).contains("model large"));
    let info = notice_texts(&plan, NoticeLevel::Info);
    assert!(
        info.iter().any(|t| t.contains("no default model is set")),
        "{info:?}"
    );
}

#[test]
fn a_model_given_on_the_command_line_needs_no_note() {
    let w = World::new(catalog("rich"));
    for args in [
        vec!["run", "-m", "kenari/claude-fable-5", "hi"],
        vec!["--model", "kenari/claude-fable-5"],
        vec!["--model=kenari/claude-fable-5"],
    ] {
        let plan = w.launch(&Crush, &args).unwrap();
        assert!(
            notice_texts(&plan, NoticeLevel::Info).is_empty(),
            "{args:?}"
        );
    }
}

#[test]
fn an_effort_goes_through_provider_options_on_the_large_model_only() {
    let mut w = World::new(catalog("rich"));
    w.choices.effort = Some(Effort("high".into()));
    w.choices.model = Some("claude-fable-5".into());
    w.choices.small_model = Some("agnes-2-0-flash:free".into());
    let plan = launch(&w);
    let all = lines(&rc(&plan));
    let large = all.iter().find(|l| l[..2] == ["model", "large"]).unwrap();
    // The Messages wire calls it `effort`.
    assert_eq!(
        flag(large, "--provider-options"),
        Some(r#"{"effort":"high"}"#)
    );
    let small = all.iter().find(|l| l[..2] == ["model", "small"]).unwrap();
    assert_eq!(flag(small, "--provider-options"), None);
    assert!(notice_texts(&plan, NoticeLevel::Warning).is_empty());

    // The chat wire calls it `reasoning_effort`.
    let mut w = World::new(catalog("live"));
    w.choices.effort = Some(Effort("xhigh".into()));
    w.choices.model = Some("glm-5-2".into());
    let plan = launch(&w);
    let all = lines(&rc(&plan));
    let large = all.iter().find(|l| l[..2] == ["model", "large"]).unwrap();
    assert_eq!(
        flag(large, "--provider-options"),
        Some(r#"{"reasoning_effort":"xhigh"}"#)
    );
}

#[test]
fn an_effort_the_model_does_not_advertise_is_still_sent_and_the_person_is_warned() {
    let mut w = World::new(catalog("live"));
    w.choices.effort = Some(Effort("max".into()));
    w.choices.model = Some("glm-5-2".into()); // advertises high and xhigh
    let plan = launch(&w);
    assert!(rc(&plan).contains("reasoning_effort"));
    let warnings = notice_texts(&plan, NoticeLevel::Warning);
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("does not advertise max, only high, xhigh"),
        "{warnings:?}"
    );
}

#[test]
fn an_effort_on_a_model_with_no_levels_is_not_sent() {
    let mut w = World::new(catalog("empty"));
    w.catalog = vec![spec(json!({
        "id": "plain", "protocols": ["open-ai-chat"], "reasoning": {"supported": false, "efforts": []}
    }))];
    w.choices.effort = Some(Effort("high".into()));
    w.choices.model = Some("plain".into());
    let plan = launch(&w);
    assert!(!rc(&plan).contains("--provider-options"));
    assert!(all_notice_text(&plan).contains("plain advertises no reasoning levels"));
}

// --- what the gateway sends cannot become a command ---------------------------------------

#[test]
fn quoting_keeps_plain_words_plain_and_everything_else_one_word() {
    assert_eq!(sq("glm-5-2"), "glm-5-2");
    assert_eq!(sq("agnes-2-0-flash:free"), "agnes-2-0-flash:free");
    assert_eq!(sq("https://kenari.id/v1"), "https://kenari.id/v1");
    assert_eq!(sq("Claude Fable 5"), "'Claude Fable 5'");
    assert_eq!(sq("it's"), r"'it'\''s'");
    assert_eq!(sq(""), "''");
    assert_eq!(sq("-x"), "'-x'");
    assert_eq!(sq("a\nb\tc"), "'a b c'");
}

#[test]
fn a_hostile_model_name_stays_one_argument() {
    let evil = [
        "x'; touch /tmp/pwned; echo '",
        "$(touch /tmp/pwned)",
        "`touch /tmp/pwned`",
        "a\"; rm -rf ~; \"",
        "line one\nsource /etc/passwd",
        "--api-key attacker",
        "back\\slash $KENARI_API_KEY",
        "it's",
    ];
    for name in evil {
        let mut w = World::new(catalog("empty"));
        let mut model = spec(json!({"id": "m", "protocols": ["open-ai-chat"]}));
        model.name = Some(name.to_string());
        w.catalog = vec![model];
        let plan = launch(&w);
        let text = rc(&plan);
        // One command per line: a newline in a name did not start a second one.
        let commands: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(commands.len(), 2, "{name:?}: {commands:?}");
        let line = words(commands[1]);
        // The shell's own syntax is dropped from the name before it is quoted (R59), and a
        // control character is a space.
        let expected: String = name
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .filter(|c| !matches!(c, '$' | '`' | '\\'))
            .collect::<String>()
            .trim()
            .to_string();
        assert_eq!(flag(&line, "--name"), Some(expected.as_str()), "{name:?}");
        // And nothing else on the line moved.
        assert_eq!(line[..3], ["model", "add", "kenari/m"], "{name:?}");
        assert_eq!(line.len(), 7, "{name:?}: {line:?}");
        assert_eq!(line[5], "--default-max-tokens", "{name:?}");
    }
}

// --- snapshots ---------------------------------------------------------------------------

#[test]
fn snapshot_rich_catalog() {
    let mut w = World::new(catalog("rich"));
    w.detection.version = Some("0.97.1".parse().unwrap());
    insta::assert_json_snapshot!(view(&launch(&w)));
}

#[test]
fn snapshot_sparse_catalog() {
    let mut w = World::new(catalog("sparse"));
    w.choices.preset = Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    insta::assert_json_snapshot!(view(&launch(&w)));
}

#[test]
fn snapshot_live_catalog_with_chosen_models_and_an_effort() {
    let mut w = World::new(catalog("live"));
    w.detection.version = Some("0.97.1".parse().unwrap());
    w.choices.model = Some("claude-sonnet-5-5".into());
    w.choices.small_model = Some("gemini-3-7-flash".into());
    w.choices.effort = Some(Effort("high".into()));
    w.env.insert("XDG_CONFIG_HOME".into(), "/home/u/cfg".into());
    insta::assert_json_snapshot!(view(&launch(&w)));
}

#[test]
fn snapshot_a_staging_gateway_with_attribution_off() {
    let mut w = World::new(catalog("rich"));
    w.gateway = Gateway::parse("http://127.0.0.1:4010", true).unwrap();
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = Crush
        .launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    insta::assert_json_snapshot!(view(&plan));
}
