//! The nightly canary workflow in `.github/workflows`. These tests pin what it
//! must and must not do, since nothing runs it until then.

#[cfg(test)]
mod tests {
    use serde_yaml_ng::Value;
    use std::path::PathBuf;

    fn load() -> (String, Value) {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.github/workflows/canary.yml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let yaml = serde_yaml_ng::from_str(&text).expect("canary.yml is not YAML");
        (text, yaml)
    }

    /// `on` is a YAML 1.1 boolean to some parsers; accept either spelling of the key.
    fn triggers(doc: &Value) -> &Value {
        let map = doc.as_mapping().expect("the workflow is not a mapping");
        map.get("on")
            .or_else(|| map.get(Value::Bool(true)))
            .expect("no `on:` in the workflow")
    }

    fn jobs(doc: &Value) -> &serde_yaml_ng::Mapping {
        doc["jobs"].as_mapping().expect("no jobs")
    }

    fn steps(job: &Value) -> Vec<&Value> {
        job["steps"]
            .as_sequence()
            .expect("no steps")
            .iter()
            .collect()
    }

    #[test]
    fn it_runs_nightly_and_on_demand_and_never_on_a_push_or_a_pull_request() {
        let (_, doc) = load();
        let on = triggers(&doc);
        let cron = on["schedule"][0]["cron"]
            .as_str()
            .expect("no cron schedule");
        let fields: Vec<&str> = cron.split_whitespace().collect();
        assert_eq!(fields.len(), 5, "{cron}");
        assert_eq!(
            &fields[2..],
            ["*", "*", "*"],
            "nightly means every day: {cron}"
        );
        assert!(
            on.get("workflow_dispatch").is_some(),
            "a person must be able to run it"
        );
        for forbidden in ["push", "pull_request", "pull_request_target"] {
            assert!(
                on.get(forbidden).is_none(),
                "the canary installs software from the network and must not run on {forbidden}"
            );
        }
    }

    #[test]
    fn a_person_can_pick_the_harnesses_and_the_choice_never_reaches_the_shell_as_text() {
        let (text, doc) = load();
        let input = &triggers(&doc)["workflow_dispatch"]["inputs"]["harness"];
        assert_eq!(input["type"], Value::from("string"), "{input:?}");
        assert!(
            input["description"]
                .as_str()
                .is_some_and(|d| d.contains("comma")),
            "{input:?}"
        );
        // An input pasted into a `run:` script is code; through the environment it is data.
        for line in text.lines().filter(|l| l.contains("inputs.harness")) {
            assert!(line.trim_start().starts_with("HARNESS:"), "{line}");
        }
        let run = steps(&jobs(&doc)["canary"])
            .iter()
            .filter_map(|s| s["run"].as_str())
            .find(|r| r.contains("cargo xtask canary"))
            .expect("no canary step")
            .to_string();
        assert!(run.contains("--harness \"$HARNESS\""), "{run}");
    }

    #[test]
    fn a_run_from_a_branch_never_opens_the_nightly_issue() {
        let (_, doc) = load();
        let issue = jobs(&doc)
            .values()
            .find(|j| j["permissions"]["issues"] == "write")
            .expect("no issue job");
        let cond = issue["if"].as_str().unwrap();
        assert!(cond.contains("github.ref == 'refs/heads/main'"), "{cond}");
    }

    #[test]
    fn it_runs_on_linux_and_macos_and_runs_the_xtask_with_a_json_and_markdown_report() {
        let (text, doc) = load();
        let canary = &jobs(&doc)["canary"];
        let os: Vec<&str> = canary["strategy"]["matrix"]["os"]
            .as_sequence()
            .expect("no os matrix")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(os, ["ubuntu-latest", "macos-latest"]);
        assert_eq!(
            canary["strategy"]["fail-fast"],
            Value::Bool(false),
            "one OS failing must not hide the other"
        );
        let run: Vec<&str> = steps(canary)
            .iter()
            .filter_map(|s| s["run"].as_str())
            .collect();
        assert!(
            run.iter().any(|r| r.contains("cargo xtask canary")
                && r.contains("--json")
                && r.contains("--report")),
            "{run:?}"
        );
        assert!(
            text.contains("GITHUB_STEP_SUMMARY"),
            "the report belongs on the run page"
        );
        assert!(
            text.contains("upload-artifact"),
            "the report must be kept as an artifact"
        );
    }

    #[test]
    fn a_failure_opens_or_updates_one_issue_and_nothing_else_has_write_access() {
        let (text, doc) = load();
        assert_eq!(doc["permissions"]["contents"], Value::from("read"));
        assert!(
            doc["permissions"].get("issues").is_none(),
            "the workflow-level token stays read-only"
        );
        let jobs = jobs(&doc);
        let issue = jobs
            .iter()
            .find(|(_, j)| j["permissions"]["issues"] == "write")
            .map(|(_, j)| j)
            .expect("no job may write issues");
        let cond = issue["if"]
            .as_str()
            .expect("the issue job needs a condition");
        assert!(
            cond.contains("failure"),
            "it runs only when the canary failed: {cond}"
        );
        assert!(
            issue["needs"].as_str() == Some("canary") || issue["needs"].as_sequence().is_some()
        );
        let writers = jobs
            .iter()
            .filter(|(_, j)| {
                j.get("permissions")
                    .is_some_and(|p| p.get("issues").is_some())
            })
            .count();
        assert_eq!(writers, 1);
        // Updates one issue instead of opening a new one every night.
        assert!(
            text.contains("gh issue list")
                && text.contains("gh issue comment")
                && text.contains("gh issue create"),
            "{text}"
        );
        assert!(text.contains("--label canary") || text.contains("--label \"canary\""));
    }

    #[test]
    fn it_uses_only_the_default_token_and_pins_every_action_to_a_version() {
        let (text, doc) = load();
        for line in text.lines().filter(|l| l.contains("secrets.")) {
            assert!(
                line.contains("secrets.GITHUB_TOKEN"),
                "the canary uses no secret but the default token: {line}"
            );
        }
        for job in jobs(&doc).values() {
            for step in steps(job) {
                if let Some(uses) = step["uses"].as_str() {
                    let (_, version) = uses
                        .split_once('@')
                        .unwrap_or_else(|| panic!("`{uses}` has no version"));
                    assert!(
                        !version.is_empty() && version != "main" && version != "master",
                        "{uses}"
                    );
                }
            }
        }
    }

    #[test]
    fn it_checks_out_without_persisting_credentials_and_has_a_time_limit() {
        let (_, doc) = load();
        let canary = &jobs(&doc)["canary"];
        assert!(canary["timeout-minutes"]
            .as_u64()
            .is_some_and(|m| (30..=360).contains(&m)));
        let checkout = steps(canary)
            .into_iter()
            .find(|s| {
                s["uses"]
                    .as_str()
                    .is_some_and(|u| u.starts_with("actions/checkout"))
            })
            .expect("no checkout");
        assert_eq!(checkout["with"]["persist-credentials"], Value::Bool(false));
    }
}
