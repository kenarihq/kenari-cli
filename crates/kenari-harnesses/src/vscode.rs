//! What the VS Code based targets (Kilo Code, Cline, Zoo Code, Continue) share: which editors
//! have an extension installed, where each keeps its user settings, and the file layout those
//! facts come from.
//!
//! # Facts and where they come from
//!
//! VS Code (and the forks that keep its layout: Insiders, VSCodium, Cursor, Windsurf) lists
//! every installed extension in `<extensions dir>/extensions.json`, an array of
//! `{"identifier": {"id": "publisher.name"}, "version": "1.2.3", "location": {...},
//! "relativeLocation": "publisher.name-1.2.3"}`. The extensions directories are
//! `~/.vscode/extensions`, `~/.vscode-insiders/extensions`, `~/.vscode-oss/extensions`,
//! `~/.cursor/extensions` and `~/.windsurf/extensions` on every platform. The user settings
//! are `<user data dir>/<product>/User/settings.json`, where the user data dir is
//! `$XDG_CONFIG_HOME` or `~/.config` on Linux, `~/Library/Application Support` on macOS and
//! `%APPDATA%` on Windows. Extension ids are case-insensitive.
//!
//! Detection only has `exists` and `read_to_string` (a probe cannot list a directory), which is
//! why it reads `extensions.json` and not the extension folders. This host is a headless Linux
//! machine with no editor installed, so the layout is the editor's documented one (the
//! extension host's `extensionsScannerService` reads and writes exactly this file), not
//! something a run here exercised; each module's smoke page says what it did check.

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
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

/// The user data directory of the platform: where editors keep `<product>/User`.
fn user_data(os: Os, home: &Path, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    // A relative value is ignored (the XDG spec; and the executor refuses a relative path).
    let set = |name: &str| {
        env(name).filter(|v| !v.trim().is_empty() && crate::persist::is_absolute_for(os, v.trim()))
    };
    match os {
        Os::Linux => set("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config")),
        Os::MacOs => home.join("Library/Application Support"),
        Os::Windows => set("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming")),
    }
}

/// `<user data>/<product>/User/settings.json` of `editor`.
pub(crate) fn settings_file(
    os: Os,
    home: &Path,
    env: &dyn Fn(&str) -> Option<String>,
    editor: &Editor,
) -> PathBuf {
    user_data(os, home, env)
        .join(editor.product)
        .join("User")
        .join("settings.json")
}

/// [`settings_file`] as detection sees the machine.
pub(crate) fn probe_settings_file(probe: &dyn Probe, editor: &Editor) -> PathBuf {
    settings_file(probe.os(), probe.home(), &|name| probe.env(name), editor)
}

/// The settings files of the editors that have extension `id`, or VS Code's own when none
/// does (so `status` has a path to show).
pub(crate) fn settings_of(probe: &dyn Probe, found: &[Found]) -> Vec<PathBuf> {
    if found.is_empty() {
        return vec![probe_settings_file(probe, &EDITORS[0])];
    }
    found
        .iter()
        .map(|f| probe_settings_file(probe, &f.editor))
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

    #[test]
    fn the_settings_file_follows_the_platform() {
        let home = Path::new("/home/u");
        let none = |_: &str| None;
        let code = &EDITORS[0];
        assert_eq!(
            settings_file(Os::Linux, home, &none, code),
            Path::new("/home/u/.config/Code/User/settings.json")
        );
        assert_eq!(
            settings_file(
                Os::Linux,
                home,
                &|n| (n == "XDG_CONFIG_HOME").then(|| "/cfg".to_string()),
                code
            ),
            Path::new("/cfg/Code/User/settings.json")
        );
        assert_eq!(
            settings_file(Os::MacOs, home, &none, &EDITORS[3]),
            Path::new("/home/u/Library/Application Support/Cursor/User/settings.json")
        );
        assert_eq!(
            settings_file(
                Os::Windows,
                home,
                &|n| (n == "APPDATA").then(|| "C:/Users/u/AppData/Roaming".to_string()),
                &EDITORS[1]
            ),
            Path::new("C:/Users/u/AppData/Roaming/Code - Insiders/User/settings.json")
        );
    }

    #[test]
    fn a_relative_xdg_config_home_or_appdata_is_ignored() {
        // The XDG spec: a relative value is invalid and ignored. A relative path is also one the
        // executor refuses, and one that depends on where the editor was started.
        let home = Path::new("/home/u");
        let code = &EDITORS[0];
        assert_eq!(
            settings_file(
                Os::Linux,
                home,
                &|n| (n == "XDG_CONFIG_HOME").then(|| "cfg".to_string()),
                code
            ),
            Path::new("/home/u/.config/Code/User/settings.json")
        );
        assert_eq!(
            settings_file(
                Os::Windows,
                home,
                &|n| (n == "APPDATA").then(|| "Roaming".to_string()),
                code
            ),
            Path::new("/home/u/AppData/Roaming/Code/User/settings.json")
        );
    }

    #[test]
    fn with_no_editor_found_the_status_path_is_vs_codes() {
        let probe = FakeProbe::new();
        assert_eq!(
            settings_of(&probe, &[]),
            vec![PathBuf::from("/home/u/.config/Code/User/settings.json")]
        );
    }
}
