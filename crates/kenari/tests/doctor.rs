//! `kenari doctor` through the real binary against the fake gateway (docs/m4-spec.md D4):
//! every check is a line with ok, warn or fail, the exit code is non-zero on any fail, and
//! nothing it prints is a key.

mod common;

use common::persist::{Rig, LOGIN};
use common::{contains, lacks, stderr, stdout};
use serde_json::Value;

const SETTINGS: &str = ".config/fake-literal/settings.jsonc";

fn rig_with_setup() -> Rig {
    let rig = Rig::new();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig
}

fn json(rig: &Rig, args: &[&str]) -> (i32, Value) {
    let mut argv = vec!["doctor", "--json"];
    argv.extend_from_slice(args);
    let out = rig.kenari(&argv).output().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not json ({e}): {}", String::from_utf8_lossy(&out.stdout)));
    (out.status.code().unwrap(), value)
}

fn check<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no check {id} in {report}"))
}

fn status_of(report: &Value, id: &str) -> String {
    check(report, id)["status"].as_str().unwrap().to_string()
}

#[test]
fn a_healthy_machine_prints_a_line_per_check_and_exits_zero() {
    let rig = rig_with_setup();
    let out = rig.kenari(&["doctor"]).assert().success();
    let text = stdout(&out);
    for line in [
        "login",
        "gateway",
        "catalog",
        "router",
        "keychain",
        "fake-literal",
    ] {
        contains(&text, line);
    }
    contains(&text, "ok ");
    assert!(!text.lines().any(|l| l.starts_with("fail")), "{text}");
    lacks(&text, LOGIN);
    lacks(&text, &rig.gw.children()[0].key);
}

#[test]
fn json_output_is_one_object_with_the_checks_and_a_count_and_never_a_key() {
    let rig = rig_with_setup();
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 0);
    assert_eq!(report["ok"], true);
    assert!(report["counts"]["ok"].as_u64().unwrap() >= 5);
    assert_eq!(report["counts"]["fail"], 0);
    for c in report["checks"].as_array().unwrap() {
        assert!(
            ["ok", "warn", "fail"].contains(&c["status"].as_str().unwrap()),
            "{c}"
        );
        assert!(c["summary"].as_str().is_some_and(|s| !s.is_empty()), "{c}");
    }
    let raw = report.to_string();
    lacks(&raw, LOGIN);
    lacks(&raw, &rig.gw.children()[0].key);
}

// The switch every test run sets (common/persist.rs): with the file store not forced,
// doctor asks for the keychain, and gets the answer of a machine that has none rather than
// opening the real one. On Linux CI there is none anyway; on a Mac or a Windows PC this is
// what keeps the suite out of the account's keychain.
#[test]
fn with_the_test_switch_the_keychain_is_never_opened() {
    let mut rig = Rig::new();
    rig.login();
    rig.extra_env
        .push(("KENARI_CREDENTIAL_STORE".into(), String::new()));
    let (_, report) = json(&rig, &[]);
    assert_eq!(status_of(&report, "keychain"), "warn", "{report}");
}

#[test]
fn not_logged_in_fails_and_says_how_to_log_in() {
    let rig = Rig::new();
    let out = rig.kenari(&["doctor"]).assert().code(1);
    let text = stdout(&out);
    contains(&text, "not logged in");
    contains(&text, "kenari login");
}

#[test]
fn a_key_the_gateway_rejects_fails_the_login_check() {
    let rig = Rig::new();
    rig.login();
    rig.gw.revoke_login_key(LOGIN);
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 1);
    assert_eq!(status_of(&report, "login"), "fail");
    contains(
        check(&report, "login")["summary"].as_str().unwrap(),
        "rejected",
    );
    assert_eq!(report["ok"], false);
}

#[test]
fn an_unreachable_gateway_fails_the_gateway_check_and_only_warns_about_the_key() {
    let mut rig = Rig::new();
    rig.login();
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 1);
    assert_eq!(status_of(&report, "gateway"), "fail");
    // It cannot tell whether the key is valid: not the same as invalid.
    assert_eq!(status_of(&report, "login"), "warn");
}

#[test]
fn the_protocols_are_tried_only_with_probe_and_with_a_free_model() {
    let rig = Rig::new();
    rig.login();
    let before = rig.gw.requests().len();
    json(&rig, &[]);
    let paths = |rig: &Rig| -> Vec<String> {
        rig.gw
            .requests()
            .into_iter()
            .skip(before)
            .map(|r| r.path)
            .collect()
    };
    assert!(
        !paths(&rig)
            .iter()
            .any(|p| p.starts_with("/v1/chat") || p == "/v1/responses" || p == "/v1/messages"),
        "{:?}",
        paths(&rig)
    );

    let (code, report) = json(&rig, &["--probe"]);
    assert_eq!(code, 0, "{report}");
    // The fixture has free models for chat and responses only: the third protocol is not
    // tried (a probe never spends credit) and the line says why.
    for protocol in ["openai-chat", "openai-responses"] {
        assert_eq!(
            status_of(&report, &format!("protocol:{protocol}")),
            "ok",
            "{report}"
        );
    }
    let messages = check(&report, "protocol:anthropic-messages");
    assert_eq!(messages["status"], "warn");
    contains(messages["summary"].as_str().unwrap(), "no free model");
    let sent: Vec<_> = rig
        .gw
        .requests()
        .into_iter()
        .filter(|r| {
            ["/v1/chat/completions", "/v1/responses", "/v1/messages"].contains(&r.path.as_str())
        })
        .collect();
    assert_eq!(sent.len(), 2, "{sent:?}");
    for r in sent {
        let body = r.body_json.to_string();
        contains(&body, ":free");
    }
}

#[test]
fn a_target_that_is_intact_has_a_live_key_and_is_reported_so() {
    let rig = rig_with_setup();
    let (_, report) = json(&rig, &[]);
    assert_eq!(status_of(&report, "target:fake-literal"), "ok");
    assert_eq!(status_of(&report, "key:fake-literal"), "ok");
    assert_eq!(status_of(&report, "pending-revoke"), "ok");
}

#[test]
fn an_edit_inside_kenaris_keys_is_a_drift_with_what_to_do_and_an_edit_outside_is_fine() {
    let rig = rig_with_setup();
    let path = rig.at(SETTINGS);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("solarized", "gruvbox")).unwrap();
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 0);
    assert_eq!(status_of(&report, "target:fake-literal"), "ok");

    std::fs::write(
        &path,
        text.replace("\"name\": \"Kenari\"", "\"name\": \"Mine\""),
    )
    .unwrap();
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 0, "a drift is a warning");
    let c = check(&report, "target:fake-literal");
    assert_eq!(c["status"], "warn");
    contains(c["summary"].as_str().unwrap(), "/providers/kenari");
    contains(c["advice"].as_str().unwrap(), "kenari sync --force");
    contains(c["advice"].as_str().unwrap(), "kenari remove");
}

#[test]
fn a_file_kenari_wrote_that_is_gone_fails_the_check() {
    let rig = rig_with_setup();
    std::fs::remove_file(rig.at(SETTINGS)).unwrap();
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 1);
    assert_eq!(status_of(&report, "target:fake-literal"), "fail");
    contains(
        check(&report, "target:fake-literal")["advice"]
            .as_str()
            .unwrap(),
        "kenari setup fake-literal",
    );
}

#[test]
fn a_child_revoked_on_the_server_fails_and_points_to_sync() {
    let rig = rig_with_setup();
    let child = rig.gw.children().remove(0);
    rig.gw.revoke_child(&child.id);
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 1);
    let c = check(&report, "key:fake-literal");
    assert_eq!(c["status"], "fail");
    contains(c["advice"].as_str().unwrap(), "kenari sync fake-literal");
}

#[test]
fn a_child_of_an_earlier_login_warns() {
    let rig = rig_with_setup();
    rig.login_with(common::persist::OTHER_LOGIN);
    let (_, report) = json(&rig, &[]);
    let c = check(&report, "key:fake-literal");
    assert_eq!(c["status"], "warn");
    contains(c["summary"].as_str().unwrap(), "earlier login");
    contains(c["advice"].as_str().unwrap(), "kenari sync");
}

#[test]
fn a_target_holding_the_login_key_is_flagged_every_time() {
    let rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig.kenari(&["setup", "fake-literal", "--use-login-key", "--yes"])
        .assert()
        .success();
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 0);
    let c = check(&report, "key:fake-literal");
    assert_eq!(c["status"], "warn");
    contains(c["summary"].as_str().unwrap(), "login key");
}

#[test]
fn pending_revokes_are_listed_with_what_they_wait_for() {
    let mut rig = rig_with_setup();
    rig.extra_env
        .push(("KENARI_BASE_URL".into(), "http://127.0.0.1:9".into()));
    rig.kenari(&["remove", "fake-literal"]).assert().success();
    let (_, report) = json(&rig, &[]);
    let c = check(&report, "pending-revoke");
    assert_eq!(c["status"], "warn");
    contains(c["summary"].as_str().unwrap(), "fake-literal");
}

#[test]
fn a_harness_version_outside_the_tested_range_warns_and_names_the_range() {
    let rig = rig_with_setup();
    rig.install_app("fake-literal", "3.1.0");
    let (code, report) = json(&rig, &[]);
    assert_eq!(code, 0);
    let c = check(&report, "version:fake-literal");
    assert_eq!(c["status"], "warn");
    contains(c["summary"].as_str().unwrap(), "3.1.0");
    contains(c["summary"].as_str().unwrap(), "<1.3.0");
}

#[test]
fn naming_a_harness_limits_the_per_harness_checks_to_it() {
    let rig = rig_with_setup();
    rig.use_fixture("fake-env", "existing");
    rig.kenari(&["setup", "fake-env", "--yes"])
        .assert()
        .success();
    let (_, report) = json(&rig, &["fake-env"]);
    let ids: Vec<&str> = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"target:fake-env"), "{ids:?}");
    assert!(!ids.contains(&"target:fake-literal"), "{ids:?}");
    assert!(ids.contains(&"gateway"));
    let out = rig.kenari(&["doctor", "nonsense"]).assert().code(1);
    contains(&stderr(&out), "unknown command or harness `nonsense`");
}

#[cfg(unix)]
mod shims {
    use super::*;

    fn rig_with_opencode() -> Rig {
        let rig = Rig::new();
        rig.login();
        rig.fake_script("opencode", "1.18.35", "echo real-opencode \"$@\"");
        rig
    }

    #[test]
    fn a_shim_that_is_not_on_path_warns_with_the_line_to_add() {
        let rig = rig_with_opencode();
        rig.kenari(&["shim", "install", "opencode"])
            .assert()
            .success();
        let (code, report) = json(&rig, &[]);
        assert_eq!(code, 0);
        let c = check(&report, "shim:opencode");
        assert_eq!(c["status"], "warn");
        contains(c["advice"].as_str().unwrap(), "export PATH=");
    }

    #[test]
    fn a_shim_ahead_of_the_real_program_is_ok_and_one_behind_it_warns() {
        let mut rig = rig_with_opencode();
        rig.kenari(&["shim", "install", "opencode"])
            .assert()
            .success();
        let shims = rig.kenari_home().join("bin");
        let bin = rig.bin();
        rig.extra_env.push((
            "PATH".into(),
            format!("{}:{}", shims.display(), bin.display()),
        ));
        let (_, report) = json(&rig, &[]);
        assert_eq!(status_of(&report, "shim:opencode"), "ok");

        rig.extra_env.pop();
        rig.extra_env.push((
            "PATH".into(),
            format!("{}:{}", bin.display(), shims.display()),
        ));
        let (_, report) = json(&rig, &[]);
        let c = check(&report, "shim:opencode");
        assert_eq!(c["status"], "warn");
        contains(c["summary"].as_str().unwrap(), "before the shim");
    }

    #[test]
    fn a_shim_file_that_was_deleted_fails_the_check() {
        let rig = rig_with_opencode();
        rig.kenari(&["shim", "install", "opencode"])
            .assert()
            .success();
        std::fs::remove_file(rig.kenari_home().join("bin/opencode")).unwrap();
        let (code, report) = json(&rig, &[]);
        assert_eq!(code, 1);
        assert_eq!(status_of(&report, "shim:opencode"), "fail");
    }
}
