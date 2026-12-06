//! `docs/release.md` is a checklist for the operator. These tests keep it from drifting away
//! from the files it talks about: the cargo-dist configuration it quotes, the paths it names,
//! the items it promises.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn doc() -> String {
        let path = root().join("docs/release.md");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    fn dist() -> toml::Table {
        let text = std::fs::read_to_string(root().join("dist-workspace.toml")).unwrap();
        text.parse().unwrap()
    }

    fn strings(value: &toml::Value) -> Vec<String> {
        match value {
            toml::Value::String(s) => vec![s.clone()],
            toml::Value::Array(a) => a.iter().flat_map(strings).collect(),
            toml::Value::Boolean(b) => vec![b.to_string()],
            _ => Vec::new(),
        }
    }

    #[test]
    fn the_checklist_names_every_blocker_of_the_spec() {
        let doc = doc();
        for needle in [
            // D6: the operator actions
            "`workflow` scope",
            "`kenarihq/homebrew-tap`",
            "`HOMEBREW_TAP_TOKEN`",
            "trusted publishing",
            "`id-token: write`",
            "`https://kenari.id/install.sh`",
            "`https://kenari.id/install.ps1`",
            // the cargo-dist configuration check
            "`dist plan`",
            "`dist generate --check`",
            // version numbering
            "`1.0.0-beta.1`",
            "`v1.0.0-beta.1`",
            // the Node CLI sunset notice
            "`0.7.0`",
            "`@kenarihq/cli`",
            "npm deprecate",
            // the canary
            "7 consecutive CI nightlies that are green on both Linux and macOS",
            "cargo xtask canary",
            "`sh ci/canary.sh --skip junie`",
        ] {
            assert!(
                doc.contains(needle),
                "docs/release.md does not mention {needle}"
            );
        }
    }

    #[test]
    fn the_numbered_sections_run_from_one_to_ten_in_order_and_match_the_table() {
        let doc = doc();
        let headings: Vec<u32> = doc
            .lines()
            .filter_map(|l| l.strip_prefix("## "))
            .filter_map(|l| l.split('.').next()?.parse().ok())
            .collect();
        assert_eq!(headings, (1..=10).collect::<Vec<u32>>());
        let rows: Vec<u32> = doc
            .lines()
            .filter(|l| l.starts_with("| "))
            .filter_map(|l| l.trim_start_matches("| ").split(' ').next()?.parse().ok())
            .collect();
        assert_eq!(rows, (1..=10).collect::<Vec<u32>>());
    }

    #[test]
    fn it_quotes_the_dist_configuration_as_it_is() {
        let doc = doc();
        let dist = dist();
        let table = dist["dist"].as_table().expect("[dist]");
        for key in [
            "cargo-dist-version",
            "ci",
            "installers",
            "targets",
            "install-path",
            "install-updater",
            "npm-scope",
            "tap",
            "publish-jobs",
            "pr-run-mode",
        ] {
            let value = table
                .get(key)
                .unwrap_or_else(|| panic!("dist-workspace.toml has no `{key}`"));
            assert!(
                doc.contains(&format!("`{key}`")),
                "the table of docs/release.md has no row for `{key}`"
            );
            for word in strings(value) {
                assert!(
                    doc.contains(&format!("`{word}`")) || doc.contains(&word),
                    "docs/release.md does not quote {key} = {word}"
                );
            }
        }
        assert_eq!(
            table["targets"].as_array().unwrap().len(),
            6,
            "the doc says six targets"
        );
        assert!(doc.contains("six"), "the doc says how many targets");
        assert!(
            table.get("publish-prereleases").is_none(),
            "the doc describes publish-prereleases as off: update it with the config"
        );
    }

    #[test]
    fn ci_and_the_doc_agree_on_the_dist_version() {
        let version = dist()["dist"]["cargo-dist-version"]
            .as_str()
            .unwrap()
            .to_owned();
        let ci = std::fs::read_to_string(root().join("ci/lint.sh")).unwrap();
        assert!(
            ci.contains(&format!("DIST_VERSION={version}\n")),
            "ci/lint.sh pins another cargo-dist than dist-workspace.toml ({version})"
        );
        let doc = doc();
        assert!(
            doc.contains(&format!("v{version}/cargo-dist-installer.sh")),
            "the install line of docs/release.md is for another version"
        );
    }

    #[test]
    fn the_version_the_doc_talks_about_is_the_workspace_version() {
        let cargo: toml::Table = std::fs::read_to_string(root().join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(cargo["workspace"]["package"].get("version").is_some());
        assert!(doc().contains("`[workspace.package] version`"));
    }

    #[test]
    fn every_repository_path_the_doc_names_exists() {
        let doc = doc();
        let mut checked = 0;
        for token in doc.split('`').skip(1).step_by(2) {
            let is_path = ["docs/", ".github/", "xtask/", "crates/", "ci/", ".kw/"]
                .iter()
                .any(|p| token.starts_with(p))
                && !token.contains(' ');
            if is_path {
                assert!(
                    Path::new(&root()).join(token).exists(),
                    "docs/release.md names `{token}`, which does not exist"
                );
                checked += 1;
            }
        }
        assert!(checked >= 4, "only {checked} paths were checked");
    }

    #[test]
    fn it_has_no_em_or_en_dashes_and_makes_no_claim_of_a_release_that_does_not_exist() {
        let doc = doc();
        assert!(!doc.contains('\u{2014}') && !doc.contains('\u{2013}'));
        assert!(doc.contains("Nothing here is published yet"));
    }
}
