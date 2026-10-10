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
fn persistent_setup_for_kilo_waits_for_its_target_module() {
    let rig = Rig::new();
    rig.login();
    let kilo = rig.bin().join("kilo");
    std::fs::write(&kilo, "#!/bin/sh\necho 7.8.3\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&kilo, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = rig
        .kenari(&["setup", "kilo", "--persist", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "will run through kenari: Kilo CLI");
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
    assert_eq!(
        rig.stored_children(),
        json!({}),
        "the keys are forgotten locally"
    );
    assert!(rig.manifest()["pending_revoke"]
        .as_array()
        .is_some_and(|a| a.len() == 1));
}

#[test]
fn a_logout_on_a_machine_that_never_set_anything_up_creates_no_state() {
    let rig = Rig::new();
    rig.kenari(&["logout"]).assert().success();
    assert!(!rig.kenari_home().join("state").exists());
}
