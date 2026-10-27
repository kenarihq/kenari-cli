//! The nightly canary as hub jobs in `.kw/ci.toml` (kw 0.4+, which replaced GitHub Actions
//! on 2026-10-26). These tests pin what the jobs must and must not do, since nothing runs
//! the nightly set until it reaches main.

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

    fn jobs() -> Vec<toml::Table> {
        let doc: toml::Table = read(".kw/ci.toml")
            .parse()
            .expect(".kw/ci.toml is not TOML");
        doc["job"]
            .as_array()
            .expect("no [[job]] in .kw/ci.toml")
            .iter()
            .map(|j| j.as_table().expect("a [[job]] is a table").clone())
            .collect()
    }

    fn job(name: &str) -> toml::Table {
        jobs()
            .into_iter()
            .find(|j| j["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("no job {name} in .kw/ci.toml"))
    }

    fn strings(job: &toml::Table, key: &str) -> Vec<String> {
        job.get(key)
            .and_then(toml::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn the_canary_runs_nightly_on_linux_and_macos_and_never_in_a_plain_kw_ci() {
        for (name, os) in [("canary-linux", "linux"), ("canary-macos", "macos")] {
            let j = job(name);
            assert_eq!(j["os"].as_str(), Some(os), "{name}");
            // It installs software from the network: only the nightly, or a person by name.
            assert_eq!(
                j.get("nightly").and_then(toml::Value::as_bool),
                Some(true),
                "{name}"
            );
            assert!(
                j.get("timeout")
                    .and_then(toml::Value::as_integer)
                    .is_some_and(|m| (30..=180).contains(&m)),
                "{name} needs a time limit the hub accepts"
            );
            assert!(
                strings(&j, "with").iter().any(|t| t == "node"),
                "{name}: npm harnesses need node"
            );
        }
        for j in jobs() {
            let run = j["run"].as_str().unwrap_or_default();
            let nightly = j.get("nightly").and_then(toml::Value::as_bool) == Some(true);
            assert!(
                nightly || !run.contains("canary"),
                "{}: the canary must not run in a plain `kw ci`",
                j["name"]
            );
        }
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
        for name in ["canary-linux", "canary-macos"] {
            let j = job(name);
            let run = j["run"].as_str().unwrap_or_default();
            assert!(run.starts_with("sh ci/canary.sh"), "{name}: {run}");
            let kept = strings(&j, "artifacts");
            assert!(
                kept.iter().any(|a| a == "canary.json") && kept.iter().any(|a| a == "canary.md"),
                "{name} must keep the report: {kept:?}"
            );
        }
    }

    #[test]
    fn junie_stays_off_the_mac_and_on_linux() {
        // Junie opens the account's login keychain; the Mac is someone's own machine.
        let mac = job("canary-macos");
        assert_eq!(
            mac["run"].as_str(),
            Some("sh ci/canary.sh --skip junie"),
            "{mac:?}"
        );
        let linux = job("canary-linux");
        assert_eq!(linux["run"].as_str(), Some("sh ci/canary.sh"), "{linux:?}");
    }

    #[test]
    fn the_test_jobs_never_open_the_accounts_keychain() {
        // test-macos and test-windows run on someone's own machine under their account.
        assert!(read("ci/test.sh").contains("export KENARI_NO_KEYCHAIN"));
        assert!(read("ci/msrv.sh").contains("export KENARI_NO_KEYCHAIN"));
        for name in ["test-linux", "test-macos"] {
            assert_eq!(job(name)["run"].as_str(), Some("sh ci/test.sh"), "{name}");
        }
        let windows = job("test-windows");
        assert_eq!(windows["os"].as_str(), Some("windows"));
        assert!(
            windows["run"]
                .as_str()
                .is_some_and(|r| r.starts_with("set \"KENARI_NO_KEYCHAIN=1\" && cargo test")),
            "{windows:?}"
        );
    }

    #[test]
    fn every_check_the_github_workflow_ran_has_a_job() {
        for name in ["lint", "msrv", "test-linux", "test-macos", "test-windows"] {
            let j = job(name);
            assert_ne!(
                j.get("nightly").and_then(toml::Value::as_bool),
                Some(true),
                "{name}"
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
