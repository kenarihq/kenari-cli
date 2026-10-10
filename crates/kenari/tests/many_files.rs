//! M4-3: a plan that writes one file per model (Junie keeps a profile for each) is one line in
//! the plan and the consent prompt; `setup --plan` still lists every path.

mod common;

use common::persist::Rig;
use common::{contains, stdout};

const COLLAPSED: &str = "files under ~/.junie/models/, kenari-*.json";

fn rig() -> Rig {
    let rig = Rig::new();
    rig.use_fixture("junie", "existing");
    rig.login();
    #[cfg(unix)]
    rig.fake_binary("junie", "26.10.5", "");
    rig
}

fn profiles(rig: &Rig) -> usize {
    std::fs::read_dir(rig.at(".junie/models"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("kenari-"))
        .count()
}

#[cfg(unix)]
#[test]
fn the_plan_and_the_report_say_many_files_in_one_directory_as_one_line() {
    let rig = rig();
    let out = rig.kenari(&["setup", "junie", "--yes"]).assert().success();
    let text = stdout(&out);
    let n = profiles(&rig);
    assert!(n > 20, "the live fixture has many models: {n}");
    assert!(
        text.contains(&format!("{n} {COLLAPSED}")),
        "no collapsed line for {n} profiles in:\n{}",
        &text[..text.len().min(1500)]
    );
    // Not one line per file, and no diff of each: the whole output stays short.
    assert!(
        text.lines().count() < 40,
        "{} lines:\n{}",
        text.lines().count(),
        &text[..text.len().min(1500)]
    );
    assert!(!text.contains("kenari-glm-5-2.json"), "{text}");
}

#[cfg(unix)]
#[test]
fn sync_and_remove_say_it_in_one_line_too_but_their_plans_list_every_path() {
    let rig = rig();
    rig.kenari(&["setup", "junie", "--yes"]).assert().success();
    let out = rig.kenari(&["sync", "junie"]).assert().success();
    contains(
        &stdout(&out),
        &format!("already up to date: 72 {COLLAPSED}"),
    );
    let out = rig
        .kenari(&["remove", "junie", "--plan"])
        .assert()
        .success();
    assert!(!stdout(&out).contains(COLLAPSED), "{}", stdout(&out));
    let out = rig.kenari(&["remove", "junie"]).assert().success();
    contains(&stdout(&out), &format!("removed 72 {COLLAPSED}"));
}

#[cfg(unix)]
#[test]
fn plan_still_lists_every_path() {
    let rig = rig();
    let out = rig.kenari(&["setup", "junie", "--plan"]).assert().success();
    let text = stdout(&out);
    assert!(
        !text.contains(COLLAPSED),
        "--plan collapsed:\n{}",
        &text[..text.len().min(800)]
    );
    assert!(text.contains("kenari-glm-5-2.json"));
    // One "Create" line per profile the real run then writes.
    let created = text
        .lines()
        .filter(|l| l.contains(". Create ") && l.contains("/.junie/models/kenari-"))
        .count();
    rig.kenari(&["setup", "junie", "--yes"]).assert().success();
    assert_eq!(created, profiles(&rig));
}

#[cfg(unix)]
#[test]
fn the_consent_prompt_names_the_directory_once() {
    use common::pty;
    let rig = rig();
    let session = pty::run(
        rig.std_command(&["setup", "junie"]),
        &[
            ("Store it there? [y/N]: ", "n"),
            ("Apply this? [Y/n]: ", "n"),
        ],
    );
    assert!(
        session.output.contains(COLLAPSED),
        "{}",
        &session.output[..session.output.len().min(2500)]
    );
    // The sentence that asks does not repeat a path per model.
    let ask = session
        .output
        .lines()
        .find(|l| l.contains("This stores a Kenari key for Junie"))
        .expect("the consent sentence");
    assert!(ask.len() < 400, "{ask}");
}
