//! The canary's report: JSON for machines, markdown for `docs/canary/<date>.md`.

use serde::Serialize;

use super::verdict::{first_blocked, first_failure, Outcome, Step};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HarnessReport {
    pub id: String,
    pub name: String,
    /// What `kenari harnesses` detected after the install.
    pub version: Option<String>,
    /// The range the module was verified against, as the registry states it.
    pub tested_range: Option<String>,
    /// `None` when there is no version or no range to compare.
    pub in_range: Option<bool>,
    pub passed: bool,
    pub blocked: bool,
    pub failing_step: Option<String>,
    pub blocked_step: Option<String>,
    pub steps: Vec<Step>,
    /// Things worth saying that are not steps: what an installer wrote outside the
    /// prefix and was cleaned up, what an app left in HOME after `remove`.
    pub notes: Vec<String>,
    pub seconds: u64,
}

impl HarnessReport {
    pub fn new(id: &str, name: &str) -> HarnessReport {
        HarnessReport {
            id: id.into(),
            name: name.into(),
            version: None,
            tested_range: None,
            in_range: None,
            passed: false,
            blocked: false,
            failing_step: None,
            blocked_step: None,
            steps: Vec::new(),
            notes: Vec::new(),
            seconds: 0,
        }
    }

    /// Settle `passed`, `blocked`, `failing_step`, and `blocked_step` from the steps. A
    /// harness with no steps, or with none that passed, did not pass. Any failure wins over a
    /// blocked step; a blocked harness is neither passed (green) nor failed (red).
    pub fn settle(&mut self) {
        let failure = first_failure(&self.steps).map(|s| s.name.clone());
        let blocked = first_blocked(&self.steps).map(|s| s.name.clone());
        self.failing_step = failure;
        self.blocked_step = blocked;
        self.passed = self.failing_step.is_none()
            && self.blocked_step.is_none()
            && self.steps.iter().any(|s| s.outcome == Outcome::Pass);
        self.blocked = self.failing_step.is_none() && self.blocked_step.is_some();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub date: String,
    pub kenari_version: String,
    pub commit: Option<String>,
    pub os: String,
    pub arch: String,
    /// Things about the whole run, such as a check that was off and why.
    pub notes: Vec<String>,
    pub results: Vec<HarnessReport>,
}

impl Report {
    #[cfg(test)]
    pub fn all_passed(&self) -> bool {
        !self.results.is_empty() && self.results.iter().all(|r| r.passed)
    }

    /// True when no harness ran or at least one harness failed (neither passed nor blocked).
    pub fn has_failures(&self) -> bool {
        self.results.is_empty() || self.results.iter().any(|r| !r.passed && !r.blocked)
    }

    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    pub fn to_markdown(&self) -> String {
        let passed = self.results.iter().filter(|r| r.passed).count();
        let blocked = self.results.iter().filter(|r| r.blocked).count();
        let failed = self.results.len() - passed - blocked;
        let outside = self
            .results
            .iter()
            .filter(|r| r.in_range == Some(false))
            .count();
        let mut md = format!("# Canary report {}\n\n", self.date);
        md.push_str(&format!(
            "Host: {} {}. kenari {}{}. Every request went to a local `kenari-fakegw`; nothing was sent to a Kenari endpoint.\n\n",
            self.os,
            self.arch,
            self.kenari_version,
            self.commit.as_deref().map(|c| format!(" ({c})")).unwrap_or_default(),
        ));
        if !self.notes.is_empty() {
            for note in &self.notes {
                md.push_str(&format!("{note}\n\n"));
            }
        }
        md.push_str("## Summary\n\n");
        if blocked == 0 {
            md.push_str(&format!(
                "{} harnesses: {passed} passed, {failed} failed; {outside} outside the tested range.\n\n",
                self.results.len()
            ));
        } else {
            md.push_str(&format!(
                "{} harnesses: {passed} passed, {blocked} blocked, {failed} failed; {outside} outside the tested range.\n\n",
                self.results.len()
            ));
        }
        md.push_str(
            "| Harness | Version | Range | Result | Failing step |\n|---|---|---|---|---|\n",
        );
        for r in &self.results {
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                r.id,
                r.version.as_deref().unwrap_or("n/a"),
                range_word(r),
                if r.passed {
                    "pass"
                } else if r.blocked {
                    "blocked"
                } else {
                    "fail"
                },
                r.failing_step.as_deref().unwrap_or(""),
            ));
        }
        md.push_str("\n## Details\n");
        for r in &self.results {
            md.push_str(&format!("\n### {}\n\n", r.id));
            md.push_str(&format!(
                "{}, version {}, tested range {} ({}), {} s.\n\n",
                r.name,
                r.version.as_deref().unwrap_or("n/a"),
                r.tested_range.as_deref().unwrap_or("none yet"),
                range_word(r),
                r.seconds,
            ));
            md.push_str("| Step | Result | Detail |\n|---|---|---|\n");
            for step in &r.steps {
                md.push_str(&format!(
                    "| {} | {} | {} |\n",
                    step.name,
                    match step.outcome {
                        Outcome::Pass => "pass",
                        Outcome::Fail => "fail",
                        Outcome::Skipped => "skipped",
                        Outcome::Blocked => "blocked",
                    },
                    cell(&step.detail),
                ));
            }
            if !r.notes.is_empty() {
                md.push('\n');
                for note in &r.notes {
                    md.push_str(&format!("- {note}\n"));
                }
            }
        }
        md
    }
}

fn range_word(r: &HarnessReport) -> &'static str {
    match (&r.version, &r.tested_range, r.in_range) {
        (None, _, _) => "n/a",
        (_, None, _) => "not verified",
        (_, _, Some(true)) => "inside",
        (_, _, Some(false)) => "outside",
        _ => "unknown",
    }
}

/// A table cell: one line, pipes escaped.
fn cell(text: &str) -> String {
    text.replace('\n', " ").replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(name: &str, outcome: Outcome, detail: &str) -> Step {
        Step {
            name: name.into(),
            outcome,
            detail: detail.into(),
        }
    }

    fn passing(id: &str, version: &str) -> HarnessReport {
        let mut h = HarnessReport::new(id, id);
        h.version = Some(version.into());
        h.tested_range = Some(">=1.0.0, <2.0.0".into());
        h.in_range = Some(true);
        h.steps = vec![
            step("install", Outcome::Pass, "ok"),
            step("gateway", Outcome::Pass, "1 POST"),
        ];
        h.settle();
        h
    }

    fn failing(id: &str) -> HarnessReport {
        let mut h = HarnessReport::new(id, id);
        h.version = Some("0.5.0".into());
        h.tested_range = Some(">=0.1.0, <0.2.0".into());
        h.in_range = Some(false);
        h.steps = vec![
            step("install", Outcome::Pass, "ok"),
            step("gateway", Outcome::Fail, "no POST reached the gateway"),
            step("env-argv", Outcome::Skipped, "no /proc"),
        ];
        h.notes = vec!["the installer wrote /usr/local/bin/grok; removed".into()];
        h.settle();
        h
    }

    fn report(results: Vec<HarnessReport>) -> Report {
        Report {
            date: "2026-10-10".into(),
            kenari_version: "0.1.0".into(),
            commit: Some("abc1234".into()),
            os: "linux".into(),
            arch: "x86_64".into(),
            notes: Vec::new(),
            results,
        }
    }

    #[test]
    fn settle_names_the_first_failing_step_and_needs_one_pass() {
        let f = failing("pi");
        assert!(!f.passed);
        assert_eq!(f.failing_step.as_deref(), Some("gateway"));
        let p = passing("aider", "0.86.2");
        assert!(p.passed && p.failing_step.is_none());
        let mut empty = HarnessReport::new("x", "x");
        empty.settle();
        assert!(!empty.passed, "a harness with no steps did not pass");
    }

    #[test]
    fn the_report_is_green_only_when_every_harness_passed() {
        assert!(report(vec![passing("a", "1.0.0")]).all_passed());
        assert!(!report(vec![passing("a", "1.0.0"), failing("b")]).all_passed());
        assert!(!report(vec![]).all_passed());
    }

    #[test]
    fn json_carries_the_fields_a_workflow_reads() {
        let r = report(vec![passing("aider", "0.86.2"), failing("pi")]);
        let v: serde_json::Value = serde_json::from_str(&r.to_json()).unwrap();
        assert_eq!(v["date"], "2026-10-10");
        assert_eq!(v["results"][0]["id"], "aider");
        assert_eq!(v["results"][0]["passed"], true);
        assert_eq!(v["results"][1]["failing_step"], "gateway");
        assert_eq!(v["results"][1]["in_range"], false);
        assert_eq!(v["results"][1]["steps"][2]["outcome"], "skipped");
    }

    #[test]
    fn markdown_has_a_summary_table_and_a_section_per_harness() {
        let md = report(vec![passing("aider", "0.86.2"), failing("pi")]).to_markdown();
        assert!(md.starts_with("# Canary report 2026-10-10"), "{md}");
        assert!(md.contains("| aider | 0.86.2 | inside |"), "{md}");
        assert!(md.contains("| pi | 0.5.0 | outside |"), "{md}");
        assert!(
            md.contains("| pi | 0.5.0 | outside | fail | gateway |"),
            "{md}"
        );
        assert!(md.contains("1 passed, 1 failed"), "{md}");
        assert!(md.contains("### pi"), "{md}");
        assert!(
            md.contains("| gateway | fail | no POST reached the gateway |"),
            "{md}"
        );
        assert!(
            md.contains("the installer wrote /usr/local/bin/grok; removed"),
            "{md}"
        );
        assert!(md.contains("abc1234"), "{md}");
    }

    #[test]
    fn a_note_about_the_whole_run_is_in_the_json_and_the_markdown() {
        let mut r = report(vec![passing("aider", "0.86.2")]);
        r.notes
            .push("Watching the real home is off: HOME is not set.".into());
        assert!(r.to_json().contains("HOME is not set"));
        let md = r.to_markdown();
        assert!(
            md.contains("Watching the real home is off: HOME is not set.\n\n## Summary"),
            "{md}"
        );
        // And nothing when there is none.
        assert!(!report(vec![passing("aider", "1")])
            .to_markdown()
            .contains("is off"));
    }

    #[test]
    fn a_version_with_no_tested_range_is_not_called_inside() {
        let mut h = passing("grok", "1.0.50");
        h.tested_range = None;
        h.in_range = None;
        let md = report(vec![h]).to_markdown();
        assert!(md.contains("| grok | 1.0.50 | not verified |"), "{md}");
    }

    #[test]
    fn the_markdown_has_no_em_or_en_dashes_and_pipes_in_details_do_not_break_a_row() {
        let mut h = passing("aider", "0.86.2");
        h.steps.push(step("gateway", Outcome::Pass, "a | b"));
        let md = report(vec![h]).to_markdown();
        assert!(!md.contains('\u{2014}') && !md.contains('\u{2013}'));
        assert!(md.contains("a \\| b"), "{md}");
    }

    #[test]
    fn blocked_outcome_is_neither_passed_nor_failed() {
        let mut h = HarnessReport::new("copilot-cli", "GitHub Copilot CLI");
        h.version = Some("1.0.119".into());
        h.tested_range = Some(">=1.0.118, <1.0.120".into());
        h.in_range = Some(true);
        h.steps = vec![
            step("gateway", Outcome::Pass, "1 POST"),
            step(
                "stand-in",
                Outcome::Blocked,
                "no process inspection on macOS",
            ),
            step(
                "env-argv",
                Outcome::Blocked,
                "no process inspection on macOS",
            ),
        ];
        h.settle();
        assert!(!h.passed);
        assert!(h.blocked);
        assert!(h.failing_step.is_none());
        assert_eq!(h.blocked_step.as_deref(), Some("stand-in"));

        // A failure alongside a blocked step still settles as failed, not blocked.
        let mut both = h.clone();
        both.steps.push(step("output", Outcome::Fail, "leaked"));
        both.settle();
        assert!(!both.passed);
        assert!(!both.blocked);
        assert_eq!(both.failing_step.as_deref(), Some("output"));

        let r = report(vec![passing("aider", "0.86.2"), h]);
        assert!(!r.all_passed());
        assert!(!r.has_failures());
        let md = r.to_markdown();
        assert!(md.contains("1 passed, 1 blocked, 0 failed"), "{md}");
        assert!(
            md.contains("| copilot-cli | 1.0.119 | inside | blocked |  |"),
            "{md}"
        );
        assert!(
            md.contains("| stand-in | blocked | no process inspection on macOS |"),
            "{md}"
        );
        let v: serde_json::Value = serde_json::from_str(&r.to_json()).unwrap();
        assert_eq!(v["results"][1]["passed"], false);
        assert_eq!(v["results"][1]["blocked"], true);
        assert_eq!(v["results"][1]["blocked_step"], "stand-in");
        assert_eq!(v["results"][1]["steps"][1]["outcome"], "blocked");
    }
}
