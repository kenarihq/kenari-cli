//! Zed: detection, the plan over the catalog fixtures, setup then remove on canary HOMEs,
//! sync and drift, and the key rules (docs/m4-platform.md, section 6). Zed holds a key only in
//! its keychain or in an environment variable it reads, so the only placement is a paste and
//! no test here may find a key in any file.

use std::path::PathBuf;

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement, KEY_PLACEHOLDER};
use serde_json::Value;

use super::*;
use crate::persist_testkit::{assert_no_kenari_key_in_fixtures, canary, shown, world, KEY};
use crate::testkit::{catalog, FakeProbe, World};

const SETTINGS: &str = ".config/zed/settings.json";

fn plan_for(c: &Canary, name: &str) -> InstallPlan {
    world(c, name).install(&Zed, KeyPlacement::Paste).unwrap()
}

fn settings(c: &Canary) -> Value {
    kenari_edit::parse(Format::Jsonc, &c.read(SETTINGS)).expect("Zed's settings parse")
}

// ---- detection ----

#[test]
fn detect_finds_the_binary_reads_the_version_and_names_the_settings_file() {
    let probe = FakeProbe::new().with_binary("zed").with_output(
        "zed",
        "--version",
        "Zed 1.23.2 - /usr/lib/zed.app\n",
    );
    let found = Zed.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.binary, Some(PathBuf::from("/usr/bin/zed")));
    assert_eq!(
        found.version.map(|v| v.to_string()).as_deref(),
        Some("1.23.2")
    );
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.config/zed/settings.json")]
    );
    // Distributions name the program differently.
    for name in ["zeditor", "zed-editor"] {
        assert!(
            Zed.detect(&FakeProbe::new().with_binary(name), Depth::Quick)
                .installed
        );
    }
}

#[test]
fn an_editor_with_no_binary_on_path_is_installed_when_it_has_settings() {
    let probe = FakeProbe::new().with_file("/home/u/.config/zed/settings.json", "{}");
    let found = Zed.detect(&probe, Depth::Quick);
    assert!(found.installed && found.binary.is_none() && found.version.is_none());
    let absent = Zed.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!absent.installed && absent.binary.is_none());
}

#[test]
fn the_settings_file_follows_the_xdg_variables_on_linux() {
    let at = |vars: &[(&str, &str)]| {
        let mut probe = FakeProbe::new();
        for (k, v) in vars {
            probe = probe.with_env(k, v);
        }
        Zed.detect(&probe, Depth::Quick).config_paths[0].clone()
    };
    assert_eq!(
        at(&[("XDG_CONFIG_HOME", "/data/cfg")]),
        PathBuf::from("/data/cfg/zed/settings.json")
    );
    assert_eq!(
        at(&[
            ("FLATPAK_XDG_CONFIG_HOME", "/flat"),
            ("XDG_CONFIG_HOME", "/data/cfg")
        ]),
        PathBuf::from("/flat/zed/settings.json")
    );
    assert_eq!(
        at(&[("XDG_CONFIG_HOME", "relative/dir")]),
        PathBuf::from("/home/u/.config/zed/settings.json"),
        "a relative XDG directory is ignored, as the XDG spec says"
    );
    // The other systems, from the same function.
    let home = std::path::Path::new("/Users/u");
    assert_eq!(
        settings_path(Os::MacOs, home, |_| None),
        PathBuf::from("/Users/u/.config/zed/settings.json")
    );
    assert_eq!(
        settings_path(Os::Windows, std::path::Path::new("C:\\Users\\u"), |n| {
            (n == "APPDATA").then(|| "C:\\Users\\u\\AppData\\Roaming".to_string())
        }),
        PathBuf::from("C:\\Users\\u\\AppData\\Roaming")
            .join("Zed")
            .join("settings.json")
    );
}

#[test]
fn zed_is_persistent_only_and_the_key_is_pasted() {
    assert!(Zed.can_persist() && !Zed.can_launch());
    assert_eq!(Zed.strategies(None), &[Strategy::PatchedFile]);
    assert_eq!(Zed.key_placements(), &[KeyPlacement::Paste]);
    assert_eq!(Zed.meta().kind, Kind::App);
    let tested = Zed.tested().unwrap();
    assert!(tested.matches(&"1.23.2".parse().unwrap()));
    assert!(!tested.matches(&"1.24.0".parse().unwrap()));
    assert!(World::new(Vec::new()).launch(&Zed, &[]).is_err());
}

// ---- the plan ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty", "live"] {
        let c = Canary::empty();
        insta::assert_snapshot!(format!("paste_{name}"), shown(&plan_for(&c, name), &c.home));
    }
}

#[test]
fn the_only_delivery_is_a_paste_and_no_file_holds_a_key_or_names_a_variable() {
    let c = Canary::empty();
    let plan = plan_for(&c, "live");
    let KeyDelivery::Paste { into } = plan.delivery() else {
        panic!("a paste");
    };
    assert!(
        into.contains("kenari-zed") && into.contains("kenari-zed-messages"),
        "{into}"
    );
    assert!(plan.secret_copies.is_empty() && plan.env_key.is_none());
    let text = serde_json::to_string(&plan).unwrap();
    assert!(
        !text.contains(KEY_PLACEHOLDER) && !text.contains("API_KEY"),
        "{text}"
    );
    assert!(plan
        .ops
        .iter()
        .any(|op| matches!(op, Op::Instruct { steps } if steps[0].starts_with("Paste the Kenari key into: "))));
}

#[test]
fn a_placement_zed_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    assert!(w.install(&Zed, KeyPlacement::Literal).is_err());
    assert!(w
        .install(&Zed, KeyPlacement::Env("KENARI_ZED_API_KEY"))
        .is_err());
}

#[test]
fn the_providers_are_named_so_that_their_variable_is_not_the_login_keys() {
    // Zed reads <ID>_API_KEY, upper snake case, before its keychain (use-api-access.md; the
    // derivation is `format!("{id}_API_KEY").to_case(Case::UpperSnake)`). `kenari` would
    // read KENARI_API_KEY, which a shell that exports the login key already sets.
    for id in [OPENAI_ID, MESSAGES_ID] {
        let variable = format!("{}_API_KEY", id.replace('-', "_").to_uppercase());
        assert_ne!(variable, "KENARI_API_KEY");
        assert!(variable.starts_with("KENARI_ZED_"), "{variable}");
    }
}

#[test]
fn the_settings_get_one_merge_per_provider_and_the_urls_are_the_ones_zed_completes() {
    let c = Canary::empty();
    let plan = plan_for(&c, "live");
    let Some(Op::Patch {
        path,
        format,
        edits,
        create_if_missing,
        ..
    }) = plan.ops.first()
    else {
        panic!("a patch first");
    };
    assert_eq!(path, &c.home.join(SETTINGS));
    assert_eq!(*format, Format::Jsonc);
    assert!(*create_if_missing);
    let merged: Vec<(&str, &Value)> = edits
        .iter()
        .map(|e| match e {
            Edit::Merge { pointer, value } => (pointer.as_str(), value),
            other => panic!("a merge expected: {other:?}"),
        })
        .collect();
    assert_eq!(merged[0].0, "/language_models/openai_compatible/kenari-zed");
    assert_eq!(merged[0].1["api_url"], "https://kenari.id/v1");
    assert_eq!(
        merged[1].0,
        "/language_models/anthropic_compatible/kenari-zed-messages"
    );
    assert_eq!(merged[1].1["api_url"], "https://kenari.id");
    assert_eq!(merged.len(), 2);
    for (_, v) in &merged {
        assert!(
            v.get("api_key").is_none(),
            "Zed reads no key from settings.json"
        );
    }
}

#[test]
fn models_carry_what_the_catalog_publishes_and_the_capabilities_zed_requires() {
    let c = Canary::empty();
    let plan = plan_for(&c, "rich");
    let Some(Op::Patch { edits, .. }) = plan.ops.first() else {
        panic!()
    };
    let by_pointer = |p: &str| -> &Value {
        edits
            .iter()
            .find_map(|e| match e {
                Edit::Merge { pointer, value } if pointer.ends_with(p) => Some(value),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no edit for {p}"))
    };
    let fable = &by_pointer("kenari-zed-messages")["available_models"][0];
    assert_eq!(fable["name"], "claude-fable-5");
    assert_eq!(fable["display_name"], "Claude Fable 5");
    assert_eq!(fable["max_tokens"], 1_000_000);
    assert_eq!(fable["max_output_tokens"], 128_000);
    assert_eq!(
        fable["capabilities"],
        serde_json::json!({"tools": true, "images": true, "prompt_caching": false})
    );
    let agnes = &by_pointer("/kenari-zed")["available_models"][0];
    assert_eq!(agnes["name"], "agnes-2-0-flash:free");
    assert_eq!(agnes["max_tokens"], 256_000);
    assert_eq!(
        agnes["capabilities"],
        serde_json::json!({
            "tools": true, "images": true, "parallel_tool_calls": false, "prompt_cache_key": false,
            "chat_completions": true, "interleaved_reasoning": false, "max_tokens_parameter": false
        })
    );
    // reasoning_effort only where the model says it reasons and names a level Zed knows.
    assert!(agnes.get("reasoning_effort").is_none());
}

#[test]
fn a_model_with_no_published_context_gets_zeds_required_field_from_a_stated_default() {
    let c = Canary::empty();
    let plan = plan_for(&c, "sparse");
    let Some(Op::Patch { edits, .. }) = plan.ops.first() else {
        panic!()
    };
    let Edit::Merge { value, .. } = &edits[0] else {
        panic!()
    };
    let glm = &value["available_models"][0];
    assert_eq!(glm["max_tokens"], DEFAULT_CONTEXT);
    assert!(glm.get("max_output_tokens").is_none());
    assert_eq!(
        glm["capabilities"]["images"], false,
        "no modalities published: no images"
    );
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("128000") && n.text.contains("glm-5-2")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn a_reasoning_model_names_an_effort_zed_knows_and_a_responses_only_model_turns_chat_off() {
    let mut models = catalog("rich");
    models[1].protocols = [Protocol::OpenAiResponses].into_iter().collect();
    models[1].reasoning.supported = Some(true);
    models[1].reasoning.efforts = Some(
        ["low", "medium", "turbo"]
            .iter()
            .map(|e| kenari_core::Effort((*e).to_string()))
            .collect(),
    );
    models[1].reasoning.default = Some(kenari_core::Effort("low".to_string()));
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&Zed, KeyPlacement::Paste)
        .unwrap();
    let Some(Op::Patch { edits, .. }) = plan.ops.first() else {
        panic!()
    };
    let Edit::Merge { value, .. } = &edits[0] else {
        panic!()
    };
    let agnes = &value["available_models"][0];
    assert_eq!(agnes["capabilities"]["chat_completions"], false);
    assert_eq!(
        agnes["reasoning_effort"], "low",
        "the model's own default, which Zed knows"
    );
}

#[test]
fn an_empty_catalog_changes_no_settings_and_says_so() {
    let c = Canary::empty();
    let plan = plan_for(&c, "empty");
    assert!(plan.ops.iter().all(|op| !matches!(op, Op::Patch { .. })));
    assert!(plan.notices.iter().any(|n| n.text.contains("no model")));
}

#[test]
fn the_plan_follows_the_configured_settings_path() {
    let c = Canary::empty();
    let w = world(&c, "sparse").env("XDG_CONFIG_HOME", "/data/cfg");
    let plan = w.install(&Zed, KeyPlacement::Paste).unwrap();
    let Some(Op::Patch { path, .. }) = plan.ops.first() else {
        panic!()
    };
    assert_eq!(path, &PathBuf::from("/data/cfg/zed/settings.json"));
}

#[test]
fn catalog_text_reaches_the_settings_only_as_data() {
    let mut models = catalog("rich");
    models[1].name = Some("Evil ${KENARI_ZED_API_KEY} `x` $(y)\n\"quoted\"".to_string());
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&Zed, KeyPlacement::Paste)
        .unwrap();
    let Some(Op::Patch { edits, .. }) = plan.ops.first() else {
        panic!()
    };
    for edit in edits {
        let Edit::Merge { value, .. } = edit else {
            panic!()
        };
        for model in value["available_models"].as_array().unwrap() {
            let name = model["display_name"].as_str().unwrap();
            assert!(!name.contains('$') && !name.contains('\n'), "{name:?}");
        }
    }
}

// ---- setup then remove, byte for byte ----

#[test]
fn setup_then_remove_is_byte_identical_on_every_home_and_catalog() {
    for scenario in ["existing", "existing-no-models", "fresh"] {
        for catalog_name in ["rich", "sparse", "empty", "live"] {
            let c = canary("zed", scenario);
            let plan = plan_for(&c, catalog_name);
            targetkit::assert_roundtrip(&c, "zed", &plan, KEY);
        }
    }
    // Zed never started: no ~/.config/zed at all.
    let c = Canary::empty();
    targetkit::assert_roundtrip(&c, "zed", &plan_for(&c, "live"), KEY);
}

#[test]
fn the_users_own_providers_comments_and_files_are_kept_while_kenari_is_set_up() {
    let c = canary("zed", "existing");
    targetkit::install(&c, "zed", &plan_for(&c, "live"), KEY);
    let text = c.read(SETTINGS);
    for kept in [
        "// Zed settings",
        "// my own gateway",
        "\"theme\": \"One Dark\", // my theme",
        "{ \"name\": \"llama\", \"display_name\": \"Llama\", \"max_tokens\": 32768 },",
        "\"dock\": \"right\",",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    let v = settings(&c);
    assert!(v["language_models"]["openai_compatible"]["my-proxy"].is_object());
    assert_eq!(
        v["language_models"]["anthropic"]["api_url"],
        "https://api.anthropic.com"
    );
    assert!(v["language_models"]["openai_compatible"][OPENAI_ID]["available_models"].is_array());
    assert!(
        v["language_models"]["anthropic_compatible"][MESSAGES_ID]["available_models"].is_array()
    );
    assert!(c.read(".config/zed/keymap.json").contains("DeleteLine"));
    assert!(
        c.files_holding(KEY).is_empty(),
        "Zed never holds the key in a file"
    );
}

// ---- sync and drift ----

fn set_up(c: &Canary, catalog_name: &str) -> InstallPlan {
    let plan = plan_for(c, catalog_name);
    targetkit::install(c, "zed", &plan, KEY);
    plan
}

#[test]
fn sync_follows_the_catalog_both_ways_and_remove_still_restores_everything() {
    let c = canary("zed", "existing");
    let before = c.snapshot();
    set_up(&c, "live");
    let count = |c: &Canary| {
        settings(c)["language_models"]["openai_compatible"][OPENAI_ID]["available_models"]
            .as_array()
            .map_or(0, Vec::len)
    };
    let live = count(&c);
    assert!(live > 40, "{live} models");
    assert!(targetkit::sync(&c, "zed", &plan_for(&c, "sparse"), KEY).changed());
    assert_eq!(count(&c), 1);
    assert!(
        settings(&c)["language_models"]["anthropic_compatible"].is_null(),
        "the Messages provider goes when no model needs it"
    );
    assert!(targetkit::sync(&c, "zed", &plan_for(&c, "empty"), KEY).changed());
    assert!(settings(&c)["language_models"]["openai_compatible"]
        .get(OPENAI_ID)
        .is_none());
    targetkit::sync(&c, "zed", &plan_for(&c, "live"), KEY);
    assert_eq!(count(&c), live);
    targetkit::remove(&c, "zed");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn an_edit_inside_kenaris_provider_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("zed", "existing");
    let plan = set_up(&c, "rich");
    let text = c.read(SETTINGS);
    std::fs::write(
        c.at(SETTINGS),
        text.replace(
            "\"api_url\": \"https://kenari.id/v1\"",
            "\"api_url\": \"https://my.gateway/v1\"",
        ),
    )
    .unwrap();
    let edited = c.snapshot();
    let err = install::sync("zed", &plan, KEY, &c.paths, &targetkit::opts_for(&plan))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("/language_models/openai_compatible/kenari-zed"),
        "{err}"
    );
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("my.gateway"), "{err}");
    assert!(edited.diff(&c.snapshot()).is_empty(), "sync wrote nothing");
    let err = install::remove("zed", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("my.gateway"), "{err}");
    assert!(
        edited.diff(&c.snapshot()).is_empty(),
        "remove wrote nothing"
    );
    assert!(c.manifest().harnesses.contains_key("zed"));
}

#[test]
fn an_edit_outside_kenaris_keys_survives_sync_and_remove() {
    let c = canary("zed", "existing");
    let plan = set_up(&c, "rich");
    let text = c.read(SETTINGS);
    std::fs::write(c.at(SETTINGS), text.replace("One Dark", "Gruvbox")).unwrap();
    let again = targetkit::sync(&c, "zed", &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    targetkit::remove(&c, "zed");
    let after = c.read(SETTINGS);
    assert!(
        after.contains("Gruvbox") && !after.contains("kenari-zed"),
        "{after}"
    );
}

#[test]
fn the_key_the_person_pastes_lives_in_zeds_keychain_so_nothing_in_the_files_changes() {
    // Zed stores the pasted key in the system keychain and rewrites nothing in settings.json,
    // so there is no drift to explain after the paste (contrast Copilot and Goose).
    let c = canary("zed", "existing");
    let plan = set_up(&c, "rich");
    assert!(!targetkit::sync(&c, "zed", &plan, KEY).changed());
}

// ---- the key rules ----

#[test]
fn without_a_terminal_there_is_no_way_to_show_the_key_and_the_plan_says_where_it_goes() {
    let c = Canary::empty();
    let plan = plan_for(&c, "rich");
    let KeyDelivery::Paste { into } = plan.delivery() else {
        panic!()
    };
    assert!(into.starts_with("Zed > Settings"), "{into}");
}

#[test]
fn the_fixtures_hold_no_kenari_shaped_key() {
    assert_no_kenari_key_in_fixtures("zed");
}

#[test]
fn the_guide_has_steps_and_a_link_and_explains_the_keychain() {
    let w = World::new(catalog("rich"));
    let guide = Zed.guide(&w.shared());
    assert!(!guide.steps.is_empty() && !guide.links.is_empty());
    assert!(guide.steps.iter().any(|s| s.contains("keychain")));
    assert!(guide.steps.iter().any(|s| s.contains("api_url")));
}
