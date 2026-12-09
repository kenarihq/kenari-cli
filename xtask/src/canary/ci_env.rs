//! The nightly canary and the CI checks as GitHub Actions workflows
//! (`.github/workflows/canary.yml` and `ci.yml`). These tests pin what the jobs must and
//! must not do, since nothing runs the nightly until it reaches main. They read the files as
//! text, so the workspace needs no YAML parser.

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn read(rel: &str) -> String {
        let path = root().join(rel);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    fn canary() -> String {
        read(".github/workflows/canary.yml")
    }

    fn ci() -> String {
        read(".github/workflows/ci.yml")
    }

    /// The `on:` block: every line from `on:` up to the next top-level key.
    fn triggers(workflow: &str) -> String {
        workflow
            .lines()
            .skip_while(|l| *l != "on:")
            .skip(1)
            .take_while(|l| l.is_empty() || l.starts_with(' '))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_canary_runs_nightly_on_linux_and_macos_and_never_in_a_plain_ci_run() {
        let wf = canary();
        let on = triggers(&wf);
        // It installs software from the network: only the nightly, or a person by hand.
        assert!(on.contains("  schedule:"), "{on}");
        assert!(on.contains("  workflow_dispatch:"), "{on}");
        assert!(!on.contains("  push:"), "{on}");
        assert!(!on.contains("  pull_request"), "{on}");
        assert!(wf.contains("- os: ubuntu-latest"), "{wf}");
        assert!(wf.contains("- os: macos-latest"), "{wf}");
        let minutes: Vec<u32> = wf
            .lines()
            .filter_map(|l| l.trim().strip_prefix("timeout-minutes:"))
            .map(|m| m.trim().parse().expect("timeout-minutes is a number"))
            .collect();
        assert!(
            !minutes.is_empty() && minutes.iter().all(|m| (30..=180).contains(m)),
            "the canary needs a valid CI time limit: {minutes:?}"
        );
        let plain = ci();
        assert!(
            !plain.contains("canary"),
            "the canary must not run in a plain CI run"
        );
    }

    #[test]
    fn the_canary_writes_a_json_and_a_markdown_report_and_keeps_both() {
        let script = read("ci/canary.sh");
        assert!(
            script.contains("cargo xtask canary \"$@\" --json canary.json --report canary.md"),
            "{script}"
        );
        assert!(
            script.contains("cat canary.md"),
            "the report belongs in the job log"
        );
        let wf = canary();
        assert!(wf.contains("sh ci/canary.sh \"$@\""), "{wf}");
        assert!(wf.contains("uses: actions/upload-artifact@"), "{wf}");
        for kept in ["            canary.json", "            canary.md"] {
            assert!(wf.contains(kept), "the canary must keep {}", kept.trim());
        }
    }

    #[test]
    fn junie_stays_off_the_mac_and_on_linux() {
        // Junie opens a real user keychain on the macOS runner.
        let wf = canary();
        assert!(
            wf.contains("- os: macos-latest\n            skip: junie\n"),
            "{wf}"
        );
        assert!(
            wf.contains("- os: ubuntu-latest\n            skip: \"\"\n"),
            "{wf}"
        );
        assert!(
            wf.contains("set -- --skip \"$SKIP\""),
            "the matrix skip reaches the canary: {wf}"
        );
    }

    #[test]
    fn the_test_jobs_never_open_the_accounts_keychain() {
        // The macOS and Windows runners have a real user keychain.
        assert!(read("ci/test.sh").contains("export KENARI_NO_KEYCHAIN"));
        assert!(read("ci/msrv.sh").contains("export KENARI_NO_KEYCHAIN"));
        let wf = ci();
        assert!(
            wf.contains("os: [ubuntu-latest, macos-latest, windows-latest]"),
            "{wf}"
        );
        assert!(wf.contains("run: sh ci/test.sh"), "{wf}");
        assert!(
            !wf.contains("cargo test"),
            "every test run goes through ci/test.sh or ci/msrv.sh"
        );
    }

    #[test]
    fn every_check_has_a_job() {
        let wf = ci();
        let on = triggers(&wf);
        assert!(on.contains("  pull_request:"), "{on}");
        assert!(on.contains("  push:"), "{on}");
        for script in ["ci/lint.sh", "ci/msrv.sh", "ci/test.sh"] {
            assert!(
                wf.contains(&format!("run: sh {script}")),
                "no job runs {script}"
            );
        }
        let lint = read("ci/lint.sh");
        for step in [
            "cargo fmt --all --check",
            "cargo clippy --workspace --all-targets -- -D warnings",
            "dist plan",
            "dist generate --check",
        ] {
            assert!(lint.contains(step), "ci/lint.sh does not run `{step}`");
        }
        let msrv = read("ci/msrv.sh");
        for step in [
            "RUSTUP_TOOLCHAIN",
            "cargo build --workspace --all-targets --locked",
            "cargo test --workspace --locked",
        ] {
            assert!(msrv.contains(step), "ci/msrv.sh does not run `{step}`");
        }
    }
}
