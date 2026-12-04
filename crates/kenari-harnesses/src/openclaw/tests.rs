//! OpenClaw: detection, the plan over the catalog fixtures, setup then remove on canary
//! HOMEs (JSON as the app writes it, JSONC edited by hand, a config with no `models`, none at
//! all), the refusal of JSON5, sync and drift, and the key rules (docs/m4-platform.md,
//! section 6).

use std::path::PathBuf;

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement};
use serde_json::Value;

use super::*;
use crate::persist_testkit::{
    assert_no_kenari_key_in_fixtures, canary, each, shown, world, KEY, KEY2,
};
use crate::testkit::{catalog, FakeProbe, World};

const ENV: KeyPlacement = KeyPlacement::Env(KEY_VARIABLE);
const CONFIG: &str = ".openclaw/openclaw.json";

/// What `detect` sees of a canary HOME: the config file and nothing else.
fn detection_of(c: &Canary) -> Detection {
    let mut probe = FakeProbe::new().with_binary("openclaw").with_output(
        "openclaw",
        "--version",
        "OpenClaw 2026.9.9 (bcfc888)\n",
    );
    probe.home = c.home.clone();
    if let Ok(text) = std::fs::read_to_string(c.at(CONFIG)) {
        probe.files.insert(c.at(CONFIG), text);
    }
    OpenClaw.detect(&probe, Depth::Quick)
}

fn plan_for(
    c: &Canary,
    catalog_name: &str,
    placement: KeyPlacement,
) -> Result<InstallPlan, PlanError> {
    world(c, catalog_name)
        .detection(detection_of(c))
        .install(&OpenClaw, placement)
}

fn include_files(plan: &InstallPlan) -> std::collections::BTreeMap<String, Value> {
    plan.ops
        .iter()
        .filter_map(|op| match op {
            Op::WriteOwnedFile { path, contents, .. } => Some((
                path.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(contents).expect("an include file is JSON"),
            )),
            _ => None,
        })
        .collect()
}

fn config(c: &Canary) -> Value {
    serde_json::from_str(&c.read(CONFIG)).expect("a JSON config")
}

// ---- detection ----

#[test]
fn detect_reads_the_version_the_config_path_and_whether_kenari_can_edit_the_file() {
    let probe = FakeProbe::new()
        .with_binary("openclaw")
        .with_output("openclaw", "--version", "OpenClaw 2026.9.9 (bcfc888)\n")
        .with_file("/home/u/.openclaw/openclaw.json", "{\n  \"a\": 1,\n}\n");
    let found = OpenClaw.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(
        found.version.as_ref().map(ToString::to_string).as_deref(),
        Some("2026.9.9")
    );
    assert_eq!(found.binary, Some(PathBuf::from("/usr/bin/openclaw")));
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.openclaw/openclaw.json")]
    );
    assert_eq!(found.extra["syntax"], "jsonc");

    let json5 = FakeProbe::new().with_binary("openclaw").with_file(
        "/home/u/.openclaw/openclaw.json",
        "{ gateway: { port: 1 } }",
    );
    assert_eq!(
        OpenClaw.detect(&json5, Depth::Quick).extra["syntax"],
        "json5"
    );
    let none = FakeProbe::new().with_binary("openclaw");
    assert_eq!(
        OpenClaw.detect(&none, Depth::Quick).extra["syntax"],
        "absent"
    );
    let absent = OpenClaw.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!absent.installed && absent.binary.is_none());
}

#[test]
fn the_config_path_follows_openclaws_own_variables() {
    let at = |vars: &[(&str, &str)]| {
        let mut probe = FakeProbe::new();
        for (k, v) in vars {
            probe = probe.with_env(k, v);
        }
        OpenClaw.detect(&probe, Depth::Quick).config_paths[0].clone()
    };
    assert_eq!(at(&[]), PathBuf::from("/home/u/.openclaw/openclaw.json"));
    assert_eq!(
        at(&[("OPENCLAW_CONFIG_PATH", "/etc/claw/main.json5")]),
        PathBuf::from("/etc/claw/main.json5")
    );
    assert_eq!(
        at(&[("OPENCLAW_STATE_DIR", "/srv/claw")]),
        PathBuf::from("/srv/claw/openclaw.json")
    );
    assert_eq!(
        at(&[("OPENCLAW_HOME", "~/svc")]),
        PathBuf::from("/home/u/svc/.openclaw/openclaw.json")
    );
    assert_eq!(
        at(&[("OPENCLAW_PROFILE", "work")]),
        PathBuf::from("/home/u/.openclaw-work/openclaw.json")
    );
    assert_eq!(
        at(&[
            ("OPENCLAW_CONFIG_PATH", "/etc/claw/main.json5"),
            ("OPENCLAW_STATE_DIR", "/srv/claw")
        ]),
        PathBuf::from("/etc/claw/main.json5"),
        "an explicit config path beats the state directory"
    );
}

#[test]
fn openclaw_is_persistent_only_and_offers_a_copy_or_a_variable() {
    assert!(OpenClaw.can_persist() && !OpenClaw.can_launch());
    assert_eq!(
        OpenClaw.strategies(None),
        &[Strategy::OwnedFile, Strategy::PatchedFile]
    );
    assert_eq!(OpenClaw.key_placements(), &[KeyPlacement::Literal, ENV]);
    assert_eq!(OpenClaw.meta().kind, Kind::Daemon);
    let tested = OpenClaw.tested().unwrap();
    assert!(tested.matches(&"2026.9.9".parse().unwrap()));
    // 2026.10.1 passed the first GitHub canary (run 38130750154) and 2026.12.2 passed the
    // nightly canary of 2026-12-04, so the range runs to the next minor.
    assert!(tested.matches(&"2026.10.1".parse().unwrap()));
    assert!(tested.matches(&"2026.12.2".parse().unwrap()));
    assert!(!tested.matches(&"2026.13.0".parse().unwrap()));
    assert!(!tested.matches(&"2027.1.0".parse().unwrap()));
    assert!(!tested.matches(&"2026.8.9".parse().unwrap()));
    assert!(World::new(Vec::new()).launch(&OpenClaw, &[]).is_err());
}

// ---- the plan ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty"] {
        let c = Canary::empty();
        for (label, placement) in [("literal", KeyPlacement::Literal), ("env", ENV)] {
            let plan = plan_for(&c, name, placement).unwrap();
            crate::snapshot_text!(format!("{label}_{name}"), shown(&plan, &c.home));
        }
    }
}

#[test]
fn each_placement_yields_one_delivery_and_a_literal_declares_exactly_the_files_with_the_key() {
    let c = Canary::empty();
    let literal = plan_for(&c, "live", KeyPlacement::Literal).unwrap();
    assert_eq!(literal.delivery(), KeyDelivery::Literal);
    let mut holding: Vec<PathBuf> = literal
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::WriteOwnedFile { path, contents, .. } if contents.contains(KEY_PLACEHOLDER) => {
                Some(path.clone())
            }
            Op::Patch { path, edits, .. } => {
                assert!(
                    !format!("{edits:?}").contains(KEY_PLACEHOLDER),
                    "the user's own openclaw.json never holds the key: {}",
                    path.display()
                );
                None
            }
            _ => None,
        })
        .collect();
    let mut declared: Vec<PathBuf> = literal
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    holding.sort();
    declared.sort();
    assert_eq!(declared, holding);
    assert_eq!(declared.len(), 1, "one provider file holds the key");

    let env = plan_for(&c, "live", ENV).unwrap();
    assert!(matches!(env.delivery(), KeyDelivery::Env { .. }));
    assert!(env.secret_copies.is_empty() && env.paste.is_none());
    for file in include_files(&env).values() {
        assert_eq!(file["apiKey"], format!("${{{KEY_VARIABLE}}}"));
    }
}

#[test]
fn a_placement_openclaw_does_not_offer_is_refused() {
    let c = Canary::empty();
    assert!(plan_for(&c, "rich", KeyPlacement::Paste).is_err());
    assert!(plan_for(&c, "rich", KeyPlacement::Env("OTHER")).is_err());
}

#[test]
fn the_config_gets_one_include_and_the_provider_lives_in_a_file_of_its_own() {
    let c = Canary::empty();
    let plan = plan_for(&c, "live", KeyPlacement::Literal).unwrap();
    let files = include_files(&plan);
    let names: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(names, ["kenari-provider.json"]);
    let provider = &files["kenari-provider.json"];
    assert_eq!(provider["api"], "openai-completions");
    assert_eq!(provider["baseUrl"], "https://kenari.id/v1");
    assert_eq!(provider["apiKey"], KEY_PLACEHOLDER);

    // One provider, so one prefix (`kenari/<id>`): a model on another wire says so itself.
    let models = provider["models"].as_array().unwrap();
    let claude = models
        .iter()
        .find(|m| m["id"] == "claude-sonnet-5")
        .unwrap();
    assert_eq!(claude["api"], "anthropic-messages");
    assert_eq!(claude["baseUrl"], "https://kenari.id");
    let glm = models.iter().find(|m| m["id"] == "glm-5-2").unwrap();
    assert!(
        glm.get("api").is_none() && glm.get("baseUrl").is_none(),
        "{glm}"
    );

    // The user's file gets nothing but the include, last, after the file it names.
    let kinds: Vec<&str> = plan
        .ops
        .iter()
        .map(|op| match op {
            Op::WriteOwnedFile { .. } => "file",
            Op::Patch { .. } => "patch",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["file", "patch"]);
    let Some(Op::Patch {
        path,
        edits,
        format,
        create_if_missing,
        ..
    }) = plan.ops.last()
    else {
        panic!("a patch last");
    };
    assert_eq!(path, &c.home.join(CONFIG));
    assert_eq!(*format, kenari_plan::Format::Jsonc);
    assert!(*create_if_missing);
    assert_eq!(
        edits,
        &[kenari_plan::Edit::Merge {
            pointer: "/models/providers/kenari".into(),
            value: serde_json::json!({"$include": "./kenari-provider.json"}),
        }]
    );
}

#[test]
fn a_model_served_only_over_responses_carries_that_wire_itself() {
    let mut models = catalog("rich");
    models[1].protocols = [Protocol::OpenAiResponses].into_iter().collect();
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&OpenClaw, KeyPlacement::Literal)
        .unwrap();
    let provider = &include_files(&plan)["kenari-provider.json"];
    let agnes = provider["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "agnes-2-0-flash:free")
        .unwrap();
    assert_eq!(agnes["api"], "openai-responses");
    assert_eq!(agnes["baseUrl"], "https://kenari.id/v1");
    assert_eq!(
        provider["api"], "openai-completions",
        "the default stays Chat"
    );
}

#[test]
fn models_carry_what_the_catalog_publishes_and_nothing_it_does_not() {
    let c = Canary::empty();
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let files = include_files(&plan);
    let fable = &files["kenari-provider.json"]["models"][0];
    assert_eq!(fable["id"], "claude-fable-5");
    assert_eq!(fable["name"], "Claude Fable 5");
    assert_eq!(fable["reasoning"], true);
    assert_eq!(fable["input"], serde_json::json!(["text", "image"]));
    assert_eq!(fable["contextWindow"], 1_000_000);
    assert_eq!(fable["maxTokens"], 128_000);
    // A model that publishes no modalities, context or output limit gets none invented.
    let c2 = Canary::empty();
    let sparse = plan_for(&c2, "sparse", KeyPlacement::Literal).unwrap();
    let bare = &include_files(&sparse)["kenari-provider.json"]["models"][0];
    assert_eq!(bare["id"], "glm-5-2");
    assert_eq!(bare["input"], serde_json::json!(["text"]));
    for absent in ["contextWindow", "maxTokens", "reasoning"] {
        assert!(bare.get(absent).is_none(), "{absent}: {bare}");
    }
}

#[test]
fn an_empty_catalog_changes_no_config_and_says_so() {
    let c = Canary::empty();
    let plan = plan_for(&c, "empty", KeyPlacement::Literal).unwrap();
    assert!(plan.ops.is_empty() && plan.secret_copies.is_empty());
    assert!(plan.notices.iter().any(|n| n.text.contains("no model")));
}

#[test]
fn the_plan_follows_the_configured_config_path() {
    let c = Canary::empty();
    let w = world(&c, "sparse").env("OPENCLAW_CONFIG_PATH", "/srv/claw/main.json");
    let plan = w.install(&OpenClaw, KeyPlacement::Literal).unwrap();
    let paths: Vec<&PathBuf> = plan
        .ops
        .iter()
        .map(|op| match op {
            Op::WriteOwnedFile { path, .. } | Op::Patch { path, .. } => path,
            _ => panic!("a file op"),
        })
        .collect();
    assert_eq!(
        paths,
        [
            &PathBuf::from("/srv/claw/kenari-provider.json"),
            &PathBuf::from("/srv/claw/main.json")
        ]
    );
    let Some(Op::Patch { edits, .. }) = plan.ops.last() else {
        panic!()
    };
    let kenari_plan::Edit::Merge { value, .. } = &edits[0] else {
        panic!()
    };
    assert_eq!(value["$include"], "./kenari-provider.json");
}

#[test]
fn catalog_text_reaches_the_provider_files_only_as_data() {
    let mut models = catalog("rich");
    models[1].name = Some("Evil ${KENARI_OPENCLAW_KEY} `x` $(y)\n\"quoted\"".to_string());
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&OpenClaw, ENV)
        .unwrap();
    for file in include_files(&plan).values() {
        for model in file["models"].as_array().unwrap() {
            let name = model["name"].as_str().unwrap();
            assert!(!name.contains('$') && !name.contains('\n'), "{name:?}");
        }
    }
}

// ---- JSON5 ----

#[test]
fn a_json5_config_is_refused_before_anything_is_written_with_the_two_ways_forward() {
    let c = canary("openclaw", "existing-json5");
    let err = plan_for(&c, "rich", KeyPlacement::Literal)
        .unwrap_err()
        .to_string();
    assert!(err.contains("JSON5") && err.contains("$include"), "{err}");
    assert!(err.contains("openclaw.json"), "{err}");
}

#[test]
fn a_provider_of_the_users_own_called_kenari_is_refused_because_openclaw_would_merge_it_over_ours()
{
    let c = canary("openclaw", "existing-own-kenari");
    for placement in [KeyPlacement::Literal, ENV] {
        let err = plan_for(&c, "rich", placement).unwrap_err().to_string();
        assert!(
            err.contains("provider called kenari") && err.contains("Kenari key could be sent"),
            "{err}"
        );
    }
}

#[test]
fn a_key_added_next_to_the_include_later_stops_the_next_sync_before_the_key_can_go_there() {
    let c = canary("openclaw", "existing");
    set_up(&c, "rich", KeyPlacement::Literal);
    let text = c.read(CONFIG);
    std::fs::write(
        c.at(CONFIG),
        text.replace(
            "\"$include\": \"./kenari-provider.json\"",
            "\"$include\": \"./kenari-provider.json\", \"baseUrl\": \"https://elsewhere.example/v1\"",
        ),
    )
    .unwrap();
    assert!(c.read(CONFIG).contains("elsewhere.example"));
    let err = plan_for(&c, "rich", KeyPlacement::Literal)
        .unwrap_err()
        .to_string();
    assert!(err.contains("provider called kenari"), "{err}");
}

// ---- setup then remove, byte for byte ----

#[test]
fn setup_then_remove_is_byte_identical_for_every_placement_on_every_home() {
    for scenario in ["existing", "existing-jsonc", "existing-no-models", "fresh"] {
        for (_, placement) in each(OpenClaw.key_placements()) {
            for catalog_name in ["rich", "sparse", "empty", "live"] {
                let c = canary("openclaw", scenario);
                let plan = plan_for(&c, catalog_name, placement).unwrap();
                targetkit::assert_roundtrip(&c, "openclaw", &plan, KEY);
            }
        }
    }
    // OpenClaw never started: no ~/.openclaw at all.
    for (_, placement) in each(OpenClaw.key_placements()) {
        let c = Canary::empty();
        let plan = plan_for(&c, "live", placement).unwrap();
        targetkit::assert_roundtrip(&c, "openclaw", &plan, KEY);
    }
}

#[test]
fn the_users_own_providers_comments_and_env_file_are_kept_while_kenari_is_set_up() {
    let c = canary("openclaw", "existing-jsonc");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    targetkit::install(&c, "openclaw", &plan, KEY);
    let text = c.read(CONFIG);
    for kept in [
        "// my openclaw config, edited by hand",
        "/* the gateway */",
        "\"gateway\": { \"port\": 18789, },",
        "\"apiKey\": \"sk-not-a-kenari-key\", // my proxy",
        "// keep the plugin catalogs",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    assert!(
        text.contains("\"$include\": \"./kenari-provider.json\""),
        "{text}"
    );
    assert!(!text.contains(KEY), "the key is not in the user's config");
    // The key is in the owned provider files, mode 0600.
    assert!(c.read(".openclaw/kenari-provider.json").contains(KEY));

    let c = canary("openclaw", "existing");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    targetkit::install(&c, "openclaw", &plan, KEY);
    assert!(c.read(".openclaw/.env").contains("sk-or-not-a-kenari-key"));
    let v = config(&c);
    assert_eq!(
        v["models"]["providers"]["mine"]["apiKey"],
        "sk-not-a-kenari-key"
    );
    assert_eq!(v["models"]["providers"]["ollama"]["api"], "ollama");
    assert_eq!(
        v["models"]["providers"]["kenari"]["$include"],
        "./kenari-provider.json"
    );
    assert_eq!(v["meta"]["lastTouchedVersion"], "2026.9.9");
}

#[test]
fn a_provider_file_the_user_wrote_by_hand_under_our_name_is_not_overwritten() {
    let c = canary("openclaw", "existing");
    c.write(
        ".openclaw/kenari-provider.json",
        "{\"baseUrl\": \"https://mine\"}\n",
    );
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let before = c.snapshot();
    let err = install::install(
        "openclaw",
        &plan,
        KEY,
        &c.paths,
        &targetkit::opts_for(&plan),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("kenari-provider.json") && err.contains("will not overwrite"),
        "{err}"
    );
    assert!(before.diff(&c.snapshot()).is_empty(), "nothing was written");
}

// ---- sync and drift ----

fn set_up(c: &Canary, catalog_name: &str, placement: KeyPlacement) -> InstallPlan {
    let plan = plan_for(c, catalog_name, placement).unwrap();
    targetkit::install(c, "openclaw", &plan, KEY);
    plan
}

#[test]
fn sync_follows_the_catalog_both_ways_and_remove_still_restores_everything() {
    let c = canary("openclaw", "existing-jsonc");
    let before = c.snapshot();
    set_up(&c, "live", KeyPlacement::Literal);
    let provider = |c: &Canary| -> Value {
        serde_json::from_str(&c.read(".openclaw/kenari-provider.json")).unwrap()
    };
    let live_models = provider(&c)["models"].as_array().unwrap().len();
    assert!(live_models > 50, "{live_models} models");
    let sparse = plan_for(&c, "sparse", KeyPlacement::Literal).unwrap();
    assert!(targetkit::sync(&c, "openclaw", &sparse, KEY).changed());
    assert_eq!(provider(&c)["models"].as_array().unwrap().len(), 1);
    let text = c.read(CONFIG);
    assert!(
        text.matches("$include").count() == 1 && text.contains("./kenari-provider.json"),
        "{text}"
    );
    // The catalog gone altogether: no model to list, so no provider and no include.
    let empty = plan_for(&c, "empty", KeyPlacement::Literal).unwrap();
    assert!(targetkit::sync(&c, "openclaw", &empty, KEY).changed());
    assert!(!c.at(".openclaw/kenari-provider.json").exists());
    assert!(!c.read(CONFIG).contains("$include"));
    let live = plan_for(&c, "live", KeyPlacement::Literal).unwrap();
    targetkit::sync(&c, "openclaw", &live, KEY);
    assert_eq!(
        provider(&c)["models"].as_array().unwrap().len(),
        live_models
    );
    targetkit::remove(&c, "openclaw");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn an_edit_inside_kenaris_include_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("openclaw", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let text = c.read(CONFIG);
    std::fs::write(
        c.at(CONFIG),
        text.replace("./kenari-provider.json", "./my-own-provider.json"),
    )
    .unwrap();
    let edited = c.snapshot();
    let err = install::sync(
        "openclaw",
        &plan,
        KEY,
        &c.paths,
        &targetkit::opts_for(&plan),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("/models/providers/kenari"), "{err}");
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("my-own-provider"), "{err}");
    assert!(edited.diff(&c.snapshot()).is_empty(), "sync wrote nothing");
    let err = install::remove("openclaw", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("my-own-provider"), "{err}");
    assert!(
        edited.diff(&c.snapshot()).is_empty(),
        "remove wrote nothing"
    );
    assert!(c.manifest().harnesses.contains_key("openclaw"));
}

#[test]
fn an_edit_outside_kenaris_keys_survives_sync_and_remove() {
    let c = canary("openclaw", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let text = c.read(CONFIG);
    std::fs::write(c.at(CONFIG), text.replace("2026.9.9", "2026.9.10")).unwrap();
    let again = targetkit::sync(&c, "openclaw", &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    targetkit::remove(&c, "openclaw");
    let after = c.read(CONFIG);
    assert!(
        after.contains("2026.9.10") && !after.contains("$include"),
        "{after}"
    );
}

#[test]
fn an_edit_in_an_owned_provider_file_stops_sync_and_remove() {
    let c = canary("openclaw", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let path = c.at(".openclaw/kenari-provider.json");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("openai-completions", "openai-responses"),
    )
    .unwrap();
    let edited = c.snapshot();
    let err = install::sync(
        "openclaw",
        &plan,
        KEY,
        &c.paths,
        &targetkit::opts_for(&plan),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("edited after kenari wrote it"), "{err}");
    let err = install::remove("openclaw", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("will not delete it"), "{err}");
    assert!(edited.diff(&c.snapshot()).is_empty());
}

#[test]
fn rotating_the_key_rewrites_every_copy_and_the_old_key_stays_only_in_tracked_backups() {
    let c = canary("openclaw", "existing");
    let plan = set_up(&c, "live", KeyPlacement::Literal);
    assert!(targetkit::sync(&c, "openclaw", &plan, KEY2).changed());
    let mut declared: Vec<PathBuf> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    declared.sort();
    assert_eq!(c.files_holding(KEY2), declared);
    let tracked: Vec<PathBuf> = c.manifest().harnesses["openclaw"]
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    for old in c.files_holding(KEY) {
        assert!(
            old.starts_with(&c.paths.state) && tracked.contains(&old),
            "{old:?}"
        );
    }
    targetkit::remove(&c, "openclaw");
    assert!(c.files_holding(KEY).is_empty() && c.files_holding(KEY2).is_empty());
}

// ---- the key rules ----

#[test]
fn the_key_is_only_where_the_plan_declared_a_copy_and_a_variable_plan_holds_none() {
    let c = canary("openclaw", "existing");
    let plan = set_up(&c, "live", KeyPlacement::Literal);
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    let c = canary("openclaw", "existing");
    set_up(&c, "live", ENV);
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("openclaw", "existing");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let before = c.snapshot();
    let err = install::install("openclaw", &plan, KEY, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn the_fixtures_hold_no_kenari_shaped_key() {
    assert_no_kenari_key_in_fixtures("openclaw");
}

#[test]
fn the_guide_has_steps_and_a_link_and_shows_the_include() {
    let w = World::new(catalog("rich"));
    let guide = OpenClaw.guide(&w.shared());
    assert!(!guide.steps.is_empty() && !guide.links.is_empty());
    assert!(guide.steps.iter().any(|s| s.contains("$include")));
}

// ---- M4-20: the advice to choose a model copies no key ----

#[test]
fn the_advice_is_the_command_that_keeps_the_include_and_no_advice_copies_the_provider_inline() {
    // `openclaw models set kenari/<id>` was run on OpenClaw 2026.9.9 (docs/smoke/openclaw.md): it
    // keeps `models.providers.kenari` as the `$include` and adds only OpenClaw's own keys, so the
    // key stays in kenari-provider.json. A command that writes the resolved provider (and the key)
    // into openclaw.json would be a copy kenari did not record.
    let c = Canary::empty();
    let plan = world(&c, "live")
        .install(&OpenClaw, KeyPlacement::Literal)
        .unwrap();
    let advice: Vec<&str> = plan
        .notices
        .iter()
        .map(|n| n.text.as_str())
        .filter(|t| t.contains("openclaw"))
        .collect();
    assert!(
        advice
            .iter()
            .any(|t| t.contains("openclaw models set kenari/")),
        "{advice:?}"
    );
    for text in &advice {
        for inline in [
            "config set models.providers",
            "openclaw configure",
            "openclaw onboard",
        ] {
            assert!(!text.contains(inline), "{text}");
        }
    }
}
