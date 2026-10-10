//! What the VS Code based targets (Kilo Code, Cline, Zoo Code, Continue) share: which editors
//! have an extension installed, and the file layout that fact comes from.
//!
//! # Facts and where they come from
//!
//! VS Code (and the forks that keep its layout: Insiders, VSCodium, Cursor, Windsurf) lists
//! every installed extension in `<extensions dir>/extensions.json`, an array of
//! `{"identifier": {"id": "publisher.name"}, "version": "1.2.3", "location": {...},
//! "relativeLocation": "publisher.name-1.2.3"}`. The extensions directories are
//! `~/.vscode/extensions`, `~/.vscode-insiders/extensions`, `~/.vscode-oss/extensions`,
//! `~/.cursor/extensions` and `~/.windsurf/extensions` on every platform. Extension ids are
//! case-insensitive.
//!
//! Detection only has `exists` and `read_to_string` (a probe cannot list a directory), which is
//! why it reads `extensions.json` and not the extension folders. This host is a headless Linux
//! machine with no editor installed, so the layout is the editor's documented one (the
//! extension host's `extensionsScannerService` reads and writes exactly this file), not
//! something a run here exercised; each module's smoke page says what it did check.

use kenari_plan::Probe;
use semver::Version;
use serde_json::Value;

use crate::common::parse_version;

/// One editor of the VS Code family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Editor {
    pub name: &'static str,
    /// Under the home directory, on every platform.
    pub extensions: &'static str,
    /// The product's folder in the user data directory.
    pub product: &'static str,
}

/// The editors detection looks at, in the order it reports them: VS Code first.
pub(crate) const EDITORS: [Editor; 5] = [
    Editor {
        name: "VS Code",
        extensions: ".vscode/extensions",
        product: "Code",
    },
    Editor {
        name: "VS Code Insiders",
        extensions: ".vscode-insiders/extensions",
        product: "Code - Insiders",
    },
    Editor {
        name: "VSCodium",
        extensions: ".vscode-oss/extensions",
        product: "VSCodium",
    },
    Editor {
        name: "Cursor",
        extensions: ".cursor/extensions",
        product: "Cursor",
    },
    Editor {
        name: "Windsurf",
        extensions: ".windsurf/extensions",
        product: "Windsurf",
    },
];

/// An extension found in an editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub editor: Editor,
    pub version: Option<Version>,
}

/// The editors that have extension `id` (`publisher.name`) installed, in [`EDITORS`] order.
/// An `extensions.json` that is missing or does not parse names nothing.
pub(crate) fn find_extension(probe: &dyn Probe, id: &str) -> Vec<Found> {
    EDITORS
        .iter()
        .filter_map(|editor| {
            let file = probe.home().join(editor.extensions).join("extensions.json");
            let text = probe.read_to_string(&file)?;
            let list: Value = serde_json::from_str(&text).ok()?;
            let entry = list.as_array()?.iter().find(|entry| {
                entry
                    .pointer("/identifier/id")
                    .and_then(Value::as_str)
                    .is_some_and(|found| found.eq_ignore_ascii_case(id))
            })?;
            let version = entry
                .get("version")
                .and_then(Value::as_str)
                .and_then(|v| parse_version(v).0);
            Some(Found {
                editor: *editor,
                version,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::FakeProbe;

    const LIST: &str = r#"[
      {"identifier":{"id":"ms-python.python","uuid":"x"},"version":"2026.4.0","location":{"$mid":1,"path":"/home/u/.vscode/extensions/ms-python.python-2026.4.0"},"relativeLocation":"ms-python.python-2026.4.0"},
      {"identifier":{"id":"Saoudrizwan.Claude-Dev"},"version":"4.1.22","relativeLocation":"saoudrizwan.claude-dev-4.1.22"}
    ]"#;

    #[test]
    fn an_extension_is_found_by_its_id_in_any_case_with_its_version() {
        let probe = FakeProbe::new().with_file("/home/u/.vscode/extensions/extensions.json", LIST);
        let found = find_extension(&probe, "saoudrizwan.claude-dev");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].editor.name, "VS Code");
        assert_eq!(found[0].version.as_ref().unwrap().to_string(), "4.1.22");
        assert!(find_extension(&probe, "kilocode.kilo-code").is_empty());
    }

    #[test]
    fn every_editor_with_the_extension_is_reported_in_order() {
        let probe = FakeProbe::new()
            .with_file("/home/u/.cursor/extensions/extensions.json", LIST)
            .with_file("/home/u/.vscode/extensions/extensions.json", LIST);
        let names: Vec<_> = find_extension(&probe, "saoudrizwan.claude-dev")
            .iter()
            .map(|f| f.editor.name)
            .collect();
        assert_eq!(names, ["VS Code", "Cursor"]);
    }

    #[test]
    fn a_missing_or_broken_list_names_nothing() {
        let probe = FakeProbe::new()
            .with_file("/home/u/.vscode/extensions/extensions.json", "not json")
            .with_file("/home/u/.cursor/extensions/extensions.json", r#"{"a":1}"#);
        assert!(find_extension(&probe, "saoudrizwan.claude-dev").is_empty());
        assert!(find_extension(&FakeProbe::new(), "x.y").is_empty());
    }
}
