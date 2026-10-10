//! M4 end to end (docs/m4-spec.md D1, D2, D4, D6): `setup`, `sync`, `remove`, `login` and
//! `logout` through the real binary against the fake gateway, with the fake persistent
//! targets, asserting what happens on the server side as well: which children exist, which
//! are revoked, which key authenticates.

mod common;

use common::persist::{Rig, LOGIN, OTHER_LOGIN};
use common::{contains, lacks, stderr, stdout};
use serde_json::json;

const SETTINGS: &str = ".config/fake-literal/settings.jsonc";

fn rig_with_literal(scenario: &str) -> Rig {
    let rig = Rig::new();
    rig.use_fixture("fake-literal", scenario);
    rig.login();
    rig
}

// ---- setup ----

#[test]
fn setup_plan_shows_the_grouped_plan_and_changes_nothing_anywhere() {
    let rig = rig_with_literal("existing");
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "fake-literal", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "will be configured in place: Fake Literal");
    contains(&text, "settings.jsonc");
    contains(&text, "plain text");
    contains(&text, "separate key you can revoke");
    // The closing note is a note: it goes to stderr, with the other notes.
    contains(&stderr(&out), "nothing was changed (--plan)");
    lacks(&text, "kn-1");
    lacks(&text, "dryrun");
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.gw.children().is_empty(), "no key is minted by a plan");
    assert_eq!(rig.manifest(), json!({}));
}

#[test]
fn setup_yes_mints_a_child_for_the_tool_and_host_and_stores_that_key_not_the_login_key() {
    let rig = rig_with_literal("existing");
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    contains(&stdout(&out), "will be configured in place: Fake Literal");

    let children = rig.gw.children();
    assert_eq!(children.len(), 1);
    assert_eq!(
        children[0].label,
        "kenari-cli \u{b7} fake-literal \u{b7} testhost"
    );
    assert!(children[0].active);
    // The copy in the app's file is the child, never the login key.
    assert_eq!(rig.literal_key().as_deref(), Some(children[0].key.as_str()));
    assert!(!rig
        .files_holding(LOGIN)
        .iter()
        .any(|p| p.starts_with(rig.home())));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(rig.at(SETTINGS))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    // kenari remembers the child by id and a short prefix; the key is in the credential store.
    let manifest = rig.manifest();
    let record = &manifest["children"]["fake-literal"];
    assert_eq!(record["id"], children[0].id);
    assert_eq!(record["host"], "testhost");
    assert!(!record["prefix"]
        .as_str()
        .unwrap()
        .contains(&children[0].key));
    assert_eq!(manifest["harnesses"]["fake-literal"]["key_kind"], "child");
    assert_eq!(
        manifest["harnesses"]["fake-literal"]["placement"],
        "literal"
    );
    assert_eq!(rig.stored_children()["fake-literal"], children[0].key);
    let in_manifest =
        std::fs::read_to_string(rig.kenari_home().join("state/manifest.json")).unwrap();
    lacks(&in_manifest, &children[0].key);
    lacks(&in_manifest, LOGIN);
}

#[test]
fn setup_reuses_the_child_it_already_minted() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let first = rig.gw.children();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    assert_eq!(rig.gw.children().len(), 1, "one child per (harness, host)");
    assert_eq!(rig.gw.children()[0].id, first[0].id);
}

#[test]
fn without_a_terminal_and_without_yes_a_plain_text_copy_is_refused_and_nothing_is_minted() {
    let rig = rig_with_literal("existing");
    let before = rig.snapshot();
    let out = rig.kenari(&["setup", "fake-literal"]).assert().code(1);
    let err = stderr(&out);
    contains(&err, "plain text");
    contains(&err, "--yes");
    assert!(rig.gw.children().is_empty());
    assert!(before.diff(&rig.snapshot()).is_empty());
}

#[test]
fn a_target_that_is_not_installed_is_named_and_nothing_happens() {
    let rig = Rig::new();
    rig.login();
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "Fake Literal is not installed");
    assert!(rig.gw.children().is_empty());
}

#[test]
fn an_unknown_harness_is_an_error_that_suggests_the_list() {
    let rig = Rig::new();
    rig.login();
    let out = rig
        .kenari(&["setup", "no-such-thing", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "unknown command or harness `no-such-thing`");
}

#[test]
fn persistent_setup_for_a_cli_without_a_target_module_runs_it_through_kenari() {
    // Crush has no persistent target (Kilo had none when the platform was written; it has
    // one now, `tests/targets_a.rs`).
    let rig = Rig::new();
    rig.login();
    let crush = rig.bin().join("crush");
    std::fs::write(&crush, "#!/bin/sh\necho 0.9.3\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&crush, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = rig
        .kenari(&["setup", "crush", "--persist", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "will run through kenari: Crush");
    contains(&text, "no persistent setup yet");
    // Nothing was minted or written for it.
    assert!(rig.gw.children().is_empty());
}

// ---- remove ----

#[test]
fn setup_then_remove_restores_home_byte_for_byte_and_revokes_and_forgets_the_child() {
    let rig = rig_with_literal("existing");
    let before = rig.snapshot();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    assert!(!before.diff(&rig.snapshot()).is_empty());

    let out = rig.kenari(&["remove", "fake-literal"]).assert().success();
    contains(&stdout(&out), "revoked");

    let diff = before.diff(&rig.snapshot());
    assert!(diff.is_empty(), "{diff:?}");
    assert!(
        !rig.gw.children()[0].active,
        "the child is revoked on the server"
    );
    let manifest = rig.manifest();
    assert!(
        manifest["children"]
            .as_object()
            .is_none_or(|m| m.is_empty()),
        "{manifest}"
    );
    assert!(
        manifest["harnesses"]
            .as_object()
            .is_none_or(|m| m.is_empty()),
        "{manifest}"
    );
    assert_eq!(rig.stored_children(), json!({}));
    assert!(
        rig.files_holding(&child.key).is_empty(),
        "{:?}",
        rig.files_holding(&child.key)
    );
}

#[test]
fn remove_plan_changes_nothing_and_says_which_key_it_would_revoke() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let before = rig.snapshot();
    let out = rig
        .kenari(&["remove", "fake-literal", "--plan"])
        .assert()
        .success();
    contains(&stdout(&out), "would revoke");
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert!(rig.gw.children()[0].active);
    assert_ne!(rig.manifest()["harnesses"], json!({}));
}

#[test]
fn remove_needs_names_or_all_and_all_removes_everything() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("fake-env", "existing");
    rig.kenari(&["setup", "fake-literal", "fake-env", "--yes"])
        .assert()
        .success();
    assert_eq!(rig.gw.children().len(), 2);
    rig.kenari(&["remove"]).assert().code(2);
    rig.kenari(&["remove", "--all"]).assert().success();
    assert!(rig.gw.children().iter().all(|c| !c.active));
    assert_eq!(rig.stored_children(), json!({}));
}

#[test]
fn removing_something_never_set_up_is_a_warning_and_an_unknown_name_is_an_error() {
    let rig = rig_with_literal("existing");
    let out = rig.kenari(&["remove", "fake-literal"]).assert().success();
    contains(&stderr(&out), "nothing to remove");
    let out = rig.kenari(&["remove", "nonsense"]).assert().code(1);
    contains(&stderr(&out), "unknown command or harness `nonsense`");
}

#[test]
fn a_remove_that_cannot_reach_the_gateway_records_the_revoke_and_the_next_command_does_it() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);

    // Offline: a port nothing listens on.
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    let out = rig.kenari(&["remove", "fake-literal"]).assert().success();
    contains(&stderr(&out), "could not revoke");
    assert!(rig.gw.children()[0].active, "the server was not reached");
    let manifest = rig.manifest();
    assert_eq!(manifest["pending_revoke"][0]["id"], child.id);
    assert_eq!(manifest["pending_revoke"][0]["harness"], "fake-literal");
    assert!(manifest["children"]
        .as_object()
        .is_none_or(|m| m.is_empty()));
    assert!(
        rig.files_holding(&child.key).is_empty(),
        "the key is gone from every file"
    );

    // Back online: any command with a connection finishes the job quietly.
    rig.extra_env.clear();
    rig.kenari(&["status"]).assert().success();
    assert!(!rig.gw.children()[0].active, "the pending revoke was made");
    assert!(rig
        .manifest()
        .get("pending_revoke")
        .is_none_or(|v| v.as_array().is_none_or(Vec::is_empty)));
}

// ---- sync ----

// M4-9: a record with no placement (made before the placement was always kept) is not
// defaulted to a plain-text copy. A terminal is asked; anything else stops with the flag.
#[test]
fn a_record_with_no_placement_asks_instead_of_defaulting_to_a_plain_text_copy() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let path = rig.kenari_home().join("state/manifest.json");
    let mut manifest = rig.manifest();
    manifest["harnesses"]["fake-literal"]
        .as_object_mut()
        .unwrap()
        .remove("placement");
    std::fs::write(&path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    let before = rig.snapshot();

    let out = rig.kenari(&["sync", "fake-literal"]).assert().code(1);
    contains(&stderr(&out), "recorded no answer");
    contains(&stderr(&out), "--yes");
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert!(rig.manifest()["harnesses"]["fake-literal"]
        .get("placement")
        .is_none());

    rig.kenari(&["sync", "fake-literal", "--yes"])
        .assert()
        .success();
    assert_eq!(
        rig.manifest()["harnesses"]["fake-literal"]["placement"],
        "literal",
        "the answer is kept this time"
    );
}

#[test]
fn sync_of_an_unchanged_setup_changes_nothing_and_mints_nothing() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let after_setup = rig.snapshot();
    let out = rig.kenari(&["sync"]).assert().success();
    contains(&stdout(&out), "fake-literal");
    contains(&stdout(&out), "up to date");
    assert!(after_setup.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.gw.children().len(), 1);
}

#[test]
fn sync_re_mints_a_child_that_was_revoked_on_the_server_and_rewrites_the_copy() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let old = rig.gw.children().remove(0);
    assert!(rig.gw.revoke_child(&old.id), "revoked in the dashboard");

    let out = rig.kenari(&["sync", "fake-literal"]).assert().success();
    contains(&stdout(&out), "new key");
    let children = rig.gw.children();
    assert_eq!(children.len(), 2);
    assert!(!children[0].active && children[1].active);
    assert_eq!(rig.literal_key().as_deref(), Some(children[1].key.as_str()));
    assert_eq!(
        rig.manifest()["children"]["fake-literal"]["id"],
        children[1].id
    );
    assert_eq!(rig.stored_children()["fake-literal"], children[1].key);
    // The revoked key is nowhere, backups included once they are purged by remove.
    rig.kenari(&["remove", "fake-literal"]).assert().success();
    assert!(rig.files_holding(&old.key).is_empty());
    assert!(rig.files_holding(&children[1].key).is_empty());
}

#[test]
fn sync_stops_on_an_edit_inside_kenaris_keys_with_the_three_way_diff_and_writes_nothing() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let path = rig.at(SETTINGS);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("\"name\": \"Kenari\"", "\"name\": \"My Kenari\""),
    )
    .unwrap();
    let edited = std::fs::read(&path).unwrap();

    let out = rig.kenari(&["sync", "fake-literal"]).assert().code(1);
    let err = stderr(&out);
    contains(&err, "/providers/kenari");
    contains(&err, "before kenari:");
    contains(&err, "kenari wrote:");
    contains(&err, "now:");
    contains(&err, "My Kenari");
    contains(&err, "--force");
    assert_eq!(std::fs::read(&path).unwrap(), edited);
}

#[test]
fn sync_leaves_an_edit_outside_kenaris_keys_alone() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let path = rig.at(SETTINGS);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("solarized", "gruvbox")).unwrap();
    rig.kenari(&["sync"]).assert().success();
    assert!(std::fs::read_to_string(&path).unwrap().contains("gruvbox"));
}

#[test]
fn sync_plan_shows_the_change_it_would_make_and_makes_none() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let old = rig.gw.children().remove(0);
    rig.gw.revoke_child(&old.id);
    let before = rig.snapshot();
    let out = rig.kenari(&["sync", "--plan"]).assert().success();
    contains(&stdout(&out), "new key");
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.gw.children().len(), 1, "a plan mints nothing");
}

// ---- the fallback and the login key ----

#[test]
fn a_dashboard_key_cannot_mint_so_setup_stops_and_says_what_to_do() {
    let rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    let err = stderr(&out);
    contains(&err, "kenari login");
    contains(&err, "--use-login-key");
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "nothing was written"
    );
    assert!(rig.gw.children().is_empty());
}

#[test]
fn use_login_key_stores_the_login_key_after_consent_and_is_recorded_as_such() {
    let rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    // Not interactive: the flag alone is not consent.
    rig.kenari(&["setup", "fake-literal", "--use-login-key"])
        .assert()
        .code(1);
    assert_eq!(rig.literal_key(), None);

    let out = rig
        .kenari(&["setup", "fake-literal", "--use-login-key", "--yes"])
        .assert()
        .success();
    contains(&stdout(&out), "your login key");
    assert_eq!(rig.literal_key().as_deref(), Some(LOGIN));
    assert_eq!(
        rig.manifest()["harnesses"]["fake-literal"]["key_kind"],
        "login"
    );
    assert!(rig.gw.children().is_empty());
    assert_eq!(rig.stored_children(), json!({}));
    // And it goes away with remove.
    rig.kenari(&["remove", "fake-literal"]).assert().success();
    assert_eq!(rig.literal_key(), None);
}

#[test]
fn use_login_key_plan_names_every_file_it_would_write_the_login_key_to() {
    let rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    let out = rig
        .kenari(&["setup", "fake-literal", "--use-login-key", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "your login key");
    contains(&text, "settings.jsonc");
    contains(&text, "whole account");
}

// M4-10: the login key is written by `--use-login-key` at setup and by nothing else. A
// target that holds it gets a child of its own when sync can mint one, and sync stops with
// doctor's advice when it cannot. It never copies a newer login key into the file.
#[test]
fn sync_moves_a_login_key_target_to_a_child_and_never_carries_a_login_key_forward() {
    let mut rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig.kenari(&["setup", "fake-literal", "--use-login-key", "--yes"])
        .assert()
        .success();
    assert_eq!(rig.literal_key().as_deref(), Some(LOGIN));

    // Still a dashboard key: sync cannot give it a key of its own, so it stops, says what
    // doctor says, and leaves the file as it is.
    let before = rig.snapshot();
    let out = rig.kenari(&["sync", "fake-literal"]).assert().code(1);
    contains(&stderr(&out), "kenari remove fake-literal");
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.literal_key().as_deref(), Some(LOGIN));

    // The person logs in with the browser (a gateway that makes cli-login keys).
    let cli = common::fake_gateway();
    rig.extra_env.push(("KENARI_BASE_URL".into(), cli.url()));
    rig.login_with(OTHER_LOGIN);
    rig.kenari(&["sync", "fake-literal"]).assert().success();

    let children = cli.children();
    assert_eq!(children.len(), 1, "a child was made for the target");
    assert_eq!(children[0].parent, OTHER_LOGIN);
    assert_eq!(rig.literal_key().as_deref(), Some(children[0].key.as_str()));
    assert!(rig
        .files_holding(OTHER_LOGIN)
        .iter()
        .all(|p| !p.starts_with(rig.home())));
    assert!(rig
        .files_holding(LOGIN)
        .iter()
        .all(|p| !p.starts_with(rig.home())));
    assert_eq!(
        rig.manifest()["harnesses"]["fake-literal"]["key_kind"],
        "child"
    );
    assert_eq!(rig.stored_children()["fake-literal"], children[0].key);
}

// M4-12: one store per child secret. The manifest says which store holds it, a read goes
// only there, and what the store holds must be that child's key.
#[test]
fn the_record_names_the_store_and_a_secret_that_is_not_the_childs_is_a_lost_key() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    assert_eq!(
        rig.manifest()["children"]["fake-literal"]["store"],
        "file",
        "the record says where the secret is"
    );

    // Another run left a different (revoked) key in that store.
    let stale = "kn-stale0stale0stale0stale0stale0stale0stale0stale0st";
    let file = rig.kenari_home().join("config/child-keys.json");
    std::fs::write(
        &file,
        serde_json::to_string(&json!({"children": {"fake-literal": stale}})).unwrap(),
    )
    .unwrap();

    let out = rig.kenari(&["doctor", "--json"]).assert();
    let doctor = stdout(&out);
    contains(&doctor, "not in kenari's credential store");

    rig.kenari(&["sync", "fake-literal"]).assert().success();
    let children = rig.gw.children();
    assert_eq!(children.len(), 2, "a stale secret is not reused");
    assert_eq!(rig.literal_key().as_deref(), Some(children[1].key.as_str()));
    assert_eq!(rig.stored_children()["fake-literal"], children[1].key);
}

// M4-11 (a): a key that was made and could not be put anywhere is never left live and
// unrecorded. It is revoked; when that fails too, it goes to `pending_revoke` with its id
// and the message says which of the two happened.
#[test]
fn a_key_made_and_not_stored_is_revoked_and_the_message_says_so() {
    let rig = rig_with_literal("existing");
    // The store cannot be written: its file is a directory.
    std::fs::create_dir_all(rig.kenari_home().join("config/child-keys.json")).unwrap();
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "so it was revoked again");
    assert!(!rig.gw.children()[0].active);
    assert!(rig
        .manifest()
        .get("pending_revoke")
        .is_none_or(|v| v.as_array().is_none_or(Vec::is_empty)));
}

#[test]
fn a_key_made_and_not_stored_whose_revoke_fails_is_remembered_and_the_message_says_so() {
    let rig = rig_with_literal("existing");
    std::fs::create_dir_all(rig.kenari_home().join("config/child-keys.json")).unwrap();
    rig.gw.fail_revokes_with(Some(503));
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    let err = stderr(&out);
    lacks(&err, "so it was revoked again");
    contains(&err, "could not be revoked");
    contains(&err, "kenari doctor");
    let child = rig.gw.children().remove(0);
    assert!(child.active, "the server is the one that failed");
    let pending = &rig.manifest()["pending_revoke"][0];
    assert_eq!(pending["id"], child.id);
    assert_eq!(pending["harness"], "fake-literal");

    // The next command with a working server finishes it.
    rig.gw.fail_revokes_with(None);
    std::fs::remove_dir(rig.kenari_home().join("config/child-keys.json")).unwrap();
    rig.kenari(&["status"]).assert().success();
    assert!(!rig.gw.children()[0].active);
}

// M4-32: one kenari at a time per target. Two setups of one target that both look before
// either has minted must end with one live child, recorded, and in the file.
#[test]
fn two_concurrent_setups_of_one_target_end_with_one_live_child_recorded_and_in_the_file() {
    let rig = rig_with_literal("existing");
    // Both get past their look at the manifest before the first mint comes back.
    rig.gw.delay_mints(600);
    let mut first = rig
        .std_command(&["setup", "fake-literal", "--yes"])
        .spawn()
        .unwrap();
    let mut second = rig
        .std_command(&["setup", "fake-literal", "--yes"])
        .spawn()
        .unwrap();
    assert!(first.wait().unwrap().success());
    assert!(second.wait().unwrap().success());

    let children = rig.gw.children();
    assert_eq!(children.len(), 1, "one key was made, not two: {children:?}");
    assert!(children[0].active);
    assert_eq!(
        rig.manifest()["children"]["fake-literal"]["id"],
        children[0].id
    );
    assert_eq!(rig.stored_children()["fake-literal"], children[0].key);
    assert_eq!(rig.literal_key().as_deref(), Some(children[0].key.as_str()));
}

// M4-34: a key that was re-made for a target that reads a variable is not the one in the
// person's shell any more.
#[test]
fn sync_after_it_re_makes_a_variable_key_says_to_export_it_again() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("fake-env", "existing");
    rig.kenari(&["setup", "fake-env", "--yes"])
        .assert()
        .success();
    let old = rig.gw.children().remove(0);
    assert!(rig.gw.revoke_child(&old.id));
    let out = rig.kenari(&["sync", "fake-env"]).assert().success();
    let text = stdout(&out) + &stderr(&out);
    contains(&text, "eval \"$(kenari env --harness fake-env)\"");
    contains(&text, "FAKE_ENV_KENARI_KEY");
}

// ---- login rotation and logout ----

#[test]
fn a_login_with_another_key_orphans_the_children_and_sync_mints_new_ones_under_it() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let old = rig.gw.children().remove(0);

    let out = rig
        .kenari(&["login", "--api-key"])
        .write_stdin(format!("{OTHER_LOGIN}\n"))
        .assert()
        .success();
    contains(&stderr(&out), "kenari sync");
    assert_eq!(rig.manifest()["children"]["fake-literal"]["orphaned"], true);

    let out = rig.kenari(&["sync"]).assert().success();
    let text = stdout(&out);
    contains(&text, "new key");
    let children = rig.gw.children();
    assert_eq!(children.len(), 2);
    assert_eq!(children[1].parent, OTHER_LOGIN);
    assert_eq!(rig.literal_key().as_deref(), Some(children[1].key.as_str()));
    assert!(rig.manifest()["children"]["fake-literal"]
        .get("orphaned")
        .is_none());
    // The old child belongs to a login this machine no longer holds: it cannot be revoked
    // from here, and sync says so instead of pretending.
    assert!(children[0].active);
    contains(&(text + &stderr(&out)), "dashboard");
    let _ = old;
}

#[test]
fn logging_in_again_with_the_same_key_orphans_nothing() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig.login();
    assert!(rig.manifest()["children"]["fake-literal"]
        .get("orphaned")
        .is_none());
}

#[test]
fn logout_revokes_every_child_forgets_them_and_says_where_the_dead_copies_are() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("fake-env", "existing");
    rig.kenari(&["setup", "fake-literal", "fake-env", "--yes"])
        .assert()
        .success();
    assert_eq!(rig.gw.children().len(), 2);
    let out = rig.kenari(&["logout"]).assert().success();
    assert!(
        rig.gw.children().iter().all(|c| !c.active),
        "revoked on the server"
    );
    assert_eq!(rig.stored_children(), json!({}));
    assert!(rig.manifest()["children"]
        .as_object()
        .is_none_or(|m| m.is_empty()));
    let err = stderr(&out);
    contains(&err, "settings.jsonc");
    contains(&err, "kenari remove");
    // The login key is gone too.
    rig.kenari(&["whoami"]).assert().code(1);
}

#[test]
fn logout_offline_keeps_the_revokes_that_failed_and_says_so() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    let out = rig.kenari(&["logout"]).assert().success();
    contains(&stderr(&out), "could not revoke");
    contains(&stderr(&out), "dashboard");
    assert!(rig.gw.children()[0].active);
    assert!(
        rig.stored_children().get("fake-literal").is_none(),
        "the child keys are forgotten locally: {}",
        rig.stored_children()
    );
    assert!(rig.manifest()["pending_revoke"]
        .as_array()
        .is_some_and(|a| a.len() == 1));
}

// M4-11 (b): the revokes a logout could not make need the parent login key to be made
// later. It is kept apart, used for nothing else, deleted when the last revoke is done.
#[test]
fn an_offline_logout_keeps_the_login_key_only_to_finish_the_revokes_and_then_deletes_it() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    let out = rig.kenari(&["logout"]).assert().success();
    let err = stderr(&out);
    contains(&err, "only to finish");
    contains(&err, "--forget-now");
    // Logged out for every other purpose.
    rig.kenari(&["whoami"]).assert().code(1);
    assert!(rig.gw.children()[0].active);

    // Back online: any command that may use the network finishes the revoke, and the
    // login key is gone from the machine.
    rig.extra_env.clear();
    rig.kenari(&["status"]).assert().success();
    assert!(!rig.gw.children()[0].active, "the pending revoke was made");
    assert!(
        rig.files_holding(LOGIN).is_empty(),
        "{:?}",
        rig.files_holding(LOGIN)
    );
    let manifest = rig.manifest();
    assert!(manifest
        .get("pending_revoke")
        .is_none_or(|v| v.as_array().is_none_or(Vec::is_empty)));
}

// M4-38: the kept login keys are one per parent. A second offline logout, of another login,
// must not overwrite the key the first one's revokes still need.
#[test]
fn two_offline_logouts_of_different_logins_keep_a_key_each_and_both_sets_of_revokes_finish() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("fake-env", "existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    // The gateway answers everything but a revoke.
    rig.gw.fail_revokes_with(Some(503));
    let out = rig.kenari(&["logout"]).assert().success();
    contains(&stderr(&out), "only to finish");

    // Another login, another target, another child; and the same failure again.
    rig.login_with(OTHER_LOGIN);
    rig.kenari(&["setup", "fake-env", "--yes"])
        .assert()
        .success();
    let out = rig.kenari(&["logout"]).assert().success();
    contains(&stderr(&out), "only to finish");
    assert_eq!(rig.gw.children().len(), 2);
    assert!(rig.gw.children().iter().all(|c| c.active));
    let pending = rig.manifest()["pending_revoke"].clone();
    assert_eq!(pending.as_array().map(Vec::len), Some(2), "{pending}");

    // The gateway is well again: both revokes are made, with the key that made each child,
    // and neither login key stays on the machine.
    rig.gw.fail_revokes_with(None);
    rig.kenari(&["status"]).assert().success();
    let children = rig.gw.children();
    assert!(
        children.iter().all(|c| !c.active),
        "a revoke was left undone: {children:?}"
    );
    for key in [LOGIN, OTHER_LOGIN] {
        assert!(
            rig.files_holding(key)
                .iter()
                .all(|p| !p.starts_with(rig.kenari_home())),
            "{key} is still kept: {:?}",
            rig.files_holding(key)
        );
    }
    assert!(rig.manifest()["pending_revoke"]
        .as_array()
        .is_none_or(Vec::is_empty));
}

#[test]
fn logout_forget_now_drops_the_login_key_at_once_and_lists_the_children_by_label() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    let out = rig.kenari(&["logout", "--forget-now"]).assert().success();
    let err = stderr(&out);
    contains(&err, "kenari-cli \u{b7} fake-literal \u{b7} testhost");
    contains(&err, "dashboard");
    assert!(
        rig.files_holding(LOGIN).is_empty(),
        "{:?}",
        rig.files_holding(LOGIN)
    );
    assert!(rig
        .manifest()
        .get("pending_revoke")
        .is_none_or(|v| v.as_array().is_none_or(Vec::is_empty)));
    assert!(
        rig.gw.children()[0].active,
        "only the dashboard can revoke it now"
    );
}

// M4-26: the parent key is the stored login key, whatever KENARI_API_KEY says.
#[test]
fn logout_revokes_with_the_stored_login_key_even_when_the_environment_names_another() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig.extra_env
        .push(("KENARI_API_KEY".into(), OTHER_LOGIN.into()));
    rig.kenari(&["logout"]).assert().success();
    assert!(
        !rig.gw.children()[0].active,
        "revoked with the key that made it"
    );
}

// M4-11 (c): the secret goes first and the record last. A secret that cannot be deleted
// leaves the record marked, retried by the next command and listed by doctor.
#[test]
fn a_secret_that_cannot_be_deleted_leaves_a_record_marked_forget_pending_until_it_is() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let store = rig.kenari_home().join("config/child-keys.json");
    let aside = rig.kenari_home().join("config/child-keys.aside");
    std::fs::rename(&store, &aside).unwrap();
    std::fs::create_dir(&store).unwrap();

    let out = rig.kenari(&["remove", "fake-literal"]).assert().success();
    contains(&stderr(&out), "could not forget");
    assert!(!rig.gw.children()[0].active, "the key itself was revoked");
    assert_eq!(
        rig.manifest()["children"]["fake-literal"]["forget_pending"],
        true,
        "the record stays, marked: {}",
        rig.manifest()
    );
    let out = rig.kenari(&["doctor"]).assert();
    contains(&stdout(&out), "forget-pending");

    // The store works again: the next command finishes the job.
    std::fs::remove_dir(&store).unwrap();
    std::fs::rename(&aside, &store).unwrap();
    rig.kenari(&["status"]).assert().success();
    assert!(rig.manifest()["children"]
        .as_object()
        .is_none_or(|m| m.is_empty()));
    assert_eq!(rig.stored_children(), json!({}));
}

// M4-30: a launch, and so a shim, makes no call to the account endpoints.
#[test]
fn a_launch_never_retries_a_pending_revoke_but_the_commands_that_may_do_so() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    rig.kenari(&["remove", "fake-literal"]).assert().success();
    rig.extra_env.clear();
    let deletes = |rig: &Rig| {
        rig.gw
            .requests()
            .iter()
            .filter(|r| r.method == "DELETE")
            .count()
    };
    assert_eq!(deletes(&rig), 0);

    // `kenari run` and the `kenari <harness>` shorthand: the program is not there, and the
    // retry would have been the first thing they did.
    let _ = rig.kenari(&["run", "aider"]).output();
    let _ = rig.kenari(&["aider"]).output();
    assert_eq!(deletes(&rig), 0, "a launch made a call to the gateway");

    rig.kenari(&["status"]).assert().success();
    assert_eq!(deletes(&rig), 1);
}

// M4-34: the copies of the login key are named apart from the copies of revoked children,
// because they are still valid keys to the whole account.
#[test]
fn logout_names_login_key_copies_apart_as_still_valid_whole_account_keys() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("cline-vscode", "existing");
    rig.kenari(&["setup", "fake-literal", "--use-login-key", "--yes"])
        .assert()
        .success();
    rig.kenari(&["setup", "cline-vscode", "--yes"])
        .assert()
        .success();
    let out = rig.kenari(&["logout"]).assert().success();
    let err = stderr(&out);
    let login_line = err
        .lines()
        .find(|l| l.contains("settings.jsonc"))
        .unwrap_or_else(|| panic!("no line names the login key copy: {err}"));
    assert!(login_line.contains("still valid"), "{login_line}");
    assert!(login_line.contains("whole account"), "{login_line}");
    assert!(login_line.contains("dashboard"), "{login_line}");
    assert!(!login_line.contains("providers.json"), "{login_line}");
    let child_line = err
        .lines()
        .find(|l| l.contains("providers.json"))
        .unwrap_or_else(|| panic!("no line names the child copy: {err}"));
    assert!(child_line.contains("revoked"), "{child_line}");
    assert!(!child_line.contains("settings.jsonc"), "{child_line}");
}

// M4-28: a manifest from a newer kenari is read-only to this build.
#[test]
fn a_manifest_from_a_newer_kenari_is_read_but_no_command_changes_it_or_mints_a_key() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("fake-env", "existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let path = rig.kenari_home().join("state/manifest.json");
    let mut manifest = rig.manifest();
    assert_eq!(manifest["version"], 2, "this build writes version 2");
    manifest["version"] = json!(99);
    let text = serde_json::to_string_pretty(&manifest).unwrap();
    std::fs::write(&path, &text).unwrap();
    let before = rig.snapshot();
    let children = rig.gw.children().len();

    rig.kenari(&["status"]).assert().success();
    let _ = rig.kenari(&["doctor"]).assert();
    for args in [
        vec!["sync"],
        vec!["remove", "fake-literal"],
        vec!["setup", "fake-env", "--yes"],
    ] {
        let out = rig.kenari(&args).assert().code(1);
        let err = stderr(&out);
        contains(&err, "newer kenari");
        contains(&err, "Update kenari");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.gw.children().len(), children, "no key was made");
}

// M4-39: the version check comes before any cleanup. With a newer manifest in front of it,
// no command deletes a secret, revokes a key or touches the manifest, not even the quiet
// retries that run first.
#[test]
fn a_newer_manifest_stops_the_cleanup_retries_before_they_delete_or_revoke_anything() {
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let path = rig.kenari_home().join("state/manifest.json");
    let store = rig.kenari_home().join("config/child-keys.json");

    // A secret waiting to be deleted, in a manifest from the future.
    let mut manifest = rig.manifest();
    manifest["children"]["fake-literal"]["forget_pending"] = json!(true);
    manifest["version"] = json!(99);
    let text = serde_json::to_string_pretty(&manifest).unwrap();
    std::fs::write(&path, &text).unwrap();
    let secrets = std::fs::read_to_string(&store).unwrap();
    for args in [vec!["status"], vec!["doctor"], vec![]] {
        let _ = rig.kenari(&args).output().unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&store).ok().as_deref(),
        Some(secrets.as_str()),
        "a secret was deleted on the say-so of a newer manifest"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

    // A revoke waiting to be made, in a manifest from the future.
    let rig2 = {
        let mut rig2 = rig_with_literal("existing");
        rig2.kenari(&["setup", "fake-literal", "--yes"])
            .assert()
            .success();
        rig2.extra_env
            .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
        rig2.kenari(&["remove", "fake-literal"]).assert().success();
        rig2.extra_env.clear();
        rig2
    };
    let path2 = rig2.kenari_home().join("state/manifest.json");
    let mut manifest = rig2.manifest();
    assert_eq!(manifest["pending_revoke"].as_array().map(Vec::len), Some(1));
    manifest["version"] = json!(99);
    let text2 = serde_json::to_string_pretty(&manifest).unwrap();
    std::fs::write(&path2, &text2).unwrap();
    rig2.kenari(&["status"]).assert().success();
    let _ = rig2.kenari(&["doctor"]).output().unwrap();
    let deletes = rig2
        .gw
        .requests()
        .iter()
        .filter(|r| r.method == "DELETE")
        .count();
    assert_eq!(deletes, 0, "a revoke was made against a newer manifest");
    assert!(rig2.gw.children()[0].active);
    assert_eq!(std::fs::read_to_string(&path2).unwrap(), text2);

    // logout would revoke, forget and delete the login key: it stops first.
    let out = rig2.kenari(&["logout"]).assert().code(1);
    contains(&stderr(&out), "newer kenari");
    assert_eq!(rig2.gw.children().len(), 1);
    assert!(rig2.gw.children()[0].active);
    assert_eq!(std::fs::read_to_string(&path2).unwrap(), text2);
    rig.extra_env.clear();
    rig2.kenari(&["whoami"]).assert().success();
}

// M4-36: a copy of a key the person had, kept for restore, whose delete failed: doctor lists
// it, and the next command that may retry deletes it and takes it off the list.
#[test]
fn a_held_key_waiting_to_be_deleted_is_listed_by_doctor_and_deleted_by_the_next_command() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let held_id = "0123456789ab";
    let theirs = "kn-held0000000000000000000000000000000000000000000";
    // What a remove that could not delete the copy leaves: the copy in the store, and the
    // manifest saying so.
    let manifest_path = rig.kenari_home().join("state/manifest.json");
    let mut manifest = rig.manifest();
    manifest["held_pending_release"] = json!([{
        "id": held_id,
        "path": "/home/someone/.config/app/providers.json",
        "prefix": "kn-held0000\u{2026}"
    }]);
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let store = rig.kenari_home().join("config/child-keys.json");
    let mut secrets: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
    secrets["children"][format!("held-{held_id}")] = json!(theirs);
    std::fs::write(&store, serde_json::to_string_pretty(&secrets).unwrap()).unwrap();

    // doctor retries first, like every command that may: look at it through a store that
    // cannot be written.
    let aside = rig.kenari_home().join("config/child-keys.aside");
    std::fs::rename(&store, &aside).unwrap();
    std::fs::create_dir(&store).unwrap();
    let out = rig.kenari(&["doctor"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    contains(&text, "held-pending-release");
    contains(&text, "providers.json");
    assert!(!text.contains(theirs));

    std::fs::remove_dir(&store).unwrap();
    std::fs::rename(&aside, &store).unwrap();
    rig.kenari(&["status"]).assert().success();
    assert!(
        !std::fs::read_to_string(&store).unwrap().contains(theirs),
        "the copy of the person's key is still in the store"
    );
    assert!(rig.manifest().get("held_pending_release").is_none());
}

// M4-31: an app that rewrites its settings can widen the mode of the file that holds the
// key. doctor says so, and sync puts the mode back.
#[cfg(unix)]
#[test]
fn doctor_warns_about_a_key_copy_others_can_read_and_sync_makes_it_private_again() {
    use std::os::unix::fs::PermissionsExt;
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let path = rig.at(SETTINGS);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let out = rig.kenari(&["doctor", "--json"]).assert();
    let doctor: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "key-copy:fake-literal")
        .unwrap_or_else(|| panic!("no key-copy check in {doctor}"));
    assert_eq!(check["status"], "warn");
    assert!(check["summary"]
        .as_str()
        .unwrap()
        .contains("settings.jsonc"));
    assert!(check["summary"].as_str().unwrap().contains("644"));
    assert!(check["advice"]
        .as_str()
        .unwrap()
        .contains("kenari sync fake-literal"));

    rig.kenari(&["sync", "fake-literal"]).assert().success();
    assert_eq!(mode(&path), 0o600, "the mode is back");
    let out = rig.kenari(&["doctor", "--json"]).assert();
    assert!(!stdout(&out).contains("key-copy:"), "{}", stdout(&out));
}

// M4-13: a Kenari key the person already had in the slot kenari replaces (Cline's own
// Kenari provider) is a secret. It is kept in the credential store, referred to by id;
// doctor lists it, logout keeps it and says where, remove puts it back and lets go.
const THEIRS: &str = "kn-0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0";

#[test]
fn a_key_the_person_already_had_is_never_in_the_manifest_and_remove_gives_it_back() {
    let rig = Rig::new();
    rig.use_fixture("cline-vscode", "existing");
    rig.login();
    let providers = rig.at(".cline/data/settings/providers.json");
    let original = std::fs::read(&providers).unwrap();
    rig.kenari(&["setup", "cline-vscode", "--yes"])
        .assert()
        .success();

    let manifest_file = rig.kenari_home().join("state/manifest.json");
    let manifest = std::fs::read_to_string(&manifest_file).unwrap();
    lacks(&manifest, THEIRS);
    contains(&manifest, "{{kenari:held:");
    let holders = rig.files_holding(THEIRS);
    let store = rig.kenari_home().join("config/child-keys.json");
    assert!(holders.contains(&store), "{holders:?}");
    assert!(
        holders
            .iter()
            .all(|p| *p == store || p.starts_with(rig.kenari_home().join("state/backups"))),
        "only the store and kenari's tracked backups: {holders:?}"
    );

    // doctor lists it as the person's own key, held for restore.
    let out = rig.kenari(&["doctor", "--json"]).assert();
    let doctor: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "held-key:cline-vscode")
        .unwrap_or_else(|| panic!("no held-key check in {doctor}"));
    assert_eq!(check["status"], "ok");
    let summary = check["summary"].as_str().unwrap();
    assert!(
        summary.contains("providers.json") && summary.contains("kn-0wn0"),
        "{summary}"
    );
    assert!(!summary.contains(THEIRS), "{summary}");

    // logout keeps it and says where.
    let out = rig.kenari(&["logout"]).assert().success();
    let err = stderr(&out);
    contains(&err, "keeps a key you already had");
    contains(&err, "providers.json");
    contains(&err, "kenari remove cline-vscode");
    assert!(
        rig.files_holding(THEIRS).contains(&store),
        "logout did not delete the copy remove needs"
    );

    // remove restores the file byte for byte and then lets go of the copy.
    rig.kenari(&["remove", "cline-vscode"]).assert().success();
    assert_eq!(std::fs::read(&providers).unwrap(), original);
    assert!(
        rig.files_holding(THEIRS).iter().all(|p| *p != store),
        "{:?}",
        rig.files_holding(THEIRS)
    );
}

#[test]
fn a_logout_on_a_machine_that_never_set_anything_up_creates_no_state() {
    let rig = Rig::new();
    rig.kenari(&["logout"]).assert().success();
    assert!(!rig.kenari_home().join("state").exists());
}

// ---- env --harness ----

#[test]
fn env_without_a_harness_never_prints_a_key_even_when_targets_hold_keys() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    let out = rig.kenari(&["env"]).assert().success();
    lacks(&stdout(&out), &child.key);
    lacks(&stdout(&out), LOGIN);
    lacks(&stdout(&out), "kn-");
}

#[test]
fn env_for_a_launch_capable_harness_refuses_and_recommends_a_shim() {
    let rig = Rig::new();
    rig.login();
    let out = rig
        .kenari(&["env", "--harness", "opencode"])
        .assert()
        .code(1);
    let err = stderr(&out);
    contains(&err, "kenari shim install opencode");
    contains(&err, "real Kenari key");
    assert_eq!(stdout(&out), "");
}

#[test]
fn env_for_a_target_that_reads_a_variable_prints_the_export_of_its_own_key() {
    let rig = Rig::new();
    rig.use_fixture("fake-env", "existing");
    rig.login();
    // Before setup there is no key to export.
    let out = rig
        .kenari(&["env", "--harness", "fake-env"])
        .assert()
        .code(1);
    contains(
        &stderr(&out),
        "is not set up to read its key from FAKE_ENV_KENARI_KEY",
    );

    rig.kenari(&["setup", "fake-env", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    let out = rig
        .kenari(&["env", "--harness", "fake-env", "--shell", "sh"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(
        &text,
        &format!("export FAKE_ENV_KENARI_KEY='{}'", child.key),
    );
    lacks(&text, LOGIN);
    let out = rig
        .kenari(&["env", "--harness", "fake-env", "--shell", "fish"])
        .assert()
        .success();
    contains(
        &stdout(&out),
        &format!("set -gx FAKE_ENV_KENARI_KEY '{}'", child.key),
    );
    let out = rig
        .kenari(&["env", "--harness", "fake-env", "--shell", "pwsh"])
        .assert()
        .success();
    contains(
        &stdout(&out),
        &format!("$env:FAKE_ENV_KENARI_KEY = '{}'", child.key),
    );
    // The setup wrote no key anywhere in the app's files: the variable is the only holder.
    assert!(rig
        .files_holding(&child.key)
        .iter()
        .all(|p| !p.starts_with(rig.home())));

    rig.kenari(&["remove", "fake-env"]).assert().success();
    rig.kenari(&["env", "--harness", "fake-env"])
        .assert()
        .code(1);
}

#[test]
fn env_for_a_target_with_no_variable_and_for_an_unknown_name_says_what_is_true() {
    let rig = rig_with_literal("existing");
    let out = rig
        .kenari(&["env", "--harness", "fake-literal"])
        .assert()
        .code(1);
    contains(&stderr(&out), "does not read its key from a variable");
    let out = rig
        .kenari(&["env", "--harness", "nonsense"])
        .assert()
        .code(1);
    contains(&stderr(&out), "unknown command or harness `nonsense`");
}

// ---- the secret-copy rules ----

#[test]
fn the_child_key_is_only_in_its_declared_copy_the_store_and_nowhere_else() {
    let rig = rig_with_literal("existing");
    rig.use_fixture("fake-env", "existing");
    rig.use_fixture("fake-paste", "fresh");
    rig.kenari(&["setup", "fake-literal", "fake-env", "--yes"])
        .assert()
        .success();
    let literal = rig
        .gw
        .children()
        .into_iter()
        .find(|c| c.label.contains("fake-literal"))
        .unwrap();
    let env = rig
        .gw
        .children()
        .into_iter()
        .find(|c| c.label.contains("fake-env"))
        .unwrap();
    let holding: Vec<_> = rig
        .files_holding(&literal.key)
        .into_iter()
        .map(|p| p.strip_prefix(rig.dir.path()).unwrap().to_path_buf())
        .collect();
    let expected = [
        std::path::PathBuf::from("home").join(SETTINGS),
        std::path::PathBuf::from("kenari/config/child-keys.json"),
    ];
    for path in &holding {
        assert!(
            expected.contains(path),
            "the key is in an undeclared place: {path:?}"
        );
    }
    assert_eq!(holding.len(), 2, "{holding:?}");
    // The variable-based target holds its key only in kenari's store.
    let holding: Vec<_> = rig.files_holding(&env.key);
    assert_eq!(holding.len(), 1, "{holding:?}");
    // No key is on the manifest, in the config, or in the state directory.
    for key in [&literal.key, &env.key] {
        for dir in ["state", "cache", "run"] {
            let found = common_files_under(&rig.kenari_home().join(dir), key);
            assert!(found.is_empty(), "{dir}: {found:?}");
        }
    }
}

fn common_files_under(dir: &std::path::Path, needle: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return found;
    };
    for item in read.flatten() {
        let path = item.path();
        if path.is_dir() {
            found.extend(common_files_under(&path, needle));
        } else if std::fs::read_to_string(&path).is_ok_and(|t| t.contains(needle)) {
            found.push(path);
        }
    }
    found
}

#[test]
fn a_backup_of_a_file_that_held_the_key_is_deleted_by_remove_and_by_logout() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    // Sync after the person edited outside kenari's keys replaces the file and backs up
    // the old one, which holds the key.
    let path = rig.at(SETTINGS);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("solarized", "gruvbox")).unwrap();
    rig.gw.revoke_child(&child.id);
    rig.kenari(&["sync"]).assert().success();
    let old_key_places = rig.files_holding(&child.key);
    // Whatever backups exist, remove leaves the old key nowhere.
    rig.kenari(&["remove", "fake-literal"]).assert().success();
    assert!(
        rig.files_holding(&child.key).is_empty(),
        "{old_key_places:?} -> {:?}",
        rig.files_holding(&child.key)
    );
    assert!(rig.files_holding(&rig.gw.children()[1].key).is_empty());
}

#[test]
fn logout_purges_the_backups_that_hold_a_key_and_names_the_live_copies() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    let out = rig.kenari(&["logout"]).assert().success();
    // The only place the dead key can still be is the app's own file, and logout names it.
    let left = rig.files_holding(&child.key);
    assert_eq!(left, vec![rig.at(SETTINGS)], "{left:?}");
    contains(&stderr(&out), &rig.at(SETTINGS).display().to_string());
}

// ---- the third group of the plan, and what stops a setup before a key is made ----

#[test]
fn a_target_with_no_automatic_setup_is_in_the_manual_group_with_its_steps_and_nothing_is_done() {
    let rig = Rig::new();
    rig.login();
    let out = rig
        .kenari(&["setup", "fake-manual", "--yes"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "needs a manual step: Fake Manual");
    contains(&text, "has no real application");
    assert!(!text.contains("will be configured in place"), "{text}");
    assert!(rig.gw.children().is_empty());
    assert_eq!(rig.manifest(), json!({}));
}

#[test]
fn the_three_groups_are_printed_together_in_the_order_of_the_design() {
    let rig = rig_with_literal("existing");
    rig.fake_binary("opencode", "1.18.35", "true");
    let out = rig
        .kenari(&["setup", "opencode", "fake-literal", "fake-manual", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("no {needle:?} in {text}"))
    };
    assert!(at("will run through kenari") < at("will be configured in place"));
    assert!(at("will be configured in place") < at("needs a manual step"));
}

#[test]
fn a_file_the_setup_cannot_edit_stops_it_before_any_key_is_made() {
    let rig = rig_with_literal("existing");
    std::fs::write(rig.at(SETTINGS), "{ this is not json").unwrap();
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "was not set up");
    assert!(
        rig.gw.children().is_empty(),
        "no key was minted for a setup that could not happen"
    );
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.stored_children(), json!({}));
}

#[test]
fn a_key_cap_a_rate_limit_and_a_gateway_that_is_down_each_stop_setup_with_their_own_words() {
    use kenari_fakegw::{FakeGateway, Options, Script};
    let options = || Options {
        models_fixture: common::live_fixture(),
        script: Script::Text("ok".into()),
    };
    // The cap: one child allowed, the second target is refused and the first is untouched.
    let rig = Rig::with_gateway(
        FakeGateway::builder(options())
            .child_key_cap(1)
            .spawn()
            .unwrap(),
    );
    rig.use_fixture("fake-literal", "existing");
    rig.use_fixture("fake-env", "existing");
    rig.login();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let out = rig.kenari(&["setup", "fake-env", "--yes"]).assert().code(1);
    contains(&stderr(&out), "kenari remove");
    contains(&stderr(&out), "per-tool keys");
    assert_eq!(rig.gw.children().len(), 1);
    assert!(rig.manifest()["harnesses"].get("fake-env").is_none());

    // The rate limit.
    let rig = Rig::with_gateway(
        FakeGateway::builder(options())
            .mint_limit_per_minute(0)
            .spawn()
            .unwrap(),
    );
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "limiting how fast");

    // No connection to the account endpoints (the model list is cached, then the
    // gateway goes away): the words name the explicit fallback.
    let mut rig = rig_with_literal("existing");
    rig.kenari(&["models", "--refresh"]).assert().success();
    let stand_in = FakeGateway::start(options());
    std::mem::replace(&mut rig.gw, stand_in).shutdown();
    let out = rig
        .kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "cannot reach");
    contains(&stderr(&out), "--use-login-key");
    assert!(rig
        .stored_children()
        .as_object()
        .is_none_or(|m| m.is_empty()));
}

// ---- remove and drift ----

#[test]
fn remove_stops_on_an_edit_inside_kenaris_keys_keeps_the_key_valid_and_force_goes_on() {
    let rig = rig_with_literal("existing");
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    let path = rig.at(SETTINGS);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("\"name\": \"Kenari\"", "\"name\": \"Mine\""),
    )
    .unwrap();
    let edited = std::fs::read(&path).unwrap();

    let out = rig.kenari(&["remove", "fake-literal"]).assert().code(1);
    contains(&stderr(&out), "--force");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        edited,
        "the person's edit is untouched"
    );
    // The copies of the key are still there, so the key must stay valid and recorded.
    assert!(rig.gw.children()[0].active);
    assert_eq!(rig.manifest()["children"]["fake-literal"]["id"], child.id);

    rig.kenari(&["remove", "fake-literal", "--force"])
        .assert()
        .success();
    assert!(!rig.gw.children()[0].active);
    assert!(rig.files_holding(&child.key).is_empty());
}
