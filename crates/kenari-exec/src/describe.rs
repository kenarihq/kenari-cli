//! See the crate docs and DESIGN.md.

// Install half. The launch half (`describe`) is a separate slice.

use kenari_plan::{InstallPlan, NoticeLevel};

use crate::install::{self, Action, Editor, KenariEdit};

/// Human rendering of an install plan: one numbered line per op, with a unified diff
/// for every file change, computed against what is on disk now. The key never appears:
/// it is shown as `kn-********` wherever the plan would write it.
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
                Action::Skipped => "Skip",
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
        out.push_str(&format!("Your key is stored in plain text at {}: {}\n", copy.path.display(), copy.description));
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
    install::mask_keys(&out)
}
