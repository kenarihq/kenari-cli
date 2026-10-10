//! See the crate docs and DESIGN.md.

use std::path::Path;

use kenari_plan::{InstallPlan, NoticeLevel};

use super::paths::collapse_with;
use super::words::fill;
use super::Words;
use crate::install::{self, Action, Change, Editor, KenariEdit};

/// Human rendering of an install plan: one numbered line per op, with a unified diff
/// for every file change, computed against what is on disk now. The key never appears:
/// it is shown as `kn-****` wherever the plan would write it.
///
/// Never fails. An op that cannot be previewed (a file that is not valid JSON, say)
/// says why on its own line, and `install` reports the same problem as an error.
pub fn describe_install(plan: &InstallPlan) -> String {
    describe_with(&KenariEdit, plan, &DescribeOpts::default())
}

/// How [`describe_install_opts`] shows a plan.
#[derive(Debug, Clone, Default)]
pub struct DescribeOpts<'a> {
    /// Say many files in one directory as one line, without their diffs (M4-3). Off for
    /// `--plan`, which lists every path.
    pub collapse: bool,
    /// Shown as `~` in a collapsed line.
    pub home: Option<&'a Path>,
    /// The words around the plan; English when `None`.
    pub words: Option<&'a super::Words>,
}

/// [`describe_install`] with `opts`.
pub fn describe_install_opts(plan: &InstallPlan, opts: &DescribeOpts<'_>) -> String {
    describe_with(&KenariEdit, plan, opts)
}

#[cfg(test)]
pub(crate) fn describe_install_with(editor: &dyn Editor, plan: &InstallPlan) -> String {
    describe_with(editor, plan, &DescribeOpts::default())
}

fn describe_with(editor: &dyn Editor, plan: &InstallPlan, opts: &DescribeOpts<'_>) -> String {
    let default_words;
    let words = match opts.words {
        Some(words) => words,
        None => {
            default_words = Words::default();
            &default_words
        }
    };
    let mut out = String::new();
    let previews = install::preview(editor, plan);
    // The files a plan writes (op, change, kind, path), so a run of them in one directory can
    // be one line.
    let mut files: Vec<(usize, usize, String, &Path)> = Vec::new();
    if opts.collapse {
        for (n, preview) in previews.iter().enumerate() {
            let Ok(report) = preview else { continue };
            for (c, change) in report.changes.iter().enumerate() {
                if matches!(change.action, Action::Created | Action::Updated) {
                    files.push((n, c, verb(words, change), Path::new(&change.target)));
                }
            }
        }
    }
    let runs = collapse_with(
        files
            .iter()
            .map(|(_, _, kind, path)| (kind.as_str(), *path)),
        opts.home,
        &words.files_under,
    );
    let mut said: Vec<bool> = vec![false; runs.len()];
    for (n, preview) in previews.iter().enumerate() {
        let report = match preview {
            Ok(report) => report,
            Err(e) => {
                out.push_str(&fill(
                    &words.cannot_preview,
                    &[("n", &(n + 1).to_string()), ("why", &e.to_string())],
                ));
                out.push('\n');
                continue;
            }
        };
        for (c, change) in report.changes.iter().enumerate() {
            let run = files
                .iter()
                .position(|(fn_, fc, _, _)| (*fn_, *fc) == (n, c))
                .and_then(|at| runs.iter().position(|run| run.members.contains(&at)));
            match run {
                Some(run) if said[run] => {}
                Some(run) => {
                    said[run] = true;
                    // The ops it stands for, first to last.
                    let first = files[runs[run].members[0]].0 + 1;
                    let last = files[runs[run].members[runs[run].members.len() - 1]].0 + 1;
                    let numbers = if first == last {
                        first.to_string()
                    } else {
                        format!("{first}-{last}")
                    };
                    out.push_str(&format!(
                        "{numbers}. {} {}\n",
                        verb(words, change),
                        runs[run].text
                    ));
                }
                None => {
                    out.push_str(&format!(
                        "{}. {} {}\n",
                        n + 1,
                        verb(words, change),
                        change.target
                    ));
                    for line in change.detail.iter().flat_map(|d| d.lines()) {
                        out.push_str(&format!("   {line}\n"));
                    }
                }
            }
        }
        if !report.steps.is_empty() {
            out.push_str(&fill(
                &words.do_this_yourself,
                &[("n", &(n + 1).to_string())],
            ));
            out.push('\n');
            for step in &report.steps {
                out.push_str(&format!("   - {step}\n"));
            }
        }
    }
    // The key's plain-text copies, a run in one directory as one line.
    let copies: Vec<&Path> = plan
        .secret_copies
        .iter()
        .map(|c| c.path.as_path())
        .collect();
    let copy_runs = if opts.collapse {
        collapse_with(
            copies.iter().map(|p| ("", *p)),
            opts.home,
            &words.files_under,
        )
    } else {
        Vec::new()
    };
    let mut said_copy_run: Vec<bool> = vec![false; copy_runs.len()];
    for (i, copy) in plan.secret_copies.iter().enumerate() {
        match copy_runs.iter().position(|run| run.members.contains(&i)) {
            Some(run) if said_copy_run[run] => {}
            Some(run) => {
                said_copy_run[run] = true;
                let descriptions: Vec<&str> = copy_runs[run]
                    .members
                    .iter()
                    .map(|m| plan.secret_copies[*m].description.as_str())
                    .collect();
                // One description when they are all the same; otherwise the files say it.
                let what = match descriptions.split_first() {
                    Some((first, rest)) if rest.iter().all(|d| d == first) => {
                        format!(": {first}")
                    }
                    _ => String::new(),
                };
                out.push_str(&fill(
                    &words.key_in_files,
                    &[("text", &copy_runs[run].text), ("what", &what)],
                ));
                out.push('\n');
            }
            None => {
                out.push_str(&fill(
                    &words.key_at,
                    &[
                        ("path", &copy.path.display().to_string()),
                        ("description", &copy.description),
                    ],
                ));
                out.push('\n');
            }
        }
    }
    for notice in &plan.notices {
        let tag = match notice.level {
            NoticeLevel::Info => &words.note,
            NoticeLevel::Warning => &words.warning,
        };
        out.push_str(&format!("{tag}: {}\n", notice.text));
    }
    if out.is_empty() {
        out.push_str(&words.nothing_to_do);
        out.push('\n');
    }
    kenari_core::redact::redact(&out)
}

fn verb(words: &Words, change: &Change) -> String {
    match change.action {
        Action::Created => words.create.clone(),
        Action::Updated => words.edit.clone(),
        Action::Unchanged => words.unchanged.clone(),
        Action::Ran => words.run.clone(),
        Action::Printed | Action::Opened => words.open.clone(),
        Action::Removed => words.remove.clone(),
        Action::Undone => words.undo.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::Words;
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
            volatile: Vec::new(),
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
    fn a_caller_can_supply_the_words_around_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("settings.json");
        fs::write(&existing, "{\n  \"a\": 1\n}\n").unwrap();
        let fresh = dir.path().join("kenari.json");
        let mut p = plan(vec![
            patch(&existing, "/b", json!(2)),
            Op::WriteOwnedFile {
                path: fresh.clone(),
                contents: "hello\n".into(),
                mode: None,
            },
            Op::Instruct {
                steps: vec!["Open Settings".into()],
            },
        ]);
        p.secret_copies = vec![SecretCopy {
            path: fresh.clone(),
            description: "Cline reads it from here".into(),
        }];
        p.notices = vec![Notice {
            level: NoticeLevel::Warning,
            text: "restart the app".into(),
        }];
        let words = Words {
            create: "Buat".into(),
            edit: "Ubah".into(),
            do_this_yourself: "{n}. Kerjakan sendiri:".into(),
            key_at: "Key Anda disimpan sebagai teks biasa di {path}: {description}".into(),
            warning: "peringatan".into(),
            ..Words::default()
        };
        let opts = DescribeOpts {
            words: Some(&words),
            ..DescribeOpts::default()
        };
        let text = describe_with(&FakeEditor, &p, &opts);
        assert!(
            text.contains(&format!("1. Ubah {}", existing.display())),
            "{text}"
        );
        assert!(
            text.contains(&format!("2. Buat {}", fresh.display())),
            "{text}"
        );
        assert!(text.contains("3. Kerjakan sendiri:"), "{text}");
        assert!(
            text.contains(&format!(
                "Key Anda disimpan sebagai teks biasa di {}: Cline reads it from here",
                fresh.display()
            )),
            "{text}"
        );
        assert!(text.contains("peringatan: restart the app"), "{text}");
        // What the caller leaves alone stays English.
        assert!(!text.contains("Create") && !text.contains("Edit"), "{text}");
        // And with no words the plan reads as it always did.
        let plain = describe_with(&FakeEditor, &p, &DescribeOpts::default());
        assert!(plain.contains("Do this yourself:"), "{plain}");
        assert!(plain.contains("warning: restart the app"), "{plain}");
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
        assert!(text.contains("2. Run: cline auth -k ***"), "{text}");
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

    // M4-3: many files in one directory are one line; the diffs of each go; --plan keeps all.
    #[test]
    fn many_files_in_one_directory_are_one_line_unless_the_plan_is_listed_in_full() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join(".junie/models");
        let ops: Vec<Op> = (0..8)
            .map(|i| Op::WriteOwnedFile {
                path: models.join(format!("kenari-m{i}.json")),
                contents: format!("{{\"id\": \"m{i}\", \"apiKey\": \"{KEY_PLACEHOLDER}\"}}\n"),
                mode: None,
            })
            .collect();
        let mut p = plan(ops);
        p.secret_copies = (0..8)
            .map(|i| SecretCopy {
                path: models.join(format!("kenari-m{i}.json")),
                description: format!("the key, in its profile for m{i}"),
            })
            .collect();
        let opts = DescribeOpts {
            collapse: true,
            home: Some(dir.path()),
            ..DescribeOpts::default()
        };
        let short = describe_with(&FakeEditor, &p, &opts);
        assert!(
            short.contains("1-8. Create 8 files under ~/.junie/models/, kenari-m*.json\n"),
            "{short}"
        );
        assert!(
            short.contains(
                "Your key is stored in plain text in 8 files under ~/.junie/models/, kenari-m*.json\n"
            ),
            "different descriptions are left to the files: {short}"
        );
        assert!(
            !short.contains("kenari-m3.json") && !short.contains("+++"),
            "{short}"
        );
        assert_eq!(short.lines().count(), 2, "{short}");

        let full = describe_with(&FakeEditor, &p, &DescribeOpts::default());
        for i in 0..8 {
            assert!(full.contains(&format!("kenari-m{i}.json")), "{full}");
        }
        assert!(full.contains("+++"), "{full}");
        assert_eq!(full, describe_install_with(&FakeEditor, &p));

        // The same description on every copy is said once.
        p.secret_copies
            .iter_mut()
            .for_each(|c| c.description = "the key".into());
        assert!(describe_with(&FakeEditor, &p, &opts).contains("kenari-m*.json: the key\n"));
        // A plan with fewer files than that is listed as before, collapse or not.
        let few = plan(vec![patch(&models.join("a.json"), "/a", json!(1))]);
        assert_eq!(
            describe_with(&FakeEditor, &few, &opts),
            describe_install_with(&FakeEditor, &few)
        );
    }
}
