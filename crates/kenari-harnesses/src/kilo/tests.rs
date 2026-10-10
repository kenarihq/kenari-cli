//! Kilo CLI: detection, the tested range, the guide, and plan snapshots. The renderer and
//! the rules shared with OpenCode are tested in `ocfamily/tests.rs`.

use std::path::PathBuf;

use kenari_plan::{Depth, EnvValue, Harness, Strategy};
use serde_json::Value;

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

const CONFIG: &str = "KILO_CONFIG_CONTENT";

fn view(plan: &LaunchPlan) -> Value {
    let mut value = serde_json::to_value(plan).unwrap();
    for entry in value["env_set"].as_array_mut().unwrap() {
        if entry[0] == CONFIG {
            let text = entry[1]["value"].as_str().unwrap().to_string();
            entry[1]["value"] = serde_json::from_str(&text).unwrap();
        }
    }
    value
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&Kilo, args).expect("a valid launch")
}

#[test]
fn the_module_identifies_itself() {
    let meta = Kilo.meta();
    assert_eq!((meta.id, meta.name), ("kilo", "Kilo"));
    assert_eq!(meta.aliases, ["kilocode"]);
    assert_eq!(
        Kilo.strategies(None),
        &[
            Strategy::Env,
            Strategy::Overlay,
            Strategy::Router,
            Strategy::PatchedFile
        ]
    );
}

#[test]
fn detection_finds_kilo_and_falls_back_to_the_kilocode_binary() {
    let p = FakeProbe::new()
        .with_binary("kilo")
        .with_output("kilo", "--version", "7.8.3\n");
    let detection = Kilo.detect(&p, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.binary, Some(PathBuf::from("/usr/bin/kilo")));
    assert_eq!(detection.version.unwrap().to_string(), "7.8.3");

    let p =
        FakeProbe::new()
            .with_binary("kilocode")
            .with_output("kilocode", "--version", "7.8.3\n");
    let detection = Kilo.detect(&p, Depth::Full);
    assert_eq!(detection.binary, Some(PathBuf::from("/usr/bin/kilocode")));
    assert!(detection.extra.is_null());
}

#[test]
fn detection_without_the_binary_names_kilos_config_files() {
    let detection = Kilo.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!detection.installed);
    assert_eq!(
        detection.config_paths[0],
        PathBuf::from("/home/u/.config/kilo/kilo.jsonc")
    );
    let p = FakeProbe::new().with_env("XDG_CONFIG_HOME", "/cfg");
    assert_eq!(
        Kilo.detect(&p, Depth::Quick).config_paths[1],
        PathBuf::from("/cfg/kilo/kilo.json")
    );
}

#[test]
fn the_legacy_opencode_names_are_config_files_too() {
    // `kilo` loads `opencode.json(c)` from its own config directory after `kilo.json(c)`
    // (config/config.ts, `loadGlobal`), so a person's old file still applies underneath.
    let detection = Kilo.detect(&FakeProbe::new(), Depth::Quick);
    for name in ["opencode.jsonc", "opencode.json", "config.json"] {
        let path = PathBuf::from("/home/u/.config/kilo").join(name);
        assert!(detection.config_paths.contains(&path), "{name}");
    }
}

#[test]
fn the_tested_range_has_an_upper_bound_below_the_next_minor() {
    let range = Kilo.tested().unwrap();
    for ok in ["7.8.3", "7.8.7"] {
        assert!(range.matches(&ok.parse().unwrap()), "{ok}");
    }
    for bad in ["7.8.2", "7.9.0", "8.0.0"] {
        assert!(!range.matches(&bad.parse().unwrap()), "{bad}");
    }
}

#[test]
fn the_plan_uses_kilos_names_and_never_opencodes() {
    let w = World::new(catalog("rich"));
    let plan = launch(&w, &["run", "hi"]);
    let names: Vec<&str> = plan.env_set.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, [crate::testkit::TEST_KEY_ENV, CONFIG]);
    assert_eq!(plan.env_set[0].1, EnvValue::StandIn);
    assert!(plan.router.is_some());
    assert_eq!(plan.program, kenari_plan::Program::Name("kilo"));
    let text = serde_json::to_string(&plan).unwrap();
    assert!(!text.contains("OPENCODE") && !text.contains("opencode"));
    // The attribution header that names the tool is the router's (R90): the CLI hands it
    // `attribution_headers("kilo", ..)`, and the overlay carries none.
    let mut w = World::new(catalog("rich"));
    w.detection.version = Some("7.8.3".parse().unwrap());
    assert_eq!(
        w.shared().attribution_headers("kilo", &w.detection),
        [(
            "X-Kenari-Client".to_string(),
            "kenari/0.1.0 kilo/7.8.3".to_string()
        )]
    );
    assert!(!serde_json::to_string(&launch(&w, &[]))
        .unwrap()
        .contains("X-Kenari-Client"));
}

#[test]
fn the_guide_says_the_extensions_are_not_started_by_kenari() {
    let w = World::new(Vec::new());
    let text = Kilo.guide(&w.shared()).steps.join("\n");
    assert!(text.contains("kenari kilo") && text.contains("KILO_CONFIG_CONTENT"));
    assert!(text.contains("VS Code and JetBrains"));
    assert!(!text.contains("kn-"));
}

#[test]
fn snapshot_rich_catalog() {
    let mut w = World::new(catalog("rich"));
    w.detection.version = Some("7.8.3".parse().unwrap());
    insta::assert_json_snapshot!(view(&launch(&w, &["run", "hi"])));
}

#[test]
fn snapshot_sparse_catalog() {
    // Nothing in the sparse fixture is a chat model, so only an explicit list selects it.
    let mut w = World::new(catalog("sparse"));
    w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_chosen_models_on_the_live_catalog() {
    let mut w = World::new(catalog("live"));
    w.choices.model = Some("glm-5-2".into());
    w.choices.preset = kenari_core::Preset::Ids(vec![
        "glm-5-2".into(),
        "claude-opus-5".into(),
        "gpt-6-sol".into(),
    ]);
    insta::assert_json_snapshot!(view(&launch(&w, &[])));
}
