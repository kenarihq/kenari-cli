//! R39 (docs/m2-review-fixes.md): the router honours `KENARI_ALLOW_HTTP=1` for a
//! non-loopback `http://` Kenari base with the same rule as `Gateway::parse`, and
//! without it the error names the flag.
//!
//! The variable is process-global and `std::env::set_var` is `unsafe` (and the
//! workspace forbids `unsafe`), so each case runs this test binary again as a child
//! with the environment it wants. The `child_*` tests are ignored: only the parent
//! cases start them.

mod common;

use std::process::Command;

use common::*;

const REMOTE_HTTP: &str = "http://kenari.example.test";

/// Run the ignored child test `name` with `KENARI_ALLOW_HTTP` set to `flag` (or unset)
/// and return its stdout.
fn run_child(name: &str, flag: Option<&str>) -> String {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            name,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_remove("KENARI_ALLOW_HTTP");
    if let Some(flag) = flag {
        command.env("KENARI_ALLOW_HTTP", flag);
    }
    let output = command.output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn result_line(stdout: &str) -> &str {
    // The harness prints "test <name> ... " in front of the child's first line.
    stdout
        .lines()
        .find_map(|line| line.find("RESULT ").map(|at| &line[at..]))
        .unwrap_or_else(|| panic!("the child printed no result: {stdout}"))
}

#[test]
#[ignore = "run by the parent cases below"]
fn child_start_with_a_remote_http_kenari_base() {
    match Setup::new("http://127.0.0.1:9", REMOTE_HTTP).try_start() {
        Ok(_) => println!("RESULT ok"),
        Err(error) => println!("RESULT err {error}"),
    }
}

#[test]
#[ignore = "run by the parent cases below"]
fn child_start_with_a_remote_http_native_base_and_loopback_kenari() {
    match Setup::new(REMOTE_HTTP, "http://127.0.0.1:9").try_start() {
        Ok(_) => println!("RESULT ok"),
        Err(error) => println!("RESULT err {error}"),
    }
}

#[test]
fn r39_a_remote_http_kenari_base_starts_with_the_flag_set_to_one() {
    let out = run_child("child_start_with_a_remote_http_kenari_base", Some("1"));
    assert_eq!(result_line(&out), "RESULT ok", "{out}");
}

#[test]
fn r39_without_the_flag_the_error_names_it() {
    // Unset, and the values Gateway::parse's caller does not accept as "1".
    for flag in [None, Some(""), Some("0"), Some("true")] {
        let out = run_child("child_start_with_a_remote_http_kenari_base", flag);
        let line = result_line(&out);
        assert!(line.starts_with("RESULT err"), "{flag:?}: {out}");
        assert!(line.contains("KENARI_ALLOW_HTTP=1"), "{flag:?}: {line}");
        assert!(line.contains("unencrypted"), "{flag:?}: {line}");
    }
}

#[test]
fn r39_the_flag_changes_nothing_for_the_native_side_or_for_loopback() {
    for flag in [None, Some("1")] {
        let out = run_child(
            "child_start_with_a_remote_http_native_base_and_loopback_kenari",
            flag,
        );
        assert_eq!(result_line(&out), "RESULT ok", "{flag:?}: {out}");
    }
}
