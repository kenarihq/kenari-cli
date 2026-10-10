//! M4-25: `sync` does not spread plain-text copies of a key silently. A new file in a
//! directory the setup's consent named is written with a notice; a new place (a new install
//! of the app) needs `setup` and its consent, and sync says so.

#![cfg(unix)]

mod common;

use common::persist::Rig;
use common::{contains, stderr, stdout};

fn set_preset(rig: &Rig, preset: &str) {
    let dir = rig.kenari_home().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!("version = 3\n[defaults]\npreset = \"{preset}\"\n"),
    )
    .unwrap();
}

fn profiles(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn rig_with_junie() -> Rig {
    let rig = Rig::new();
    rig.fake_binary("junie", "26.10.5", "exit 0");
    rig.login();
    rig
}

#[test]
fn a_new_file_in_a_directory_the_consent_named_is_written_with_a_notice() {
    let rig = rig_with_junie();
    set_preset(&rig, "free");
    rig.kenari(&["setup", "junie", "--yes"]).assert().success();
    let dir = rig.at(".junie/models");
    let before = profiles(&dir);
    assert!(!before.is_empty(), "the free models got a profile each");

    // The catalog the target is rendered from grows (here: the person widened the preset).
    set_preset(&rig, "all");
    let out = rig.kenari(&["sync", "junie"]).assert().success();
    let after = profiles(&dir);
    assert!(after.len() > before.len(), "{before:?} -> {after:?}");
    let said = stdout(&out) + &stderr(&out);
    contains(&said, "new plain-text cop");
    contains(&said, ".junie/models");
    // Each of them holds the target's child key, and only that.
    let child = rig.gw.children().remove(0);
    for name in &after {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        assert!(text.contains(&child.key), "{name}");
    }
    assert_eq!(rig.gw.children().len(), 1);
}

#[test]
fn a_target_that_moved_to_a_place_the_consent_did_not_name_is_left_as_it_is_and_setup_is_the_way() {
    let mut rig = rig_with_junie();
    set_preset(&rig, "free");
    rig.kenari(&["setup", "junie", "--yes"]).assert().success();
    let dir = rig.at(".junie/models");
    let before = profiles(&dir);
    let elsewhere = rig.dir.path().join("other-junie");

    // The same app, now reading another directory: a place the person never agreed to.
    rig.extra_env
        .push(("JUNIE_HOME".into(), elsewhere.display().to_string()));
    let out = rig.kenari(&["sync", "junie"]).assert().code(1);
    let said = stdout(&out) + &stderr(&out);
    contains(&said, "kenari setup junie");
    contains(&said, "other-junie");
    assert!(
        !elsewhere.exists(),
        "no key was written into a place the consent did not name"
    );
    assert_eq!(
        profiles(&dir),
        before,
        "and what was there is not taken away behind the person's back"
    );
}
