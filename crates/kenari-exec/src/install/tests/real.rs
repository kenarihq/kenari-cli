//! The executor through the real `KenariEdit` and the public entry points: `install`,
//! `sync`, `remove`, `purge_key_backups` and `describe_install`. Review items Fable exec 4
//! and Astra exec 15: the editors decide whether install and remove preserve a user's
//! config, so these tests run that boundary, with JSONC that holds comments, a nested
//! merge, an upsert, drift, rollback and a manifest read back from disk.

// Some of these tests run `/bin/sh`; on Windows only the pure ones apply.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_plan::{Edit, Format, InstallPlan, Op, Program, SecretCopy, KEY_PLACEHOLDER};
use serde_json::{json, Value};

use super::{fx, key_opts, lit, opts, owned, plan, read, secret, sh, Fx, KEY};
use crate::describe::describe_install;
use crate::install::run::Machine;
use crate::install::{self, Action, InstallOpts, Tx};
use crate::manifest::{Manifest, OpRecord, SecretKind};
use crate::store;

/// A user's JSONC settings: comments, a trailing comma, an array of models.
const SETTINGS: &str = "// my editor settings\n{\n  // keep it dark\n  \"theme\": \"dark\",\n  \"models\": [\n    { \"id\": \"mine\", \"name\": \"My model\" }, // my own\n  ],\n}\n";

fn jsonc(path: &Path, edits: Vec<Edit>) -> Op {
    Op::Patch {
        path: path.to_path_buf(),
        format: Format::Jsonc,
        edits,
        create_if_missing: true,
        volatile: Vec::new(),
    }
}

fn kenari_edits() -> Vec<Edit> {
    vec![
        Edit::Merge {
            pointer: "/provider/kenari".into(),
            value: json!({"name": "Kenari", "options": {"baseURL": "https://kenari.id/v1"}}),
        },
        Edit::Upsert {
            pointer: "/models".into(),
            key: "id",
            value: json!({"id": "kenari", "name": "Kenari"}),
        },
        Edit::Set {
            pointer: "/model".into(),
            value: json!("kenari/glm-5"),
        },
    ]
}

fn parse(text: &str) -> Value {
    kenari_edit::parse(Format::Jsonc, text).unwrap()
}

fn install_real(
    f: &Fx,
    id: &str,
    p: &InstallPlan,
    o: &InstallOpts,
) -> kenari_core::Result<install::Report> {
    install::install(id, p, KEY, &f.paths, o)
}

#[test]
fn install_edits_jsonc_keeping_comments_and_remove_gives_the_file_back_exactly() {
    let f = fx();
    let target = f.write("zed/settings.jsonc", SETTINGS);
    let p = plan(vec![jsonc(&target, kenari_edits())]);

    let report = install_real(&f, "zed", &p, &opts()).unwrap();
    assert_eq!(report.changes[0].action, Action::Updated);
    let text = read(&target);
    assert!(text.contains("// my editor settings") && text.contains("// keep it dark"));
    assert!(
        text.contains("// my own"),
        "a comment inside an array element survives"
    );
    let doc = parse(&text);
    assert_eq!(doc["theme"], "dark");
    assert_eq!(doc["model"], "kenari/glm-5");
    assert_eq!(
        doc["provider"]["kenari"]["options"]["baseURL"],
        "https://kenari.id/v1"
    );
    assert_eq!(
        doc["models"][0]["id"], "mine",
        "the user's element is untouched"
    );
    assert_eq!(doc["models"][1]["id"], "kenari", "ours is appended");

    // Reload the manifest from disk: what `remove` works from is what is on disk.
    let reloaded = Manifest::read(&f.paths).unwrap();
    assert!(matches!(
        &reloaded.harnesses["zed"].ops[0],
        OpRecord::Patch { created: false, .. }
    ));

    install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(
        read(&target),
        SETTINGS,
        "byte for byte, comments and trailing commas too"
    );
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

#[test]
fn installing_twice_changes_nothing_the_second_time_and_remove_still_restores() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let p = plan(vec![jsonc(&target, kenari_edits())]);
    install_real(&f, "zed", &p, &opts()).unwrap();
    let first_text = read(&target);
    let first_record = Manifest::read(&f.paths).unwrap();
    let second = install_real(&f, "zed", &p, &opts()).unwrap();
    assert!(!second.changed(), "{:?}", second.changes);
    assert_eq!(read(&target), first_text);
    assert_eq!(
        Manifest::read(&f.paths).unwrap().harnesses["zed"].ops,
        first_record.harnesses["zed"].ops
    );
    install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), SETTINGS);
}

#[test]
fn sync_swaps_in_the_new_values_over_the_users_original_not_over_ours() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    install_real(
        &f,
        "zed",
        &plan(vec![jsonc(&target, kenari_edits())]),
        &opts(),
    )
    .unwrap();

    let mut edits = kenari_edits();
    edits[2] = Edit::Set {
        pointer: "/model".into(),
        value: json!("kenari/glm-6"),
    };
    edits[1] = Edit::Upsert {
        pointer: "/models".into(),
        key: "id",
        value: json!({"id": "kenari", "name": "Kenari, renamed"}),
    };
    let report = install::sync(
        "zed",
        &plan(vec![jsonc(&target, edits)]),
        KEY,
        &f.paths,
        &opts(),
    )
    .unwrap();
    assert!(report.changed());
    let doc = parse(&read(&target));
    assert_eq!(doc["model"], "kenari/glm-6");
    assert_eq!(doc["models"][1]["name"], "Kenari, renamed");
    assert_eq!(
        doc["models"].as_array().unwrap().len(),
        2,
        "replaced, not appended again"
    );

    install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), SETTINGS);
}

// A user edit inside a key kenari wrote stops remove and sync with a diff, and an
// upserted element is named the way the editor names it: `/models[id="kenari"]`.
#[test]
fn drift_in_a_patched_value_and_in_an_upserted_element_is_reported_by_name() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    install_real(
        &f,
        "zed",
        &plan(vec![jsonc(&target, kenari_edits())]),
        &opts(),
    )
    .unwrap();

    let drifted = read(&target)
        .replace("kenari/glm-5", "my/own-model")
        .replace(
            "\"id\": \"kenari\",\n      \"name\": \"Kenari\"",
            "\"id\": \"kenari\",\n      \"name\": \"Mine now\"",
        );
    assert_ne!(drifted, read(&target));
    fs::write(&target, &drifted).unwrap();

    let err = install::remove("zed", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("/model"), "{err}");
    assert!(err.contains("my/own-model"), "{err}");
    assert!(err.contains("/models[id=\"kenari\"]"), "{err}");
    assert!(err.contains("--force"), "{err}");
    assert_eq!(read(&target), drifted, "nothing was touched");
    assert!(Manifest::read(&f.paths)
        .unwrap()
        .harnesses
        .contains_key("zed"));

    let forced = InstallOpts {
        force: true,
        ..opts()
    };
    install::remove("zed", &f.paths, &forced).unwrap();
    // Their edit was kenari's key, so it is gone with it. Everything else is theirs.
    let doc = parse(&read(&target));
    assert_eq!(doc["theme"], "dark");
    assert_eq!(doc["models"].as_array().unwrap().len(), 1);
    assert!(doc.get("model").is_none() && doc.get("provider").is_none());
}

#[test]
fn a_user_removing_an_unrelated_array_element_does_not_hide_or_break_our_record() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    install_real(
        &f,
        "zed",
        &plan(vec![jsonc(&target, kenari_edits())]),
        &opts(),
    )
    .unwrap();
    // The user deletes their own model: our element moves from index 1 to index 0.
    let text = read(&target).replace(
        "{ \"id\": \"mine\", \"name\": \"My model\" }, // my own\n",
        "",
    );
    fs::write(&target, &text).unwrap();
    install::remove("zed", &f.paths, &opts()).unwrap();
    let doc = parse(&read(&target));
    assert_eq!(
        doc["models"],
        json!([]),
        "ours is found by identity, not by index"
    );
}

// ---- TOML ----

#[test]
fn a_toml_config_is_edited_in_place_and_restored_byte_for_byte() {
    let f = fx();
    let original = "# my codex\nmodel = \"gpt-5\"  # default\n\n[projects.\"/work\"]\ntrust_level = \"trusted\"\n";
    let target = f.write("codex/config.toml", original);
    let op = Op::Patch {
        path: target.clone(),
        format: Format::Toml,
        edits: vec![
            Edit::Set {
                pointer: "/model".into(),
                value: json!("glm-5"),
            },
            Edit::Merge {
                pointer: "/model_providers/kenari".into(),
                value: json!({"name": "Kenari", "base_url": "https://kenari.id/v1"}),
            },
        ],
        create_if_missing: true,
        volatile: Vec::new(),
    };
    install_real(&f, "codex", &plan(vec![op]), &opts()).unwrap();
    let text = read(&target);
    assert!(
        text.contains("# my codex") && text.contains("[projects.\"/work\"]"),
        "{text}"
    );
    let doc = kenari_edit::parse(Format::Toml, &text).unwrap();
    assert_eq!(doc["model"], "glm-5");
    assert_eq!(doc["model_providers"]["kenari"]["name"], "Kenari");
    install::remove("codex", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), original);
}

// Fable edit 1, Astra edit F1: a TOML parse error used to quote the offending line, and
// the line was a key.
#[test]
fn an_error_from_a_file_with_a_key_in_it_never_echoes_the_key() {
    let f = fx();
    let target = f.write("config.toml", &format!("token = {KEY}\n"));
    let op = Op::Patch {
        path: target.clone(),
        format: Format::Toml,
        edits: vec![Edit::Set {
            pointer: "/a".into(),
            value: json!(1),
        }],
        create_if_missing: false,
        volatile: Vec::new(),
    };
    let err = install_real(&f, "codex", &plan(vec![op]), &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("config.toml"), "{err}");
    assert!(
        !err.contains(KEY) && !err.contains("abcdef1234567890"),
        "{err}"
    );
    assert_eq!(read(&target), format!("token = {KEY}\n"));
}

// ---- the key (R1, R2, Fable exec 3) ----

fn key_plan(target: &Path) -> InstallPlan {
    let mut p = plan(vec![jsonc(
        target,
        vec![
            Edit::Merge {
                pointer: "/providers/kenari".into(),
                value: json!({"apiKey": KEY_PLACEHOLDER, "baseUrl": "https://kenari.id/v1"}),
            },
            Edit::Set {
                pointer: "/default".into(),
                value: json!("kenari"),
            },
        ],
    )]);
    p.secret_copies = vec![secret(target)];
    p
}

#[test]
fn the_manifest_never_holds_the_key_and_remove_needs_none() {
    let f = fx();
    let target = f.write("providers.json", "{\n  \"mine\": true\n}\n");
    install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();
    assert!(
        read(&target).contains(KEY),
        "the file holds the key it was given"
    );
    let manifest = fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(!manifest.contains(KEY), "{manifest}");
    assert!(
        manifest.contains(KEY_PLACEHOLDER),
        "the record says where the key went: {manifest}"
    );
    let reloaded = Manifest::read(&f.paths).unwrap();
    assert!(!format!("{reloaded:?}").contains(KEY));

    // No key at all (logged out): no drift is reported and remove finishes.
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), "{\n  \"mine\": true\n}\n");
}

#[test]
fn a_rotated_key_is_not_drift_for_sync_or_remove_but_an_edit_still_is() {
    let f = fx();
    let target = f.write("providers.json", "{}\n");
    install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();

    let new_key = "kn-ZZZZZZZZ99999999zzzz";
    install::sync("cline", &key_plan(&target), new_key, &f.paths, &key_opts()).unwrap();
    let text = read(&target);
    assert!(text.contains(new_key) && !text.contains(KEY), "{text}");
    assert!(!fs::read_to_string(f.paths.manifest_file())
        .unwrap()
        .contains(new_key));

    // A key that kenari did not write, put there by hand, is the person's own (M4-14): drift
    // for sync, which stops. Our own previous key (the sync above) was a rotation.
    fs::write(&target, text.replace(new_key, "kn-0123456789abcdef0123")).unwrap();
    let err = install::sync("cline", &key_plan(&target), KEY, &f.paths, &key_opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("is yours"), "{err}");
    let force = InstallOpts {
        force: true,
        ..key_opts()
    };
    install::sync("cline", &key_plan(&target), KEY, &f.paths, &force).unwrap();

    // A real edit of a neighbouring kenari value is drift.
    let edited = read(&target).replace("https://kenari.id/v1", "https://elsewhere.example/v1");
    fs::write(&target, &edited).unwrap();
    let err = install::remove("cline", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("elsewhere.example"), "{err}");
    assert!(
        !err.contains(KEY) && !err.contains(new_key),
        "never echoes a key: {err}"
    );
}

#[cfg(unix)]
#[test]
fn a_key_copy_is_private_even_inside_a_file_that_was_world_readable() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    let target = f.write("providers.json", "{}\n");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode(&target),
        0o600,
        "Fable exec 3: the key must not be readable by others"
    );
    // Also when nothing needs rewriting: a file kenari wrote into earlier, opened up since.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let again = install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();
    assert!(!again.changed());
    assert_eq!(mode(&target), 0o600, "an identical file is repaired too");
    // The backup of the user's original has no key and is private anyway.
    for b in store::list_backups(&f.paths, &target) {
        assert_eq!(mode(&b), 0o600);
    }
}

#[cfg(unix)]
#[test]
fn an_owned_key_file_is_forced_to_0600_when_it_is_rewritten_over_a_0644_one() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    let target = f.file("creds.env");
    let mut p = plan(vec![owned(&target, &format!("KEY={KEY_PLACEHOLDER}\n"))]);
    p.secret_copies = vec![secret(&target)];
    install_real(&f, "tool", &p, &key_opts()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let rotated = "kn-ZZZZZZZZ99999999zzzz";
    install::sync("tool", &p, rotated, &f.paths, &key_opts()).unwrap();
    assert!(read(&target).contains(rotated));
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_plan_that_asks_for_a_readable_mode_on_a_key_copy_is_refused() {
    let f = fx();
    let target = f.file("creds.env");
    let mut p = plan(vec![Op::WriteOwnedFile {
        path: target.clone(),
        contents: format!("KEY={KEY_PLACEHOLDER}\n"),
        mode: Some(0o644),
    }]);
    p.secret_copies = vec![secret(&target)];
    let err = install_real(&f, "tool", &p, &key_opts())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("other users could read") && err.contains("harness module"),
        "{err}"
    );
    assert!(!target.exists());
}

// Astra exec 12: the declaration of where a key lives goes with the op that put it there.
#[test]
fn a_kept_key_file_keeps_its_secret_copy_declaration() {
    let f = fx();
    let (a, b) = (f.file("a.env"), f.file("b.env"));
    let mut p = plan(vec![
        owned(&a, &format!("A={KEY_PLACEHOLDER}\n")),
        owned(&b, &format!("B={KEY_PLACEHOLDER}\n")),
    ]);
    p.secret_copies = vec![secret(&a), secret(&b)];
    install_real(&f, "tool", &p, &key_opts()).unwrap();
    // The user edits b, then a new plan no longer has it.
    fs::write(&b, "B=mine now\nextra=1\n").unwrap();
    let mut next = plan(vec![owned(&a, &format!("A={KEY_PLACEHOLDER}\n"))]);
    next.secret_copies = vec![secret(&a)];
    let report = install::sync("tool", &next, KEY, &f.paths, &key_opts()).unwrap();
    assert!(
        report.warnings.iter().any(|w| w.contains("yours now")),
        "{:?}",
        report.warnings
    );
    let record = &Manifest::read(&f.paths).unwrap().harnesses["tool"];
    assert_eq!(record.ops.len(), 2, "b is retained");
    let paths: Vec<&Path> = record
        .secret_copies
        .iter()
        .map(|c| c.path.as_path())
        .collect();
    assert!(
        paths.contains(&a.as_path()) && paths.contains(&b.as_path()),
        "{paths:?}"
    );
}

// ---- backups of key files (R2) ----

fn backups_of_kind(f: &Fx, harness: &str, kind: SecretKind) -> Vec<PathBuf> {
    Manifest::read(&f.paths).unwrap().harnesses[harness]
        .secret_copies
        .iter()
        .filter(|c| c.kind == kind)
        .map(|c| c.path.clone())
        .collect()
}

#[test]
fn backups_that_hold_the_key_are_recorded_as_secret_copies_and_remove_deletes_them() {
    let f = fx();
    let target = f.write("providers.json", "{\n  \"mine\": true\n}\n");
    install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();
    // A sync rewrites the file that already holds the key, so its backup holds it too.
    install::sync(
        "cline",
        &key_plan(&target),
        "kn-ZZZZZZZZ99999999zzzz",
        &f.paths,
        &key_opts(),
    )
    .unwrap();
    let recorded = backups_of_kind(&f, "cline", SecretKind::Backup);
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert!(fs::read_to_string(&recorded[0]).unwrap().contains(KEY));
    let all = store::list_backups(&f.paths, &target);
    assert_eq!(all.len(), 2, "the user's original and the key-bearing one");

    install::remove("cline", &f.paths, &opts()).unwrap();
    assert!(!recorded[0].exists(), "the key-bearing backup is purged");
    let left = store::list_backups(&f.paths, &target);
    assert_eq!(left.len(), 1, "the user's original is kept: {left:?}");
    assert_eq!(
        fs::read_to_string(&left[0]).unwrap(),
        "{\n  \"mine\": true\n}\n"
    );
    for b in &left {
        assert!(!fs::read_to_string(b).unwrap().contains("kn-"));
    }
}

#[test]
fn purge_key_backups_is_what_logout_calls() {
    let f = fx();
    let target = f.write("providers.json", "{}\n");
    install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();
    install::sync(
        "cline",
        &key_plan(&target),
        "kn-ZZZZZZZZ99999999zzzz",
        &f.paths,
        &key_opts(),
    )
    .unwrap();
    let recorded = backups_of_kind(&f, "cline", SecretKind::Backup);
    assert_eq!(recorded.len(), 1);

    let purged = install::purge_key_backups(&f.paths, &opts()).unwrap();
    assert_eq!(purged.removed, recorded);
    assert!(purged.failed.is_empty());
    assert!(!recorded[0].exists());
    assert!(backups_of_kind(&f, "cline", SecretKind::Backup).is_empty());
    assert!(
        target.exists(),
        "the live key copy is the user's to clear: it is only listed"
    );
    // Nothing left to do the second time, and no manifest rewrite is needed.
    assert!(install::purge_key_backups(&f.paths, &opts())
        .unwrap()
        .removed
        .is_empty());
}

// ---- R12: rollback ----

#[cfg(unix)]
#[test]
fn rollback_leaves_a_file_the_app_saved_in_the_meantime_and_says_so() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    // The app saves its own change after kenari's edit and before the next op fails.
    let script = format!(
        "printf '{{\"app\": \"saved\"}}' > {}; exit 1",
        target.display()
    );
    let p = plan(vec![
        jsonc(&target, kenari_edits()),
        sh(&script, &[], vec![], None),
    ]);
    let err = install_real(&f, "zed", &p, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("exit code 1"), "{err}");
    assert!(err.contains("These need your attention"), "{err}");
    assert!(err.contains("left your version as it is"), "{err}");
    assert!(
        !err.contains("put back everything"),
        "it must not claim what it did not do: {err}"
    );
    assert_eq!(
        read(&target),
        "{\"app\": \"saved\"}",
        "the app's save was not overwritten"
    );
    assert!(
        !store::list_backups(&f.paths, &target).is_empty(),
        "and the file from before kenari is in the backups"
    );
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

#[cfg(unix)]
#[test]
fn rollback_restores_a_file_kenari_wrote_byte_for_byte_when_nothing_else_touched_it() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let p = plan(vec![
        jsonc(&target, kenari_edits()),
        sh("exit 2", &[], vec![], None),
    ]);
    let err = install_real(&f, "zed", &p, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("put back everything"), "{err}");
    assert_eq!(read(&target), SETTINGS);
}

// The journal itself: stale cleanups are in it, and they too are put back only where
// the file still is what the cleanup left.
#[test]
fn a_stale_deletion_is_put_back_by_rollback_unless_something_new_took_its_place() {
    let f = fx();
    let (kept, dropped) = (f.file("a.json"), f.file("b.json"));
    install_real(
        &f,
        "goose",
        &plan(vec![owned(&kept, "a"), owned(&dropped, "b")]),
        &opts(),
    )
    .unwrap();

    let o = opts();
    let before = fs::read(&dropped).unwrap();
    let mut tx = Tx::new(&f.paths, &o, &f.machine, KEY);
    let mut report = install::Report::new("goose", false);
    let cleanup = super::super::prepare::Cleanup::Delete {
        path: dropped.clone(),
        before: before.clone(),
        dirs: vec![],
    };
    tx.perform_cleanup(&cleanup, &mut report).unwrap();
    assert!(!dropped.exists());
    assert!(tx.rollback().problems.is_empty());
    assert_eq!(fs::read(&dropped).unwrap(), before, "put back as it was");

    // Now somebody creates a different file there before the rollback.
    let mut tx = Tx::new(&f.paths, &o, &f.machine, KEY);
    tx.perform_cleanup(&cleanup, &mut report).unwrap();
    fs::write(&dropped, "someone else's").unwrap();
    let problems = tx.rollback().problems;
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("left your version as it is"),
        "{problems:?}"
    );
    assert_eq!(read(&dropped), "someone else's");
}

#[test]
fn a_stale_rewrite_is_put_back_by_rollback_only_while_it_is_our_output() {
    let f = fx();
    let target = f.file("a.json");
    fs::create_dir_all(f.file("")).unwrap();
    fs::write(&target, "old contents").unwrap();
    let o = opts();
    let mut report = install::Report::new("h", false);
    let cleanup = super::super::prepare::Cleanup::Rewrite {
        path: target.clone(),
        before: b"old contents".to_vec(),
        after: b"reverted".to_vec(),
        restore_mode: None,
    };
    let mut tx = Tx::new(&f.paths, &o, &f.machine, KEY);
    tx.perform_cleanup(&cleanup, &mut report).unwrap();
    assert_eq!(read(&target), "reverted");
    assert!(tx.rollback().problems.is_empty());
    assert_eq!(read(&target), "old contents");

    let mut tx = Tx::new(&f.paths, &o, &f.machine, KEY);
    tx.perform_cleanup(&cleanup, &mut report).unwrap();
    fs::write(&target, "edited after the cleanup").unwrap();
    assert_eq!(tx.rollback().problems.len(), 1);
    assert_eq!(read(&target), "edited after the cleanup");
}

// Astra exec 10: the manifest could not be saved, and the refusal came after the stale
// file had been deleted.
#[cfg(unix)]
#[test]
fn a_manifest_that_cannot_be_saved_is_found_out_before_anything_changes() {
    let f = fx();
    let (a, b) = (f.file("a.json"), f.file("b.json"));
    install_real(
        &f,
        "goose",
        &plan(vec![owned(&a, "a"), owned(&b, "b")]),
        &opts(),
    )
    .unwrap();
    // The manifest becomes a symlink to a valid file: it reads fine and refuses to save.
    let real = f.dir.path().join("manifest-elsewhere.json");
    fs::rename(f.paths.manifest_file(), &real).unwrap();
    std::os::unix::fs::symlink(&real, f.paths.manifest_file()).unwrap();

    let err = install::sync(
        "goose",
        &plan(vec![owned(&a, "a2")]),
        KEY,
        &f.paths,
        &opts(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("symlink") && err.contains("manifest"), "{err}");
    assert_eq!(read(&a), "a", "nothing was rewritten");
    assert!(
        b.exists(),
        "the stale file was not deleted before the refusal"
    );
    let err = install::remove("goose", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("symlink"), "{err}");
    assert!(a.exists() && b.exists());
}

// ---- commands (R13, R14) ----

#[cfg(unix)]
#[test]
fn a_command_whose_helper_keeps_the_pipes_open_does_not_hold_the_install() {
    let f = fx();
    let started = std::time::Instant::now();
    let report = install_real(
        &f,
        "cline",
        &plan(vec![sh(
            "echo registered; sleep 25 & exit 0",
            &[],
            vec![],
            None,
        )]),
        &opts(),
    )
    .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(report.changes[0]
        .detail
        .as_deref()
        .unwrap()
        .starts_with("registered"));
}

// Fable exec 2: a command resolved by name goes through the launcher's resolver, which
// skips kenari's own shim directory, so `kenari cline` cannot find a shim that points
// back at kenari.
#[cfg(unix)]
#[test]
fn a_named_command_skips_the_shim_directory_like_a_launch_does() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fx();
    let (shims, bin, out) = (f.file("shims"), f.file("bin"), f.file("who"));
    for (dir, who) in [(&shims, "shim"), (&bin, "real")] {
        fs::create_dir_all(dir).unwrap();
        let tool = dir.join("harness-cli");
        fs::write(
            &tool,
            format!("#!/bin/sh\necho {who} >> {}\n", out.display()),
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path =
        std::env::join_paths([&shims, &bin, Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
    f.machine = Machine {
        env: [("PATH".into(), path)].into_iter().collect(),
        os: crate::probe::host_os(),
        exclude: vec![shims.clone()],
    };
    let op = Op::Run {
        program: Program::Name("harness-cli"),
        args: vec![],
        redact: vec![],
        undo: None,
    };
    super::super::apply_plan(
        &super::super::KenariEdit,
        &f.machine,
        "cline",
        &plan(vec![op]),
        KEY,
        &f.paths,
        &opts(),
        false,
    )
    .unwrap();
    assert_eq!(read(&out), "real\n");
}

// ---- describe ----

#[test]
fn describe_install_previews_the_real_edit_and_writes_nothing() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let mut p = plan(vec![jsonc(&target, kenari_edits())]);
    p.secret_copies = vec![SecretCopy {
        path: target.clone(),
        description: "Kenari key".into(),
    }];
    let text = describe_install(&p);
    assert!(
        text.contains(&format!("1. Edit {}", target.display())),
        "{text}"
    );
    assert!(text.contains("+  \"model\": \"kenari/glm-5\""), "{text}");
    assert!(
        text.contains("// my own"),
        "the diff context keeps the user's comments: {text}"
    );
    assert_eq!(read(&target), SETTINGS);
    assert!(!f.paths.manifest_file().exists());
}

// ---- round 2: rollback, the manifest and the key (R20, R21, R23, R26) ----

fn manifest_json(f: &Fx) -> Value {
    serde_json::from_str(&fs::read_to_string(f.paths.manifest_file()).unwrap()).unwrap()
}

/// A rollback leaves a file the app deleted deleted (R23, Astra A9): recreating it would
/// bring back what the user or the app chose to remove.
#[cfg(unix)]
#[test]
fn rollback_does_not_recreate_a_file_the_app_deleted_meanwhile() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let script = format!("rm {}; exit 1", target.display());
    let p = plan(vec![
        jsonc(&target, kenari_edits()),
        sh(&script, &[], vec![], None),
    ]);
    let err = install_real(&f, "zed", &p, &opts())
        .unwrap_err()
        .to_string();
    assert!(!target.exists(), "rollback recreated a deleted file");
    assert!(err.contains("These need your attention"), "{err}");
    assert!(err.contains("deleted"), "{err}");
    assert!(
        !err.contains("put back everything"),
        "it must not claim what it did not do: {err}"
    );
    assert!(
        !store::list_backups(&f.paths, &target).is_empty(),
        "the file from before kenari is in the backups"
    );
}

/// A rollback that could not restore a file points the user to the copy from before
/// kenari. When that copy holds a key it is still kept, and still tracked so that
/// `logout` finds it (R23, R20).
#[cfg(unix)]
#[test]
fn a_conflicted_rollback_keeps_the_key_bearing_backup_it_points_the_user_to() {
    let f = fx();
    let before = "{\n  \"providers\": { \"kenari\": { \"apiKey\": \"kn-OLDOLDOLD11111\" } }\n}\n";
    let target = f.write("providers.json", before);
    let script = format!(
        "printf '{{\"app\": \"saved\"}}' > {}; exit 1",
        target.display()
    );
    let mut p = key_plan(&target);
    p.ops.push(sh(&script, &[], vec![], None));
    let err = install_real(&f, "cline", &p, &key_opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("left your version as it is"), "{err}");
    let kept: Vec<PathBuf> = store::list_backups(&f.paths, &target)
        .into_iter()
        .filter(|b| fs::read_to_string(b).is_ok_and(|t| t == before))
        .collect();
    assert_eq!(
        kept.len(),
        1,
        "the before-image the error points to was deleted"
    );
    assert_eq!(read(&target), "{\"app\": \"saved\"}");
    // It holds a key, so logout still finds it.
    let purged = install::purge_key_backups(&f.paths, &opts()).unwrap();
    assert_eq!(purged.removed, kept);
    assert!(!kept[0].exists());
}

/// R20: a key the user's file already held is never in the manifest, not in `previous`,
/// not in `previous_raw`, not in an element's id. Remove still gives the file back exactly.
#[test]
fn a_key_already_in_the_users_file_never_reaches_the_manifest_but_remove_restores_it() {
    let f = fx();
    let original = format!(
        "{{\n  \"keys\": [{{ \"id\": \"{KEY}\", \"note\": \"mine\" }}],\n  \"providers\": {{ \"kenari\": {{ \"apiKey\": \"{KEY}\", \"baseUrl\": \"old\" }} }}\n}}\n"
    );
    let target = f.write("providers.json", &original);
    let mut p = plan(vec![jsonc(
        &target,
        vec![
            Edit::Merge {
                pointer: "/providers/kenari".into(),
                value: json!({"apiKey": KEY_PLACEHOLDER, "baseUrl": "https://kenari.id/v1"}),
            },
            Edit::Upsert {
                pointer: "/keys".into(),
                key: "id",
                value: json!({"id": KEY_PLACEHOLDER, "note": "kenari"}),
            },
        ],
    )]);
    p.secret_copies = vec![secret(&target)];
    install_real(&f, "cline", &p, &key_opts()).unwrap();
    let manifest = fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(
        !manifest.contains(KEY) && !manifest.contains("abcdef1234567890"),
        "the key is in the manifest: {manifest}"
    );
    // An install again, with the key still in the file, keeps it out as well.
    install_real(&f, "cline", &p, &key_opts()).unwrap();
    let manifest = fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(!manifest.contains(KEY), "{manifest}");

    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), original, "the user's own bytes come back");
}

/// R20: a backup that holds a key-shaped string is tracked whether or not the plan
/// declared the file a secret destination.
#[test]
fn a_backup_of_a_file_that_holds_a_key_is_tracked_though_the_plan_declares_no_copy() {
    let f = fx();
    let target = f.write(
        "settings.json",
        &format!("{{\n  \"model\": \"a\",\n  \"token\": \"{KEY}\"\n}}\n"),
    );
    let p = plan(vec![jsonc(
        &target,
        vec![Edit::Set {
            pointer: "/model".into(),
            value: json!("kenari/glm-5"),
        }],
    )]);
    install_real(&f, "zed", &p, &opts()).unwrap();
    let recorded = backups_of_kind(&f, "zed", SecretKind::Backup);
    assert_eq!(recorded.len(), 1, "an untracked key-bearing backup");
    assert!(fs::read_to_string(&recorded[0]).unwrap().contains(KEY));
    install::remove("zed", &f.paths, &opts()).unwrap();
    assert!(!recorded[0].exists(), "remove purges it");
}

/// A recorded backup that cannot be deleted. kenari never deletes through a symlink, so
/// one in its place is the failure. Returns where it is.
#[cfg(unix)]
fn stuck_backup(f: &Fx, target: &Path) -> PathBuf {
    install_real(f, "cline", &key_plan(target), &key_opts()).unwrap();
    install::sync(
        "cline",
        &key_plan(target),
        "kn-ZZZZZZZZ99999999zzzz",
        &f.paths,
        &key_opts(),
    )
    .unwrap();
    let recorded = backups_of_kind(f, "cline", SecretKind::Backup);
    assert_eq!(recorded.len(), 1);
    let hidden = f.dir.path().join("elsewhere.bak");
    fs::rename(&recorded[0], &hidden).unwrap();
    std::os::unix::fs::symlink(&hidden, &recorded[0]).unwrap();
    recorded[0].clone()
}

#[cfg(unix)]
fn unstick(backup: &Path) {
    fs::remove_file(backup).unwrap();
    fs::write(backup, "kn-ZZZZZZZZ99999999zzzz").unwrap();
}

/// R20 (Astra A12): the inventory of a backup that failed to purge survives the harness
/// record, and logout retries it.
#[cfg(unix)]
#[test]
fn a_backup_that_cannot_be_purged_stays_recorded_after_remove_and_logout_retries_it() {
    let f = fx();
    let target = f.write("providers.json", "{}\n");
    let stuck = stuck_backup(&f, &target);

    let report = install::remove("cline", &f.paths, &opts()).unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("could not delete") && w.contains(&stuck.display().to_string())),
        "{:?}",
        report.warnings
    );
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());

    let purged = install::purge_key_backups(&f.paths, &opts()).unwrap();
    assert_eq!(
        purged.failed.len(),
        1,
        "logout no longer knows the backup: {purged:?}"
    );
    assert_eq!(purged.failed[0].0, stuck);
    assert!(purged.removed.is_empty());

    unstick(&stuck);
    let purged = install::purge_key_backups(&f.paths, &opts()).unwrap();
    assert_eq!(purged.removed, vec![stuck.clone()]);
    assert!(!stuck.exists());
    assert!(install::purge_key_backups(&f.paths, &opts())
        .unwrap()
        .removed
        .is_empty());
    assert!(manifest_json(&f).get("pending_purge").is_none());
}

#[cfg(unix)]
#[test]
fn remove_retries_the_backups_an_earlier_remove_could_not_delete() {
    let f = fx();
    let target = f.write("providers.json", "{}\n");
    let stuck = stuck_backup(&f, &target);
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert!(
        fs::symlink_metadata(&stuck).is_ok(),
        "still there after the failed purge"
    );

    unstick(&stuck);
    // Any later remove, of any harness, finishes the job.
    let other = f.file("other.json");
    install_real(&f, "goose", &plan(vec![owned(&other, "x")]), &opts()).unwrap();
    install::remove("goose", &f.paths, &opts()).unwrap();
    assert!(!stuck.exists(), "the retry deleted it");
    assert!(manifest_json(&f).get("pending_purge").is_none());
}

/// R21 (Astra N3): rotation is tolerated only where the recorded value held the
/// placeholder. A key-shaped model id the user edited is drift.
#[test]
fn key_shaped_data_outside_the_placeholder_is_real_drift_but_a_rotated_key_is_not() {
    let f = fx();
    let target = f.write("providers.json", "{}\n");
    let mut p = plan(vec![jsonc(
        &target,
        vec![
            Edit::Merge {
                pointer: "/providers/kenari".into(),
                value: json!({"apiKey": KEY_PLACEHOLDER, "baseUrl": "https://kenari.id/v1"}),
            },
            Edit::Set {
                pointer: "/model".into(),
                value: json!("kn-original123"),
            },
        ],
    )]);
    p.secret_copies = vec![secret(&target)];
    install_real(&f, "cline", &p, &key_opts()).unwrap();

    let installed = read(&target);
    let edited = installed.replace("kn-original123", "kn-modified456");
    assert_ne!(edited, installed);
    fs::write(&target, &edited).unwrap();
    let err = install::remove("cline", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("/model") && err.contains("--force"), "{err}");
    let err = install::sync("cline", &p, KEY, &f.paths, &key_opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("/model"), "{err}");
    assert_eq!(read(&target), edited, "nothing was overwritten");

    // Put the id back. A key of the person's own in the slot is theirs (M4-14), and remove
    // stops on it; the key kenari wrote is not.
    fs::write(&target, installed.replace(KEY, "kn-0123456789abcdef0123")).unwrap();
    let err = install::remove("cline", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("is yours"), "{err}");
    fs::write(&target, &installed).unwrap();
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), "{}\n");
}

/// R26 (Astra N4): remove saves "removing" before it undoes anything and a checkpoint
/// after each undo. A final save that fails after every file was changed leaves a
/// consistent record, and running remove again finishes.
#[test]
fn a_failed_final_save_after_the_files_were_undone_leaves_a_removing_record_a_rerun_finishes() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let owned_file = f.file("kenari.json");
    let p = plan(vec![
        owned(&owned_file, "{\"a\":1}\n"),
        jsonc(&target, kenari_edits()),
    ]);
    install_real(&f, "zed", &p, &opts()).unwrap();

    crate::manifest::fault::fail_saves_where(|m| !m.harnesses.contains_key("zed"));
    let err = install::remove("zed", &f.paths, &opts());
    crate::manifest::fault::clear();
    let err = err.unwrap_err().to_string();
    assert!(err.contains("injected"), "{err}");
    assert!(
        err.contains("kenari remove zed"),
        "says how to finish: {err}"
    );
    assert_eq!(read(&target), SETTINGS, "the files were undone");
    assert!(!owned_file.exists());

    let record = &manifest_json(&f)["harnesses"]["zed"];
    assert_eq!(record["removing"], json!(true), "{record}");
    assert_eq!(
        record["ops"],
        json!([]),
        "every undo was checkpointed: {record}"
    );

    // A plan cannot be applied over a half-removed harness.
    let blocked = install_real(&f, "zed", &p, &opts())
        .unwrap_err()
        .to_string();
    assert!(blocked.contains("kenari remove zed"), "{blocked}");

    install::remove("zed", &f.paths, &opts()).unwrap();
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
    assert_eq!(read(&target), SETTINGS);
}

/// R26: an undo done but not checkpointed is found already done on the re-run, not
/// reported as drift.
#[test]
fn a_remove_that_stopped_between_an_undo_and_its_checkpoint_resumes() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let owned_file = f.file("kenari.json");
    // The patch is undone first (reverse order), then the owned file.
    let p = plan(vec![
        owned(&owned_file, "{\"a\":1}\n"),
        jsonc(&target, kenari_edits()),
    ]);
    install_real(&f, "zed", &p, &opts()).unwrap();

    // The first checkpoint (one op left, still removing) cannot be saved.
    crate::manifest::fault::fail_saves_where(|m| {
        m.harnesses
            .get("zed")
            .is_some_and(|r| r.removing && r.ops.len() == 1)
    });
    let err = install::remove("zed", &f.paths, &opts());
    crate::manifest::fault::clear();
    assert!(err.is_err());
    assert_eq!(read(&target), SETTINGS, "the patch was undone");
    assert!(owned_file.exists(), "and it stopped there");

    install::remove("zed", &f.paths, &opts()).unwrap();
    assert!(!owned_file.exists());
    assert_eq!(read(&target), SETTINGS);
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

// ---- round 3: resumable remove, the key in names and ids, rotation (N4, G2, A12, G3, G4) ----

/// The harness record's undo of its last op cannot be saved as done.
#[cfg(unix)]
fn fail_the_checkpoint_that_empties(harness: &'static str) {
    crate::manifest::fault::fail_saves_where(move |m| {
        m.harnesses
            .get(harness)
            .is_some_and(|r| r.removing && r.ops.is_empty())
    });
}

/// N4 (Astra verify2): after installing, the user edits a setting kenari does not own.
/// Remove reverts only kenari's keys and keeps that edit, but its checkpoint cannot be
/// saved. The re-run finds a file that no longer matches the whole-file hash from before
/// the install, and used to report kenari's own, already reverted keys as drift.
#[test]
fn a_resumed_remove_accepts_a_patch_it_already_reverted_beside_a_sibling_the_user_edited() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let owned_file = f.file("kenari.json");
    // The patch is undone first (reverse order), then the owned file.
    let p = plan(vec![
        owned(&owned_file, "{\"a\":1}\n"),
        jsonc(&target, kenari_edits()),
    ]);
    install_real(&f, "zed", &p, &opts()).unwrap();
    let theme = "\"theme\": \"dark\"";
    let edited = read(&target).replace(theme, "\"theme\": \"light\"");
    fs::write(&target, &edited).unwrap();
    let expected = SETTINGS.replace(theme, "\"theme\": \"light\"");

    // The first checkpoint (one op left, still removing) cannot be saved.
    crate::manifest::fault::fail_saves_where(|m| {
        m.harnesses
            .get("zed")
            .is_some_and(|r| r.removing && r.ops.len() == 1)
    });
    let first = install::remove("zed", &f.paths, &opts());
    crate::manifest::fault::clear();
    assert!(first.is_err());
    assert_eq!(
        read(&target),
        expected,
        "the user's sibling edit stays and kenari's keys are gone"
    );

    let report = install::remove("zed", &f.paths, &opts())
        .expect("kenari's own, already reverted keys are not drift");
    assert_eq!(read(&target), expected);
    assert!(!owned_file.exists());
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

/// N4: an undo that rewrote an earlier value (the setting existed before kenari) is also
/// recognised as done: the key is back to the user's own value, not absent.
#[test]
fn a_resumed_remove_accepts_a_key_that_is_back_to_the_users_value() {
    let f = fx();
    let original = "{\n  \"theme\": \"dark\",\n  \"model\": \"mine\"\n}\n";
    let target = f.write("settings.json", original);
    let owned_file = f.file("kenari.json");
    let p = plan(vec![
        owned(&owned_file, "{\"a\":1}\n"),
        jsonc(
            &target,
            vec![Edit::Set {
                pointer: "/model".into(),
                value: json!("kenari/glm-5"),
            }],
        ),
    ]);
    install_real(&f, "zed", &p, &opts()).unwrap();
    let edited = read(&target).replace("\"dark\"", "\"light\"");
    fs::write(&target, &edited).unwrap();
    crate::manifest::fault::fail_saves_where(|m| {
        m.harnesses
            .get("zed")
            .is_some_and(|r| r.removing && r.ops.len() == 1)
    });
    assert!(install::remove("zed", &f.paths, &opts()).is_err());
    crate::manifest::fault::clear();
    assert_eq!(read(&target), original.replace("\"dark\"", "\"light\""));

    install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), original.replace("\"dark\"", "\"light\""));
}

/// A value the user really changed is still drift on a resume: only a key that is back
/// to the user's own value (or absent) counts as already reverted.
#[test]
fn a_resumed_remove_still_stops_on_a_value_the_user_changed() {
    let f = fx();
    let target = f.write("settings.jsonc", SETTINGS);
    let owned_file = f.file("kenari.json");
    // The owned file is undone first, the patch is still to do.
    let p = plan(vec![
        jsonc(&target, kenari_edits()),
        owned(&owned_file, "{\"a\":1}\n"),
    ]);
    install_real(&f, "zed", &p, &opts()).unwrap();
    crate::manifest::fault::fail_saves_where(|m| {
        m.harnesses
            .get("zed")
            .is_some_and(|r| r.removing && r.ops.len() == 1)
    });
    assert!(install::remove("zed", &f.paths, &opts()).is_err());
    crate::manifest::fault::clear();
    assert!(!owned_file.exists(), "the first undo happened");

    let edited = read(&target).replace("kenari/glm-5", "somebody-elses");
    fs::write(&target, &edited).unwrap();
    let err = install::remove("zed", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("/model") && err.contains("--force"), "{err}");
    assert_eq!(read(&target), edited, "nothing was touched");
}

/// N4: an undo command recorded as run is not run again. Remove stopped between the
/// undo and its checkpoint; the re-run used to schedule the same undo once more, and an
/// undo that removes one entry from a list removes an unrelated second one.
#[cfg(unix)]
#[test]
fn a_resumed_remove_never_runs_an_undo_command_a_second_time() {
    let f = fx();
    let log = f.file("undo.log");
    fs::create_dir_all(f.file("")).unwrap();
    let owned_file = f.file("kenari.json");
    let undo = sh(
        "echo undone >> \"$0\"",
        &[lit(log.to_str().unwrap())],
        vec![],
        None,
    );
    let run = sh("true", &[], vec![], Some(undo));
    let p = plan(vec![run, owned(&owned_file, "{\"a\":1}\n")]);
    install_real(&f, "zed", &p, &opts()).unwrap();

    // The undo runs, then the checkpoint that records it cannot be saved.
    fail_the_checkpoint_that_empties("zed");
    let first = install::remove("zed", &f.paths, &opts());
    crate::manifest::fault::clear();
    assert!(first.is_err());
    assert_eq!(read(&log), "undone\n");
    assert_eq!(
        manifest_json(&f)["harnesses"]["zed"]["undo_started"],
        json!(true),
        "the record says the undo was started"
    );

    let report = install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(read(&log), "undone\n", "the undo ran a second time");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("did not run it again")),
        "says what it skipped and why: {:?}",
        report.warnings
    );
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

/// N4: the undo is recorded as started before it runs. When that cannot be saved the
/// command does not run at all, and the next remove runs it once.
#[cfg(unix)]
#[test]
fn an_undo_command_does_not_run_when_the_record_that_it_started_cannot_be_saved() {
    let f = fx();
    let log = f.file("undo.log");
    fs::create_dir_all(f.file("")).unwrap();
    let undo = sh(
        "echo undone >> \"$0\"",
        &[lit(log.to_str().unwrap())],
        vec![],
        None,
    );
    install_real(
        &f,
        "zed",
        &plan(vec![sh("true", &[], vec![], Some(undo))]),
        &opts(),
    )
    .unwrap();

    crate::manifest::fault::fail_saves_where(|m| {
        m.harnesses.get("zed").is_some_and(|r| r.undo_started)
    });
    let first = install::remove("zed", &f.paths, &opts());
    crate::manifest::fault::clear();
    let error = first.unwrap_err().to_string();
    assert!(error.contains("did not run the undo"), "{error}");
    assert!(!log.exists(), "the command ran without a record of it");

    install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(read(&log), "undone\n");
}

/// N4: an undo that failed did not happen, so the next remove runs it.
#[cfg(unix)]
#[test]
fn an_undo_command_that_failed_is_run_again_by_the_next_remove() {
    let f = fx();
    let log = f.file("undo.log");
    let gate = f.file("gate");
    fs::create_dir_all(f.file("")).unwrap();
    let undo = sh(
        "[ -f \"$1\" ] && echo undone >> \"$0\"",
        &[lit(log.to_str().unwrap()), lit(gate.to_str().unwrap())],
        vec![],
        None,
    );
    let p = plan(vec![sh("true", &[], vec![], Some(undo))]);
    install_real(&f, "zed", &p, &opts()).unwrap();

    assert!(install::remove("zed", &f.paths, &opts()).is_err());
    assert!(!log.exists());
    fs::write(&gate, "").unwrap();
    let report = install::remove("zed", &f.paths, &opts()).unwrap();
    assert_eq!(read(&log), "undone\n", "the failed undo is tried again");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

/// Every backup under kenari's state that holds `KEY`.
fn key_bearing_backups(f: &Fx, target: &Path) -> Vec<PathBuf> {
    store::list_backups(&f.paths, target)
        .into_iter()
        .filter(|b| fs::read_to_string(b).is_ok_and(|t| t.contains(KEY)))
        .collect()
}

/// G2: remove reverts a file that holds the key, which takes a backup that holds it too.
/// The checkpoint then cannot be saved, so the manifest on disk never heard of that
/// backup. On the re-run the file is already reverted and the backup was never found:
/// `logout` and `remove` could not purge it.
#[cfg(unix)]
#[test]
fn a_backup_taken_by_a_remove_whose_checkpoint_failed_is_never_left_untracked() {
    let f = fx();
    let target = f.write("providers.json", "{\n  \"mine\": true\n}\n");
    install_real(&f, "cline", &key_plan(&target), &key_opts()).unwrap();
    assert!(
        key_bearing_backups(&f, &target).is_empty(),
        "the install backed up a file without the key"
    );

    fail_the_checkpoint_that_empties("cline");
    let first = install::remove("cline", &f.paths, &opts());
    crate::manifest::fault::clear();
    let error = first.unwrap_err().to_string();
    assert_eq!(read(&target), "{\n  \"mine\": true\n}\n", "it did revert");

    // Whatever holds the key must be on the disk manifest, or be gone.
    let disk = Manifest::read(&f.paths).unwrap();
    let tracked: Vec<PathBuf> = disk
        .harnesses
        .values()
        .flat_map(|r| r.secret_copies.iter())
        .chain(disk.pending_purge.iter())
        .map(|c| c.path.clone())
        .collect();
    for backup in key_bearing_backups(&f, &target) {
        assert!(
            tracked.contains(&backup),
            "{} holds the key and the manifest does not know it: {error}",
            backup.display()
        );
    }

    install::remove("cline", &f.paths, &opts()).unwrap();
    install::purge_key_backups(&f.paths, &opts()).unwrap();
    assert!(
        key_bearing_backups(&f, &target).is_empty(),
        "a key-bearing backup outlived remove and logout"
    );
}

/// A12: a key the user's file already held as an object's member name is not in the
/// manifest either, and remove still gives the file back exactly.
#[test]
fn the_key_as_a_member_name_never_reaches_the_manifest_and_remove_restores_it() {
    let f = fx();
    let original = format!(
        "{{\n  \"providers\": {{ \"{KEY}\": {{ \"url\": \"old\", \"{KEY}\": 1 }} }},\n  \"mine\": true\n}}\n"
    );
    let target = f.write("providers.json", &original);
    let mut p = plan(vec![jsonc(
        &target,
        vec![Edit::Set {
            pointer: "/providers".into(),
            value: json!({"kenari": {"apiKey": KEY_PLACEHOLDER}}),
        }],
    )]);
    p.secret_copies = vec![secret(&target)];
    install_real(&f, "cline", &p, &key_opts()).unwrap();
    let manifest = fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(
        !manifest.contains(KEY) && !manifest.contains("abcdef1234567890"),
        "the key is in the manifest as a member name: {manifest}"
    );
    // A second install, and a rotation, keep it out too.
    install_real(&f, "cline", &p, &key_opts()).unwrap();
    assert!(!fs::read_to_string(f.paths.manifest_file())
        .unwrap()
        .contains(KEY));

    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), original, "the user's own bytes come back");
}

/// R48 / F3: the key as a member name written by `Edit::Merge`. The editor turns the
/// name into the ownership pointers of its changes (`/providers/<key>/enabled`), so the
/// pointer must be placeholderized like the names in `written`, or the manifest holds the
/// key.
fn member_name_plan(target: &Path) -> InstallPlan {
    let mut p = plan(vec![jsonc(
        target,
        vec![Edit::Merge {
            pointer: "/providers".into(),
            value: json!({KEY_PLACEHOLDER: {"enabled": true, "url": "https://kenari.id/v1"}}),
        }],
    )]);
    p.secret_copies = vec![secret(target)];
    p
}

const MEMBER_ORIGINAL: &str = "{\n  \"providers\": { \"mine\": { \"enabled\": false } }\n}\n";

#[test]
fn a_key_as_a_member_name_made_by_a_merge_never_reaches_a_manifest_pointer() {
    let f = fx();
    let target = f.write("providers.json", MEMBER_ORIGINAL);
    install_real(&f, "cline", &member_name_plan(&target), &key_opts()).unwrap();
    assert!(
        read(&target).contains(KEY),
        "the file holds the key it was given"
    );
    let manifest = fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(
        !manifest.contains(KEY) && !manifest.contains("abcdef1234567890"),
        "the key is in the manifest as a pointer: {manifest}"
    );
    let reloaded = Manifest::read(&f.paths).unwrap();
    assert!(!format!("{reloaded:?}").contains("abcdef1234567890"));

    // Installing again with the same key changes nothing, and remove needs no key.
    install_real(&f, "cline", &member_name_plan(&target), &key_opts()).unwrap();
    assert!(!fs::read_to_string(f.paths.manifest_file())
        .unwrap()
        .contains(KEY));
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(
        read(&target),
        MEMBER_ORIGINAL,
        "the user's own bytes come back"
    );
}

#[test]
fn a_member_named_by_the_key_follows_a_rotation_and_a_real_edit_inside_it_is_still_drift() {
    let f = fx();
    let target = f.write("providers.json", MEMBER_ORIGINAL);
    let p = member_name_plan(&target);
    install_real(&f, "cline", &p, &key_opts()).unwrap();

    let rotated = "kn-ZZZZZZZZ99999999zzzz";
    install::sync("cline", &p, rotated, &f.paths, &key_opts())
        .expect("the member the old key names is found under the new one");
    let text = read(&target);
    assert!(text.contains(rotated) && !text.contains(KEY), "{text}");
    assert!(!fs::read_to_string(f.paths.manifest_file())
        .unwrap()
        .contains(rotated));

    let edited = read(&target).replace("https://kenari.id/v1", "https://elsewhere.example/v1");
    fs::write(&target, &edited).unwrap();
    let err = install::remove("cline", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("elsewhere.example"), "{err}");
    assert!(
        !err.contains(KEY) && !err.contains(rotated),
        "never echoes a key: {err}"
    );

    // Put it back, and remove (with no key) restores the user's file exactly.
    fs::write(
        &target,
        edited.replace("https://elsewhere.example/v1", "https://kenari.id/v1"),
    )
    .unwrap();
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), MEMBER_ORIGINAL);
}

// R51 / N1: recovering a placeholdered member name must prove ownership. A user's own
// key-shaped sibling that comes first in the file is not the member kenari wrote.
const USER_MEMBER_ORIGINAL: &str = "{\n  \"providers\": { \"kn-userowned1234\": { \"enabled\": false, \"url\": \"https://private.example/v1\" } }\n}\n";

#[test]
fn a_key_shaped_member_of_the_users_is_never_taken_for_the_one_kenari_wrote() {
    let f = fx();
    let target = f.write("providers.json", USER_MEMBER_ORIGINAL);
    install_real(&f, "cline", &member_name_plan(&target), &key_opts()).unwrap();
    assert!(read(&target).contains(KEY));

    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(
        read(&target),
        USER_MEMBER_ORIGINAL,
        "the user's provider stays, kenari's goes"
    );
}

#[test]
fn a_member_whose_name_matches_but_whose_value_does_not_is_refused_not_guessed() {
    let f = fx();
    let target = f.write("providers.json", MEMBER_ORIGINAL);
    install_real(&f, "cline", &member_name_plan(&target), &key_opts()).unwrap();
    // Kenari's member is gone and a key-shaped member of the user's took its place.
    fs::write(
        &target,
        "{\n  \"providers\": { \"mine\": { \"enabled\": false }, \"kn-userowned1234\": { \"enabled\": false } }\n}\n",
    )
    .unwrap();
    let before = read(&target);
    let err = install::remove("cline", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("providers.json"), "names the file: {err}");
    assert!(
        err.contains("/providers/kn-****"),
        "names the member: {err}"
    );
    assert!(
        !err.contains("userowned1234") && !err.contains(KEY),
        "{err}"
    );
    assert_eq!(read(&target), before, "nothing was changed");
}

/// The plan of G3: its only trace of the key is an upserted element's identity.
fn identity_only_plan(target: &Path) -> InstallPlan {
    let mut p = plan(vec![jsonc(
        target,
        vec![Edit::Upsert {
            pointer: "/keys".into(),
            key: "id",
            value: json!({"id": KEY_PLACEHOLDER, "note": "kenari"}),
        }],
    )]);
    p.secret_copies = vec![secret(target)];
    p
}

const IDENTITY_ORIGINAL: &str = "{\n  \"keys\": [{ \"id\": \"mine\", \"note\": \"x\" }]\n}\n";

/// G3: remove has no key, and the record's element identity is the placeholder. It must
/// find the element by what the file holds, not fail for want of a key it could read.
#[test]
fn an_upsert_whose_identity_is_only_the_key_is_removed_without_a_key() {
    let f = fx();
    let target = f.write("keys.json", IDENTITY_ORIGINAL);
    install_real(&f, "cline", &identity_only_plan(&target), &key_opts()).unwrap();
    assert!(read(&target).contains(KEY));
    assert!(!fs::read_to_string(f.paths.manifest_file())
        .unwrap()
        .contains(KEY));

    install::remove("cline", &f.paths, &opts()).expect("remove finds its element without a key");
    assert_eq!(read(&target), IDENTITY_ORIGINAL);
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

/// G3: a sync under a rotated key must find the element the old key identifies, replace
/// it, and leave the user's own element alone.
#[test]
fn an_upsert_whose_identity_is_only_the_key_syncs_under_a_rotated_key() {
    let f = fx();
    let target = f.write("keys.json", IDENTITY_ORIGINAL);
    let p = identity_only_plan(&target);
    install_real(&f, "cline", &p, &key_opts()).unwrap();

    let rotated = "kn-ZZZZZZZZ99999999zzzz";
    install::sync("cline", &p, rotated, &f.paths, &key_opts())
        .expect("the element the old key identifies is found");
    let text = read(&target);
    assert!(text.contains(rotated) && !text.contains(KEY), "{text}");
    assert!(
        text.contains("\"mine\""),
        "the user's element is untouched: {text}"
    );
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(read(&target), IDENTITY_ORIGINAL);
}

/// G4: the user's own value held the key K1 when they installed; a sync under K2 must
/// not turn that before-image into K2.
#[test]
fn syncing_under_a_new_key_keeps_the_users_before_image_that_held_the_old_one() {
    let f = fx();
    let original = format!("{{\n  \"pinned\": \"{KEY}\",\n  \"mine\": true\n}}\n");
    let target = f.write("providers.json", &original);
    let mut p = plan(vec![jsonc(
        &target,
        vec![
            Edit::Set {
                pointer: "/pinned".into(),
                value: json!("kenari-owned"),
            },
            Edit::Merge {
                pointer: "/providers/kenari".into(),
                value: json!({"apiKey": KEY_PLACEHOLDER}),
            },
        ],
    )]);
    p.secret_copies = vec![secret(&target)];
    install_real(&f, "cline", &p, &key_opts()).unwrap();

    let rotated = "kn-ZZZZZZZZ99999999zzzz";
    install::sync("cline", &p, rotated, &f.paths, &key_opts()).unwrap();
    assert!(read(&target).contains(rotated));
    let manifest = fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(!manifest.contains(rotated), "the current key: {manifest}");

    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(
        read(&target),
        original,
        "the value the user had held the old key, not the new one"
    );
}

// ---- volatile keys: the app rewrites them in normal use (M4-1) ----

const STAMPED: &str = "{\n  \"theme\": \"dark\",\n  \"provider\": {\n    \"kenari\": {\n      \"note\": \"mine\",\n      \"updatedAt\": \"u0\"\n    }\n  }\n}\n";

fn stamped_plan(target: &Path, volatile: &[&str]) -> InstallPlan {
    plan(vec![Op::Patch {
        path: target.to_path_buf(),
        format: Format::Jsonc,
        edits: vec![
            Edit::Merge {
                pointer: "/provider/kenari".into(),
                value: json!({"name": "Kenari", "updatedAt": "t0"}),
            },
            Edit::Set {
                pointer: "/provider/other".into(),
                value: json!({"model": "m", "updatedAt": "t0"}),
            },
        ],
        create_if_missing: true,
        volatile: volatile.iter().map(|s| s.to_string()).collect(),
    }])
}

const BOTH: [&str; 2] = ["/provider/kenari/updatedAt", "/provider/other/updatedAt"];

fn restamp(target: &Path, to: &str) {
    let text = read(target);
    let re = |s: &str| {
        let mut out = String::new();
        let mut rest = s;
        while let Some(i) = rest.find("\"updatedAt\": \"") {
            let (head, tail) = rest.split_at(i + "\"updatedAt\": \"".len());
            out.push_str(head);
            let end = tail.find('"').unwrap();
            out.push_str(to);
            rest = &tail[end..];
        }
        out.push_str(rest);
        out
    };
    fs::write(target, re(&text)).unwrap();
}

#[test]
fn a_key_the_app_rewrites_does_not_stop_sync_or_remove() {
    let f = fx();
    let target = f.write("settings.jsonc", STAMPED);
    let p = stamped_plan(&target, &BOTH);
    install_real(&f, "cline", &p, &opts()).unwrap();
    restamp(&target, "2026-10-10T10:52:52Z");
    // sync writes the key it owns again, with the rest of its keys.
    let again = install::sync("cline", &p, KEY, &f.paths, &opts()).unwrap();
    assert!(again.changed());
    assert_eq!(
        parse(&read(&target))["provider"]["kenari"]["updatedAt"],
        "t0"
    );
    assert_eq!(
        parse(&read(&target))["provider"]["other"]["updatedAt"],
        "t0"
    );
    restamp(&target, "2026-10-11T00:00:00Z");
    install::remove("cline", &f.paths, &opts()).unwrap();
    assert_eq!(
        read(&target),
        STAMPED,
        "byte for byte, the user's own stamp too"
    );
    assert!(Manifest::read(&f.paths).unwrap().harnesses.is_empty());
}

#[test]
fn without_the_mark_the_same_restamp_stops_and_a_real_edit_next_to_it_always_does() {
    let f = fx();
    let target = f.write("settings.jsonc", STAMPED);
    let unmarked = stamped_plan(&target, &[]);
    install_real(&f, "cline", &unmarked, &opts()).unwrap();
    restamp(&target, "2026-10-10T10:52:52Z");
    let err = install::remove("cline", &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("updatedAt"), "{err}");
    // Marked, a restamp plus a real edit still stops, naming only the real edit.
    install::remove(
        "cline",
        &f.paths,
        &InstallOpts {
            force: true,
            ..opts()
        },
    )
    .unwrap();
    let marked = stamped_plan(&target, &BOTH);
    install_real(&f, "cline", &marked, &opts()).unwrap();
    restamp(&target, "2026-10-10T10:52:52Z");
    fs::write(&target, read(&target).replace("\"Kenari\"", "\"Mine now\"")).unwrap();
    let before = read(&target);
    let err = install::sync("cline", &marked, KEY, &f.paths, &opts())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("/provider/kenari/name") && err.contains("Mine now"),
        "{err}"
    );
    assert!(!err.contains("updatedAt"), "{err}");
    assert_eq!(read(&target), before, "nothing was written");
}

#[test]
fn a_volatile_pointer_that_is_empty_or_not_a_pointer_is_a_bug_in_the_module() {
    let f = fx();
    let target = f.write("settings.jsonc", STAMPED);
    for bad in ["", "no-slash", "/a/~2"] {
        let err = install_real(&f, "cline", &stamped_plan(&target, &[bad]), &opts())
            .unwrap_err()
            .to_string();
        assert!(err.contains("bug in the harness module"), "{bad:?}: {err}");
    }
    assert_eq!(read(&target), STAMPED);
}

// M4-33: a volatile pointer must address a scalar in the value kenari writes. One that names
// an object hides every edit inside it, so a module marking `/provider/kenari` whole "because
// the app rewrites it" would switch drift detection off for its whole entry.
#[test]
fn a_volatile_pointer_must_address_a_scalar_kenari_writes_not_an_object() {
    let f = fx();
    let target = f.write("settings.jsonc", STAMPED);
    for object in ["/provider/kenari", "/provider", "/provider/other"] {
        let err = install_real(&f, "cline", &stamped_plan(&target, &[object]), &opts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("bug in the harness module") && err.contains("scalar"),
            "{object}: {err}"
        );
    }
    assert_eq!(read(&target), STAMPED, "nothing was written");
    // A scalar kenari wrote is the intended use.
    install_real(&f, "cline", &stamped_plan(&target, &BOTH), &opts()).unwrap();
}

// M4-42: a pointer that is not there is refused like an object: it names nothing kenari wrote,
// and a scalar the person had (`/theme`, `/provider/kenari/note`) is theirs, not the app's
// stamp.
#[test]
fn a_volatile_pointer_must_exist_in_what_kenari_writes() {
    let f = fx();
    let target = f.write("settings.jsonc", STAMPED);
    for missing in [
        "/provider/kenari/missing",
        "/missing",
        "/provider/other/updatedAtt",
        "/theme",
        "/provider/kenari/note",
    ] {
        let err = install_real(&f, "cline", &stamped_plan(&target, &[missing]), &opts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("bug in the harness module") && err.contains("kenari writes"),
            "{missing}: {err}"
        );
    }
    assert_eq!(read(&target), STAMPED, "nothing was written");
}
