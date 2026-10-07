//! The port of Qwen Code's workspace trust. `cases.json` was recorded from the real
//! function of the 0.25.0 release (`isWorkspaceTrusted` in the bundled `chunk-WCWHQ4LL.js`,
//! run by `docs/smoke/spy/qwen-trust-cases.mjs` over a real directory tree with links);
//! the rest are the rules one at a time.

use std::path::Path;

use super::*;
use crate::testkit::FakeProbe;

const HOME: &str = "/home/u/.qwen";

fn probe() -> FakeProbe {
    FakeProbe::new()
}

fn on() -> &'static str {
    r#"{"security": {"folderTrust": {"enabled": true}}}"#
}

fn run(p: &FakeProbe, cwd: &str) -> Decision {
    decide(p, Path::new(HOME), Path::new(cwd))
}

fn trusted(p: &FakeProbe, cwd: &str) -> bool {
    run(p, cwd).trusted
}

#[test]
fn every_case_recorded_from_the_real_function_agrees() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("cases.json")).unwrap();
    assert!(cases.len() >= 200);
    let mut trusted_count = 0;
    for case in &cases {
        let mut p = probe();
        if case["enabled"] == json!(true) {
            p = p.with_file("/home/u/.qwen/settings.json", on());
        }
        p = p.with_file(
            "/home/u/.qwen/trustedFolders.json",
            &case["rules"].to_string(),
        );
        for (link, target) in case["links"].as_object().unwrap() {
            p = p.with_link(link, target.as_str().unwrap());
        }
        let cwd = case["cwd"].as_str().unwrap();
        p.cwd = Some(cwd.into());
        let expect = case["expect"].as_bool().unwrap();
        trusted_count += usize::from(expect);
        let got = trusted(&p, cwd);
        assert_eq!(got, expect, "Qwen says {expect} for {case}");
    }
    // Both answers are well represented, so the table is not testing a constant.
    assert!(trusted_count > 40 && trusted_count < cases.len() - 40);
}

#[test]
fn folder_trust_is_off_by_default_and_everything_is_trusted() {
    let d = run(&probe(), "/work/proj");
    assert!(d.trusted && !d.native_enabled && !d.user_enabled);
}

#[test]
fn with_folder_trust_on_a_folder_no_rule_covers_is_not_trusted() {
    let p = probe().with_file("/home/u/.qwen/settings.json", on());
    let d = run(&p, "/work/proj");
    assert!(!d.trusted && d.native_enabled && d.user_enabled, "{d:?}");
    assert!(d.why.contains("trustedFolders.json"), "{}", d.why);
}

#[test]
fn the_three_levels_and_the_deepest_rule_win() {
    let rules = |text: &str| {
        probe()
            .with_file("/home/u/.qwen/settings.json", on())
            .with_file("/home/u/.qwen/trustedFolders.json", text)
    };
    assert!(trusted(
        &rules(r#"{"/work/proj": "TRUST_FOLDER"}"#),
        "/work/proj/src"
    ));
    assert!(trusted(
        &rules(r#"{"/work/proj": "TRUST_PARENT"}"#),
        "/work/other"
    ));
    assert!(!trusted(
        &rules(r#"{"/work/proj": "DO_NOT_TRUST"}"#),
        "/work/proj"
    ));
    // The prefix of a name is not its parent directory.
    assert!(!trusted(
        &rules(r#"{"/work/pro": "TRUST_FOLDER"}"#),
        "/work/proj"
    ));
    assert!(!trusted(
        &rules(r#"{"/work": "TRUST_FOLDER", "/work/proj": "DO_NOT_TRUST"}"#),
        "/work/proj/x"
    ));
    assert!(trusted(
        &rules(r#"{"/work": "DO_NOT_TRUST", "/work/proj": "TRUST_FOLDER"}"#),
        "/work/proj/x"
    ));
    // Equal depth: untrusted wins whatever the order.
    assert!(!trusted(
        &rules(r#"{"/work/proj": "TRUST_FOLDER", "/work/proj/": "DO_NOT_TRUST"}"#),
        "/work/proj"
    ));
    assert!(!trusted(
        &rules(r#"{"/work/proj/": "DO_NOT_TRUST", "/work/proj": "TRUST_FOLDER"}"#),
        "/work/proj"
    ));
}

#[test]
fn a_rule_covers_a_folder_by_its_real_path_as_well() {
    let p = probe()
        .with_file("/home/u/.qwen/settings.json", on())
        .with_file(
            "/home/u/.qwen/trustedFolders.json",
            r#"{"/real/proj": "DO_NOT_TRUST", "/link": "TRUST_FOLDER"}"#,
        )
        .with_link("/link", "/real");
    // /link/proj is trusted by the /link rule at depth 1, and is /real/proj, which the
    // deeper not-trusted rule covers.
    assert!(!trusted(&p, "/link/proj"));
}

#[test]
fn the_trust_file_is_json_with_comments_and_trailing_commas_and_a_bom() {
    let p = probe()
        .with_file("/home/u/.qwen/settings.json", on())
        .with_file(
            "/home/u/.qwen/trustedFolders.json",
            "\u{feff}{ // mine\n \"/work/proj\": \"TRUST_FOLDER\", /* x */\n}",
        );
    assert!(trusted(&p, "/work/proj"));
}

#[test]
fn a_trust_file_that_cannot_be_read_is_not_trusted() {
    for bad in ["{ nope", "[]", "\"x\"", ""] {
        let p = probe()
            .with_file("/home/u/.qwen/settings.json", on())
            .with_file("/home/u/.qwen/trustedFolders.json", bad);
        let d = run(&p, "/work/proj");
        assert!(
            !d.trusted && d.why.contains("could not be read"),
            "{bad}: {d:?}"
        );
    }
}

#[test]
fn a_settings_file_that_cannot_be_read_is_not_trusted_because_the_switch_is_unknown() {
    for (path, other) in [
        ("/home/u/.qwen/settings.json", "{ nope"),
        ("/etc/qwen-code/settings.json", "[]"),
        ("/etc/qwen-code/system-defaults.json", "{ nope"),
    ] {
        let p = probe().with_file(path, other);
        let d = run(&p, "/work/proj");
        assert!(
            !d.trusted && d.why.contains("could not be read"),
            "{path}: {d:?}"
        );
    }
}

#[test]
fn the_system_layers_count_and_the_system_file_has_the_last_word() {
    let off = r#"{"security": {"folderTrust": {"enabled": false}}}"#;
    // An administrator turns it on.
    let p = probe().with_file("/etc/qwen-code/settings.json", on());
    let d = run(&p, "/work/proj");
    assert!(!d.trusted && d.native_enabled && !d.user_enabled, "{d:?}");
    // System defaults too.
    let p = probe().with_file("/etc/qwen-code/system-defaults.json", on());
    assert!(!trusted(&p, "/work/proj"));
    // The user turns it on and the administrator's file turns it off: off.
    let p = probe()
        .with_file("/home/u/.qwen/settings.json", on())
        .with_file("/etc/qwen-code/settings.json", off);
    let d = run(&p, "/work/proj");
    assert!(d.trusted && !d.native_enabled && d.user_enabled, "{d:?}");
    // The administrator's default is overruled by the user.
    let p = probe()
        .with_file("/etc/qwen-code/system-defaults.json", on())
        .with_file("/home/u/.qwen/settings.json", off);
    assert!(trusted(&p, "/work/proj"));
}

#[test]
fn the_environment_moves_the_files_qwen_reads() {
    let p = probe()
        .with_env("QWEN_CODE_SYSTEM_SETTINGS_PATH", "/srv/q/sys.json")
        .with_file("/srv/q/sys.json", on());
    assert!(!trusted(&p, "/work/proj"));
    // The defaults file sits next to the system file.
    let p = probe()
        .with_env("QWEN_CODE_SYSTEM_SETTINGS_PATH", "/srv/q/sys.json")
        .with_file("/srv/q/system-defaults.json", on());
    assert!(!trusted(&p, "/work/proj"));
    let p = probe()
        .with_env("QWEN_CODE_SYSTEM_DEFAULTS_PATH", "/srv/d.json")
        .with_file("/srv/d.json", on());
    assert!(!trusted(&p, "/work/proj"));
    let p = probe()
        .with_file("/home/u/.qwen/settings.json", on())
        .with_env("QWEN_CODE_TRUSTED_FOLDERS_PATH", "/srv/t.json")
        .with_file("/srv/t.json", r#"{"/work/proj": "TRUST_FOLDER"}"#)
        .with_file(
            "/home/u/.qwen/trustedFolders.json",
            r#"{"/work/proj": "DO_NOT_TRUST"}"#,
        );
    assert!(trusted(&p, "/work/proj"));
}

#[test]
fn folder_trust_is_a_javascript_truthiness_test() {
    for (value, expect_on) in [
        ("true", true),
        ("1", true),
        ("\"false\"", true),
        ("{}", true),
        ("false", false),
        ("0", false),
        ("\"\"", false),
        ("null", false),
    ] {
        let p = probe().with_file(
            "/home/u/.qwen/settings.json",
            &format!(r#"{{"security": {{"folderTrust": {{"enabled": {value}}}}}}}"#),
        );
        assert_eq!(run(&p, "/work/proj").native_enabled, expect_on, "{value}");
    }
}

#[test]
fn a_session_that_may_be_connected_to_an_ide_is_undecidable_only_when_trust_is_on() {
    let ide = |p: FakeProbe| p.with_env("QWEN_CODE_IDE_SERVER_PORT", "3000");
    let rules = r#"{"/work/proj": "TRUST_FOLDER"}"#;
    let p = ide(probe())
        .with_file("/home/u/.qwen/settings.json", on())
        .with_file("/home/u/.qwen/trustedFolders.json", rules);
    let d = run(&p, "/work/proj");
    assert!(!d.trusted && d.why.contains("IDE"), "{d:?}");
    // Folder trust off is decided before the IDE is asked.
    assert!(trusted(&ide(probe()), "/work/proj"));
}

#[test]
fn qwen_homes_trust_file_is_the_one_read() {
    let p = probe().with_file("/srv/qh/settings.json", on()).with_file(
        "/srv/qh/trustedFolders.json",
        r#"{"/work/proj": "TRUST_FOLDER"}"#,
    );
    assert!(decide(&p, Path::new("/srv/qh"), Path::new("/work/proj")).trusted);
}

#[test]
fn the_old_flat_folder_trust_switch_is_not_guessed_at() {
    let p = probe().with_file("/home/u/.qwen/settings.json", r#"{"folderTrust": true}"#);
    let d = run(&p, "/work/proj");
    assert!(!d.trusted && d.why.contains("old flat"), "{d:?}");
}

#[test]
fn a_decision_survives_the_trip_through_detection_extra() {
    let d = run(
        &probe().with_file("/home/u/.qwen/settings.json", on()),
        "/work/proj",
    );
    let extra = json!({ "workspace_trust": d.to_json() });
    assert_eq!(Decision::from_json(&extra), d);
    // No decision is untrusted.
    let none = Decision::from_json(&json!({}));
    assert!(!none.trusted);
    assert!(!Decision::from_json(&json!({"workspace_trust": "yes"})).trusted);
}

#[test]
fn paths_are_resolved_the_way_node_resolves_them() {
    let linux = |raw: &str| absolute(Os::Linux, raw, "/a/b");
    assert_eq!(linux("/x/y/").parts, ["x", "y"]);
    assert_eq!(linux("c/./d/../e").parts, ["a", "b", "c", "e"]);
    assert_eq!(linux("../../..").parts, Vec::<String>::new());
    assert_eq!(dirname(Os::Linux, "/a/b"), "/a");
    assert_eq!(dirname(Os::Linux, "/a/b/"), "/a");
    assert_eq!(dirname(Os::Linux, "/a"), "/");
    assert_eq!(dirname(Os::Linux, "a"), ".");
    assert_eq!(dirname(Os::Linux, "a/b/.."), "a/b");
    // Windows: drive letters and separators are one spelling, without case.
    let win = |raw: &str| absolute(Os::Windows, raw, "C:\\Work");
    assert_eq!(win("c:/Users/Me/"), win("C:\\users\\me"));
    assert_eq!(win("proj").parts, ["work", "proj"]);
    assert_eq!(win("\\x").root, "c:\\");
    assert_eq!(dirname(Os::Windows, "C:\\a\\b"), "C:\\a");
    assert_eq!(dirname(Os::Windows, "C:\\a"), "C:\\");
}

#[test]
fn a_rule_on_windows_covers_the_folder_whatever_the_case_or_separator() {
    let mut p = probe()
        .with_file("C:\\Users\\Me\\.qwen\\settings.json", on())
        .with_file(
            "C:\\Users\\Me\\.qwen\\trustedFolders.json",
            r#"{"c:/work/PROJ": "TRUST_FOLDER"}"#,
        );
    p.home = "C:\\Users\\Me".into();
    let _ = &p;
    // FakeProbe reports Linux; Windows semantics are exercised through `evaluate`.
    let mut rules = serde_json::Map::new();
    rules.insert("c:/work/PROJ".into(), json!("TRUST_FOLDER"));
    assert_eq!(
        evaluate(&p, Os::Windows, &rules, "C:\\Work\\proj\\src"),
        Some(true)
    );
    assert_eq!(evaluate(&p, Os::Windows, &rules, "D:\\Work\\proj"), None);
}
