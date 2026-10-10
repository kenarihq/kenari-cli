//! Temp-HOME end-to-end tests for the executor, in two halves.
//!
//! This file runs against [`FakeEditor`]: a JSON-only stand-in that honours the
//! `kenari_edit` contract (`Set` only, previous values recorded, revert in reverse). It
//! keeps the executor's own behaviour (ownership, drift, rollback, locking, secrets)
//! apart from the editors, and is where a failure the real editor never produces can
//! be injected. `real.rs` runs the same paths through the real `KenariEdit`, which is
//! the boundary that decides whether install and remove preserve a user's config.

// Some of these tests run `/bin/sh`; on Windows only the pure ones apply.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_edit::Change as EditChange;
use kenari_plan::{Arg, Notice, NoticeLevel, Op, Program, SecretCopy, TempId, KEY_PLACEHOLDER};
use serde_json::json;

use super::run::{run_command, RUN_TIMEOUT};
use super::*;
use crate::manifest::{LockedManifest, ProgramRecord};
use crate::store::test_paths;

mod m4;
mod real;

pub(crate) const KEY: &str = "kn-abcdef1234567890abcd";

pub(crate) struct FakeEditor;

fn pointer_parts(pointer: &str) -> Vec<String> {
    pointer.split('/').skip(1).map(str::to_string).collect()
}

fn set_pointer(doc: &mut Value, pointer: &str, value: Value) {
    let mut cur = doc;
    for part in pointer_parts(pointer) {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur
            .as_object_mut()
            .unwrap()
            .entry(part)
            .or_insert(Value::Null);
    }
    *cur = value;
}

fn remove_pointer(doc: &mut Value, pointer: &str) {
    let parts = pointer_parts(pointer);
    // Remove the leaf, then every parent object that became empty.
    for depth in (1..=parts.len()).rev() {
        let parent_path: String = parts[..depth - 1].iter().map(|p| format!("/{p}")).collect();
        let parent = if parent_path.is_empty() {
            Some(&mut *doc)
        } else {
            doc.pointer_mut(&parent_path)
        };
        let Some(Value::Object(map)) = parent else {
            return;
        };
        let is_leaf = depth == parts.len();
        let became_empty = map
            .get(&parts[depth - 1])
            .is_some_and(|v| v.as_object().is_some_and(|o| o.is_empty()));
        if !is_leaf && !became_empty {
            return;
        }
        map.remove(&parts[depth - 1]);
    }
}

fn render_doc(doc: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(doc).unwrap())
}

fn parse_doc(format: Format, text: &str) -> std::result::Result<Value, EditError> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(text).map_err(|e| EditError::Parse {
        format,
        message: e.to_string(),
    })
}

impl Editor for FakeEditor {
    fn apply(
        &self,
        format: Format,
        text: &str,
        edits: &[Edit],
    ) -> std::result::Result<(String, Applied), EditError> {
        let mut doc = parse_doc(format, text)?;
        let mut changes = Vec::new();
        for edit in edits {
            let Edit::Set { pointer, value } = edit else {
                panic!("FakeEditor only does Set")
            };
            let previous = doc.pointer(pointer).cloned();
            set_pointer(&mut doc, pointer, value.clone());
            changes.push(EditChange {
                pointer: pointer.clone(),
                previous,
                previous_raw: None,
                written: value.clone(),
                created_parent: false,
                element: None,
                parent_raw: None,
            });
        }
        Ok((render_doc(&doc), Applied { changes }))
    }
    fn revert(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
    ) -> std::result::Result<String, EditError> {
        let mut doc = parse_doc(format, text)?;
        for change in applied.changes.iter().rev() {
            match &change.previous {
                Some(v) => set_pointer(&mut doc, &change.pointer, v.clone()),
                None => remove_pointer(&mut doc, &change.pointer),
            }
        }
        Ok(render_doc(&doc))
    }
    fn drifted(
        &self,
        format: Format,
        text: &str,
        applied: &Applied,
        _volatile: &[String],
    ) -> std::result::Result<Vec<Drift>, EditError> {
        let doc = parse_doc(format, text)?;
        Ok(applied
            .changes
            .iter()
            .filter(|c| doc.pointer(&c.pointer) != Some(&c.written))
            .map(|c| Drift {
                pointer: c.pointer.clone(),
                written: c.written.clone(),
                current: doc.pointer(&c.pointer).cloned(),
            })
            .collect())
    }
    fn parse(&self, format: Format, text: &str) -> std::result::Result<Value, EditError> {
        parse_doc(format, text)
    }
}

pub(crate) struct Fx {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) paths: Paths,
    pub(crate) machine: Machine,
}

pub(crate) fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let paths = test_paths(dir.path());
    let machine = Machine::process(&paths);
    Fx {
        dir,
        paths,
        machine,
    }
}

impl Fx {
    pub(crate) fn file(&self, rel: &str) -> PathBuf {
        self.dir.path().join("home").join(rel)
    }
    pub(crate) fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.file(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        p
    }
    pub(crate) fn manifest(&self) -> Manifest {
        Manifest::read(&self.paths).unwrap()
    }
    fn install(&self, id: &str, plan: &InstallPlan) -> Result<Report> {
        self.install_with(id, plan, &opts())
    }
    fn install_with(&self, id: &str, plan: &InstallPlan, o: &InstallOpts) -> Result<Report> {
        self.apply(id, plan, KEY, o, false)
    }
    fn apply(
        &self,
        id: &str,
        plan: &InstallPlan,
        key: &str,
        o: &InstallOpts,
        sync: bool,
    ) -> Result<Report> {
        apply_plan(
            &FakeEditor,
            &self.machine,
            id,
            plan,
            key,
            &self.paths,
            o,
            sync,
        )
    }
    fn sync(&self, id: &str, plan: &InstallPlan) -> Result<Report> {
        self.apply(id, plan, KEY, &opts(), true)
    }
    fn remove(&self, id: &str) -> Result<Report> {
        self.remove_with(id, &opts())
    }
    fn remove_with(&self, id: &str, o: &InstallOpts) -> Result<Report> {
        remove_with(&FakeEditor, &self.machine, id, &self.paths, o)
    }
}

fn opts() -> InstallOpts {
    InstallOpts {
        open_browser: false,
        lock_timeout: Duration::from_millis(500),
        ..InstallOpts::default()
    }
}

fn plan(ops: Vec<Op>) -> InstallPlan {
    InstallPlan {
        ops,
        ..InstallPlan::default()
    }
}

fn owned(path: &Path, contents: &str) -> Op {
    Op::WriteOwnedFile {
        path: path.to_path_buf(),
        contents: contents.into(),
        mode: None,
    }
}

fn patch(path: &Path, pointer: &str, value: Value) -> Op {
    Op::Patch {
        path: path.to_path_buf(),
        format: Format::Json,
        edits: vec![Edit::Set {
            pointer: pointer.into(),
            value,
        }],
        create_if_missing: true,
        volatile: Vec::new(),
    }
}

fn lit(s: &str) -> Arg {
    Arg::Lit(s.into())
}

fn sh(script: &str, rest: &[Arg], redact: Vec<usize>, undo: Option<Op>) -> Op {
    let mut args = vec![lit("-c"), lit(script)];
    args.extend(rest.iter().cloned());
    Op::Run {
        program: Program::Name("sh"),
        args,
        redact,
        undo: undo.map(Box::new),
    }
}

fn secret(path: &Path) -> SecretCopy {
    SecretCopy {
        path: path.to_path_buf(),
        description: "Kenari key".into(),
    }
}

fn key_opts() -> InstallOpts {
    InstallOpts {
        allow_literal_key: true,
        ..opts()
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn backups(fx: &Fx, path: &Path) -> usize {
    store::list_backups(&fx.paths, path).len()
}

// ---- owned files --------------------------------------------------------------------

#[test]
fn install_writes_an_owned_file_and_records_it() {
    let f = fx();
    let target = f.file(".config/goose/kenari.json");
    let made = store::missing_dirs(&target);
    let report = f
        .install("goose", &plan(vec![owned(&target, "{\"a\":1}\n")]))
        .unwrap();
    assert_eq!(read(&target), "{\"a\":1}\n");
    assert_eq!(report.changes[0].action, Action::Created);
    assert!(report.changed());
    let m = f.manifest();
    let rec = &m.harnesses["goose"];
    assert_eq!(
        rec.ops,
        vec![OpRecord::OwnedFile {
            path: target.clone(),
            sha256: store::hash_bytes(b"{\"a\":1}\n"),
            mode: None,
            dirs: made,
        }]
    );
    assert_eq!(m.owner_of_file(&target), Some("goose"));
}

#[cfg(unix)]
#[test]
fn owned_file_honours_an_explicit_mode() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    let target = f.file("a.json");
    let op = Op::WriteOwnedFile {
        path: target.clone(),
        contents: "x".into(),
        mode: Some(0o640),
    };
    f.install("h", &plan(vec![op])).unwrap();
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn install_twice_is_idempotent() {
    let f = fx();
    let owned_path = f.file("owned.json");
    let patched = f.write("settings.json", "{\n  \"theme\": \"light\"\n}\n");
    let p = plan(vec![
        owned(&owned_path, "own\n"),
        patch(&patched, "/kenari/model", json!("glm")),
    ]);
    f.install("zed", &p).unwrap();
    let settings_after_first = read(&patched);
    let first = f.manifest();
    let baks = backups(&f, &patched);

    let second = f.install("zed", &p).unwrap();
    assert_eq!(read(&patched), settings_after_first, "same bytes");
    assert_eq!(read(&owned_path), "own\n");
    assert!(!second.changed(), "{:?}", second.changes);
    assert!(second.changes.iter().all(|c| c.action == Action::Unchanged));
    let (a, b) = (&first.harnesses["zed"], &f.manifest().harnesses["zed"]);
    assert_eq!(
        a.ops, b.ops,
        "record is stable, so remove still restores the original"
    );
    assert_eq!(a.installed_at, b.installed_at);
    assert_eq!(
        backups(&f, &patched),
        baks,
        "an unchanged file is not backed up again"
    );
}

#[test]
fn write_owned_file_refuses_to_overwrite_a_file_kenari_did_not_create() {
    let f = fx();
    let target = f.write("kenari.json", "mine");
    let err = f
        .install("goose", &plan(vec![owned(&target, "theirs")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari did not create it"), "{err}");
    assert_eq!(read(&target), "mine");
    assert!(f.manifest().harnesses.is_empty());
}

// Fable exec 8, Astra exec 8: equal bytes are no proof of ownership. Adopting such a file
// meant that removing this setup deleted the user's file, or another harness's.
#[test]
fn a_file_that_already_has_the_exact_contents_is_still_not_ours() {
    let f = fx();
    let target = f.write("kenari.json", "same");
    let err = f
        .install("goose", &plan(vec![owned(&target, "same")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari did not create it"), "{err}");
    assert_eq!(read(&target), "same");
    assert!(f.manifest().harnesses.is_empty());
}

#[test]
fn a_file_another_harness_owns_is_refused_even_with_identical_contents() {
    let f = fx();
    let target = f.file("shared.json");
    f.install("a", &plan(vec![owned(&target, "same")])).unwrap();
    let err = f
        .install("b", &plan(vec![owned(&target, "same")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("belongs to the a setup"), "{err}");
    // And removing `b` could never have touched a's file.
    assert!(!f.manifest().harnesses.contains_key("b"));
    assert_eq!(f.manifest().owner_of_file(&target), Some("a"));
}

#[test]
fn a_file_another_harness_recorded_is_refused_even_after_the_user_deleted_it() {
    let f = fx();
    let target = f.file("shared.json");
    f.install("a", &plan(vec![owned(&target, "a")])).unwrap();
    fs::remove_file(&target).unwrap();
    let err = f
        .install("b", &plan(vec![owned(&target, "b")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("belongs to the a setup"), "{err}");
    assert!(!target.exists());
}

#[test]
fn reinstalling_over_our_own_file_that_already_has_the_new_contents_is_fine() {
    // The user edited it to exactly what the new plan writes: nothing to protect.
    let f = fx();
    let target = f.file("kenari.json");
    f.install("goose", &plan(vec![owned(&target, "v1")]))
        .unwrap();
    fs::write(&target, "v2").unwrap();
    f.install("goose", &plan(vec![owned(&target, "v2")]))
        .unwrap();
    assert_eq!(read(&target), "v2");
}

#[test]
fn write_owned_file_refuses_a_file_owned_by_another_harness() {
    let f = fx();
    let target = f.file("shared.json");
    f.install("a", &plan(vec![owned(&target, "a")])).unwrap();
    let err = f
        .install("b", &plan(vec![owned(&target, "b")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("belongs to the a setup"), "{err}");
    assert!(err.contains("kenari remove a"), "{err}");
    assert_eq!(read(&target), "a");
}

#[test]
fn reinstall_stops_when_the_user_edited_an_owned_file_and_force_overwrites() {
    let f = fx();
    let target = f.file("kenari.json");
    f.install("goose", &plan(vec![owned(&target, "v1")]))
        .unwrap();
    fs::write(&target, "user edit").unwrap();
    let err = f
        .install("goose", &plan(vec![owned(&target, "v2")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("edited after kenari wrote it"), "{err}");
    assert_eq!(read(&target), "user edit");

    let forced = InstallOpts {
        force: true,
        ..opts()
    };
    f.install_with("goose", &plan(vec![owned(&target, "v2")]), &forced)
        .unwrap();
    assert_eq!(read(&target), "v2");
    assert_eq!(backups(&f, &target), 1, "the user's edit is in a backup");
    assert_eq!(
        fs::read_to_string(&store::list_backups(&f.paths, &target)[0]).unwrap(),
        "user edit"
    );
}

#[test]
fn remove_deletes_owned_files_and_forgets_the_harness() {
    let f = fx();
    let a = f.file("a.json");
    let b = f.file("b.json");
    f.install("goose", &plan(vec![owned(&a, "a"), owned(&b, "b")]))
        .unwrap();
    let report = f.remove("goose").unwrap();
    assert!(!a.exists() && !b.exists());
    assert_eq!(
        report
            .changes
            .iter()
            .filter(|c| c.action == Action::Removed)
            .count(),
        2
    );
    assert!(f.manifest().harnesses.is_empty());
}

#[test]
fn remove_leaves_an_owned_file_the_user_edited_and_says_how_to_force() {
    let f = fx();
    let target = f.file("a.json");
    f.install("goose", &plan(vec![owned(&target, "a")]))
        .unwrap();
    fs::write(&target, "edited").unwrap();
    let err = f.remove("goose").unwrap_err().to_string();
    assert!(err.contains("edited after kenari wrote it"), "{err}");
    assert!(err.contains("--force"), "{err}");
    assert_eq!(read(&target), "edited");
    assert!(
        f.manifest().harnesses.contains_key("goose"),
        "still recorded"
    );

    f.remove_with(
        "goose",
        &InstallOpts {
            force: true,
            ..opts()
        },
    )
    .unwrap();
    assert!(!target.exists());
    assert!(f.manifest().harnesses.is_empty());
}

#[test]
fn remove_of_an_already_deleted_file_succeeds_with_a_note() {
    let f = fx();
    let target = f.file("a.json");
    f.install("goose", &plan(vec![owned(&target, "a")]))
        .unwrap();
    fs::remove_file(&target).unwrap();
    let report = f.remove("goose").unwrap();
    assert!(
        report.warnings.iter().any(|w| w.contains("already gone")),
        "{:?}",
        report.warnings
    );
    assert!(f.manifest().harnesses.is_empty());
}

#[test]
fn remove_when_nothing_is_installed_is_a_quiet_no_op() {
    let f = fx();
    let report = f.remove("zed").unwrap();
    assert!(report.changes.is_empty());
    assert!(report.warnings[0].contains("nothing to remove"));
}

// ---- patches ------------------------------------------------------------------------

#[test]
fn patch_then_remove_restores_the_file_byte_for_byte() {
    let f = fx();
    let original = "{\n  \"editor\": \"vim\",\n  \"size\": 3\n}\n";
    let target = f.write("settings.json", original);
    let report = f
        .install(
            "zed",
            &plan(vec![patch(
                &target,
                "/language_models/kenari",
                json!({"api": "x"}),
            )]),
        )
        .unwrap();
    assert!(read(&target).contains("language_models"));
    assert!(report.changes[0]
        .detail
        .as_ref()
        .unwrap()
        .contains("+  \"language_models\""));
    assert_eq!(
        backups(&f, &target),
        1,
        "the original was backed up before the edit"
    );

    f.remove("zed").unwrap();
    assert_eq!(read(&target), original);
    assert!(f.manifest().harnesses.is_empty());
}

#[test]
fn patch_creates_a_missing_file_and_remove_deletes_it_again() {
    let f = fx();
    let target = f.file("new/settings.json");
    f.install("zed", &plan(vec![patch(&target, "/a/b", json!(1))]))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read(&target)).unwrap(),
        json!({"a": {"b": 1}})
    );
    f.remove("zed").unwrap();
    assert!(
        !target.exists(),
        "a file kenari created and nothing else uses goes away"
    );
}

#[test]
fn patch_of_a_file_the_harness_must_not_create_says_what_to_do() {
    let f = fx();
    let target = f.file("settings.json");
    let op = Op::Patch {
        path: target.clone(),
        format: Format::Json,
        edits: vec![Edit::Set {
            pointer: "/a".into(),
            value: json!(1),
        }],
        create_if_missing: false,
        volatile: Vec::new(),
    };
    let err = f.install("zed", &plan(vec![op])).unwrap_err().to_string();
    assert!(err.contains("does not exist"), "{err}");
    assert!(err.contains("run kenari again"), "{err}");
    assert!(!target.exists());
}

#[test]
fn patch_on_unparseable_file_fails_naming_the_file_and_changes_nothing() {
    let f = fx();
    let target = f.write("settings.json", "{oops");
    let err = f
        .install("zed", &plan(vec![patch(&target, "/a", json!(1))]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("settings.json"), "{err}");
    assert_eq!(read(&target), "{oops");
}

#[test]
fn drift_stops_remove_with_a_three_way_diff_and_changes_nothing() {
    let f = fx();
    let target = f.write("settings.json", "{\n  \"theme\": \"dark\"\n}\n");
    f.install(
        "zed",
        &plan(vec![patch(&target, "/theme", json!("kenari-dark"))]),
    )
    .unwrap();
    let edited = "{\n  \"theme\": \"my-own\"\n}\n";
    fs::write(&target, edited).unwrap();

    let err = f.remove("zed").unwrap_err().to_string();
    assert!(err.contains("/theme"), "{err}");
    assert!(err.contains("before kenari: \"dark\""), "{err}");
    assert!(err.contains("kenari wrote:  \"kenari-dark\""), "{err}");
    assert!(err.contains("now:           \"my-own\""), "{err}");
    assert!(err.contains("--force"), "{err}");
    assert_eq!(read(&target), edited, "nothing was touched");
    assert!(f.manifest().harnesses.contains_key("zed"));

    f.remove_with(
        "zed",
        &InstallOpts {
            force: true,
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(read(&target), "{\n  \"theme\": \"dark\"\n}\n");
}

#[test]
fn drift_is_checked_for_every_op_before_any_is_undone() {
    let f = fx();
    let owned_path = f.file("own.json");
    let target = f.write("settings.json", "{}\n");
    f.install(
        "zed",
        &plan(vec![
            owned(&owned_path, "own"),
            patch(&target, "/a", json!(1)),
        ]),
    )
    .unwrap();
    fs::write(&target, "{\"a\": 2}").unwrap();
    f.remove("zed").unwrap_err();
    assert!(
        owned_path.exists(),
        "the owned file is not deleted when a later op drifted"
    );
}

#[test]
fn user_edits_outside_kenaris_keys_survive_remove() {
    let f = fx();
    let target = f.write("settings.json", "{\n  \"theme\": \"dark\"\n}\n");
    f.install("zed", &plan(vec![patch(&target, "/kenari", json!(true))]))
        .unwrap();
    fs::write(
        &target,
        "{\n  \"theme\": \"dark\",\n  \"kenari\": true,\n  \"font\": 14\n}\n",
    )
    .unwrap();
    f.remove("zed").unwrap();
    let doc: Value = serde_json::from_str(&read(&target)).unwrap();
    assert_eq!(doc, json!({"theme": "dark", "font": 14}));
}

#[test]
fn reapplying_a_changed_value_keeps_the_users_original_for_remove() {
    // If sync recorded kenari's own earlier value as "previous", remove would restore
    // kenari's output instead of the user's file.
    let f = fx();
    let original = "{\n  \"model\": \"mine\"\n}\n";
    let target = f.write("settings.json", original);
    f.install("zed", &plan(vec![patch(&target, "/model", json!("glm-5"))]))
        .unwrap();
    f.sync("zed", &plan(vec![patch(&target, "/model", json!("glm-6"))]))
        .unwrap();
    assert!(read(&target).contains("glm-6"));
    f.remove("zed").unwrap();
    assert_eq!(read(&target), original);
}

#[test]
fn reapply_stops_on_drift_in_a_key_it_would_overwrite() {
    let f = fx();
    let target = f.write("settings.json", "{}\n");
    f.install("zed", &plan(vec![patch(&target, "/model", json!("a"))]))
        .unwrap();
    fs::write(&target, "{\"model\": \"user\"}").unwrap();
    let err = f
        .sync("zed", &plan(vec![patch(&target, "/model", json!("b"))]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("/model"), "{err}");
    assert_eq!(read(&target), "{\"model\": \"user\"}");
}

#[test]
fn patching_a_file_another_harness_owns_outright_is_refused() {
    let f = fx();
    let target = f.file("shared.json");
    f.install("a", &plan(vec![owned(&target, "{}")])).unwrap();
    let err = f
        .install("b", &plan(vec![patch(&target, "/x", json!(1))]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("owns outright"), "{err}");
}

#[test]
fn two_harnesses_can_patch_one_file_and_remove_independently() {
    let f = fx();
    let target = f.write("settings.json", "{}\n");
    f.install("a", &plan(vec![patch(&target, "/a", json!(1))]))
        .unwrap();
    f.install("b", &plan(vec![patch(&target, "/b", json!(2))]))
        .unwrap();
    f.remove("a").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read(&target)).unwrap(),
        json!({"b": 2})
    );
}

#[cfg(unix)]
#[test]
fn symlinked_targets_are_refused_and_left_alone() {
    let f = fx();
    let real = f.write("dotfiles/settings.json", "{}\n");
    let link = f.file("settings.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let err = f
        .install("zed", &plan(vec![patch(&link, "/a", json!(1))]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(read(&real), "{}\n");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
}

// ---- sync ---------------------------------------------------------------------------

#[test]
fn sync_requires_an_existing_install() {
    let f = fx();
    let err = f.sync("zed", &plan(vec![])).unwrap_err().to_string();
    assert!(err.contains("kenari setup --persist zed"), "{err}");
}

#[test]
fn sync_rewrites_changed_contents_and_removes_ops_the_new_plan_dropped() {
    let f = fx();
    let (a, b) = (f.file("a.json"), f.file("b.json"));
    f.install("goose", &plan(vec![owned(&a, "a1"), owned(&b, "b1")]))
        .unwrap();
    let report = f.sync("goose", &plan(vec![owned(&a, "a2")])).unwrap();
    assert_eq!(read(&a), "a2");
    assert!(!b.exists(), "b is no longer part of the plan");
    assert!(report.changes.iter().any(|c| c.action == Action::Removed));
    assert_eq!(f.manifest().harnesses["goose"].ops.len(), 1);
}

#[test]
fn sync_keeps_a_dropped_file_the_user_edited_and_keeps_it_recorded() {
    let f = fx();
    let (a, b) = (f.file("a.json"), f.file("b.json"));
    f.install("goose", &plan(vec![owned(&a, "a"), owned(&b, "b")]))
        .unwrap();
    fs::write(&b, "mine now").unwrap();
    let report = f.sync("goose", &plan(vec![owned(&a, "a")])).unwrap();
    assert_eq!(read(&b), "mine now");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("edited after kenari wrote it")),
        "{:?}",
        report.warnings
    );
    assert_eq!(f.manifest().harnesses["goose"].ops.len(), 2);
}

#[test]
fn sync_rotates_a_key_copy() {
    let f = fx();
    let target = f.file("providers.json");
    let mut p = plan(vec![patch(
        &target,
        "/kenari/apiKey",
        json!(KEY_PLACEHOLDER),
    )]);
    p.secret_copies = vec![secret(&target)];
    f.install_with("cline", &p, &key_opts()).unwrap();
    let new_key = "kn-ZZZZZZZZ99999999zzzz";
    f.apply("cline", &p, new_key, &key_opts(), true).unwrap();
    let text = read(&target);
    assert!(text.contains(new_key) && !text.contains(KEY), "{text}");
}

// ---- secrets ------------------------------------------------------------------------

#[test]
fn key_placeholder_is_substituted_where_a_copy_is_declared() {
    let f = fx();
    let target = f.file("providers.json");
    let mut p = plan(vec![patch(
        &target,
        "/kenari/apiKey",
        json!(KEY_PLACEHOLDER),
    )]);
    p.secret_copies = vec![secret(&target)];
    let report = f.install_with("cline", &p, &key_opts()).unwrap();
    assert!(read(&target).contains(KEY));
    for change in &report.changes {
        let shown = format!("{change:?}");
        assert!(
            !shown.contains(KEY),
            "the report never carries the key: {shown}"
        );
        assert!(change.detail.as_ref().unwrap().contains("kn-****"));
    }
    assert_eq!(
        f.manifest().harnesses["cline"].secret_copies,
        vec![SecretCopyRecord {
            path: target.clone(),
            description: "Kenari key".into(),
            kind: SecretKind::File,
        }]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600,
            "a file holding the key is private"
        );
    }
}

#[test]
fn key_placeholder_without_a_declared_copy_is_an_error_and_writes_nothing() {
    let f = fx();
    let target = f.file("providers.json");
    let err = f
        .install_with(
            "cline",
            &plan(vec![patch(&target, "/k", json!(KEY_PLACEHOLDER))]),
            &key_opts(),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("without declaring a plain-text copy"), "{err}");
    assert!(!target.exists());
}

#[test]
fn a_secret_copy_declared_for_another_path_does_not_cover_the_placeholder() {
    let f = fx();
    let (target, other) = (f.file("providers.json"), f.file("other.json"));
    let mut p = plan(vec![owned(&target, &format!("key={KEY_PLACEHOLDER}"))]);
    p.secret_copies = vec![secret(&other)];
    assert!(f.install_with("cline", &p, &key_opts()).is_err());
    assert!(!target.exists());
}

#[test]
fn a_plain_text_copy_needs_consent() {
    let f = fx();
    let target = f.file("providers.json");
    let mut p = plan(vec![owned(&target, &format!("key={KEY_PLACEHOLDER}"))]);
    p.secret_copies = vec![secret(&target)];
    let err = f.install("cline", &p).unwrap_err().to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(err.contains("Nothing was changed"), "{err}");
    assert!(!target.exists());
}

#[test]
fn a_placeholder_with_no_key_asks_for_login() {
    let f = fx();
    let target = f.file("providers.json");
    let mut p = plan(vec![owned(&target, KEY_PLACEHOLDER)]);
    p.secret_copies = vec![secret(&target)];
    let err = f
        .apply("cline", &p, "", &key_opts(), false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari login"), "{err}");
}

#[test]
fn a_manual_step_carrying_the_key_placeholder_is_rejected() {
    let f = fx();
    let mut p = plan(vec![Op::Instruct {
        steps: vec![format!("Paste {KEY_PLACEHOLDER} into the app")],
    }]);
    p.secret_copies = vec![secret(&f.file("x"))];
    assert!(f
        .install_with("cursor", &p, &key_opts())
        .unwrap_err()
        .to_string()
        .contains("never prints the key"));
}

// ---- dry run ------------------------------------------------------------------------

#[test]
fn dry_run_reports_diffs_and_changes_nothing() {
    let f = fx();
    let marker = f.file("ran.txt");
    let existing = f.write("settings.json", "{\n  \"a\": 1\n}\n");
    let secret_file = f.file("providers.json");
    let mut p = plan(vec![
        patch(&existing, "/b", json!(2)),
        owned(&secret_file, &format!("key={KEY_PLACEHOLDER}\n")),
        sh(
            "echo x > \"$0\"",
            &[lit(marker.to_str().unwrap())],
            vec![],
            None,
        ),
    ]);
    p.secret_copies = vec![secret(&secret_file)];
    let dry = InstallOpts {
        dry_run: true,
        ..opts()
    };
    let report = f.install_with("cline", &p, &dry).unwrap();

    assert!(report.dry_run);
    assert_eq!(read(&existing), "{\n  \"a\": 1\n}\n");
    assert!(
        !secret_file.exists() && !marker.exists(),
        "nothing written, nothing run"
    );
    assert!(!f.paths.manifest_file().exists());
    assert!(
        !f.paths.state.join("locks").exists(),
        "a dry run does not even take locks"
    );
    let all = report
        .changes
        .iter()
        .filter_map(|c| c.detail.clone())
        .collect::<String>();
    assert!(all.contains("+key=kn-****"), "{all}");
    assert!(all.contains("+  \"b\": 2"), "{all}");
    assert!(!all.contains(KEY));
    assert!(
        report.warnings.iter().any(|w| w.contains("plain text")),
        "consent is reported, not enforced, in a dry run"
    );
}

// ---- commands -----------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn run_executes_records_its_undo_and_remove_runs_it() {
    let f = fx();
    let (ran, undone) = (f.file("ran.txt"), f.file("undone.txt"));
    fs::create_dir_all(f.file("")).unwrap();
    let undo = sh(
        "echo undone > \"$0\"",
        &[lit(undone.to_str().unwrap())],
        vec![],
        None,
    );
    let op = sh(
        "echo ran > \"$0\"",
        &[lit(ran.to_str().unwrap())],
        vec![],
        Some(undo),
    );
    let report = f.install("cline", &plan(vec![op])).unwrap();
    assert_eq!(read(&ran), "ran\n");
    assert_eq!(report.changes[0].action, Action::Ran);
    assert!(!undone.exists());

    let removed = f.remove("cline").unwrap();
    assert_eq!(read(&undone), "undone\n");
    assert_eq!(removed.changes[0].action, Action::Undone);
    assert!(f.manifest().harnesses.is_empty());
}

// R1: a command line is readable by every process on the machine.
#[test]
fn the_key_placeholder_is_refused_in_a_command_a_link_and_an_undo() {
    let f = fx();
    let target = f.file("providers.json");
    let marker = f.file("ran.txt");
    let touch = sh(
        "echo x > \"$0\"",
        &[lit(marker.to_str().unwrap())],
        vec![],
        None,
    );
    let cases: Vec<(Op, &str)> = vec![
        (
            sh("echo \"stored $0\"", &[lit(KEY_PLACEHOLDER)], vec![2], None),
            "command line",
        ),
        (
            sh(
                "true",
                &[lit("--key"), lit(&format!("--api-key={KEY_PLACEHOLDER}"))],
                vec![],
                None,
            ),
            "command line",
        ),
        (
            sh(
                "true",
                &[],
                vec![],
                Some(sh("true", &[lit(KEY_PLACEHOLDER)], vec![], None)),
            ),
            "command line",
        ),
        (
            Op::OpenUrl {
                url: format!("ccr://provider?key={KEY_PLACEHOLDER}"),
            },
            "link",
        ),
    ];
    for (bad, what) in cases {
        let mut p = plan(vec![owned(&f.file("first.json"), "x"), touch.clone(), bad]);
        p.secret_copies = vec![secret(&target)];
        let err = f
            .install_with("cline", &p, &key_opts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(what) && err.contains("harness module"),
            "{what}: {err}"
        );
        assert!(!err.contains(KEY));
    }
    assert!(
        !f.file("first.json").exists() && !marker.exists(),
        "refused before anything ran or was written"
    );
    assert!(!f.paths.manifest_file().exists());
}

// R22 (A6): the executor refuses the literal key, and any key-shaped string, not only
// the placeholder, in a command's arguments, its undo and a link.
#[test]
fn a_literal_key_or_any_key_shaped_string_is_refused_in_a_command_an_undo_and_a_link() {
    let f = fx();
    let marker = f.file("ran.txt");
    let touch = sh(
        "echo x > \"$0\"",
        &[lit(marker.to_str().unwrap())],
        vec![],
        None,
    );
    // The key kenari holds is not always key-shaped, so the exact key is refused too.
    let plain_key = "plain-secret-without-prefix";
    let cases: Vec<(Op, &str, &str)> = vec![
        (sh("true", &[lit(KEY)], vec![], None), KEY, "command line"),
        (
            sh("echo \"stored $0\"", &[lit(KEY)], vec![2], None),
            KEY,
            "command line",
        ),
        (
            sh("true", &[lit("--k=kn-0123456789zzzz")], vec![], None),
            KEY,
            "command line",
        ),
        (
            sh(
                "true",
                &[lit(&format!("--api-key={plain_key}"))],
                vec![],
                None,
            ),
            plain_key,
            "command line",
        ),
        (
            sh("echo kn-abcdefgh12345", &[], vec![], None),
            KEY,
            "command line",
        ),
        (
            sh(
                "true",
                &[],
                vec![],
                Some(sh("true", &[lit(KEY)], vec![], None)),
            ),
            KEY,
            "command line",
        ),
        (
            sh(
                "true",
                &[],
                vec![],
                Some(sh("true", &[lit("kn-0123456789zzzz")], vec![], None)),
            ),
            KEY,
            "command line",
        ),
        (
            Op::OpenUrl {
                url: format!("ccr://provider?key={KEY}"),
            },
            KEY,
            "link",
        ),
        (
            Op::OpenUrl {
                url: "ccr://provider?key=kn-0123456789zzzz".into(),
            },
            KEY,
            "link",
        ),
        (
            Op::OpenUrl {
                url: format!("ccr://provider?key={plain_key}"),
            },
            plain_key,
            "link",
        ),
    ];
    for (bad, key, what) in cases {
        for dry_run in [false, true] {
            let mut o = key_opts();
            o.dry_run = dry_run;
            let p = plan(vec![
                owned(&f.file("first.json"), "x"),
                touch.clone(),
                bad.clone(),
            ]);
            let err = f
                .apply("cline", &p, key, &o, false)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(what) && err.contains("harness module"),
                "{what}: {err}"
            );
            assert!(
                !err.contains(key) && !err.contains("0123456789zzzz"),
                "{err}"
            );
        }
    }
    assert!(
        !f.file("first.json").exists() && !marker.exists(),
        "refused before anything ran or was written"
    );
    assert!(!f.paths.manifest_file().exists());
}

#[cfg(unix)]
#[test]
fn command_output_that_echoes_a_key_is_redacted_in_the_report() {
    let f = fx();
    // A harness CLI that prints what it was given, as `cline auth` does.
    // The literal is split in the script so the argument is not key-shaped (R22), while
    // the output is.
    let op = sh(
        "echo \"stored $(printf 'kn-abc''def1234567890abcd')\"",
        &[],
        vec![],
        None,
    );
    let report = f.install("cline", &plan(vec![op])).unwrap();
    let change = &report.changes[0];
    assert_eq!(change.detail.as_deref(), Some("stored kn-****"));
    assert!(!change.target.contains(KEY));
}

#[cfg(unix)]
#[test]
fn a_failing_command_reports_its_exit_code_and_stderr() {
    let f = fx();
    let err = f
        .install(
            "cline",
            &plan(vec![sh("echo boom >&2; exit 3", &[], vec![], None)]),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("exit code 3"), "{err}");
    assert!(err.contains("boom"), "{err}");
}

#[test]
fn a_missing_program_says_to_install_it() {
    let f = fx();
    let op = Op::Run {
        program: Program::Name("kenari-test-no-such-program"),
        args: vec![],
        redact: vec![],
        undo: None,
    };
    let err = f.install("cline", &plan(vec![op])).unwrap_err().to_string();
    assert!(err.contains("was not found"), "{err}");
    assert!(err.contains("PATH"), "{err}");
}

#[test]
fn launch_only_arguments_are_rejected_in_a_persistent_command() {
    let f = fx();
    let op = Op::Run {
        program: Program::Name("sh"),
        args: vec![Arg::TempPath(TempId("x"))],
        redact: vec![],
        undo: None,
    };
    assert!(f.install("cline", &plan(vec![op])).is_err());
}

#[cfg(unix)]
#[test]
fn a_command_that_hangs_is_stopped() {
    let f = fx();
    let started = std::time::Instant::now();
    let ran = run_command(
        &f.machine,
        &ProgramRecord::Name("sh".into()),
        &["-c".into(), "sleep 30".into()],
        "",
        Duration::from_millis(150),
    );
    let err = ran.unwrap_err().to_string();
    assert!(
        err.contains("did not finish") && err.contains("run kenari again"),
        "{err}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        RUN_TIMEOUT >= Duration::from_secs(60),
        "the real limit is generous"
    );
}

// R35: a harness's own CLI run during install does not inherit the key either.
#[cfg(unix)]
#[test]
fn an_install_command_does_not_inherit_the_key() {
    let mut f = fx();
    f.machine.env.insert("KENARI_API_KEY".into(), KEY.into());
    f.machine.env.insert("COPY_OF_KEY".into(), KEY.into());
    f.machine.env.insert("KEEP_ME".into(), "kept".into());
    let ran = run_command(
        &f.machine,
        &ProgramRecord::Name("sh".into()),
        &[
            "-c".into(),
            "echo \"named=[$KENARI_API_KEY] copy=[$COPY_OF_KEY] keep=[$KEEP_ME]\"".into(),
        ],
        KEY,
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(ran.output, "named=[] copy=[] keep=[kept]");
}

// R92: nor does it get the key inside a longer value or on its command line.
#[cfg(unix)]
#[test]
fn r92_an_install_command_gets_no_value_that_contains_the_key_and_no_argument_that_does() {
    let mut f = fx();
    f.machine
        .env
        .insert("HDRS".into(), format!("Authorization: Bearer {KEY}").into());
    f.machine
        .env
        .insert("URL".into(), format!("https://u:{KEY}@host/").into());
    f.machine.env.insert("KEEP_ME".into(), "kept".into());
    let ran = run_command(
        &f.machine,
        &ProgramRecord::Name("sh".into()),
        &[
            "-c".into(),
            "echo \"hdrs=[$HDRS] url=[$URL] keep=[$KEEP_ME]\"".into(),
        ],
        KEY,
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(ran.output, "hdrs=[] url=[] keep=[kept]");

    let err = run_command(
        &f.machine,
        &ProgramRecord::Name("sh".into()),
        &["-c".into(), format!("echo --header=Bearer-{KEY}")],
        KEY,
        Duration::from_secs(10),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("command line"), "{err}");
    assert!(!err.contains(KEY), "{err}");
}

// ---- links and manual steps ---------------------------------------------------------

#[test]
fn open_url_is_reported_once_and_recorded() {
    let f = fx();
    let p = plan(vec![Op::OpenUrl {
        url: "ccr://provider?name=kenari".into(),
    }]);
    let first = f.install("ccr", &p).unwrap();
    assert_eq!(
        first.changes[0].action,
        Action::Printed,
        "browser opening is off in tests"
    );
    assert_eq!(first.changes[0].target, "ccr://provider?name=kenari");
    let second = f.install("ccr", &p).unwrap();
    assert_eq!(
        second.changes[0].action,
        Action::Unchanged,
        "a link already shown is not opened again"
    );
}

#[test]
fn instruct_is_returned_and_recorded_for_status() {
    let f = fx();
    let mut p = plan(vec![Op::Instruct {
        steps: vec!["Open Settings".into(), "Paste the key".into()],
    }]);
    p.notices = vec![Notice {
        level: NoticeLevel::Info,
        text: "hello".into(),
    }];
    let report = f.install("cursor", &p).unwrap();
    assert_eq!(report.steps, vec!["Open Settings", "Paste the key"]);
    assert_eq!(report.notices.len(), 1);
    assert_eq!(
        f.manifest().harnesses["cursor"].manual_steps(),
        vec!["Open Settings", "Paste the key"]
    );
    f.remove("cursor").unwrap();
    assert!(f.manifest().harnesses.is_empty());
}

// ---- plan validation ----------------------------------------------------------------

#[test]
fn relative_and_duplicate_paths_are_plan_bugs() {
    let f = fx();
    let rel = Op::WriteOwnedFile {
        path: "relative.json".into(),
        contents: "x".into(),
        mode: None,
    };
    assert!(f
        .install("h", &plan(vec![rel]))
        .unwrap_err()
        .to_string()
        .contains("not an absolute path"));
    let p = f.file("a.json");
    let dup = plan(vec![owned(&p, "1"), patch(&p, "/a", json!(1))]);
    assert!(f
        .install("h", &dup)
        .unwrap_err()
        .to_string()
        .contains("two ops"));
    assert!(!p.exists());
}

#[test]
fn a_corrupt_manifest_stops_install_before_touching_anything() {
    let f = fx();
    fs::create_dir_all(&f.paths.state).unwrap();
    fs::write(f.paths.manifest_file(), "{oops").unwrap();
    let target = f.file("a.json");
    assert!(f.install("h", &plan(vec![owned(&target, "x")])).is_err());
    assert!(!target.exists());
}

// ---- rollback -----------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn rollback_after_an_injected_failure_restores_everything() {
    let f = fx();
    let fresh = f.file("fresh.json");
    let original = "{\n  \"theme\": \"dark\"\n}\n";
    let existing = f.write("settings.json", original);
    let undone = f.file("undone.txt");
    let undo = sh(
        "echo undone > \"$0\"",
        &[lit(undone.to_str().unwrap())],
        vec![],
        None,
    );
    let p = plan(vec![
        owned(&fresh, "new"),
        patch(&existing, "/kenari", json!(true)),
        sh("true", &[], vec![], Some(undo)),
        sh("echo nope >&2; exit 1", &[], vec![], None),
    ]);
    let err = f.install("zed", &p).unwrap_err().to_string();
    assert!(err.contains("nope"), "{err}");
    assert!(err.contains("put back everything"), "{err}");
    assert!(!fresh.exists(), "a created file is removed again");
    assert_eq!(
        read(&existing),
        original,
        "an edited file is restored byte for byte"
    );
    assert_eq!(read(&undone), "undone\n", "a command that ran is undone");
    assert!(
        f.manifest().harnesses.is_empty(),
        "nothing is recorded for a failed install"
    );
}

#[cfg(unix)]
#[test]
fn rollback_of_a_reinstall_returns_to_the_previous_state() {
    let f = fx();
    let target = f.file("a.json");
    f.install("goose", &plan(vec![owned(&target, "v1")]))
        .unwrap();
    let before = f.manifest();
    let p = plan(vec![owned(&target, "v2"), sh("exit 1", &[], vec![], None)]);
    f.install("goose", &p).unwrap_err();
    assert_eq!(read(&target), "v1");
    assert_eq!(f.manifest(), before);
}

#[cfg(unix)]
#[test]
fn rollback_says_so_when_a_command_without_undo_cannot_be_taken_back() {
    let f = fx();
    let p = plan(vec![
        sh("true", &[], vec![], None),
        sh("exit 1", &[], vec![], None),
    ]);
    let err = f.install("cline", &p).unwrap_err().to_string();
    assert!(err.contains("has no undo, so it stays in effect"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_file_changed_between_prepare_and_write_aborts_the_install() {
    // Simulates another process winning the race: prepare read `before`, then the file
    // moved on. The write must notice instead of clobbering it.
    let f = fx();
    let target = f.write("settings.json", "{}\n");
    let step = FileStep {
        path: target.clone(),
        before: Some(b"stale".to_vec()),
        before_mode: Some(0o644),
        after: b"new".to_vec(),
        mode: Mode::Keep { new: 0o644 },
        secret: false,
        record: OpRecord::OwnedFile {
            path: target.clone(),
            sha256: String::new(),
            mode: None,
            dirs: vec![],
        },
        held: vec![],
    };
    let o = opts();
    let err = Tx::new(&f.paths, &o, &f.machine, KEY)
        .write_file(&step)
        .unwrap_err()
        .to_string();
    assert!(err.contains("changed while kenari was working"), "{err}");
    assert_eq!(read(&target), "{}\n");
}

// ---- locks --------------------------------------------------------------------------

#[test]
fn install_waits_for_the_manifest_lock_then_gives_up_with_a_clear_error() {
    let f = fx();
    let target = f.file("a.json");
    let held = LockedManifest::open(&f.paths, Duration::from_secs(1)).unwrap();
    let o = InstallOpts {
        lock_timeout: Duration::from_millis(100),
        ..opts()
    };
    let err = f
        .install_with("goose", &plan(vec![owned(&target, "x")]), &o)
        .unwrap_err()
        .to_string();
    assert!(err.contains("another kenari process"), "{err}");
    assert!(!target.exists());
    drop(held);
    f.install("goose", &plan(vec![owned(&target, "x")]))
        .unwrap();
}

#[test]
fn a_locked_target_file_fails_the_install_and_rolls_back() {
    let f = fx();
    let (first, second) = (f.file("first.json"), f.file("second.json"));
    let held = store::lock(&f.paths, &second, Duration::from_secs(1)).unwrap();
    let o = InstallOpts {
        lock_timeout: Duration::from_millis(100),
        ..opts()
    };
    let err = f
        .install_with(
            "goose",
            &plan(vec![owned(&first, "1"), owned(&second, "2")]),
            &o,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("second.json"), "{err}");
    assert!(!first.exists(), "the first file was rolled back");
    drop(held);
}

#[test]
fn concurrent_installs_of_different_harnesses_both_land_in_the_manifest() {
    let f = std::sync::Arc::new(fx());
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let (f, barrier) = (f.clone(), barrier.clone());
            std::thread::spawn(move || {
                let target = f.file(&format!("h{i}.json"));
                barrier.wait();
                let o = InstallOpts {
                    lock_timeout: Duration::from_secs(20),
                    ..opts()
                };
                f.install_with(&format!("h{i}"), &plan(vec![owned(&target, "x")]), &o)
                    .unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(
        f.manifest().harnesses.len(),
        4,
        "no install lost another's record"
    );
}

#[cfg(unix)]
#[test]
fn a_failed_remove_keeps_what_is_left_recorded_so_a_retry_finishes() {
    let f = fx();
    let (a, b) = (f.file("a.json"), f.file("b.json"));
    let undo = Op::Run {
        program: Program::Name("kenari-test-no-such-program"),
        args: vec![],
        redact: vec![],
        undo: None,
    };
    let ran = sh("true", &[], vec![], Some(undo));
    f.install("h", &plan(vec![owned(&a, "a"), owned(&b, "b"), ran]))
        .unwrap();
    // Ops undo in reverse: the failing undo goes first, so nothing else is undone yet.
    let err = f.remove("h").unwrap_err().to_string();
    assert!(err.contains("kenari remove h"), "{err}");
    assert!(a.exists() && b.exists());
    assert_eq!(f.manifest().harnesses["h"].ops.len(), 3);
}
