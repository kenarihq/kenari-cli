//! Cline for VS Code (docs/m4-spec.md D3): detection through the editor's extension list, the
//! plan over the three catalog fixtures, the setup, sync, remove contract on canary HOMEs,
//! drift both ways and the key rules (docs/m4-platform.md section 6).

use std::path::{Path, PathBuf};

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement, Op, Strategy};
use serde_json::{json, Value};

use super::*;
use crate::testkit::MarkHome;
use crate::testkit::{catalog, FakeProbe, World};

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const ID: &str = "cline-vscode";
const SETTINGS: &str = ".cline/data/settings/providers.json";

const LIST: &str = r#"[{"identifier":{"id":"saoudrizwan.claude-dev"},"version":"4.1.22"}]"#;

fn fixture(scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary/cline-vscode")
        .join(scenario)
        .join("home")
}

fn canary(scenario: &str) -> Canary {
    Canary::from_fixture(&fixture(scenario))
}

/// A world at the canary's HOME whose detection has read the canary's files, as `setup` and
/// `sync` see the machine at the time they run.
fn world(c: &Canary, catalog_name: &str) -> World {
    let w = World::new(catalog(catalog_name)).at_home(&c.home);
    let probe = FakeProbe::over_home(&c.home);
    w.detection(ClineVsCode.detect(&probe, Depth::Quick))
}

fn with_model(mut w: World, id: &str) -> World {
    w.choices.model = Some(id.into());
    w
}

fn plan_for(w: &World) -> kenari_plan::InstallPlan {
    w.install(&ClineVsCode, KeyPlacement::Literal)
        .expect("a valid plan")
}

fn providers(c: &Canary) -> Value {
    serde_json::from_str(&c.read(SETTINGS)).expect("providers.json is JSON")
}

// ---- detection ----

#[test]
fn the_extension_makes_cline_installed_with_its_version_and_the_settings_path() {
    let probe = FakeProbe::new().with_file("/home/u/.vscode/extensions/extensions.json", LIST);
    let found = ClineVsCode.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert!(found.binary.is_none());
    assert_eq!(found.version.unwrap().to_string(), "4.1.22");
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.cline/data/settings/providers.json")]
    );
    // Quick and Full ask the same questions.
    assert_eq!(
        ClineVsCode.detect(&probe, Depth::Full).config_paths,
        found.config_paths
    );
}

#[test]
fn the_cli_alone_or_the_data_directory_alone_is_not_the_vs_code_extension() {
    let probe = FakeProbe::new()
        .with_binary("cline")
        .with_file("/home/u/.cline/data/settings/providers.json", "{}");
    assert!(!ClineVsCode.detect(&probe, Depth::Quick).installed);
    assert!(
        !ClineVsCode
            .detect(&FakeProbe::new(), Depth::Quick)
            .installed
    );
}

#[test]
fn clines_own_variables_move_the_settings_file_in_its_order() {
    let ext = "/home/u/.vscode/extensions/extensions.json";
    let at = |vars: &[(&str, &str)]| {
        let mut probe = FakeProbe::new().with_file(ext, LIST);
        for (k, v) in vars {
            probe = probe.with_env(k, v);
        }
        ClineVsCode.detect(&probe, Depth::Quick).config_paths[0].clone()
    };
    assert_eq!(
        at(&[("CLINE_DIR", "/c")]),
        PathBuf::from("/c/data/settings/providers.json")
    );
    assert_eq!(
        at(&[("CLINE_DIR", "/c"), ("CLINE_DATA_DIR", "/d")]),
        PathBuf::from("/d/settings/providers.json")
    );
    // M4-22: CLINE_PROVIDER_SETTINGS_PATH names the file for the CLI. The extension builds its
    // settings manager with an explicit `<data dir>/settings/providers.json` (provider-migration.ts),
    // so it does not read that variable and kenari does not follow it.
    assert_eq!(
        at(&[
            ("CLINE_DIR", "/c"),
            ("CLINE_DATA_DIR", "/d"),
            ("CLINE_PROVIDER_SETTINGS_PATH", "/p/my.json")
        ]),
        PathBuf::from("/d/settings/providers.json")
    );
    assert_eq!(
        at(&[("CLINE_PROVIDER_SETTINGS_PATH", "/p/my.json")]),
        PathBuf::from("/home/u/.cline/data/settings/providers.json")
    );
    // The plan patches the file detection named.
    let probe = FakeProbe::new()
        .with_file(ext, LIST)
        .with_env("CLINE_DATA_DIR", "/d");
    let w = World::new(catalog("rich"))
        .env("CLINE_DATA_DIR", "/d")
        .detection(ClineVsCode.detect(&probe, Depth::Quick));
    let plan = plan_for(&w);
    assert!(touched(&plan).contains(&PathBuf::from("/d/settings/providers.json")));
}

fn touched(plan: &kenari_plan::InstallPlan) -> Vec<PathBuf> {
    plan.ops
        .iter()
        .filter_map(|op| match op {
            Op::Patch { path, .. } | Op::WriteOwnedFile { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

// ---- what the module declares ----

#[test]
fn cline_for_vs_code_is_a_persistent_only_tier_two_target_with_a_literal_key() {
    let meta = ClineVsCode.meta();
    assert_eq!(meta.id, "cline-vscode");
    assert_eq!(meta.tier, kenari_plan::Tier::Two);
    assert_eq!(meta.kind, kenari_plan::Kind::Extension);
    assert!(ClineVsCode.can_persist() && !ClineVsCode.can_launch());
    assert_eq!(ClineVsCode.strategies(None), &[Strategy::PatchedFile]);
    assert_eq!(ClineVsCode.key_placements(), &[KeyPlacement::Literal]);
    assert!(ClineVsCode.launch(&launch_cx()).is_err());
    let range = ClineVsCode.tested().unwrap();
    assert!(range.matches(&"4.1.23".parse().unwrap()));
    assert!(!range.matches(&"4.2.0".parse().unwrap()));
}

fn launch_cx() -> kenari_plan::LaunchCx<'static> {
    use std::sync::OnceLock;
    static W: OnceLock<(World, Vec<String>)> = OnceLock::new();
    let (w, args) = W.get_or_init(|| (World::new(Vec::new()), Vec::new()));
    kenari_plan::LaunchCx {
        shared: w.shared(),
        detection: &w.detection,
        args,
        trace: false,
    }
}

#[test]
fn a_placement_the_target_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    for placement in [KeyPlacement::Paste, KeyPlacement::Env("KENARI_API_KEY")] {
        let err = w.install(&ClineVsCode, placement).unwrap_err().to_string();
        assert!(err.contains("cannot hold the key that way"), "{err}");
    }
}

#[test]
fn the_options_are_the_model_and_the_effort() {
    let keys: Vec<&str> = ClineVsCode.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model", "effort"]);
}

// ---- plan snapshots over the catalog fixtures ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for (name, model) in [
        ("rich", Some("claude-fable-5")),
        ("rich_no_model", None),
        ("sparse", Some("glm-5-2")),
        ("empty", None),
    ] {
        let c = Canary::empty();
        let mut w = world(&c, name.trim_end_matches("_no_model"));
        w.detection.version = Some("4.1.22".parse().unwrap());
        w.choices.model = model.map(str::to_string);
        let home = c.home.display().to_string();
        let shown = serde_json::to_string_pretty(&plan_for(&w))
            .unwrap()
            .mark_home(&home);
        crate::snapshot_text!(format!("literal_{name}"), shown);
    }
}

#[test]
fn the_delivery_is_literal_and_declares_exactly_the_settings_file() {
    let c = Canary::empty();
    let plan = plan_for(&world(&c, "rich"));
    assert_eq!(plan.delivery(), KeyDelivery::Literal);
    let copies: Vec<_> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    assert_eq!(copies, vec![c.at(SETTINGS)]);
    assert_eq!(touched(&plan), copies);
    assert!(serde_json::to_string(&plan)
        .unwrap()
        .contains(kenari_plan::KEY_PLACEHOLDER));
}

#[test]
fn an_empty_catalog_says_so_and_a_missing_model_says_what_cline_does() {
    let c = Canary::empty();
    let plan = plan_for(&world(&c, "empty"));
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("no model") && n.level == kenari_plan::NoticeLevel::Warning),
        "{:?}",
        plan.notices
    );
    let plan = plan_for(&world(&c, "rich"));
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("its own default")),
        "{:?}",
        plan.notices
    );
    let chosen = plan_for(&with_model(world(&c, "rich"), "claude-fable-5"));
    assert!(chosen
        .notices
        .iter()
        .all(|n| !n.text.contains("its own default")));
}

#[test]
fn the_active_provider_switch_is_announced() {
    let c = Canary::empty();
    let plan = plan_for(&world(&c, "rich"));
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("active provider") && n.text.contains("kenari remove")),
        "{:?}",
        plan.notices
    );
}

// ---- what the file says ----

#[test]
fn the_entry_is_a_provider_cline_accepts_with_the_chosen_model_and_the_gateway() {
    let c = Canary::empty();
    let mut w = with_model(world(&c, "rich"), "claude-fable-5");
    w.detection.version = Some("4.1.22".parse().unwrap());
    targetkit::install(&c, ID, &plan_for(&w), KEY);
    let doc = providers(&c);
    assert_eq!(doc["version"], 1);
    assert_eq!(doc["lastUsedProvider"], "kenari");
    let entry = &doc["providers"]["kenari"];
    assert_eq!(entry["tokenSource"], "manual");
    let at = entry["updatedAt"].as_str().unwrap();
    assert_eq!(at, "1970-01-01T00:00:00.000Z", "kenari does not stamp it");
    let s = &entry["settings"];
    assert_eq!(s["provider"], "kenari");
    assert_eq!(s["apiKey"], KEY);
    assert_eq!(s["model"], "claude-fable-5");
    assert_eq!(s["baseUrl"], "https://kenari.id/v1");
    assert_eq!(s["contextWindow"], 1_000_000);
    assert_eq!(s["maxTokens"], 128_000);
    // Every capability name is one Cline's schema knows; anything else discards the whole file.
    for cap in s["capabilities"].as_array().unwrap() {
        assert!(
            ["tools", "reasoning", "vision"].contains(&cap.as_str().unwrap()),
            "{cap}"
        );
    }
}

#[test]
fn without_a_chosen_model_the_entry_names_none_and_carries_no_model_fields() {
    let c = Canary::empty();
    targetkit::install(&c, ID, &plan_for(&world(&c, "rich")), KEY);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    for absent in [
        "model",
        "maxTokens",
        "contextWindow",
        "capabilities",
        "reasoning",
    ] {
        assert!(s.get(absent).is_none(), "{absent} in {s}");
    }
    assert_eq!(s["baseUrl"], "https://kenari.id/v1");
}

// M4-5: a persistent file carries no attribution header, attribution on or off.
#[test]
fn a_persistent_file_carries_no_attribution_header_whatever_the_setting() {
    for attribution in [true, false] {
        let c = Canary::empty();
        let mut w = with_model(world(&c, "rich"), "claude-fable-5");
        w.attribution = attribution;
        targetkit::install(&c, ID, &plan_for(&w), KEY);
        let text = c.read(".cline/data/settings/providers.json");
        assert!(!text.contains("X-Kenari-Client"), "{text}");
        assert!(providers(&c)["providers"]["kenari"]["settings"]
            .get("headers")
            .is_none());
    }
}

#[test]
fn a_model_that_is_not_in_the_catalog_or_not_a_chat_model_is_refused() {
    let c = Canary::empty();
    for id in ["nope", "gpt-image-2"] {
        let w = with_model(world(&c, "rich"), id);
        let err = w.install(&ClineVsCode, KeyPlacement::Literal).unwrap_err();
        assert!(err.to_string().contains(id), "{err}");
    }
}

#[test]
fn an_effort_is_written_in_the_set_cline_sends_and_the_rest_is_said_not_written() {
    let c = Canary::empty();
    let mut w = with_model(world(&c, "rich"), "claude-fable-5");
    w.choices.effort = Some(kenari_core::Effort("max".into()));
    let plan = plan_for(&w);
    targetkit::install(&c, ID, &plan, KEY);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(s["reasoning"], json!({"enabled": true, "effort": "xhigh"}));
    assert!(plan
        .notices
        .iter()
        .any(|n| n.text.contains("sent to Cline as xhigh")));

    let c2 = Canary::empty();
    let mut w = with_model(world(&c2, "rich"), "claude-fable-5");
    w.choices.effort = Some(kenari_core::Effort("ludicrous".into()));
    let plan = plan_for(&w);
    assert!(plan
        .notices
        .iter()
        .any(|n| n.text.contains("ignoring effort")));
    targetkit::install(&c2, ID, &plan, KEY);
    assert!(providers(&c2)["providers"]["kenari"]["settings"]
        .get("reasoning")
        .is_none());
}

#[test]
fn a_zero_limit_is_not_written_because_cline_discards_the_whole_file_for_it() {
    let mut zero: kenari_core::ModelSpec = serde_json::from_value(json!({
        "id": "zero-limits", "endpoints": ["chat"], "context_length": 0
    }))
    .unwrap();
    zero.protocols = kenari_core::catalog::infer_protocols(&zero);
    zero.max_output = Some(0);
    zero.context = Some(0);
    let c = Canary::empty();
    let mut w = World::new(vec![zero]).at_home(&c.home);
    w.choices.model = Some("zero-limits".into());
    targetkit::install(&c, ID, &plan_for(&w), KEY);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert!(
        s.get("maxTokens").is_none() && s.get("contextWindow").is_none(),
        "{s}"
    );
}

#[test]
fn every_catalog_and_every_effort_gives_an_entry_cline_accepts() {
    // The file Cline would discard whole is worse than no setup: every provider the person
    // has would look logged out. The checks are the CLI module's, from the schema in the SDK.
    let efforts = [
        None,
        Some("none"),
        Some("minimal"),
        Some("low"),
        Some("medium"),
        Some("high"),
        Some("xhigh"),
        Some("max"),
        Some("ultra"),
    ];
    let mut bad = Vec::new();
    let mut checked = 0;
    for name in ["rich", "sparse", "live"] {
        for spec in catalog(name) {
            for effort in efforts {
                let mut w = World::new(catalog(name));
                w.choices.model = Some(spec.id.clone());
                w.choices.effort = effort.map(|e| kenari_core::Effort(e.into()));
                let Ok(plan) = w.install(&ClineVsCode, KeyPlacement::Literal) else {
                    continue; // not a chat model Cline can take
                };
                checked += 1;
                let Op::Patch { edits, .. } = &plan.ops[0] else {
                    panic!("a patch");
                };
                let kenari_plan::Edit::Merge { value, .. } = &edits[2] else {
                    panic!("the merge of the entry");
                };
                let file = json!({"providers": {"kenari": value}});
                if let Some(why) = crate::cline::tests::cline_rejects(&file) {
                    bad.push(format!("{name}/{} effort {effort:?}: {why}", spec.id));
                }
            }
        }
    }
    assert!(checked > 100, "{checked}");
    assert!(
        bad.is_empty(),
        "{} entries Cline would discard: {bad:#?}",
        bad.len()
    );
}

// ---- setup then remove: byte-identical on the canary HOMEs ----

#[test]
fn setup_then_remove_is_byte_identical_on_a_home_with_the_users_own_providers() {
    for (catalog_name, model) in [("rich", Some("claude-fable-5")), ("rich", None)] {
        let c = canary("existing");
        let mut w = world(&c, catalog_name);
        w.choices.model = model.map(str::to_string);
        let installed = targetkit::assert_roundtrip(&c, ID, &plan_for(&w), KEY);
        assert!(!installed.0.is_empty());
    }
}

#[test]
fn a_fresh_home_with_the_extension_and_no_providers_file_round_trips() {
    let c = canary("fresh");
    let w = with_model(world(&c, "sparse"), "glm-5-2");
    targetkit::assert_roundtrip(&c, ID, &plan_for(&w), KEY);
}

#[test]
fn a_home_that_never_ran_cline_round_trips_and_leaves_no_directory_behind() {
    let c = Canary::empty();
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "rich")), KEY);
}

#[test]
fn an_empty_catalog_round_trips_too() {
    let c = canary("existing");
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "empty")), KEY);
}

#[test]
fn the_users_own_providers_and_settings_are_kept_while_kenari_is_set_up() {
    let c = canary("existing");
    let w = with_model(world(&c, "rich"), "claude-fable-5");
    targetkit::install(&c, ID, &plan_for(&w), KEY);
    let doc = providers(&c);
    assert_eq!(
        doc["providers"]["anthropic"]["settings"]["apiKey"],
        "sk-ant-not-a-kenari-key"
    );
    assert_eq!(doc["modes"]["voiceInput"]["modelId"], "gpt-5-4-mini");
    // Their own Kenari entry is merged into, so a setting of theirs that kenari has no
    // opinion on survives; the key and the model are replaced.
    let kenari = &doc["providers"]["kenari"]["settings"];
    assert_eq!(kenari["timeout"], 60000);
    assert_eq!(kenari["apiKey"], KEY);
    assert_eq!(kenari["model"], "claude-fable-5");
    assert_eq!(doc["lastUsedProvider"], "kenari");
    assert!(c
        .read(".cline/data/settings/global-settings.json")
        .contains("readFiles"));
    assert_eq!(c.files_holding(KEY), vec![c.at(SETTINGS)]);
    // Remove gives their active provider and their own key back.
    targetkit::remove(&c, ID);
    let back = providers(&c);
    assert_eq!(back["lastUsedProvider"], "anthropic");
    assert_eq!(
        back["providers"]["kenari"]["settings"]["apiKey"],
        "kn-0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0"
    );
    assert_eq!(back["providers"]["kenari"]["settings"]["model"], "glm-5-2");
}

// ---- sync and drift (DESIGN 5.6) ----

fn set_up(c: &Canary, model: Option<&str>) -> kenari_plan::InstallPlan {
    let mut w = world(c, "rich");
    w.choices.model = model.map(str::to_string);
    let plan = plan_for(&w);
    targetkit::install(c, ID, &plan, KEY);
    plan
}

#[test]
fn sync_follows_the_chosen_model_and_the_catalog() {
    let c = canary("existing");
    set_up(&c, Some("claude-fable-5"));
    let mut w = world(&c, "rich");
    w.choices.model = Some("agnes-2-0-flash:free".into());
    let report = targetkit::sync(&c, ID, &plan_for(&w), KEY);
    assert!(report.changed());
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(s["model"], "agnes-2-0-flash:free");
    assert_eq!(s["contextWindow"], 256_000);
    // And back to none: the model fields kenari wrote are taken out again.
    w.choices.model = None;
    let report = targetkit::sync(&c, ID, &plan_for(&w), KEY);
    assert!(report.changed());
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    for gone in ["maxTokens", "contextWindow", "capabilities"] {
        assert!(s.get(gone).is_none(), "{gone} in {s}");
    }
    assert!(!targetkit::sync(&c, ID, &plan_for(&w), KEY).changed());
}

#[test]
fn an_edit_inside_kenaris_keys_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    // Cline's own model picker rewrites `model`: that is an edit inside kenari's keys.
    let file = c.at(SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("\"claude-fable-5\"", "\"hand-picked\"")).unwrap();
    let edited = std::fs::read(&file).unwrap();
    let opts = targetkit::opts_for(&plan);
    let err = install::sync(ID, &plan, KEY, &c.paths, &opts)
        .unwrap_err()
        .to_string();
    // The settings are set whole (M4-19), so the report names them, with the edit in the diff.
    assert!(err.contains("/providers/kenari/settings"), "{err}");
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("hand-picked"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), edited, "sync wrote nothing");
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("hand-picked"), "{err}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        edited,
        "remove wrote nothing"
    );
    assert!(c.manifest().harnesses.contains_key(ID));
}

// M4-1: Cline re-stamps `providers.kenari.updatedAt` on every run (docs/smoke/cline-vscode.md).
// That key is volatile: a change to it is not drift.
const RESTAMPED: &str = "2026-10-10T10:52:52.658Z";

fn restamp(c: &Canary, to: &str) {
    let file = c.at(SETTINGS);
    let mut doc = providers(c);
    doc["providers"]["kenari"]["updatedAt"] = json!(to);
    std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap() + "\n").unwrap();
}

#[test]
fn cline_restamping_updated_at_does_not_stop_sync_or_remove_and_remove_restores_the_home() {
    for scenario in ["existing", "fresh"] {
        let c = canary(scenario);
        let before = c.snapshot();
        let plan = set_up(&c, Some("claude-fable-5"));
        restamp(&c, RESTAMPED);
        // sync rewrites the key it owns, with the rest of kenari's keys.
        let opts = targetkit::opts_for(&plan);
        if let Err(e) = install::sync(ID, &plan, KEY, &c.paths, &opts) {
            panic!("{scenario}: sync stopped on Cline's own re-stamp: {e}");
        }
        assert_eq!(
            providers(&c)["providers"]["kenari"]["updatedAt"],
            NOT_STAMPED,
            "{scenario}: sync writes the key again"
        );
        restamp(&c, "2026-10-11T08:00:00.000Z");
        if let Err(e) = install::remove(ID, &c.paths, &InstallOpts::default()) {
            panic!("{scenario}: remove stopped on Cline's own re-stamp: {e}");
        }
        let diff = before.diff(&c.snapshot());
        assert!(diff.is_empty(), "{scenario}: {diff:?}");
    }
}

#[test]
fn a_restamp_next_to_a_real_edit_still_stops_and_names_only_the_real_edit() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let file = c.at(SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("\"claude-fable-5\"", "\"hand-picked\"")).unwrap();
    restamp(&c, RESTAMPED);
    let edited = std::fs::read(&file).unwrap();
    let opts = targetkit::opts_for(&plan);
    let err = install::sync(ID, &plan, KEY, &c.paths, &opts)
        .unwrap_err()
        .to_string();
    // The settings are set whole (M4-19), so the report names them, with the edit in the diff.
    assert!(err.contains("/providers/kenari/settings"), "{err}");
    assert!(!err.contains("updatedAt"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), edited, "sync wrote nothing");
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("hand-picked") && !err.contains("updatedAt"),
        "{err}"
    );
}

#[test]
fn an_edit_outside_kenaris_keys_survives_sync_and_remove() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let file = c.at(SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("claude-sonnet-5", "claude-sonnet-5-5")).unwrap();
    let again = targetkit::sync(&c, ID, &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    targetkit::remove(&c, ID);
    let after = c.read(SETTINGS);
    assert!(after.contains("claude-sonnet-5-5"), "{after}");
}

#[test]
fn rotating_the_key_rewrites_the_copy_and_the_old_one_stays_only_in_a_tracked_backup() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let new_key = "kn-d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2";
    assert!(targetkit::sync(&c, ID, &plan, new_key).changed());
    assert_eq!(c.files_holding(new_key), vec![c.at(SETTINGS)]);
    let old: Vec<PathBuf> = c.files_holding(KEY);
    assert!(old.iter().all(|p| p.starts_with(&c.paths.state)), "{old:?}");
    let tracked: Vec<PathBuf> = c.manifest().harnesses[ID]
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert!(
        old.iter().all(|p| tracked.contains(p)),
        "{old:?} not in {tracked:?}"
    );
    targetkit::remove(&c, ID);
    assert!(c.files_holding(new_key).is_empty() && c.files_holding(KEY).is_empty());
}

// ---- the secret-copy rules ----

#[test]
fn the_key_is_only_where_the_plan_declared_a_copy_and_the_file_is_private() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(c.at(SETTINGS))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    targetkit::remove(&c, ID);
    assert!(c.files_holding(KEY).is_empty());
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("existing");
    let plan = plan_for(&world(&c, "rich"));
    let before = c.snapshot();
    let err = install::install(ID, &plan, KEY, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn the_guide_describes_the_file_the_key_and_the_cli_that_shares_it() {
    let w = World::new(Vec::new());
    let guide = ClineVsCode.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("providers.json") && text.contains("kenari setup cline-vscode"));
    assert!(text.contains("cline auth") && text.contains("command line"));
    assert!(!text.contains("kn-"));
    assert!(!guide.links.is_empty());
    assert!(guide
        .links
        .iter()
        .all(|(_, url)| url.starts_with("https://")));
}

// ---- M4-19: a limit the chosen model does not publish is not left from the previous one ----

/// `w` with the detection of the canary's files, as `setup` and `sync` see the machine.
fn seen(c: &Canary, w: World) -> World {
    let probe = FakeProbe::over_home(&c.home);
    w.detection(ClineVsCode.detect(&probe, Depth::Quick))
}

fn plain_model_world(c: &Canary) -> World {
    // A chat model that publishes no limits and no reasoning.
    let mut w = World::new(vec![crate::testkit::model("plain-chat", None)]).at_home(&c.home);
    w.choices.model = Some("plain-chat".into());
    seen(c, w)
}

#[test]
fn limits_and_reasoning_of_the_persons_earlier_kenari_model_do_not_outlive_the_switch() {
    // Cline ships `kenari` as a provider, so the person may already have its settings for another
    // model: a Merge that writes only what the new model publishes would keep the old model's
    // maxTokens, contextWindow and reasoning pin under the new model's name (T5).
    let c = canary("earlier-kenari-model");
    let w = plain_model_world(&c);
    let plan = plan_for(&w);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(s["model"], "plain-chat");
    for gone in ["maxTokens", "contextWindow", "reasoning"] {
        assert!(s.get(gone).is_none(), "{gone} of the earlier model in {s}");
    }
    assert_eq!(s["capabilities"], json!(["tools"]), "{s}");
    assert_eq!(
        s["timeout"], 60000,
        "a setting kenari has no opinion on stays"
    );
    // Sync keeps it quiet, and a later model that does publish them writes them.
    let again = targetkit::sync(&c, ID, &plan_for(&plain_model_world(&c)), KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    let rich = seen(&c, with_model(world(&c, "rich"), "claude-fable-5"));
    let report = targetkit::sync(&c, ID, &plan_for(&rich), KEY);
    assert!(report.changed());
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(s["model"], "claude-fable-5");
    assert!(
        s["contextWindow"].as_u64().unwrap() > 0 && s["timeout"] == 60000,
        "{s}"
    );
    // A key of theirs that was carried over is theirs to change: not drift for sync.
    let file = c.at(SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace("\"timeout\": 60000", "\"timeout\": 90000"),
    )
    .unwrap();
    let rich = seen(&c, with_model(world(&c, "rich"), "claude-fable-5"));
    let again = targetkit::sync(&c, ID, &plan_for(&rich), KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    assert_eq!(
        providers(&c)["providers"]["kenari"]["settings"]["timeout"],
        90000
    );
    targetkit::remove(&c, ID);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(
        s["maxTokens"], 32000,
        "remove gives the person's own earlier values back: {s}"
    );
    assert_eq!(s["reasoning"]["effort"], "high");
}

// ---- M4-22: the path of a GUI target does not depend on the shell ----

fn notes(w: &World) -> Vec<String> {
    plan_for(w)
        .notices
        .iter()
        .map(|n| format!("{:?}: {}", n.level, n.text))
        .collect()
}

#[test]
fn a_relative_override_is_ignored_with_a_warning_and_is_never_a_bug_of_the_module() {
    // A relative CLINE_DIR would be relative to the editor's working directory, which kenari does not
    // know, and the executor refuses a relative path as "a bug in the harness module".
    let c = canary("existing");
    for var in ["CLINE_DIR", "CLINE_DATA_DIR"] {
        let probe = FakeProbe::over_home(&c.home)
            .with_file(".vscode/extensions/extensions.json", LIST)
            .with_env(var, "relative/dir");
        let mut probe = probe;
        probe.files.insert(
            c.home.join(".vscode/extensions/extensions.json"),
            LIST.to_string(),
        );
        let found = ClineVsCode.detect(&probe, Depth::Quick);
        assert_eq!(found.config_paths[0], c.at(SETTINGS), "{var}");
        let w = World::new(catalog("rich"))
            .at_home(&c.home)
            .env(var, "relative/dir")
            .detection(found);
        let text = notes(&w).join("\n");
        assert!(
            text.contains("Warning") && text.contains(var) && text.contains("relative"),
            "{var}: {text}"
        );
        targetkit::assert_roundtrip(&c, ID, &plan_for(&w), KEY);
    }
}

#[test]
fn an_override_the_extension_reads_moves_the_file_and_the_plan_says_the_editor_needs_it() {
    // storage-context.ts: CLINE_DATA_DIR, else CLINE_DIR + /data, read from the editor's environment.
    let probe = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LIST)
        .with_env("CLINE_DIR", "/c");
    let found = ClineVsCode.detect(&probe, Depth::Quick);
    assert_eq!(
        found.config_paths[0],
        PathBuf::from("/c/data/settings/providers.json")
    );
    let w = World::new(catalog("rich"))
        .env("CLINE_DIR", "/c")
        .detection(found);
    let text = notes(&w).join("\n");
    assert!(
        text.contains("CLINE_DIR") && text.contains("editor") && text.contains("~/.cline"),
        "{text}"
    );
    // The CLI's own variable is not the extension's: warned about, and not followed.
    let probe = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LIST)
        .with_env("CLINE_PROVIDER_SETTINGS_PATH", "/p/my.json");
    let found = ClineVsCode.detect(&probe, Depth::Quick);
    let w = World::new(catalog("rich"))
        .env("CLINE_PROVIDER_SETTINGS_PATH", "/p/my.json")
        .detection(found);
    let text = notes(&w).join("\n");
    assert!(
        text.contains("Warning")
            && text.contains("CLINE_PROVIDER_SETTINGS_PATH")
            && text.contains("CLI"),
        "{text}"
    );
}

#[test]
fn a_structured_setting_the_person_had_is_carried_over_and_the_install_is_not_refused() {
    // Merge of M4-19 (Cline) and M4-33 (volatile pointers address scalars): a setting the person
    // has next to kenari's keys can be an object (headers). It is carried over, and it is not
    // marked volatile as an object (the executor refuses that); its scalar leaves are.
    let c = canary("earlier-kenari-model");
    let file = c.at(SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace(
            "\"timeout\": 60000",
            "\"timeout\": 60000,\n        \"headers\": {\"X-Org\": \"acme\", \"X-Team\": {\"id\": 7}}",
        ),
    )
    .unwrap();
    let w = plain_model_world(&c);
    let plan = plan_for(&w);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(s["headers"]["X-Org"], "acme", "{s}");
    assert_eq!(s["headers"]["X-Team"]["id"], 7, "{s}");
}

#[test]
fn with_no_model_chosen_the_persons_model_stays_theirs_and_cline_changing_it_is_not_drift() {
    // The real Cline CLI writes `model` into the entry when it runs (docs/smoke/m4a-cline.sh); with
    // no model chosen kenari writes none, so the person's (and Cline's) `model` is not kenari's.
    let c = canary("existing");
    let plan = set_up(&c, None);
    let s = providers(&c)["providers"]["kenari"]["settings"].clone();
    assert_eq!(
        s["model"], "glm-5-2",
        "the person's model is left alone: {s}"
    );
    let file = c.at(SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace("\"glm-5-2\"", "\"deepseek-v4-1-flash\""),
    )
    .unwrap();
    let again = targetkit::sync(&c, ID, &plan_for(&world(&c, "rich")), KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    let _ = plan;
    targetkit::remove(&c, ID);
    assert!(
        providers(&c)["providers"]["kenari"]["settings"]["apiKey"]
            == "kn-0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0",
        "the person's own entry comes back"
    );
}
