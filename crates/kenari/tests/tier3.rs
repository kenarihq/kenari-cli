//! Tier 3 and the unsupported tools through the real binary and the fake gateway
//! (docs/m5-spec.md D1): the four manual targets (Cursor, JetBrains AI Assistant, Warp, Amp)
//! and the six tools kenari knows by name and cannot route.

mod common;

use common::persist::Rig;
use common::{contains, lacks, stderr, stdout};
use serde_json::Value;

const UNSUPPORTED: [(&str, &str); 8] = [
    ("gemini", "Gemini CLI"),
    ("cursor-cli", "Cursor CLI"),
    ("windsurf", "Windsurf / Devin Desktop"),
    ("roo-code", "Roo Code"),
    ("iflow", "iFlow CLI"),
    ("openhands", "OpenHands CLI"),
    ("auggie", "Auggie CLI"),
    ("kiro-cli", "Kiro CLI"),
];

fn logged_in() -> Rig {
    let rig = Rig::new();
    rig.login();
    rig
}

/// Cursor is on the machine: its data directory exists.
fn with_cursor(rig: &Rig) {
    let dir = common::app_config_dir(&rig.home()).join("Cursor/User");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.json"), "{}").unwrap();
}

/// JetBrains AI Assistant is on the machine: an IDE has run. It calls the endpoint from the
/// machine itself, so the fake gateway on localhost is a gateway it can use (Cursor, Warp and
/// Amp call it from their vendors' servers, and refuse one).
fn with_jetbrains(rig: &Rig) {
    let dir = common::app_config_dir(&rig.home()).join("JetBrains/IntelliJIdea2026.2/options");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ide.general.xml"), "<application/>").unwrap();
}

// ---- the unsupported entries ----

#[test]
fn harnesses_lists_the_unsupported_tools_with_why_and_what_to_use_instead() {
    let rig = logged_in();
    let out = rig.kenari(&["harnesses"]).assert().success();
    let text = stdout(&out);
    for (id, _) in UNSUPPORTED {
        let line = text
            .lines()
            .find(|l| l.starts_with(&format!("{id}: ")))
            .unwrap_or_else(|| panic!("no explanation line for {id} in:\n{text}"));
        assert!(line.contains(" cannot be used with kenari: "), "{line}");
        assert!(line.contains("Use "), "{line}");
        assert!(!line.contains('\n'));
    }
    let table = text
        .lines()
        .find(|l| l.starts_with("gemini "))
        .unwrap_or_else(|| panic!("no table row for gemini in:\n{text}"));
    assert!(table.contains("unsupported"), "{table}");
    // Not "not installed": the row says what it is.
    let json = rig.kenari(&["harnesses", "--json"]).assert().success();
    let rows: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "gemini")
        .unwrap();
    assert_eq!(row["tier"], "unsupported");
    assert!(row["unsupported_reason"].as_str().unwrap().len() > 15);
}

#[test]
fn no_unsupported_tool_can_be_launched_installed_shimmed_or_given_a_key() {
    let rig = logged_in();
    for (id, name) in UNSUPPORTED {
        let commands: Vec<Vec<&str>> = vec![
            vec![id],
            vec!["run", id],
            vec!["run", id, "--dry-run"],
            vec!["trace", id],
            vec!["setup", id],
            vec!["setup", id, "--yes"],
            vec!["setup", id, "--plan"],
            vec!["setup", "--persist", id],
            vec!["shim", "install", id],
            vec!["configure", id],
            vec!["env", "--harness", id],
        ];
        for args in commands {
            let out = rig.kenari(&args).assert().failure();
            let text = stderr(&out);
            assert!(
                text.contains(&format!("{name} cannot be used with kenari: ")),
                "`kenari {}`: {text}",
                args.join(" ")
            );
            assert!(
                text.contains("Use ") && text.contains(" instead"),
                "`kenari {}` suggests nothing: {text}",
                args.join(" ")
            );
        }
        assert!(
            rig.gw.children().is_empty(),
            "{id}: a key was made for an unsupported tool"
        );
        assert_eq!(rig.manifest(), serde_json::json!({}), "{id}");
    }
}

#[test]
fn an_unsupported_tool_is_not_set_up_by_a_plain_setup_even_when_it_is_installed() {
    let rig = logged_in();
    rig.fake_binary("gemini", "0.9.0");
    let out = rig.kenari(&["setup", "--yes"]).assert();
    let text = format!("{}{}", stdout(&out), stderr(&out));
    lacks(&text, "Gemini");
    assert!(rig.gw.children().is_empty());
}

// ---- the manual targets ----

#[test]
fn the_plan_of_a_manual_target_is_its_steps_and_a_key_shown_once_and_makes_nothing() {
    let rig = logged_in();
    with_jetbrains(&rig);
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "jetbrains-ai", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "needs a manual step: JetBrains AI Assistant");
    contains(
        &text,
        "Settings | Tools | AI Assistant | Providers & API keys",
    );
    contains(&text, &format!("{}/v1", rig.gw.url()));
    contains(
        &text,
        "will show a new Kenari key for JetBrains AI Assistant once",
    );
    assert!(!text.contains("will be configured in place"), "{text}");
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert!(rig.gw.children().is_empty());
    assert_eq!(rig.manifest(), serde_json::json!({}));
}

#[test]
fn a_tool_that_calls_kenari_from_its_servers_refuses_a_gateway_they_cannot_reach() {
    let rig = logged_in();
    with_cursor(&rig);
    let out = rig
        .kenari(&["setup", "cursor", "--plan"])
        .assert()
        .failure();
    contains(&stderr(&out), "public https gateway");
    assert!(rig.gw.children().is_empty());
}

#[test]
fn a_plain_setup_prints_the_steps_of_an_installed_manual_target_and_makes_no_key() {
    let rig = logged_in();
    with_cursor(&rig);
    let out = rig.kenari(&["setup", "--yes"]).assert().success();
    let text = stdout(&out);
    contains(&text, "needs a manual step: Cursor");
    contains(&text, "Cursor Settings > Models");
    contains(&text, "run on a terminal: kenari setup cursor");
    assert!(rig.gw.children().is_empty(), "no key without being asked");
}

#[test]
fn a_manual_target_named_without_a_terminal_makes_no_key() {
    let rig = logged_in();
    with_jetbrains(&rig);
    let out = rig
        .kenari(&["setup", "jetbrains-ai", "--yes"])
        .assert()
        .code(1);
    contains(&stderr(&out), "only shows on a terminal");
    assert!(rig.gw.children().is_empty());
    assert_eq!(rig.manifest(), serde_json::json!({}));
}

#[test]
fn a_manual_target_that_is_not_installed_still_gets_its_steps_with_a_note() {
    let rig = logged_in();
    let out = rig
        .kenari(&["setup", "jetbrains-ai", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "needs a manual step: JetBrains AI Assistant");
    contains(&text, "Providers & API keys");
    contains(&text, "was not found on this machine");
}

#[test]
fn kenari_cursor_says_there_is_no_program_to_start() {
    let rig = logged_in();
    with_cursor(&rig);
    for args in [vec!["cursor"], vec!["run", "cursor"]] {
        let out = rig.kenari(&args).assert().failure();
        let text = stderr(&out);
        contains(&text, "Cursor is not a program kenari can start");
        contains(&text, "kenari setup cursor");
    }
}

#[test]
fn a_manual_target_cannot_be_shimmed_or_configured() {
    let rig = logged_in();
    for id in ["cursor", "jetbrains-ai", "warp", "amp", "zcode"] {
        rig.kenari(&["shim", "install", id]).assert().failure();
        rig.kenari(&["env", "--harness", id]).assert().failure();
    }
    assert!(rig.gw.children().is_empty());
}

#[test]
fn doctor_says_it_cannot_see_inside_a_manual_target_that_is_installed() {
    let rig = logged_in();
    with_cursor(&rig);
    let out = rig.kenari(&["doctor"]).assert();
    let text = stdout(&out);
    contains(&text, "manual:cursor");
    contains(&text, "Cursor is installed. kenari cannot see inside it");
    // And it does not warn about a version it never could read for an app it cannot run.
    let json = rig.kenari(&["doctor", "--json"]).assert();
    let doc: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let check = doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "manual:cursor")
        .expect("a manual:cursor check");
    assert_eq!(check["status"], "ok");
}

#[test]
fn status_does_not_count_a_tool_it_cannot_route_among_the_installed() {
    let rig = logged_in();
    rig.fake_binary("gemini", "0.9.0");
    let out = rig.kenari(&["status"]).assert().success();
    let text = stdout(&out);
    contains(&text, "supported, none installed");
    lacks(&text, "gemini");
    let harnesses = rig.kenari(&["harnesses"]).assert().success();
    contains(&stdout(&harnesses), "installed, unsupported");
}

#[cfg(unix)]
mod on_a_terminal {
    use super::*;
    use crate::common::pty;

    const APPLY: &str = "Apply this? [Y/n]: ";

    #[test]
    fn setup_makes_a_key_for_the_tool_shows_it_once_and_remove_revokes_it() {
        let rig = logged_in();
        with_jetbrains(&rig);
        let before = rig.snapshot();
        let session = pty::run(rig.std_command(&["setup", "jetbrains-ai"]), &[(APPLY, "y")]);
        assert!(session.status.success(), "{}", session.output);

        let children = rig.gw.children();
        assert_eq!(children.len(), 1, "{}", session.output);
        let child = &children[0];
        assert_eq!(
            child.label,
            "kenari-cli \u{b7} jetbrains-ai \u{b7} testhost"
        );
        assert!(child.active);
        // Shown once, on the terminal, with where to paste it.
        assert_eq!(
            session.output.matches(&child.key).count(),
            1,
            "{}",
            session.output
        );
        contains(
            &session.output,
            "Paste this key for JetBrains AI Assistant into:",
        );
        contains(&session.output, "OpenAI-compatible > API Key");
        // Written nowhere: not into Cursor's files, not into the manifest.
        assert!(before.diff(&rig.snapshot()).is_empty());
        assert!(rig
            .files_holding(&child.key)
            .iter()
            .all(|p| !p.starts_with(rig.home())));
        let record = &rig.manifest()["harnesses"]["jetbrains-ai"];
        assert_eq!(record["placement"], "paste");
        assert_eq!(record["key_kind"], "child");
        assert!(!rig.manifest().to_string().contains(&child.key));

        // Doctor says what is still the person's to do in a line, not the whole guide again.
        let doctor = rig.kenari(&["doctor"]).assert();
        let line = stdout(&doctor)
            .lines()
            .find(|l| l.contains("target:jetbrains-ai"))
            .expect("a target line")
            .to_string();
        contains(&line, "steps are still yours to do");
        contains(&line, "kenari setup jetbrains-ai --plan");
        assert!(line.len() < 220, "{line}");

        // Remove: the child is revoked and kenari forgets the target.
        let out = rig.kenari(&["remove", "jetbrains-ai"]).assert().success();
        contains(&stdout(&out), "JetBrains AI Assistant");
        assert!(rig.gw.children().iter().all(|c| !c.active));
        assert!(rig.manifest()["harnesses"].get("jetbrains-ai").is_none());
        assert!(rig.files_holding(&child.key).is_empty());
    }

    #[test]
    fn a_dashboard_key_cannot_make_one_and_nothing_is_stored() {
        let rig = Rig::with_dashboard_key();
        rig.login();
        with_jetbrains(&rig);
        let session = pty::run(rig.std_command(&["setup", "jetbrains-ai"]), &[(APPLY, "y")]);
        assert!(!session.status.success(), "{}", session.output);
        contains(&session.output, "kenari login");
        assert!(rig.gw.children().is_empty());
        assert_eq!(rig.manifest(), serde_json::json!({}));
    }

    #[test]
    fn sync_of_a_manual_target_changes_nothing_and_makes_no_second_key() {
        let rig = logged_in();
        with_jetbrains(&rig);
        let session = pty::run(rig.std_command(&["setup", "jetbrains-ai"]), &[(APPLY, "y")]);
        assert!(session.status.success(), "{}", session.output);
        let before = rig.snapshot();
        let out = rig.kenari(&["sync", "jetbrains-ai"]).assert().success();
        assert_eq!(rig.gw.children().len(), 1, "{}", stdout(&out));
        assert!(rig.gw.children()[0].active);
        assert!(before.diff(&rig.snapshot()).is_empty());
        // The key is on the terminal of the setup and nowhere a pipe could have it.
        let child = rig.gw.children().remove(0);
        lacks(&stdout(&out), &child.key);
        lacks(&stderr(&out), &child.key);
    }
}
