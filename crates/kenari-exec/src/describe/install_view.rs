//! See the crate docs and DESIGN.md.

use kenari_plan::{InstallPlan, NoticeLevel};

use crate::install::{self, Action, Editor, KenariEdit};

/// Human rendering of an install plan: one numbered line per op, with a unified diff
/// for every file change, computed against what is on disk now. The key never appears:
/// it is shown as `kn-****` wherever the plan would write it.
///
/// Never fails. An op that cannot be previewed (a file that is not valid JSON, say)
/// says why on its own line, and `install` reports the same problem as an error.
pub fn describe_install(plan: &InstallPlan) -> String {
    describe_install_with(&KenariEdit, plan)
}

pub(crate) fn describe_install_with(editor: &dyn Editor, plan: &InstallPlan) -> String {
    let mut out = String::new();
    for (n, preview) in install::preview(editor, plan).into_iter().enumerate() {
        let n = n + 1;
        let report = match preview {
            Ok(report) => report,
            Err(e) => {
                out.push_str(&format!("{n}. Cannot preview: {e}\n"));
                continue;
            }
        };
        for change in &report.changes {
            let verb = match change.action {
                Action::Created => "Create",
                Action::Updated => "Edit",
                Action::Unchanged => "Already up to date:",
                Action::Ran => "Run:",
                Action::Printed | Action::Opened => "Open:",
                Action::Removed => "Remove",
                Action::Undone => "Undo:",
            };
            out.push_str(&format!("{n}. {verb} {}\n", change.target));
            for line in change.detail.iter().flat_map(|d| d.lines()) {
                out.push_str(&format!("   {line}\n"));
            }
        }
        if !report.steps.is_empty() {
            out.push_str(&format!("{n}. Do this yourself:\n"));
            for step in &report.steps {
                out.push_str(&format!("   - {step}\n"));
            }
        }
    }
    for copy in &plan.secret_copies {
        out.push_str(&format!(
            "Your key is stored in plain text at {}: {}\n",
            copy.path.display(),
            copy.description
        ));
    }
    for notice in &plan.notices {
        let tag = match notice.level {
            NoticeLevel::Info => "note",
            NoticeLevel::Warning => "warning",
        };
        out.push_str(&format!("{tag}: {}\n", notice.text));
    }
    if out.is_empty() {
        out.push_str("Nothing to do.\n");
    }
    kenari_core::redact::redact(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::{FakeEditor, KEY};
    use kenari_plan::{Arg, Edit, Format, Notice, Op, Program, SecretCopy, KEY_PLACEHOLDER};
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn plan(ops: Vec<Op>) -> InstallPlan {
        InstallPlan {
            ops,
            ..InstallPlan::default()
        }
    }

    fn patch(path: &Path, pointer: &str, value: serde_json::Value) -> Op {
        Op::Patch {
            path: path.to_path_buf(),
            format: Format::Json,
            edits: vec![Edit::Set {
                pointer: pointer.into(),
                value,
            }],
            create_if_missing: true,
        }
    }

    #[test]
    fn shows_a_unified_diff_for_an_edit_and_a_creation() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("settings.json");
        fs::write(&existing, "{\n  \"a\": 1\n}\n").unwrap();
        let fresh = dir.path().join("kenari.json");
        let p = plan(vec![
            patch(&existing, "/b", json!(2)),
            Op::WriteOwnedFile {
                path: fresh.clone(),
                contents: "hello\n".into(),
                mode: None,
            },
        ]);
        let text = describe_install_with(&FakeEditor, &p);
        assert!(
            text.contains(&format!("1. Edit {}", existing.display())),
            "{text}"
        );
        assert!(text.contains("   +  \"b\": 2"), "{text}");
        assert!(
            text.contains(&format!("2. Create {}", fresh.display())),
            "{text}"
        );
        assert!(text.contains("--- /dev/null"), "{text}");
        assert!(text.contains("   +hello"), "{text}");
        assert!(!fresh.exists(), "describing writes nothing");
        assert_eq!(fs::read_to_string(&existing).unwrap(), "{\n  \"a\": 1\n}\n");
    }

    #[test]
    fn the_key_is_redacted_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("providers.json");
        let mut p = plan(vec![
            patch(&target, "/kenari/apiKey", json!(KEY_PLACEHOLDER)),
            Op::Run {
                program: Program::Name("cline"),
                args: vec![
                    Arg::Lit("auth".into()),
                    Arg::Lit("-k".into()),
                    Arg::Lit("a-token-the-plan-marks-sensitive".into()),
                ],
                redact: vec![2],
                undo: None,
            },
        ]);
        p.secret_copies = vec![SecretCopy {
            path: target.clone(),
            description: "Cline reads it from here".into(),
        }];
        let text = describe_install_with(&FakeEditor, &p);
        assert!(text.contains("kn-****"), "{text}");
        assert!(
            !text.contains(KEY_PLACEHOLDER) && !text.contains(KEY),
            "{text}"
        );
        assert!(
            text.contains("2. Run: cline auth -k ***"),
            "{text}"
        );
        assert!(
            text.contains("Your key is stored in plain text at"),
            "{text}"
        );
        assert!(text.contains("Cline reads it from here"), "{text}");
    }

    // R22: a command that carries the key is refused, and the refusal does not show it.
    #[test]
    fn a_command_carrying_the_key_is_refused_in_the_preview_without_showing_it() {
        let p = plan(vec![Op::Run {
            program: Program::Name("cline"),
            args: vec![Arg::Lit("auth".into()), Arg::Lit(format!("--echo={KEY}"))],
            redact: vec![],
            undo: None,
        }]);
        let text = describe_install_with(&FakeEditor, &p);
        assert!(text.contains("Cannot preview"), "{text}");
        assert!(text.contains("command line"), "{text}");
        assert!(!text.contains(KEY) && !text.contains("kn-abcdef"), "{text}");
    }

    #[test]
    fn a_key_already_in_the_file_is_masked_in_context_lines() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.json");
        fs::write(&target, format!("{{\n  \"old\": \"{KEY}\"\n}}\n")).unwrap();
        let text = describe_install_with(&FakeEditor, &plan(vec![patch(&target, "/b", json!(1))]));
        assert!(!text.contains(KEY), "{text}");
        assert!(text.contains("kn-****"), "{text}");
    }

    // R1: a preview says what an install would refuse.
    #[test]
    fn a_key_on_a_command_line_is_previewed_as_the_refusal_it_is() {
        let p = plan(vec![Op::Run {
            program: Program::Name("cline"),
            args: vec![Arg::Lit("-k".into()), Arg::Lit(KEY_PLACEHOLDER.into())],
            redact: vec![],
            undo: None,
        }]);
        let text = describe_install_with(&FakeEditor, &p);
        assert!(
            text.contains("Cannot preview") && text.contains("command line"),
            "{text}"
        );
        assert!(!text.contains(KEY));
    }

    #[test]
    fn an_unpreviewable_op_says_why_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("settings.json");
        fs::write(&broken, "{oops").unwrap();
        let text = describe_install_with(&FakeEditor, &plan(vec![patch(&broken, "/a", json!(1))]));
        assert!(text.starts_with("1. Cannot preview:"), "{text}");
        assert!(text.contains("settings.json"), "{text}");
    }

    #[test]
    fn manual_steps_links_and_notices_are_listed() {
        let mut p = plan(vec![
            Op::OpenUrl {
                url: "ccr://provider?name=kenari".into(),
            },
            Op::Instruct {
                steps: vec!["Open Settings".into()],
            },
        ]);
        p.notices = vec![Notice {
            level: NoticeLevel::Warning,
            text: "restart the app".into(),
        }];
        let text = describe_install_with(&FakeEditor, &p);
        assert!(
            text.contains("1. Open: ccr://provider?name=kenari"),
            "{text}"
        );
        assert!(
            text.contains("2. Do this yourself:\n   - Open Settings"),
            "{text}"
        );
        assert!(text.contains("warning: restart the app"), "{text}");
    }

    #[test]
    fn an_up_to_date_file_is_not_diffed() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("kenari.json");
        fs::write(&f, "same").unwrap();
        let op = Op::WriteOwnedFile {
            path: f,
            contents: "same".into(),
            mode: None,
        };
        let text = describe_install_with(&FakeEditor, &plan(vec![op]));
        assert!(text.contains("Already up to date:"), "{text}");
        assert!(!text.contains("@@"), "{text}");
    }

    #[test]
    fn an_empty_plan_says_so() {
        assert_eq!(
            describe_install_with(&FakeEditor, &plan(vec![])),
            "Nothing to do.\n"
        );
    }
}
