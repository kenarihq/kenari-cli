//! TRANSITION (R90). Everything in this file tests a launch plan that hands the harness the
//! Kenari key (`EnvValue::Key`, `KEY_PLACEHOLDER`, `key_slots`) or has no router: what the
//! executor still allows while `ENFORCE_KEY_BOUNDARY` is `false`. Each test runs with the
//! switch off (`Sandbox::run_legacy`). When the switch is deleted, delete this file, the
//! `mod legacy_key;` line in `tests.rs`, `Sandbox::{legacy_host, run_legacy,
//! run_ok_legacy}`, and read `key_boundary.rs`, which holds the same scenarios in their
//! end state.

#![cfg(unix)]

use super::*;

#[cfg(unix)]
#[test]
fn an_explicit_key_value_still_reaches_the_harness() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env
        .insert("KENARI_API_KEY".into(), "kn-ambient123456789".into());
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY] launch=[$KENARI_KEY_0123456789ABCDEF]\" > {}",
        out.display()
    ))
    .env("KENARI_KEY_0123456789ABCDEF", EnvValue::Key);
    assert_eq!(sb.run_ok_legacy(plan, Some("kn-ambient123456789")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "legacy=[] launch=[kn-ambient123456789]\n"
    );
}

// R81: a reference a user wrote to `KENARI_API_KEY` (`${KENARI_API_KEY}`, `{env:..}`,
// `key_env: ..`) must resolve to nothing, so the executor removes the name from the child
// environment whatever the plan did, including a plan that assigns the key to it.
#[cfg(unix)]
#[test]
fn the_legacy_key_name_is_removed_even_when_the_plan_assigns_it() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY] via_value=[$VIA_VALUE] launch=[$KENARI_KEY_0123456789ABCDEF]\" > {}",
        out.display()
    ))
    .env("KENARI_API_KEY", EnvValue::Key)
    .env_lit("KENARI_API_KEY", "kn-literal-copy123456")
    .env("KENARI_KEY_0123456789ABCDEF", EnvValue::Key);
    assert_eq!(sb.run_ok_legacy(plan, Some("kn-ambient123456789")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "legacy=[] via_value=[] launch=[kn-ambient123456789]\n"
    );
}

#[test]
fn a_plan_that_uses_the_router_without_declaring_one_is_refused_before_anything_is_created() {
    let sb = Sandbox::new();
    let with_url = sh("exit 0").env("U", EnvValue::RouterUrl { suffix: "/v1" });
    let with_token = sh("exit 0").env("T", EnvValue::RouterToken);
    // Inside a composite value, in an argument or in the environment.
    let in_env = sh("exit 0").env(
        "H",
        EnvValue::Concat(vec![Part::Lit("a: ".into()), Part::RouterToken]),
    );
    let mut in_arg = sh("exit 0");
    in_arg.args.push(Arg::Concat(vec![
        Part::Lit("base_url=".into()),
        Part::RouterUrl { suffix: "" },
    ]));
    for plan in [with_url, with_token, in_env, in_arg] {
        let (result, diag) = sb.run_legacy(plan, Some("kn-x"));
        let err = result.unwrap_err().to_string();
        assert!(err.contains("does not declare a router"), "{err}");
        assert!(diag.is_empty());
    }
    assert!(!sb.runtime.exists());
}

#[test]
fn a_plan_that_needs_the_key_without_one_asks_for_login() {
    let sb = Sandbox::new();
    let (result, _) = sb.run_legacy(sh("exit 0").env("K", EnvValue::Key), None);
    assert!(matches!(result.unwrap_err(), Error::LoginRequired));
    let (result, _) = sb.run_legacy(
        sh("exit 0").temp(TempId("c"), "c", "{{kenari:api-key}}", 1),
        None,
    );
    assert!(matches!(result.unwrap_err(), Error::LoginRequired));
    assert!(sb.leftovers().is_empty());
}

/// A plan whose temp file or replaced shadow file holds a different number of key
/// placeholders than it declared, with a marker the harness would create. The launch
/// must fail without creating the run directory and without starting anything.
#[cfg(unix)]
fn key_slot_mismatch(plan: LaunchPlan, marker: &Path, sb: &Sandbox, key: Option<&str>) -> String {
    let (result, _) = sb.run_legacy(plan, key);
    let err = result
        .expect_err("a key-slot mismatch must refuse the launch")
        .to_string();
    assert!(!marker.exists(), "the harness started");
    assert!(
        !sb.runtime.exists(),
        "the run directory was created: {:?}",
        sb.leftovers()
    );
    err
}

#[cfg(unix)]
#[test]
fn a_temp_file_with_more_placeholders_than_declared_is_refused_before_the_run_dir_exists() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    // The plan wrote one slot; text copied from a user's file brought a second.
    let plan = sh(&script).temp(
        TempId("cfg"),
        "settings.json",
        "{\"apiKey\":\"{{kenari:api-key}}\",\"name\":\"{{kenari:api-key}}\"}",
        1,
    );
    let err = key_slot_mismatch(plan, &marker, &sb, Some("kn-secret"));
    assert!(err.contains("settings.json"), "{err}");
    assert!(err.contains('1') && err.contains('2'), "{err}");
    assert!(!err.contains("kn-secret"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_temp_file_that_declares_no_slot_refuses_a_placeholder_that_arrived_anyway() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    let plan = sh(&script).temp(
        TempId("cfg"),
        "settings.json",
        "{\"name\":\"{{kenari:api-key}}\"}",
        0,
    );
    // With and without a key: the count is checked before the key is looked at.
    key_slot_mismatch(plan.clone(), &marker, &sb, Some("kn-secret"));
    key_slot_mismatch(plan, &marker, &sb, None);
}

#[cfg(unix)]
#[test]
fn a_temp_file_with_fewer_placeholders_than_declared_is_refused_too() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    let plan = sh(&script).temp(TempId("cfg"), "settings.json", "{}", 1);
    key_slot_mismatch(plan, &marker, &sb, Some("kn-secret"));
}

#[cfg(unix)]
#[test]
fn a_replaced_shadow_file_is_held_to_its_declared_slots_before_the_run_dir_exists() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    let mut plan = sh(&script);
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![ShadowFile {
            rel: "a.json".into(),
            content: ShadowContent::Replace {
                contents: "{{kenari:api-key}} {{kenari:api-key}}".into(),
                key_slots: 1,
            },
        }],
    });
    let err = key_slot_mismatch(plan, &marker, &sb, Some("kn-secret"));
    assert!(err.contains("a.json"), "{err}");
}

#[cfg(unix)]
#[test]
fn declared_slots_are_filled_and_nothing_else() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("seen");
    let plan = sh(&format!("cat \"$CFG\" > {}", out.display()))
        .env("CFG", EnvValue::TempPath(TempId("cfg")))
        .temp(
            TempId("cfg"),
            "c",
            "a={{kenari:api-key}};b={{kenari:api-key}}",
            2,
        );
    assert_eq!(sb.run_ok_legacy(plan, Some("kn-secret")), 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), "a=kn-secret;b=kn-secret");
}

#[cfg(unix)]
#[test]
fn temp_files_are_private_substituted_and_gone_after_exit() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("report");
    let plan = sh(&format!(
        "d=\"$(dirname \"$CFG\")\"; printf '%s\\n%s\\n%s\\n' \"$(cat \"$CFG\")\" \"$(ls -ld \"$CFG\" | cut -c1-10)\" \"$(ls -ld \"$d\" | cut -c1-10)\" > {}",
        out.display()
    ))
    .env("CFG", EnvValue::TempPath(TempId("cfg")))
    .temp(TempId("cfg"), "settings.json", "{\"apiKey\":\"{{kenari:api-key}}\"}", 1);
    assert_eq!(sb.run_ok_legacy(plan, Some("kn-secret")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "{\"apiKey\":\"kn-secret\"}\n-rw-------\ndrwx------\n"
    );
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
    let _ = fs::metadata(&sb.runtime).unwrap().permissions().mode();
}

#[cfg(unix)]
#[test]
fn the_key_stand_in_and_paths_resolve_into_the_env() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "printf '%s\\n' \"$K\" \"$S1\" \"$S2\" \"$T\" \"$H\" > {}",
        out.display()
    ))
    .env("K", EnvValue::Key)
    .env("S1", EnvValue::StandIn)
    .env("S2", EnvValue::StandIn)
    .env("T", EnvValue::TempPath(TempId("cfg")))
    .env("H", EnvValue::ShadowPath(ShadowId("home")))
    .temp(
        TempId("cfg"),
        "cfg.json",
        "{\"key\":\"{{kenari:api-key}}\"}",
        1,
    );
    let mut plan = plan;
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![],
    });
    plan.args.push(Arg::TempPath(TempId("cfg")));
    plan.args.push(Arg::ShadowPath(ShadowId("home")));
    assert_eq!(sb.run_ok_legacy(plan, Some("kn-test-key")), 0);
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "kn-test-key");
    // 48 hex characters after the prefix, never the key, one per launch.
    let hex = lines[1].strip_prefix("kenari-router-").unwrap();
    assert_eq!(hex.len(), 48);
    assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(lines[1], "kn-test-key");
    assert_eq!(lines[1], lines[2], "two uses in one launch agree");
    assert!(
        lines[3].ends_with("/cfg.json") && lines[3].contains(&std::process::id().to_string()),
        "{}",
        lines[3]
    );
    assert!(lines[4].ends_with("/shadow-home"), "{}", lines[4]);
}

#[test]
fn a_plan_that_writes_the_router_address_without_declaring_a_router_is_refused() {
    let sb = Sandbox::new();
    let text = format!("{}/v1", kenari_plan::ROUTER_URL_PLACEHOLDER);
    for plan in [
        sh("exit 0").env_lit("U", text.clone()),
        sh("exit 0").arg(text.clone()),
        sh("exit 0").temp(TempId("c"), "c", text.clone(), 0),
    ] {
        let (result, _) = sb.run_legacy(plan, None);
        let err = result.unwrap_err().to_string();
        assert!(err.contains("does not declare a router"), "{err}");
    }
    assert!(!sb.runtime.exists());
}
