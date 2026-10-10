use kenari_plan::{Edit, Format, InstallPlan, Op, SecretCopy, KEY_PLACEHOLDER};
use serde_json::json;

use super::*;

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";

fn fixture(dir: &Path) {
    std::fs::create_dir_all(dir.join(".config/app")).unwrap();
    std::fs::write(
        dir.join(".config/app/settings.jsonc"),
        "// my settings\n{\n  \"theme\": \"dark\", // keep\n}\n",
    )
    .unwrap();
}

fn plan(home: &Path, with_key: bool) -> InstallPlan {
    let settings = home.join(".config/app/settings.jsonc");
    let mut provider = json!({"url": "https://kenari.id/v1"});
    if with_key {
        provider["api_key"] = json!(KEY_PLACEHOLDER);
    }
    let mut plan = InstallPlan {
        ops: vec![
            Op::Patch {
                path: settings.clone(),
                format: Format::Jsonc,
                edits: vec![Edit::Merge {
                    pointer: "/providers/kenari".into(),
                    value: provider,
                }],
                create_if_missing: true,
                volatile: Vec::new(),
            },
            Op::WriteOwnedFile {
                path: home.join(".config/app/kenari-models.json"),
                contents: "{\"models\":[]}\n".into(),
                mode: None,
            },
        ],
        ..InstallPlan::default()
    };
    if with_key {
        plan.secret_copies.push(SecretCopy {
            path: settings,
            description: "key".into(),
        });
    }
    plan
}

fn canary() -> Canary {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    Canary::from_fixture(dir.path())
}

#[test]
fn a_snapshot_names_every_kind_of_difference() {
    let c = canary();
    let before = c.snapshot();
    c.write(".config/app/new.txt", "x");
    std::fs::write(c.at(".config/app/settings.jsonc"), "changed").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            c.at(".config/app/new.txt"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    let diff = before.diff(&c.snapshot());
    assert!(
        diff.iter()
            .any(|l| l.starts_with("added: .config/app/new.txt")),
        "{diff:?}"
    );
    assert!(
        diff.iter()
            .any(|l| l.starts_with("changed: .config/app/settings.jsonc")),
        "{diff:?}"
    );
    std::fs::remove_file(c.at(".config/app/settings.jsonc")).unwrap();
    let diff = before.diff(&c.snapshot());
    assert!(
        diff.iter()
            .any(|l| l.starts_with("removed: .config/app/settings.jsonc")),
        "{diff:?}"
    );
    assert_eq!(before.diff(&before), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_mode_change_and_a_link_are_part_of_the_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    let c = canary();
    std::os::unix::fs::symlink("settings.jsonc", c.at(".config/app/alias")).unwrap();
    let before = c.snapshot();
    assert!(matches!(
        before.0[Path::new(".config/app/alias")],
        Entry::Link { .. }
    ));
    std::fs::set_permissions(
        c.at(".config/app/settings.jsonc"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let diff = before.diff(&c.snapshot());
    assert!(diff.iter().any(|l| l.contains("mode")), "{diff:?}");
}

#[test]
fn the_roundtrip_passes_for_a_plan_that_is_reversible() {
    let c = canary();
    assert_roundtrip(&c, "app", &plan(&c.home, false), KEY);
    // A copy of the key in the settings file: declared, 0600, and gone after remove.
    let c = canary();
    let installed = assert_roundtrip(&c, "app", &plan(&c.home, true), KEY);
    assert!(installed
        .0
        .contains_key(Path::new(".config/app/kenari-models.json")));
}

#[test]
fn the_roundtrip_fails_loudly_when_remove_leaves_something_behind() {
    let c = canary();
    let p = plan(&c.home, false);
    let before = c.snapshot();
    install(&c, "app", &p, KEY);
    // The app wrote a file of its own next to ours in the meantime; remove leaves it, and
    // HOME is no longer what it was: the helper must say so.
    c.write(".config/app/cache.bin", "app state");
    remove(&c, "app");
    let diff = before.diff(&c.snapshot());
    assert_eq!(diff, vec!["added: .config/app/cache.bin".to_string()]);
}

#[test]
fn a_key_in_a_file_the_plan_did_not_declare_is_found() {
    let c = canary();
    let p = plan(&c.home, true);
    install(&c, "app", &p, KEY);
    assert_key_only_in_declared_copies(&c, &p, KEY);
    c.write(".config/app/leak.txt", &format!("token={KEY}"));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_key_only_in_declared_copies(&c, &p, KEY)
    }));
    let message = *outcome.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("leak.txt"), "{message}");
}

#[test]
fn a_declared_copy_that_does_not_hold_the_key_is_found() {
    let c = canary();
    // The plan declares a copy and writes none.
    let mut p = plan(&c.home, false);
    p.secret_copies.push(SecretCopy {
        path: c.at(".config/app/settings.jsonc"),
        description: "key".into(),
    });
    install::install(
        "app",
        &p,
        KEY,
        &c.paths,
        &InstallOpts {
            allow_literal_key: true,
            open_browser: false,
            ..InstallOpts::default()
        },
    )
    .unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_key_only_in_declared_copies(&c, &p, KEY)
    }));
    let message = *outcome.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("declared as a copy"), "{message}");
}
