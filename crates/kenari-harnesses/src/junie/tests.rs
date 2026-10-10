//! Junie CLI: detection, the plan over the catalog fixtures, setup then remove on canary
//! HOMEs, sync and drift, and the key rules (docs/m4-platform.md, section 6).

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

fn profiles(c: &Canary) -> Vec<String> {
    let dir = c.at(".junie/models");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("kenari-"))
        .collect();
    names.sort();
    names
}

fn json(c: &Canary, rel: &str) -> Value {
    serde_json::from_str(&c.read(rel)).expect("a JSON profile")
}

// ---- detection ----

#[test]
fn detect_finds_the_binary_on_path_and_reads_the_version_from_its_output() {
    let probe = FakeProbe::new().with_binary("junie").with_output(
        "junie",
        "--version",
        "Junie 26.10.5 (3579.5) (pid=7): log file: /home/u/.junie/logs/x.log\nJunie version: 26.10.5 (3579.5)\n",
    );
    let found = Junie.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.binary, Some(PathBuf::from("/usr/bin/junie")));
    assert_eq!(
        found.version.map(|v| v.to_string()).as_deref(),
        Some("26.10.5")
    );
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.junie/config.json")]
    );
}

#[test]
fn detect_finds_the_installers_binary_when_it_is_not_on_path() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.local/bin/junie", "#!/bin/sh\n")
        .with_output("junie", "--version", "Junie version: 26.10.5 (3579.5)\n");
    let found = Junie.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(
        found.binary,
        Some(PathBuf::from("/home/u/.local/bin/junie"))
    );
    assert!(found.version.is_some());
}

#[test]
fn detect_says_not_installed_on_an_empty_machine_and_follows_junie_home() {
    let absent = Junie.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!absent.installed && absent.binary.is_none() && absent.version.is_none());
    let moved = Junie.detect(
        &FakeProbe::new().with_env("JUNIE_HOME", "~/work/junie"),
        Depth::Quick,
    );
    assert_eq!(
        moved.config_paths,
        vec![PathBuf::from("/home/u/work/junie/config.json")]
    );
}

#[test]
fn junie_is_persistent_only_and_offers_a_copy_or_a_variable() {
    assert!(Junie.can_persist() && !Junie.can_launch());
    assert_eq!(Junie.strategies(None), &[Strategy::OwnedFile]);
    assert_eq!(Junie.key_placements(), &[KeyPlacement::Literal, ENV]);
    assert_eq!(Junie.protocols().len(), 3);
    let tested = Junie.tested().expect("a tested range");
    assert!(tested.matches(&"26.10.5".parse().unwrap()));
    assert!(!tested.matches(&"26.11.0".parse().unwrap()));
    assert!(Junie.launch_fails());
}

trait LaunchFails {
    fn launch_fails(&self) -> bool;
}
impl LaunchFails for Junie {
    fn launch_fails(&self) -> bool {
        World::new(Vec::new()).launch(self, &[]).is_err()
    }
}

// ---- the plan ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty"] {
        let c = Canary::empty();
        let w = world(&c, name);
        for (label, placement) in [("literal", KeyPlacement::Literal), ("env", ENV)] {
            let plan = w.install(&Junie, placement).unwrap();
            insta::assert_snapshot!(format!("{label}_{name}"), shown(&plan, &c.home));
        }
    }
}

#[test]
fn each_placement_yields_one_delivery_and_a_literal_declares_every_file_that_holds_the_key() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    let literal = w.install(&Junie, KeyPlacement::Literal).unwrap();
    assert_eq!(literal.delivery(), KeyDelivery::Literal);
    let holding: Vec<PathBuf> = literal
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::WriteOwnedFile { path, contents, .. } if contents.contains(KEY_PLACEHOLDER) => {
                Some(path.clone())
            }
            _ => None,
        })
        .collect();
    let mut declared: Vec<PathBuf> = literal
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    declared.sort();
    let mut holding_sorted = holding.clone();
    holding_sorted.sort();
    assert!(!holding.is_empty());
    assert_eq!(declared, holding_sorted);

    let env = w.install(&Junie, ENV).unwrap();
    assert!(matches!(env.delivery(), KeyDelivery::Env { .. }));
    assert!(env.secret_copies.is_empty() && env.paste.is_none());
    for op in &env.ops {
        if let Op::WriteOwnedFile { contents, .. } = op {
            assert!(!contents.contains(KEY_PLACEHOLDER));
            assert!(
                contents.contains(&format!("${{{KEY_VARIABLE}}}")),
                "{contents}"
            );
        }
    }
}

#[test]
fn a_placement_junie_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    assert!(w.install(&Junie, KeyPlacement::Paste).is_err());
    assert!(
        w.install(&Junie, KeyPlacement::Env("OTHER")).is_err(),
        "the variable is the module's own"
    );
}

#[test]
fn every_model_gets_a_profile_over_the_wire_it_is_served_on_with_the_full_endpoint_url() {
    let c = Canary::empty();
    let plan = world(&c, "rich").install(&Junie, ENV).unwrap();
    let mut by_file = std::collections::BTreeMap::new();
    for op in &plan.ops {
        if let Op::WriteOwnedFile { path, contents, .. } = op {
            let v: Value = serde_json::from_str(contents).unwrap();
            by_file.insert(path.file_name().unwrap().to_string_lossy().into_owned(), v);
        }
    }
    let fable = &by_file["kenari-claude-fable-5.json"];
    assert_eq!(fable["apiType"], "Anthropic");
    assert_eq!(fable["baseUrl"], "https://kenari.id/v1/messages");
    assert_eq!(fable["maxContextLength"], 1_000_000);
    assert_eq!(fable["providerName"], "Kenari");
    let free = &by_file["kenari-agnes-2-0-flash-free.json"];
    assert_eq!(
        free["id"], "agnes-2-0-flash:free",
        "the id is the model's, the file name is the slug"
    );
    assert_eq!(free["apiType"], "OpenAICompletion");
    assert_eq!(free["baseUrl"], "https://kenari.id/v1/chat/completions");
    assert!(
        !by_file.contains_key("kenari-legacy-chat-1.json"),
        "a model that cannot call tools is not in the agentic preset"
    );
}

#[test]
fn an_empty_catalog_installs_nothing_and_says_so() {
    let c = Canary::empty();
    let plan = world(&c, "empty")
        .install(&Junie, KeyPlacement::Literal)
        .unwrap();
    assert!(plan.ops.is_empty() && plan.secret_copies.is_empty());
    assert!(
        plan.notices.iter().any(|n| n.text.contains("no model")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn catalog_text_reaches_the_profiles_only_as_data() {
    let mut models = catalog("rich");
    models[1].name = Some("Evil ${KENARI_JUNIE_KEY} `x` $(y)\n\"quoted\"".to_string());
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&Junie, ENV)
        .unwrap();
    for op in &plan.ops {
        if let Op::WriteOwnedFile { contents, .. } = op {
            let v: Value = serde_json::from_str(contents).expect("still one JSON document");
            let shown = v["displayName"].as_str().unwrap();
            assert!(!shown.contains('$') && !shown.contains('\n'), "{shown:?}");
        }
    }
}

// ---- setup then remove, byte for byte ----

#[test]
fn setup_then_remove_is_byte_identical_for_every_placement_on_every_home() {
    for scenario in ["existing", "fresh"] {
        for (label, placement) in each(Junie.key_placements()) {
            for catalog_name in ["rich", "sparse", "empty", "live"] {
                let c = canary("junie", scenario);
                let plan = world(&c, catalog_name).install(&Junie, placement).unwrap();
                targetkit::assert_roundtrip(&c, "junie", &plan, KEY);
                let _ = &label;
            }
        }
    }
    // The app was never started: no ~/.junie at all. kenari makes the directories and
    // takes them away again.
    for (_, placement) in each(Junie.key_placements()) {
        let c = Canary::empty();
        let plan = world(&c, "live").install(&Junie, placement).unwrap();
        targetkit::assert_roundtrip(&c, "junie", &plan, KEY);
    }
}

#[test]
fn the_users_own_profiles_and_settings_are_untouched_while_kenari_is_set_up() {
    let c = canary("junie", "existing");
    let plan = world(&c, "rich")
        .install(&Junie, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    targetkit::install(&c, "junie", &plan, KEY);
    let diff = before.diff(&c.snapshot());
    assert!(
        diff.iter().all(|line| line.contains("kenari-")),
        "only kenari's own profile files may differ: {diff:?}"
    );
    assert!(c
        .read(".junie/models/ollama-qwen3.json")
        .contains("sk-not-a-kenari-key-local-ollama"));
    assert!(c
        .read(".junie/models/team-proxy.json")
        .contains("${TEAM_LLM_KEY}"));
    assert!(c
        .read(".junie/config.json")
        .contains("shareAnonymousStatistics"));
    let profile = json(&c, ".junie/models/kenari-claude-fable-5.json");
    assert_eq!(profile["apiKey"], KEY);
}

#[test]
fn a_profile_the_user_wrote_by_hand_under_our_name_is_not_overwritten() {
    let c = canary("junie", "existing-own-kenari");
    let plan = world(&c, "sparse")
        .install(&Junie, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    let err = install::install("junie", &plan, KEY, &c.paths, &targetkit::opts_for(&plan))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("kenari-glm-5-2.json") && err.contains("will not overwrite"),
        "{err}"
    );
    assert!(before.diff(&c.snapshot()).is_empty(), "nothing was written");
}

// ---- sync and drift ----

fn set_up(c: &Canary, catalog_name: &str, placement: KeyPlacement) -> kenari_plan::InstallPlan {
    let plan = world(c, catalog_name).install(&Junie, placement).unwrap();
    targetkit::install(c, "junie", &plan, KEY);
    plan
}

#[test]
fn sync_follows_the_catalog_both_ways_and_remove_still_restores_everything() {
    let c = canary("junie", "existing");
    let before = c.snapshot();
    set_up(&c, "live", KeyPlacement::Literal);
    let live = profiles(&c);
    assert!(live.len() > 50, "{} profiles", live.len());

    // A catalog that lost most of its models: the profiles of the ones gone go too.
    let sparse = world(&c, "sparse")
        .install(&Junie, KeyPlacement::Literal)
        .unwrap();
    let report = targetkit::sync(&c, "junie", &sparse, KEY);
    assert!(report.changed());
    assert_eq!(profiles(&c), vec!["kenari-glm-5-2.json".to_string()]);

    // And back: they come back, the user's own never moved.
    let rich = world(&c, "live")
        .install(&Junie, KeyPlacement::Literal)
        .unwrap();
    targetkit::sync(&c, "junie", &rich, KEY);
    assert_eq!(profiles(&c), live);
    targetkit::remove(&c, "junie");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn an_edit_inside_a_profile_stops_sync_and_remove_and_changes_nothing() {
    let c = canary("junie", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let path = c.at(".junie/models/kenari-claude-fable-5.json");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("Kenari Claude Fable 5", "My Fable")).unwrap();
    let edited = c.snapshot();

    let err = install::sync("junie", &plan, KEY, &c.paths, &targetkit::opts_for(&plan))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("kenari-claude-fable-5.json") && err.contains("edited after kenari wrote it"),
        "{err}"
    );
    assert!(edited.diff(&c.snapshot()).is_empty(), "sync wrote nothing");

    let err = install::remove("junie", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("will not delete it"), "{err}");
    assert!(
        edited.diff(&c.snapshot()).is_empty(),
        "remove wrote nothing"
    );
    assert!(
        c.manifest().harnesses.contains_key("junie"),
        "and the record stays"
    );
}

#[test]
fn a_profile_the_user_added_beside_ours_survives_sync_and_remove() {
    let c = canary("junie", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    c.write(".junie/models/kenari-mine.json", "{\"id\": \"mine\"}\n");
    let again = targetkit::sync(&c, "junie", &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    targetkit::remove(&c, "junie");
    assert!(c.read(".junie/models/kenari-mine.json").contains("mine"));
}

#[test]
fn rotating_the_key_rewrites_every_copy_and_the_old_key_stays_only_in_tracked_backups() {
    let c = canary("junie", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let report = targetkit::sync(&c, "junie", &plan, KEY2);
    assert!(report.changed());
    let holding = c.files_holding(KEY2);
    let mut declared: Vec<PathBuf> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    declared.sort();
    assert_eq!(holding, declared);
    let tracked: Vec<PathBuf> = c.manifest().harnesses["junie"]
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
    targetkit::remove(&c, "junie");
    assert!(c.files_holding(KEY).is_empty() && c.files_holding(KEY2).is_empty());
}

// ---- the key rules ----

#[test]
fn the_key_is_only_where_the_plan_declared_a_copy_and_a_variable_plan_holds_none() {
    let c = canary("junie", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    targetkit::remove(&c, "junie");
    let c = canary("junie", "existing");
    set_up(&c, "rich", ENV);
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("junie", "existing");
    let plan = world(&c, "rich")
        .install(&Junie, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    let err = install::install("junie", &plan, KEY, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn the_fixtures_hold_no_kenari_shaped_key() {
    assert_no_kenari_key_in_fixtures("junie");
}

#[test]
fn the_guide_has_steps_and_a_link() {
    let w = World::new(catalog("rich"));
    let guide = Junie.guide(&w.shared());
    assert!(!guide.steps.is_empty() && !guide.links.is_empty());
    assert!(guide
        .steps
        .iter()
        .any(|s| s.contains("/v1/chat/completions")));
}
