//! M4 targets A through the real binary and the fake gateway (docs/m4-spec.md D3, D6): Kilo
//! (the CLI and the extensions that share its files), Cline for VS Code, Zoo Code, Continue and
//! Claude Code Router. `setup` then `sync` then `remove` with the server-side child lifecycle
//! asserted, the files byte for byte, and the grouping `setup` shows.

mod common;

use common::persist::Rig;
use common::{contains, lacks, stdout};
use serde_json::Value;

const KILO_CONFIG: &str = ".config/kilo/kilo.jsonc";
const KILO_AUTH: &str = ".local/share/kilo/auth.json";

fn rig_with(id: &str, scenario: &str) -> Rig {
    let rig = Rig::new();
    rig.use_fixture(id, scenario);
    rig.login();
    rig
}

fn read_json(rig: &Rig, rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(rig.at(rel)).unwrap()).unwrap()
}

// ---- Kilo ----

#[test]
fn kilo_with_only_the_extension_is_configured_in_place_without_asking_for_persist() {
    // The existing fixture has the Kilo Code extension in VS Code's list, a config and an
    // auth file, and no `kilo` program on the PATH: nothing to run through kenari.
    let rig = rig_with("kilo", "existing");
    let before = rig.snapshot();
    let out = rig.kenari(&["setup", "kilo", "--plan"]).assert().success();
    let text = stdout(&out);
    contains(&text, "will be configured in place: Kilo");
    contains(&text, "kilo.jsonc");
    contains(&text, "auth.json");
    assert!(before.diff(&rig.snapshot()).is_empty());

    rig.kenari(&["setup", "kilo", "--yes"]).assert().success();
    let children = rig.gw.children();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].label, "kenari-cli \u{b7} kilo \u{b7} testhost");
    let auth = read_json(&rig, KILO_AUTH);
    assert_eq!(auth["kenari"]["key"], children[0].key.as_str());
    assert_eq!(auth["openrouter"]["key"], "sk-or-v1-not-a-kenari-key");
    let config = std::fs::read_to_string(rig.at(KILO_CONFIG)).unwrap();
    contains(&config, "// Kilo settings. My own providers");
    contains(&config, "\"baseURL\": \"http://127.0.0.1:");
    lacks(&config, &children[0].key);
}

#[test]
fn kilo_setup_sync_remove_through_the_binary_restores_home_and_revokes_the_child() {
    let rig = rig_with("kilo", "existing");
    let before = rig.snapshot();
    rig.kenari(&["setup", "kilo", "--yes"]).assert().success();
    let child = rig.gw.children().remove(0);
    assert!(rig
        .files_holding(&child.key)
        .iter()
        .any(|p| p.ends_with("kilo/auth.json")));

    // A second sync with the same catalog changes nothing and mints nothing.
    let after_setup = rig.snapshot();
    rig.kenari(&["sync", "kilo"]).assert().success();
    assert!(after_setup.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.gw.children().len(), 1);

    // The dashboard revokes the child: sync mints a new one and rewrites the copy.
    rig.gw.revoke_child(&child.id);
    rig.kenari(&["sync", "kilo"]).assert().success();
    let children = rig.gw.children();
    assert_eq!(children.len(), 2);
    let fresh = children.iter().find(|c| c.active).unwrap();
    assert_ne!(fresh.id, child.id);
    assert_eq!(
        read_json(&rig, KILO_AUTH)["kenari"]["key"],
        fresh.key.as_str()
    );

    rig.kenari(&["remove", "kilo"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(
        rig.gw.children().iter().all(|c| !c.active),
        "no active child is left"
    );
    assert!(rig.files_holding(&fresh.key).is_empty());
    assert!(rig.files_holding(&child.key).is_empty());
}

#[test]
fn logout_revokes_kilos_key_names_the_file_that_still_holds_it_and_remove_still_cleans_up() {
    let rig = rig_with("kilo", "existing");
    let before = rig.snapshot();
    rig.kenari(&["setup", "kilo", "--yes"]).assert().success();
    let child = rig.gw.children().remove(0);
    let out = rig.kenari(&["logout"]).assert().success();
    assert!(rig.gw.children().iter().all(|c| !c.active));
    // The dead key is where Kilo reads it, and logout says where.
    assert_eq!(rig.files_holding(&child.key), vec![rig.at(KILO_AUTH)]);
    contains(&common::stderr(&out), "auth.json");
    // `remove` has nothing to revoke any more and still gives the files back.
    rig.kenari(&["remove", "kilo"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.files_holding(&child.key).is_empty());
}

#[test]
fn kenari_kilo_with_only_the_extension_says_there_is_no_cli_to_start() {
    let rig = rig_with("kilo", "existing");
    let out = rig.kenari(&["kilo"]).assert().failure();
    contains(&common::stderr(&out), "not on the PATH");
    assert!(rig.gw.children().is_empty());
}
