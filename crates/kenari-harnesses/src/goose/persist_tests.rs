//! Goose desktop (M4): the persistent provider files. Detection of an app with no CLI, the
//! plan over the catalog fixtures, setup then remove on canary HOMEs, sync and drift, and
//! the key rules (docs/m4-platform.md, section 6). The launch plan's own tests are in
//! `tests.rs`.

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

const DIR: &str = ".config/goose/custom_providers";

fn provider(c: &Canary, file: &str) -> Value {
    serde_json::from_str(&c.read(&format!("{DIR}/{file}"))).expect("a provider file")
}

fn kenari_files(c: &Canary) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(c.at(DIR))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("kenari"))
        .collect();
    names.sort();
    names
}

// ---- detection of the desktop app ----

#[test]
fn an_app_with_no_cli_is_installed_when_its_config_directory_is_there() {
    let desktop_only = FakeProbe::new().with_file("/home/u/.config/goose/config.yaml", "A: 1\n");
    let found = Goose.detect(&desktop_only, Depth::Quick);
    assert!(found.installed && found.binary.is_none() && found.version.is_none());
    let empty = Goose.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!empty.installed, "an empty machine has no Goose");
}

#[test]
fn the_cli_still_wins_and_keeps_its_version_and_path() {
    let probe = FakeProbe::new()
        .with_binary("goose")
        .with_file("/home/u/.config/goose/config.yaml", "A: 1\n")
        .with_output("goose", "--version", " 1.54.0\n");
    let found = Goose.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.binary, Some(PathBuf::from("/usr/bin/goose")));
    assert_eq!(
        found.version.map(|v| v.to_string()).as_deref(),
        Some("1.54.0")
    );
}

#[test]
fn goose_runs_through_kenari_and_is_also_installed_in_place() {
    assert!(Goose.can_launch() && Goose.can_persist());
    assert_eq!(
        Goose.strategies(None),
        [
            Strategy::Env,
            Strategy::ShadowHome,
            Strategy::Router,
            Strategy::OwnedFile
        ]
    );
    assert_eq!(
        Goose.key_placements(),
        &[KeyPlacement::Literal, KeyPlacement::Paste]
    );
    let range = Goose.tested().unwrap();
    assert!(
        range.matches(&"1.54.0".parse().unwrap()),
        "smoked on 1.54.0"
    );
    assert!(!range.matches(&"1.55.0".parse().unwrap()));
}

// ---- the plan ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty"] {
        let c = Canary::empty();
        let w = world(&c, name);
        for (label, placement) in [
            ("literal", KeyPlacement::Literal),
            ("paste", KeyPlacement::Paste),
        ] {
            let plan = w.install(&Goose, placement).unwrap();
            insta::assert_snapshot!(format!("{label}_{name}"), shown(&plan, &c.home));
        }
    }
}

#[test]
fn each_placement_yields_one_delivery_and_a_literal_declares_exactly_the_files_with_the_key() {
    let c = Canary::empty();
    let w = world(&c, "live");
    let literal = w.install(&Goose, KeyPlacement::Literal).unwrap();
    assert_eq!(literal.delivery(), KeyDelivery::Literal);
    let mut holding: Vec<PathBuf> = literal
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
    holding.sort();
    declared.sort();
    assert_eq!(declared, holding);
    assert_eq!(
        declared.len(),
        3,
        "Chat, Responses and Messages on the live catalog"
    );

    let paste = w.install(&Goose, KeyPlacement::Paste).unwrap();
    assert!(matches!(paste.delivery(), KeyDelivery::Paste { .. }));
    assert!(paste.secret_copies.is_empty() && paste.env_key.is_none());
    assert!(paste.ops.iter().any(
        |op| matches!(op, Op::Instruct { steps } if steps[0].contains("Paste the Kenari key"))
    ));
    for op in &paste.ops {
        if let Op::WriteOwnedFile { contents, .. } = op {
            assert!(!contents.contains(KEY_PLACEHOLDER) && !contents.contains("Authorization"));
            assert!(contents.contains(KEY_VARIABLE), "{contents}");
        }
    }
}

#[test]
fn a_placement_goose_does_not_offer_is_refused() {
    let c = Canary::empty();
    // A variable is not offered: the desktop app cannot see a shell's exports, and the order
    // of the walk would never reach it after the paste.
    for placement in [KeyPlacement::Env(KEY_VARIABLE), KeyPlacement::Env("OTHER")] {
        assert!(world(&c, "rich").install(&Goose, placement).is_err());
    }
}

#[test]
fn the_providers_are_the_launch_plans_with_the_gateway_as_the_address_and_the_key_in_a_header() {
    let c = Canary::empty();
    let plan = world(&c, "live")
        .install(&Goose, KeyPlacement::Literal)
        .unwrap();
    let mut files = std::collections::BTreeMap::new();
    for op in &plan.ops {
        if let Op::WriteOwnedFile { path, contents, .. } = op {
            files.insert(
                path.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str::<Value>(contents).unwrap(),
            );
        }
    }
    let names: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "kenari-messages.json",
            "kenari-responses.json",
            "kenari.json"
        ]
    );
    let chat = &files["kenari.json"];
    assert_eq!(chat["engine"], "openai");
    assert_eq!(chat["base_url"], "https://kenari.id");
    assert_eq!(chat["base_path"], "v1/chat/completions?");
    assert_eq!(chat["requires_auth"], false);
    assert_eq!(chat["api_key_env"], "");
    assert_eq!(
        chat["headers"]["Authorization"],
        format!("Bearer {KEY_PLACEHOLDER}")
    );
    assert_eq!(chat["dynamic_models"], false);
    let responses = &files["kenari-responses.json"];
    assert_eq!(responses["base_path"], "v1/responses");
    let messages = &files["kenari-messages.json"];
    assert_eq!(messages["engine"], "anthropic");
    assert_eq!(messages["base_url"], "https://kenari.id");
    assert!(
        messages["base_path"].is_null(),
        "Goose writes null for no path"
    );
    for v in files.values() {
        assert!(
            !v.to_string().contains("kenari:router"),
            "no router address in a persistent file: {v}"
        );
    }
    let paste = world(&c, "live")
        .install(&Goose, KeyPlacement::Paste)
        .unwrap();
    let Some(Op::WriteOwnedFile { contents, .. }) = paste.ops.first() else {
        panic!("a file first");
    };
    let v: Value = serde_json::from_str(contents).unwrap();
    assert_eq!(v["requires_auth"], true);
    assert_eq!(v["api_key_env"], KEY_VARIABLE);
    assert!(v["headers"].is_null(), "no header in the paste placement");
}

#[test]
fn an_empty_catalog_installs_nothing_and_says_so() {
    let c = Canary::empty();
    let plan = world(&c, "empty")
        .install(&Goose, KeyPlacement::Paste)
        .unwrap();
    assert!(plan
        .ops
        .iter()
        .all(|op| !matches!(op, Op::WriteOwnedFile { .. })));
    assert!(plan.notices.iter().any(|n| n.text.contains("no model")));
}

#[test]
fn catalog_text_reaches_the_provider_files_only_as_data() {
    let mut models = catalog("rich");
    models[1].id = "agnes-2-0-flash:free".to_string();
    models[1].name = Some("Evil ${KENARI_GOOSE_KEY} `x` $(y)".to_string());
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&Goose, KeyPlacement::Paste)
        .unwrap();
    for op in &plan.ops {
        if let Op::WriteOwnedFile { contents, .. } = op {
            let _: Value = serde_json::from_str(contents).expect("still one JSON document");
            assert!(
                !contents.contains("Evil"),
                "Goose shows ids, not names: {contents}"
            );
        }
    }
}

// ---- setup then remove, byte for byte ----

#[test]
fn setup_then_remove_is_byte_identical_for_every_placement_on_every_home() {
    for scenario in ["existing", "fresh"] {
        for (_, placement) in each(Goose.key_placements()) {
            for catalog_name in ["rich", "sparse", "empty", "live"] {
                let c = canary("goose", scenario);
                let plan = world(&c, catalog_name).install(&Goose, placement).unwrap();
                targetkit::assert_roundtrip(&c, "goose", &plan, KEY);
            }
        }
    }
    for (_, placement) in each(Goose.key_placements()) {
        let c = Canary::empty();
        let plan = world(&c, "live").install(&Goose, placement).unwrap();
        targetkit::assert_roundtrip(&c, "goose", &plan, KEY);
    }
}

#[test]
fn the_users_own_provider_secrets_and_config_are_untouched_while_kenari_is_set_up() {
    let c = canary("goose", "existing");
    let plan = world(&c, "live")
        .install(&Goose, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    targetkit::install(&c, "goose", &plan, KEY);
    let diff = before.diff(&c.snapshot());
    assert!(
        diff.iter().all(|line| line.contains("/kenari")),
        "only kenari's own provider files may differ: {diff:?}"
    );
    assert!(c
        .read(".config/goose/secrets.yaml")
        .contains("sk-ant-not-a-kenari-key"));
    assert!(c.read(".config/goose/config.yaml").contains("# my default"));
    assert!(provider(&c, "custom_ollama.json")["api_key_env"] == "CUSTOM_OLLAMA_API_KEY");
    assert_eq!(
        provider(&c, "kenari.json")["headers"]["Authorization"],
        format!("Bearer {KEY}")
    );
}

#[test]
fn a_provider_file_the_user_wrote_by_hand_under_our_name_is_not_overwritten() {
    let c = canary("goose", "existing-own-kenari");
    let plan = world(&c, "rich")
        .install(&Goose, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    let err = install::install("goose", &plan, KEY, &c.paths, &targetkit::opts_for(&plan))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("kenari.json") && err.contains("will not overwrite"),
        "{err}"
    );
    assert!(before.diff(&c.snapshot()).is_empty(), "nothing was written");
}

// ---- sync and drift ----

fn set_up(c: &Canary, catalog_name: &str, placement: KeyPlacement) -> kenari_plan::InstallPlan {
    let plan = world(c, catalog_name).install(&Goose, placement).unwrap();
    targetkit::install(c, "goose", &plan, KEY);
    plan
}

#[test]
fn sync_follows_the_catalog_and_drops_the_provider_whose_models_are_gone() {
    let c = canary("goose", "existing");
    let before = c.snapshot();
    set_up(&c, "live", KeyPlacement::Literal);
    assert_eq!(
        kenari_files(&c),
        [
            "kenari-messages.json",
            "kenari-responses.json",
            "kenari.json"
        ]
    );
    let sparse = world(&c, "sparse")
        .install(&Goose, KeyPlacement::Literal)
        .unwrap();
    assert!(targetkit::sync(&c, "goose", &sparse, KEY).changed());
    assert_eq!(kenari_files(&c), ["kenari.json"]);
    let live = world(&c, "live")
        .install(&Goose, KeyPlacement::Literal)
        .unwrap();
    targetkit::sync(&c, "goose", &live, KEY);
    assert_eq!(kenari_files(&c).len(), 3);
    targetkit::remove(&c, "goose");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn an_edit_in_a_provider_file_stops_sync_and_remove_and_changes_nothing() {
    let c = canary("goose", "existing");
    let plan = set_up(&c, "live", KeyPlacement::Paste);
    // A real edit of a value kenari wrote (the form's other fields): Goose's plain save of the
    // provider is not one (see the M4-17 tests), a changed description is.
    let path = c.at(&format!("{DIR}/kenari.json"));
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["description"] = Value::from("Custom Kenari provider");
    std::fs::write(&path, serde_json::to_string(&v).unwrap()).unwrap();
    let edited = c.snapshot();

    let err = install::sync("goose", &plan, KEY, &c.paths, &targetkit::opts_for(&plan))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("kenari.json") && err.contains("edited after kenari wrote it"),
        "{err}"
    );
    let err = install::remove("goose", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("will not delete it"), "{err}");
    assert!(edited.diff(&c.snapshot()).is_empty(), "nothing was written");
    assert!(c.manifest().harnesses.contains_key("goose"));
}

#[test]
fn rotating_the_key_rewrites_every_copy_and_the_old_key_stays_only_in_tracked_backups() {
    let c = canary("goose", "existing");
    let plan = set_up(&c, "live", KeyPlacement::Literal);
    assert!(targetkit::sync(&c, "goose", &plan, KEY2).changed());
    let mut declared: Vec<PathBuf> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    declared.sort();
    assert_eq!(c.files_holding(KEY2), declared);
    let tracked: Vec<PathBuf> = c.manifest().harnesses["goose"]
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
    targetkit::remove(&c, "goose");
    assert!(c.files_holding(KEY).is_empty() && c.files_holding(KEY2).is_empty());
}

// ---- the key rules ----

#[test]
fn the_key_is_only_where_the_plan_declared_a_copy_and_a_paste_plan_holds_none() {
    let c = canary("goose", "existing");
    let plan = set_up(&c, "live", KeyPlacement::Literal);
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    {
        let c = canary("goose", "existing");
        set_up(&c, "live", KeyPlacement::Paste);
        assert!(
            c.files_holding(KEY).is_empty(),
            "{:?}",
            c.files_holding(KEY)
        );
    }
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("goose", "existing");
    let plan = world(&c, "rich")
        .install(&Goose, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    let err = install::install("goose", &plan, KEY, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn the_fixtures_hold_no_kenari_shaped_key() {
    assert_no_kenari_key_in_fixtures("goose");
}

#[test]
fn the_launch_plan_does_not_change_because_the_provider_is_also_installed() {
    // A launch replaces custom_providers/kenari*.json in its mirror with router-addressed
    // files (ShadowContent::Replace), so an installed provider and a launch do not meet.
    let w = World::new(catalog("live"));
    let plan = w.launch(&Goose, &[]).unwrap();
    assert!(plan.router.is_some() && plan.shadows.len() == 1);
}

// ---- M4-17: Goose's paste step leaves sync and remove working ----
//
// Goose 1.54.0 (and 1.53.0, identical): a provider of type Custom is configured in the desktop
// app through its custom-provider form (`ProviderGrid.tsx`: `configureProviderViaModal` opens
// `CustomProviderForm` for `provider_type === 'Custom'`), and saving it calls
// `providers/custom/update`, which serializes the whole `DeclarativeProviderConfig` again:
// every field Goose knows, nulls included, in its own order, each model with its cost fields.
// docs/smoke/m4f-goose-paste.py ran that on the real CLI (`goose acp`) over the files kenari
// wrote; the fixtures are what came back, with the fake gateway's address replaced by the real
// one and the child key by the placeholder. kenari writes its files in that very form, so the
// save changes nothing, and neither sync nor remove sees an edit.

fn goose_wrote(placement: &str, file: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/goose-rewritten-1.54")
            .join(placement)
            .join(file),
    )
    .expect("a captured file")
}

fn owned_files(plan: &kenari_plan::InstallPlan) -> Vec<(String, String)> {
    plan.ops
        .iter()
        .filter_map(|op| match op {
            Op::WriteOwnedFile { path, contents, .. } => Some((
                path.file_name().unwrap().to_string_lossy().into_owned(),
                contents.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn kenari_writes_each_provider_file_in_the_form_goose_saves_it_back_in() {
    let c = Canary::empty();
    for (placement, dir) in [
        (KeyPlacement::Paste, "paste"),
        (KeyPlacement::Literal, "literal"),
    ] {
        let plan = world(&c, "live").install(&Goose, placement).unwrap();
        let files = owned_files(&plan);
        assert_eq!(files.len(), 3, "{dir}");
        for (name, contents) in files {
            assert_eq!(contents, goose_wrote(dir, &name), "{dir}/{name}");
        }
    }
}

#[test]
fn the_paste_step_then_sync_and_remove_succeed_and_remove_revokes() {
    for (placement, dir) in [
        (KeyPlacement::Paste, "paste"),
        (KeyPlacement::Literal, "literal"),
    ] {
        let c = canary("goose", "existing");
        let plan = set_up(&c, "live", placement);
        let set_up_state = c.snapshot();
        // The person saves the provider in Goose: it writes the file it read, in its own form.
        for (name, _) in owned_files(&plan) {
            let saved = goose_wrote(dir, &name).replace(kenari_plan::KEY_PLACEHOLDER, KEY);
            std::fs::write(c.at(&format!("{DIR}/{name}")), saved).unwrap();
        }
        assert!(
            set_up_state.diff(&c.snapshot()).is_empty(),
            "{dir}: Goose's save left the files as kenari wrote them: {:?}",
            set_up_state.diff(&c.snapshot())
        );
        let report = targetkit::sync(&c, "goose", &plan, KEY);
        assert!(!report.changed(), "{dir}: {:?}", report.changes);
        let removed = targetkit::remove(&c, "goose");
        assert!(removed.changed(), "{dir}");
        assert!(!c.manifest().harnesses.contains_key("goose"), "{dir}");
        assert!(kenari_files(&c).is_empty(), "{dir}");
    }
}

#[test]
fn the_paste_plan_says_where_goose_keeps_the_pasted_key_and_that_the_files_survive_the_save() {
    let c = Canary::empty();
    let paste = world(&c, "live")
        .install(&Goose, KeyPlacement::Paste)
        .unwrap();
    let text: Vec<&str> = paste.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(
        text.iter()
            .any(|t| t.contains("secrets.yaml") && t.contains("keyring") && t.contains("remove")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.contains("saves") && t.contains("sync")),
        "{text:?}"
    );
}
