//! M5-10: a support bundle is read-only. Building it gathers doctor's checks with no retry of
//! a pending revoke, no revoke and no other change on the server, and with the short timeouts
//! `status` uses, so a person whose gateway is down gets the file in seconds.

#![cfg(target_os = "linux")]

mod common;

use std::time::{Duration, Instant};

use assert_cmd::Command;
use common::persist::Rig;
use common::silent_server;

/// A rig with a persistent setup, then `remove` while the gateway is out of reach, so one
/// revoke is pending on a login that could finish it.
fn rig_with_a_pending_revoke() -> Rig {
    let rig = Rig::new();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let mut away = rig.std_command(&["remove", "fake-literal"]);
    away.env("KENARI_BASE_URL", "http://127.0.0.1:9");
    Command::from_std(away).assert().success();
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(rig.kenari_home().join("state/manifest.json")).expect("a manifest"),
    )
    .unwrap();
    assert_eq!(
        manifest["pending_revoke"].as_array().map(Vec::len),
        Some(1),
        "{manifest}"
    );
    rig
}

#[test]
fn a_bundle_does_not_retry_a_pending_revoke_or_change_anything_on_the_server() {
    let rig = rig_with_a_pending_revoke();
    let before = rig.gw.requests().len();
    let children = rig.gw.children().len();
    let bundle = rig.dir.path().join("b.tar.gz");
    rig.kenari(&["trace", "--bundle", "--out", bundle.to_str().unwrap()])
        .assert()
        .success();
    // The bundle reports the pending revoke, it does not finish it.
    let doctor = std::process::Command::new("tar")
        .arg("-xzOf")
        .arg(&bundle)
        .arg("kenari-support/doctor.json")
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&doctor.stdout).contains("pending-revoke"),
        "{}",
        String::from_utf8_lossy(&doctor.stdout)
    );
    let after = rig.gw.requests();
    for r in &after[before..] {
        assert_eq!(r.method, "GET", "the bundle made a {} {}", r.method, r.path);
    }
    assert_eq!(rig.gw.children().len(), children, "a child key was revoked");
    // The retry is still waiting for a command that may make it.
    let mut doctor = rig.std_command(&["doctor", "--json"]);
    doctor.env("KENARI_BASE_URL", rig.gw.url());
    let report = Command::from_std(doctor).output().unwrap();
    assert!(String::from_utf8_lossy(&report.stdout).contains("pending-revoke"));
}

#[test]
fn a_bundle_of_an_unreachable_gateway_is_written_in_seconds_not_half_a_minute() {
    let rig = Rig::new();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    let bundle = rig.dir.path().join("b.tar.gz");
    let mut cmd = rig.std_command(&["trace", "--bundle", "--out", bundle.to_str().unwrap()]);
    cmd.env("KENARI_BASE_URL", silent_server());
    let started = Instant::now();
    Command::from_std(cmd).assert().success();
    let took = started.elapsed();
    assert!(bundle.exists());
    assert!(
        took < Duration::from_secs(15),
        "the bundle took {took:?}: doctor's default timeouts (5 s to connect, 10 s in all, per call) were used"
    );
}
