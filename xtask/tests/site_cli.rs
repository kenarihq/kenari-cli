//! `cargo xtask docs --site` through the binary: the exit codes a CI job in the docs
//! repository relies on. 0 current, 1 stale or unusable, 2 a bad command line.

use std::path::Path;
use std::process::{Command, Output};

const PAGE: &str = "---\ntitle: 'T'\n---\n\nAbove.\n\n<!-- kenari:generated:start -->\nold\n<!-- kenari:generated:end -->\n\nBelow.\n";
const PAGES: [&str; 2] = [
    "src/content/docs/docs/integrations.md",
    "src/content/docs/en/docs/integrations.md",
];

fn xtask(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("docs")
        .args(args)
        .output()
        .expect("run xtask")
}

fn site(dir: &Path) {
    for rel in PAGES {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, PAGE).unwrap();
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn check_is_one_when_stale_zero_after_a_write_and_never_writes() {
    let dir = tempfile::tempdir().unwrap();
    site(dir.path());
    let path = dir.path().to_str().unwrap();

    let stale = xtask(&["--site", path, "--check"]);
    assert_eq!(stale.status.code(), Some(1), "{}", stderr(&stale));
    assert!(
        stderr(&stale).contains("cargo xtask docs --site"),
        "{}",
        stderr(&stale)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(PAGES[1])).unwrap(),
        PAGE
    );

    let wrote = xtask(&["--site", path]);
    assert_eq!(wrote.status.code(), Some(0), "{}", stderr(&wrote));
    let fresh = xtask(&["--site", path, "--check"]);
    assert_eq!(fresh.status.code(), Some(0), "{}", stderr(&fresh));
}

#[test]
fn a_path_that_is_not_the_docs_repository_is_an_error_and_a_bad_line_is_usage() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nothing-here");
    let out = xtask(&["--site", missing.to_str().unwrap(), "--check"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let usage = xtask(&["--site"]);
    assert_eq!(usage.status.code(), Some(2), "{}", stderr(&usage));
}
