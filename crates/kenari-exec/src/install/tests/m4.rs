//! M4 (docs/m4-spec.md D1, D2): what the executor records about the key a target holds,
//! the rules for the three ways of holding it, and the registry of child keys.

use kenari_core::childkeys::{ChildRecord, KeyKind, PendingRevoke};
use kenari_plan::{EnvKey, InstallPlan, PasteKey, SecretCopy, KEY_PLACEHOLDER};
use serde_json::json;

use super::{fx, key_opts, opts, owned, plan, secret, Fx, KEY};
use crate::children;
use crate::install::{self, held, InstallOpts};
use crate::manifest::Manifest;
use std::time::Duration;

fn child(id: &str, parent: &str) -> ChildRecord {
    ChildRecord {
        id: id.into(),
        prefix: "kn-abcd\u{2026}".into(),
        label: format!("kenari-cli \u{b7} {id} \u{b7} host"),
        host: "host".into(),
        created_at: 1_790_000_000,
        parent: parent.into(),
        orphaned: false,
        store: None,
        forget_pending: false,
    }
}

fn pending(id: &str, parent: &str) -> PendingRevoke {
    PendingRevoke {
        harness: "zed".into(),
        id: id.into(),
        prefix: "kn-abcd\u{2026}".into(),
        label: "kenari-cli \u{b7} zed \u{b7} host".into(),
        parent: parent.into(),
        since: 5,
    }
}

fn literal_plan(f: &Fx) -> InstallPlan {
    let target = f.file(".config/app/settings.json");
    let mut p = plan(vec![owned(
        &target,
        &format!("{{\"key\":\"{KEY_PLACEHOLDER}\"}}\n"),
    )]);
    p.secret_copies = vec![secret(&target)];
    p
}

// ---- the record says whose key a target holds, and how ----

#[test]
fn the_record_says_which_key_a_target_holds_and_how_and_a_sync_keeps_it() {
    let f = fx();
    let p = literal_plan(&f);
    let o = InstallOpts {
        key_kind: Some(KeyKind::Login),
        placement: Some("literal".into()),
        ..key_opts()
    };
    install::install("zed", &p, KEY, &f.paths, &o).unwrap();
    let record = f.manifest().harnesses["zed"].clone();
    assert_eq!(record.key_kind, Some(KeyKind::Login));
    assert_eq!(record.placement.as_deref(), Some("literal"));

    // A later run that does not say keeps what is recorded.
    install::sync("zed", &p, KEY, &f.paths, &key_opts()).unwrap();
    let again = f.manifest().harnesses["zed"].clone();
    assert_eq!(again.key_kind, Some(KeyKind::Login));
    assert_eq!(again.placement.as_deref(), Some("literal"));

    // One that does say replaces it: the target now holds a child.
    let o = InstallOpts {
        key_kind: Some(KeyKind::Child),
        ..key_opts()
    };
    install::sync("zed", &p, KEY, &f.paths, &o).unwrap();
    assert_eq!(f.manifest().harnesses["zed"].key_kind, Some(KeyKind::Child));
}

#[test]
fn a_target_installed_without_saying_has_no_key_kind_and_an_old_manifest_still_reads() {
    let f = fx();
    install::install(
        "goose",
        &plan(vec![owned(&f.file("g.json"), "{}\n")]),
        "",
        &f.paths,
        &opts(),
    )
    .unwrap();
    assert_eq!(f.manifest().harnesses["goose"].key_kind, None);

    // A manifest written before M4 has none of the new fields.
    let old =
        json!({"version": 1, "harnesses": {"x": {"installed_at": 1, "updated_at": 2, "ops": []}}});
    std::fs::write(f.paths.manifest_file(), old.to_string()).unwrap();
    let m = Manifest::read(&f.paths).unwrap();
    assert!(m.children.is_empty() && m.pending_revoke.is_empty());
    assert_eq!(m.harnesses["x"].key_kind, None);
    // And nothing new is written for a manifest that has no children.
    let text = serde_json::to_string(&m).unwrap();
    assert!(
        !text.contains("children")
            && !text.contains("pending_revoke")
            && !text.contains("key_kind"),
        "{text}"
    );
}

// ---- the three ways of holding the key (D2) ----

#[test]
fn a_paste_plan_writes_no_key_and_may_not_contain_the_placeholder() {
    let f = fx();
    let target = f.file("app/models.json");
    let mut p = plan(vec![owned(&target, "{\"url\":\"https://kenari.id/v1\"}\n")]);
    p.paste = Some(PasteKey {
        into: "Settings > Models > Kenari > API key".into(),
    });
    install::install("copilot", &p, KEY, &f.paths, &opts()).unwrap();
    assert!(!std::fs::read_to_string(&target).unwrap().contains(KEY));

    let mut bad = plan(vec![owned(
        &f.file("app/other.json"),
        &format!("{{\"k\":\"{KEY_PLACEHOLDER}\"}}"),
    )]);
    bad.paste = p.paste.clone();
    let err = install::install("copilot2", &bad, KEY, &f.paths, &key_opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("without declaring a plain-text copy"), "{err}");
}

#[test]
fn an_env_plan_refers_to_a_variable_and_never_holds_a_copy() {
    let f = fx();
    let target = f.file("app/settings.json");
    let mut p = plan(vec![owned(&target, "{\"api_key_env\":\"ZED_KEY\"}\n")]);
    p.env_key = Some(EnvKey {
        variable: "ZED_KEY".into(),
    });
    install::install("zed", &p, KEY, &f.paths, &opts()).unwrap();
    assert_eq!(f.manifest().harnesses["zed"].secret_copies.len(), 0);
}

#[test]
fn a_plan_that_declares_two_ways_to_hold_the_key_is_refused_before_anything_is_written() {
    let f = fx();
    let mut p = literal_plan(&f);
    p.paste = Some(PasteKey { into: "x".into() });
    let err = install::install("zed", &p, KEY, &f.paths, &key_opts())
        .unwrap_err()
        .to_string();
    assert!(err.contains("more than one way"), "{err}");
    assert!(err.contains("bug in the harness module"), "{err}");
    assert!(!f.file(".config/app/settings.json").exists());

    let mut p = literal_plan(&f);
    p.env_key = Some(EnvKey {
        variable: "V".into(),
    });
    assert!(install::install("zed", &p, KEY, &f.paths, &key_opts())
        .unwrap_err()
        .to_string()
        .contains("more than one way"));
}

#[test]
fn a_dry_run_of_a_literal_plan_says_where_the_key_would_go() {
    let f = fx();
    let o = InstallOpts {
        dry_run: true,
        ..opts()
    };
    let report = install::install("zed", &literal_plan(&f), KEY, &f.paths, &o).unwrap();
    assert!(
        report.warnings.iter().any(|w| w.contains("plain text")),
        "{:?}",
        report.warnings
    );
    let _: Option<SecretCopy> = None;
}

// ---- the registry of children ----

#[test]
fn a_child_is_recorded_replaced_and_forgotten_under_the_manifest_lock() {
    let f = fx();
    assert_eq!(
        children::record(&f.paths, "zed", child("a", "fp1")).unwrap(),
        None
    );
    assert_eq!(f.manifest().children["zed"].id, "a");
    let old = children::record(&f.paths, "zed", child("b", "fp1")).unwrap();
    assert_eq!(old.unwrap().id, "a");
    assert_eq!(f.manifest().children["zed"].id, "b");
    assert_eq!(children::forget(&f.paths, "zed").unwrap().unwrap().id, "b");
    assert!(f.manifest().children.is_empty());
    assert_eq!(children::forget(&f.paths, "zed").unwrap(), None);
}

#[test]
fn a_login_with_another_key_orphans_every_child_of_the_old_one_and_only_those() {
    let f = fx();
    children::record(&f.paths, "zed", child("a", "old")).unwrap();
    children::record(&f.paths, "kilo", child("b", "old")).unwrap();
    children::record(&f.paths, "cline-vscode", child("c", "new")).unwrap();
    let orphaned = children::mark_orphans(&f.paths, "new").unwrap();
    assert_eq!(orphaned, vec!["kilo".to_string(), "zed".to_string()]);
    let m = f.manifest();
    assert!(m.children["zed"].orphaned && m.children["kilo"].orphaned);
    assert!(!m.children["cline-vscode"].orphaned);
    // Saying it again changes nothing and names nobody twice.
    assert!(children::mark_orphans(&f.paths, "new").unwrap().is_empty());
    assert!(children::mark_orphans(&f.paths, "old")
        .unwrap()
        .contains(&"cline-vscode".to_string()));
}

#[test]
fn the_login_that_made_a_child_coming_back_makes_it_current_again() {
    let f = fx();
    children::record(&f.paths, "zed", child("a", "old")).unwrap();
    children::mark_orphans(&f.paths, "new").unwrap();
    assert!(f.manifest().children["zed"].orphaned);
    // Back to the first login: its children are valid again and nobody is newly orphaned.
    assert!(children::mark_orphans(&f.paths, "old").unwrap().is_empty());
    assert!(!f.manifest().children["zed"].orphaned);
}

#[test]
fn a_revoke_that_could_not_be_made_is_remembered_once_and_cleared_by_id() {
    let f = fx();
    children::push_pending(&f.paths, pending("a", "fp1")).unwrap();
    children::push_pending(&f.paths, pending("a", "fp1")).unwrap();
    children::push_pending(&f.paths, pending("b", "fp2")).unwrap();
    assert_eq!(f.manifest().pending_revoke.len(), 2);
    children::clear_pending(&f.paths, "a").unwrap();
    let left = f.manifest().pending_revoke;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, "b");
}

#[test]
fn the_registry_never_creates_kenaris_state_on_a_machine_that_never_set_anything_up() {
    let f = fx();
    assert_eq!(children::forget(&f.paths, "zed").unwrap(), None);
    assert!(children::mark_orphans(&f.paths, "x").unwrap().is_empty());
    children::clear_pending(&f.paths, "nope").unwrap();
    assert!(!f.paths.state.exists(), "{:?}", f.paths.state);
}

#[test]
fn the_manifest_holds_the_prefix_of_a_child_and_never_its_key() {
    let f = fx();
    children::record(&f.paths, "zed", child("a", "fp")).unwrap();
    let text = std::fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(
        !kenari_core::redact::redact(&text).contains("kn-****"),
        "{text}"
    );
    assert!(text.contains("kn-abcd"));
}

// ---- looking at an installed target without changing it (doctor, sync) ----

mod inspect {
    use super::*;
    use crate::inspect::{check_target, FileHealth};
    use kenari_plan::{Edit, Format, Op};

    const SETTINGS: &str = "// mine\n{\n  \"theme\": \"dark\",\n}\n";

    fn installed(f: &Fx) -> (std::path::PathBuf, std::path::PathBuf) {
        let settings = f.write("zed/settings.jsonc", SETTINGS);
        let owned_file = f.file("zed/kenari-models.json");
        let p = plan(vec![
            Op::Patch {
                path: settings.clone(),
                format: Format::Jsonc,
                edits: vec![Edit::Merge {
                    pointer: "/language_models/kenari".into(),
                    value: json!({"api_url": "https://kenari.id/v1"}),
                }],
                create_if_missing: true,
                volatile: Vec::new(),
            },
            owned(&owned_file, "{\"models\":[]}\n"),
        ]);
        install::install("zed", &p, "", &f.paths, &opts()).unwrap();
        (settings, owned_file)
    }

    fn health(f: &Fx, path: &std::path::Path) -> FileHealth {
        let check = check_target(&f.paths, "zed").unwrap().expect("recorded");
        check
            .files
            .iter()
            .find(|t| t.path == path)
            .expect("listed")
            .health
            .clone()
    }

    #[test]
    fn an_untouched_target_is_intact_and_an_unrecorded_one_is_not_there() {
        let f = fx();
        let (settings, owned_file) = installed(&f);
        assert_eq!(health(&f, &settings), FileHealth::Intact);
        assert_eq!(health(&f, &owned_file), FileHealth::Intact);
        assert!(check_target(&f.paths, "nope").unwrap().is_none());
        assert!(check_target(&f.paths, "zed").unwrap().unwrap().is_intact());
    }

    #[test]
    fn an_edit_outside_kenaris_keys_is_not_drift_and_one_inside_is() {
        let f = fx();
        let (settings, _) = installed(&f);
        let text = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(&settings, text.replace("\"dark\"", "\"light\"")).unwrap();
        assert_eq!(health(&f, &settings), FileHealth::EditedOutside);
        assert!(check_target(&f.paths, "zed").unwrap().unwrap().is_intact());

        let text = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(
            &settings,
            text.replace("https://kenari.id/v1", "https://example.com/v1"),
        )
        .unwrap();
        match health(&f, &settings) {
            FileHealth::Drifted(pointers) => {
                assert!(
                    pointers.iter().any(|p| p.contains("api_url")),
                    "{pointers:?}"
                )
            }
            other => panic!("{other:?}"),
        }
        assert!(!check_target(&f.paths, "zed").unwrap().unwrap().is_intact());
    }

    #[test]
    fn a_deleted_file_and_an_edited_owned_file_are_reported_and_nothing_is_changed() {
        let f = fx();
        let (settings, owned_file) = installed(&f);
        let before = (std::fs::read(&owned_file).unwrap(), f.paths.manifest_file());
        std::fs::write(&owned_file, "{\"models\":[1]}\n").unwrap();
        assert_eq!(health(&f, &owned_file), FileHealth::Edited);
        std::fs::remove_file(&settings).unwrap();
        assert_eq!(health(&f, &settings), FileHealth::Missing);
        assert_ne!(std::fs::read(&owned_file).unwrap(), before.0);
        assert_eq!(
            std::fs::read_to_string(&owned_file).unwrap(),
            "{\"models\":[1]}\n",
            "left as the user has it"
        );
    }

    #[test]
    fn manual_steps_and_a_half_finished_remove_are_part_of_the_picture() {
        let f = fx();
        let p = plan(vec![Op::Instruct {
            steps: vec!["Paste the key".into()],
        }]);
        install::install("copilot", &p, "", &f.paths, &opts()).unwrap();
        let check = check_target(&f.paths, "copilot").unwrap().unwrap();
        assert_eq!(check.manual_steps, vec!["Paste the key".to_string()]);
        assert!(check.files.is_empty() && check.is_intact());
    }
}

// ---- byte-identical restoration: modes and the directories kenari made ----

#[cfg(unix)]
#[test]
fn remove_gives_back_the_mode_a_private_key_copy_took_away() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    let target = f.write("app/settings.json", "{\"a\":1}\n");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut p = plan(vec![kenari_plan::Op::Patch {
        path: target.clone(),
        format: kenari_plan::Format::Json,
        edits: vec![kenari_plan::Edit::Merge {
            pointer: "/providers/kenari".into(),
            value: json!({"api_key": KEY_PLACEHOLDER}),
        }],
        create_if_missing: true,
        volatile: Vec::new(),
    }]);
    p.secret_copies = vec![secret(&target)];
    install::install("app", &p, KEY, &f.paths, &key_opts()).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode(&target),
        0o600,
        "a key copy is private while it is there"
    );
    install::remove("app", &f.paths, &opts()).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"a\":1}\n");
    assert_eq!(mode(&target), 0o644, "and the file is as open as it was");
}

#[cfg(unix)]
#[test]
fn a_mode_the_person_changed_after_kenari_wrote_the_file_is_theirs_and_stays() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    let target = f.write("app/settings.json", "{\"a\":1}\n");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut p = plan(vec![kenari_plan::Op::Patch {
        path: target.clone(),
        format: kenari_plan::Format::Json,
        edits: vec![kenari_plan::Edit::Merge {
            pointer: "/providers/kenari".into(),
            value: json!({"api_key": KEY_PLACEHOLDER}),
        }],
        create_if_missing: true,
        volatile: Vec::new(),
    }]);
    p.secret_copies = vec![secret(&target)];
    install::install("app", &p, KEY, &f.paths, &key_opts()).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    install::remove("app", &f.paths, &opts()).unwrap();
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn remove_deletes_the_directories_kenari_made_and_keeps_every_other() {
    let f = fx();
    let existing = f.file("app");
    std::fs::create_dir_all(&existing).unwrap();
    let target = existing.join("b/c/models.json");
    install::install(
        "app",
        &plan(vec![owned(&target, "{}\n")]),
        "",
        &f.paths,
        &opts(),
    )
    .unwrap();
    assert!(target.exists());
    install::remove("app", &f.paths, &opts()).unwrap();
    assert!(existing.is_dir(), "the directory the person had stays");
    assert!(!existing.join("b").exists(), "the ones kenari made go");
}

#[test]
fn a_directory_that_is_not_empty_any_more_is_not_removed() {
    let f = fx();
    let target = f.file("app/b/models.json");
    std::fs::create_dir_all(f.file("app")).unwrap();
    install::install(
        "app",
        &plan(vec![owned(&target, "{}\n")]),
        "",
        &f.paths,
        &opts(),
    )
    .unwrap();
    std::fs::write(f.file("app/b/theirs.txt"), "mine").unwrap();
    install::remove("app", &f.paths, &opts()).unwrap();
    assert!(f.file("app/b/theirs.txt").exists());
    assert!(!target.exists());
}

#[test]
fn a_directory_two_setups_share_goes_with_the_last_one_that_used_it() {
    let f = fx();
    std::fs::create_dir_all(f.file("home")).ok();
    let a = f.file("shared/a.json");
    let b = f.file("shared/b.json");
    install::install("a", &plan(vec![owned(&a, "{}\n")]), "", &f.paths, &opts()).unwrap();
    install::install("b", &plan(vec![owned(&b, "{}\n")]), "", &f.paths, &opts()).unwrap();
    install::remove("a", &f.paths, &opts()).unwrap();
    assert!(f.file("shared").is_dir(), "b still lives there");
    install::remove("b", &f.paths, &opts()).unwrap();
    assert!(!f.file("shared").exists());
}

#[test]
fn a_re_apply_keeps_the_record_of_the_directories_the_first_install_made() {
    let f = fx();
    let target = f.file("fresh/dir/models.json");
    let p = plan(vec![owned(&target, "{}\n")]);
    install::install("app", &p, "", &f.paths, &opts()).unwrap();
    install::sync("app", &p, "", &f.paths, &opts()).unwrap();
    install::remove("app", &f.paths, &opts()).unwrap();
    assert!(!f.file("fresh").exists());
}

// M4-27: a failed install leaves no directory it made. Kenari records the directories a
// write creates so that `remove` takes them away; the rollback of a failed apply must do
// the same, or HOME keeps an empty directory that no later setup claims.
#[cfg(unix)]
#[test]
fn a_failed_install_removes_the_directories_it_made_and_keeps_the_ones_that_were_there() {
    let f = fx();
    let kept = f.file(".junie");
    std::fs::create_dir_all(&kept).unwrap();
    let made_file = f.file(".junie/models/kenari-a.json");
    let also_made = f.file(".other/deeper/kenari-b.json");
    let p = plan(vec![
        owned(&made_file, "a"),
        owned(&also_made, "b"),
        super::sh("echo nope >&2; exit 1", &[], vec![], None),
    ]);
    let err = f.install("junie", &p).unwrap_err().to_string();
    assert!(err.contains("nope"), "{err}");
    assert!(!made_file.exists());
    assert!(
        !f.file(".junie/models").exists(),
        "the directory the install made is gone"
    );
    assert!(kept.exists(), "a directory that was there stays");
    assert!(
        !f.file(".other").exists(),
        "every directory above the file it made, down to the first that was there"
    );
}

// M4-14: a key in kenari's slot that is not kenari's child is the user's. The recorded
// fingerprint of the key kenari wrote tells a rotation (our previous key) from a value the
// person pasted over it: the latter is drift, so sync and remove stop and say so, and
// neither overwrites nor deletes it.
#[test]
fn a_key_the_person_pasted_into_the_slot_is_drift_and_our_own_previous_key_is_not() {
    use kenari_plan::KEY_PLACEHOLDER as PLACEHOLDER;
    let f = fx();
    let target = f.file("providers.json");
    let mut p = plan(vec![super::patch(
        &target,
        "/kenari/apiKey",
        json!(PLACEHOLDER),
    )]);
    p.secret_copies = vec![secret(&target)];
    f.install_with("cline", &p, &key_opts()).unwrap();
    let recorded = &f.manifest().harnesses["cline"];
    assert!(
        recorded.key_fp.as_deref().is_some_and(|fp| fp.len() == 12),
        "the record keeps the fingerprint of the key it wrote: {:?}",
        recorded.key_fp
    );

    // Our own previous key is a rotation, however many times.
    let second = "kn-SECOND00000000000000";
    f.apply("cline", &p, second, &key_opts(), true).unwrap();
    assert!(super::read(&target).contains(second));

    // The person pastes a key of their own over it.
    let theirs = "kn-PASTEDBYME0000000000";
    let pasted = super::read(&target).replace(second, theirs);
    std::fs::write(&target, &pasted).unwrap();
    let third = "kn-THIRD000000000000000";
    let err = f
        .apply("cline", &p, third, &key_opts(), true)
        .unwrap_err()
        .to_string();
    assert!(err.contains("you changed"), "{err}");
    assert!(err.contains("is yours"), "{err}");
    assert!(!err.contains(theirs), "{err}");
    assert_eq!(super::read(&target), pasted, "sync wrote nothing");
    let err = f.remove("cline").unwrap_err().to_string();
    assert!(err.contains("is yours"), "{err}");
    assert_eq!(super::read(&target), pasted, "remove deleted nothing");
    assert!(f.manifest().harnesses.contains_key("cline"));

    // --force is the person saying kenari may.
    let force = InstallOpts {
        force: true,
        ..key_opts()
    };
    f.apply("cline", &p, third, &force, true).unwrap();
    assert!(super::read(&target).contains(third));
}

// M4-13: a Kenari key the person already had in the slot kenari replaces is a secret. R20
// keeps the user's own values in the manifest so that a revert is exact; that must not leave
// a key in `manifest.json` in plain text. It is kept in the credential store, the manifest
// refers to it by id, `remove` puts it back and then deletes it.
const THEIRS: &str = "kn-THEIRS00000000000000000000000000";

fn user_key_file(f: &Fx) -> (std::path::PathBuf, String) {
    let text = format!("{{\n  \"kenari\": {{\n    \"apiKey\": \"{THEIRS}\"\n  }}\n}}\n");
    (f.write("providers.json", &text), text)
}

fn key_plan(target: &std::path::Path) -> InstallPlan {
    let mut p = plan(vec![super::patch(
        target,
        "/kenari/apiKey",
        json!(KEY_PLACEHOLDER),
    )]);
    p.secret_copies = vec![secret(target)];
    p
}

#[test]
fn a_key_the_person_already_had_is_kept_in_the_credential_store_not_in_the_manifest() {
    let f = fx();
    let (target, original) = user_key_file(&f);
    f.install_with("cline", &key_plan(&target), &key_opts())
        .unwrap();

    let manifest = std::fs::read_to_string(f.paths.manifest_file()).unwrap();
    assert!(
        !manifest.contains(THEIRS),
        "the manifest holds a key: {manifest}"
    );
    assert!(manifest.contains("{{kenari:held:"), "{manifest}");
    assert!(!manifest.contains(KEY), "{manifest}");
    let store = std::fs::read_to_string(f.paths.child_keys_file()).unwrap();
    assert!(
        store.contains(THEIRS),
        "the key is in the credential store: {store}"
    );
    let held = &f.manifest().harnesses["cline"].held;
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0].path, target);

    // A sync keeps holding it (the same id), and the record still refers to one key.
    f.apply(
        "cline",
        &key_plan(&target),
        "kn-SYNCED0000000000000000",
        &key_opts(),
        true,
    )
    .unwrap();
    assert_eq!(f.manifest().harnesses["cline"].held, *held);
    assert!(!std::fs::read_to_string(f.paths.manifest_file())
        .unwrap()
        .contains(THEIRS));

    // Remove puts it back exactly, and only then lets go of the copy.
    f.remove("cline").unwrap();
    assert_eq!(super::read(&target), original);
    let left = std::fs::read_to_string(f.paths.child_keys_file()).unwrap_or_default();
    assert!(!left.contains(THEIRS), "the held copy is deleted: {left}");
}

#[test]
fn a_held_key_two_setups_share_is_released_with_the_last_of_them() {
    let f = fx();
    let (a, original_a) = user_key_file(&f);
    let b = f.write(
        "other.json",
        &format!("{{\n  \"kenari\": {{\n    \"apiKey\": \"{THEIRS}\"\n  }}\n}}\n"),
    );
    f.install_with("one", &key_plan(&a), &key_opts()).unwrap();
    f.install_with("two", &key_plan(&b), &key_opts()).unwrap();
    f.remove("one").unwrap();
    assert_eq!(super::read(&a), original_a);
    let kept = std::fs::read_to_string(f.paths.child_keys_file()).unwrap();
    assert!(kept.contains(THEIRS), "the other setup still needs it");
    f.remove("two").unwrap();
    let kept = std::fs::read_to_string(f.paths.child_keys_file()).unwrap_or_default();
    assert!(!kept.contains(THEIRS));
}

#[test]
fn a_remove_that_cannot_find_the_held_key_stops_and_writes_nothing() {
    let f = fx();
    let (target, _) = user_key_file(&f);
    f.install_with("cline", &key_plan(&target), &key_opts())
        .unwrap();
    std::fs::remove_file(f.paths.child_keys_file()).unwrap();
    let after_install = super::read(&target);
    let err = f.remove("cline").unwrap_err().to_string();
    assert!(err.contains("no longer has that key"), "{err}");
    assert!(!err.contains("{{kenari:held"), "{err}");
    assert_eq!(super::read(&target), after_install);
    assert!(f.manifest().harnesses.contains_key("cline"));
}

#[test]
fn a_failed_install_does_not_leave_a_held_key_behind() {
    let f = fx();
    let (target, original) = user_key_file(&f);
    let mut p = key_plan(&target);
    p.ops.push(super::sh("exit 1", &[], vec![], None));
    assert!(f.install_with("cline", &p, &key_opts()).is_err());
    assert_eq!(super::read(&target), original);
    let store = std::fs::read_to_string(f.paths.child_keys_file()).unwrap_or_default();
    assert!(!store.contains(THEIRS), "{store}");
}

// M4-36: a held key whose copy cannot be deleted stays tracked until it is deleted. The
// record of it is written before the delete is tried (in the save that drops the harness),
// so the failure that used to lose it leaves it listed, retried and shown by doctor.
fn pending_release(f: &Fx) -> Vec<String> {
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(f.paths.manifest_file()).unwrap()).unwrap();
    raw["held_pending_release"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|k| k["id"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn store_text(f: &Fx) -> String {
    std::fs::read_to_string(f.paths.child_keys_file()).unwrap_or_default()
}

#[test]
fn a_held_key_that_cannot_be_deleted_by_remove_stays_listed_until_a_retry_deletes_it() {
    let f = fx();
    let (target, original) = user_key_file(&f);
    f.install_with("cline", &key_plan(&target), &key_opts())
        .unwrap();

    held::fault::fail_releases(true);
    let report = f.remove("cline").unwrap();
    held::fault::fail_releases(false);
    assert_eq!(super::read(&target), original, "the person's file is back");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("could not delete the copy of the key you had")),
        "the failure is reported: {:?}",
        report.warnings
    );
    assert!(
        store_text(&f).contains(THEIRS),
        "the copy is still in the store"
    );
    assert_eq!(
        pending_release(&f).len(),
        1,
        "the copy is in the store and nothing in the manifest knows it"
    );

    // The store works again: the retry deletes it and takes it off the list.
    let left =
        install::retry_held_releases(&f.paths, install::HeldStore::File, Duration::from_secs(1))
            .unwrap();
    assert!(left.is_empty());
    assert!(!store_text(&f).contains(THEIRS));
    assert!(pending_release(&f).is_empty());
}

#[test]
fn a_held_key_a_failed_install_cannot_delete_again_stays_listed() {
    let f = fx();
    let (target, original) = user_key_file(&f);
    let mut p = key_plan(&target);
    p.ops.push(super::sh("exit 1", &[], vec![], None));

    held::fault::fail_releases(true);
    let err = f
        .install_with("cline", &p, &key_opts())
        .unwrap_err()
        .to_string();
    held::fault::fail_releases(false);
    assert_eq!(super::read(&target), original);
    assert!(
        err.contains("could not delete the copy of the key you had"),
        "{err}"
    );
    assert!(store_text(&f).contains(THEIRS));
    assert_eq!(
        pending_release(&f).len(),
        1,
        "an untracked copy of the person's key"
    );

    let left =
        install::retry_held_releases(&f.paths, install::HeldStore::File, Duration::from_secs(1))
            .unwrap();
    assert!(left.is_empty());
    assert!(!store_text(&f).contains(THEIRS));
    assert!(pending_release(&f).is_empty());
}

#[test]
fn a_pending_release_of_a_key_a_record_refers_to_again_is_dropped_not_deleted() {
    let f = fx();
    let (target, _) = user_key_file(&f);
    f.install_with("cline", &key_plan(&target), &key_opts())
        .unwrap();
    // A stale listing of a key that is in use again.
    let held_key = f.manifest().harnesses["cline"].held[0].clone();
    let mut locked =
        crate::manifest::LockedManifest::open(&f.paths, Duration::from_secs(1)).unwrap();
    locked.manifest_mut().held_pending_release.push(held_key);
    locked.save(&f.paths).unwrap();
    drop(locked);

    install::retry_held_releases(&f.paths, install::HeldStore::File, Duration::from_secs(1))
        .unwrap();
    assert!(
        store_text(&f).contains(THEIRS),
        "the key a record needs was deleted"
    );
    assert!(pending_release(&f).is_empty());
}
