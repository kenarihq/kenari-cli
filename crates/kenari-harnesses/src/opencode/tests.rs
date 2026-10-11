//! OpenCode: detection, the tested range, the guide, and plan snapshots over the shared
//! catalog fixtures. The renderer and the rules both OpenCode and Kilo follow are tested in
//! `ocfamily/tests.rs`.

use std::path::PathBuf;

use kenari_plan::{Depth, EnvValue, Harness, Strategy};
use serde_json::{json, Value};

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

const CONFIG: &str = "OPENCODE_CONFIG_CONTENT";

/// The plan as JSON with the inline config shown as the JSON it is, so a snapshot can be
/// read and reviewed instead of an escaped string.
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

/// The live catalog has 72 models in the agentic preset; the snapshot keeps the whitelist
/// and a handful of models that cover every renderer path.
fn trimmed(mut view: Value) -> Value {
    let keep = [
        "claude-sonnet-5-5", // Messages, five levels
        "glm-5-2",           // two levels, documents only
        "gpt-6-sol",         // none and max
        "gemini-3-7-flash",  // image, audio, video
        "kimi-k2-6",         // reasoning without levels
        "qwen3-8-max",       // nothing but inputs
    ];
    for entry in view["env_set"].as_array_mut().unwrap() {
        if entry[0] == CONFIG {
            let models = entry[1]["value"]["provider"]["kenari"]["models"]
                .as_object_mut()
                .unwrap();
            models.retain(|id, _| keep.contains(&id.as_str()));
        }
    }
    view
}

fn launch(w: &World, args: &[&str]) -> LaunchPlan {
    w.launch(&OpenCode, args).expect("a valid launch")
}

fn probe() -> FakeProbe {
    FakeProbe::new().with_binary("opencode")
}

#[test]
fn the_module_identifies_itself() {
    let meta = OpenCode.meta();
    assert_eq!((meta.id, meta.name), ("opencode", "OpenCode"));
    assert_eq!(meta.tier, kenari_plan::Tier::One);
    assert_eq!(
        OpenCode.strategies(None),
        &[Strategy::Env, Strategy::Overlay, Strategy::Router]
    );
    assert!(OpenCode.strategies(None).iter().all(|s| s.is_launch()));
}

#[test]
fn detection_finds_the_binary_and_its_version() {
    let p = probe().with_output("opencode", "--version", "1.18.35\n");
    let detection = OpenCode.detect(&p, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.binary, Some(PathBuf::from("/usr/bin/opencode")));
    assert_eq!(detection.version.unwrap().to_string(), "1.18.35");
    // A full detection also reads the user's own configs for the variants they define
    // (R79); a machine without any has nothing to report.
    let full = probe().with_output("opencode", "--version", "1.18.35\n");
    assert!(OpenCode.detect(&full, Depth::Full).extra.is_null());
}

#[test]
fn detection_without_the_binary_still_names_the_config_files() {
    let detection = OpenCode.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!detection.installed && detection.binary.is_none());
    assert_eq!(
        detection.config_paths,
        [
            PathBuf::from("/home/u/.config/opencode/opencode.json"),
            PathBuf::from("/home/u/.config/opencode/opencode.jsonc"),
            PathBuf::from("/home/u/.config/opencode/config.json"),
        ]
    );
    let p = FakeProbe::new().with_env("XDG_CONFIG_HOME", "/cfg");
    assert_eq!(
        OpenCode.detect(&p, Depth::Quick).config_paths[0],
        PathBuf::from("/cfg/opencode/opencode.json")
    );
}

#[test]
fn a_version_that_is_not_semver_is_kept_as_raw_text() {
    let p = probe().with_output("opencode", "--version", "dev build\n");
    let detection = OpenCode.detect(&p, Depth::Quick);
    assert!(detection.installed);
    assert_eq!(detection.version, None);
    assert_eq!(detection.version_raw.as_deref(), Some("dev build"));
}

#[test]
fn the_tested_range_has_an_upper_bound_below_the_next_minor() {
    let range = OpenCode.tested().unwrap();
    // 1.19.0 passed every step of the first GitHub canary (run 38130750154), so the range
    // runs to its next minor.
    for ok in ["1.18.35", "1.19.0", "1.19.99"] {
        assert!(range.matches(&ok.parse().unwrap()), "{ok}");
    }
    for bad in ["1.18.34", "1.20.0", "2.0.0", "0.9.0"] {
        assert!(!range.matches(&bad.parse().unwrap()), "{bad}");
    }
}

#[test]
fn the_plan_sets_the_stand_in_and_one_inline_config_and_nothing_else() {
    let w = World::new(catalog("rich"));
    let plan = launch(&w, &["run", "hi"]);
    let names: Vec<&str> = plan.env_set.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, [crate::testkit::TEST_KEY_ENV, CONFIG]);
    assert_eq!(plan.env_set[0].1, EnvValue::StandIn);
    assert!(plan.router.is_some());
    assert_eq!(plan.program, kenari_plan::Program::Name("opencode"));
    // With detection, the path it resolved.
    let mut w = World::new(catalog("rich"));
    w.detection.binary = Some("/opt/oc/opencode".into());
    assert_eq!(
        launch(&w, &[]).program,
        kenari_plan::Program::Path("/opt/oc/opencode".into())
    );
}

#[test]
fn the_guide_gives_the_manual_route_too() {
    let w = World::new(Vec::new());
    let guide = OpenCode.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("kenari opencode") && text.contains("KENARI_API_KEY"));
    assert!(text.contains("ctrl+t"));
    assert!(!text.contains("kn-"));
}

#[test]
fn snapshot_rich_catalog() {
    let w = World::new(catalog("rich"));
    crate::snapshot_json!(view(&launch(&w, &["run", "hi"])));
}

#[test]
fn snapshot_sparse_catalog() {
    // Nothing in the sparse fixture is a chat model, so only an explicit list selects it.
    let mut w = World::new(catalog("sparse"));
    w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into(), "mystery".into()]);
    crate::snapshot_json!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_empty_catalog() {
    let w = World::new(catalog("empty"));
    crate::snapshot_json!(view(&launch(&w, &[])));
}

#[test]
fn snapshot_live_catalog() {
    let mut w = World::new(catalog("live"));
    w.detection.version = Some("1.18.35".parse().unwrap());
    crate::snapshot_json!(trimmed(view(&launch(&w, &[]))));
}

#[test]
fn snapshot_chosen_models_on_the_live_catalog() {
    let mut w = World::new(catalog("live"));
    w.choices.model = Some("claude-sonnet-5-5".into());
    w.choices.small_model = Some("gemini-3-7-flash".into());
    w.choices.preset = kenari_core::Preset::Ids(vec![
        "claude-sonnet-5-5".into(),
        "gemini-3-7-flash".into(),
        "glm-5-2".into(),
    ]);
    crate::snapshot_json!(view(&launch(&w, &["-c"])));
}

#[test]
fn snapshot_a_staging_gateway_with_attribution_off() {
    let mut w = World::new(catalog("rich"));
    w.gateway = kenari_core::endpoint::Gateway::parse("http://127.0.0.1:4010", true).unwrap();
    let mut shared = w.shared();
    shared.attribution = false;
    let plan = OpenCode
        .launch(&kenari_plan::LaunchCx {
            shared,
            detection: &w.detection,
            args: &[],
            trace: false,
        })
        .unwrap();
    crate::snapshot_json!(view(&plan));
}

#[test]
fn json_helper_is_what_the_snapshots_show() {
    // The view replaces only the inline config.
    let w = World::new(catalog("sparse"));
    let plan = launch(&w, &[]);
    let v = view(&plan);
    assert_eq!(
        v["env_set"][0],
        json!([crate::testkit::TEST_KEY_ENV, {"kind": "stand-in"}])
    );
}
