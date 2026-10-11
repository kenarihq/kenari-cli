//! What the tests of the persistent-only targets (Zed, Copilot in VS Code, Junie, OpenClaw,
//! Goose desktop) share: the canary fixtures, a catalog world at a canary HOME, and the
//! checks every target repeats. Tests only.

use std::path::{Path, PathBuf};

use kenari_exec::targetkit::Canary;
use kenari_plan::{InstallPlan, KeyPlacement};

use crate::testkit::{catalog, MarkHome, World};

/// The child key the tests install. `kn-` and 48 more characters.
pub const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
/// The key a rotation installs.
pub const KEY2: &str = "kn-d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2";

/// `fixtures/canary/<id>/<scenario>/home`.
pub fn fixture(id: &str, scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary")
        .join(id)
        .join(scenario)
        .join("home")
}

pub fn canary(id: &str, scenario: &str) -> Canary {
    Canary::from_fixture(&fixture(id, scenario))
}

/// The catalog fixture `name` at the canary's HOME.
pub fn world(c: &Canary, name: &str) -> World {
    World::new(catalog(name)).at_home(&c.home)
}

/// A plan as the snapshots show it: pretty JSON with the HOME replaced by `<home>`.
pub fn shown(plan: &InstallPlan, home: &Path) -> String {
    serde_json::to_string_pretty(plan)
        .expect("a plan serializes")
        .mark_home(&home.display().to_string())
}

/// Every placement of `placements`, with a name for a failure message.
pub fn each(placements: &[KeyPlacement]) -> Vec<(String, KeyPlacement)> {
    placements.iter().map(|p| (format!("{p:?}"), *p)).collect()
}

/// The keys this module writes must not be shaped like a Kenari key: a fixture is data,
/// and a `kn-` key in it would make `files_holding` lie.
pub fn assert_no_kenari_key_in_fixtures(id: &str) {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = item.path();
            if path.is_dir() {
                walk(&path, found);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                let shaped = text.match_indices("kn-").any(|(i, _)| {
                    text[i + 3..]
                        .chars()
                        .take_while(char::is_ascii_alphanumeric)
                        .count()
                        >= 8
                });
                if shaped {
                    found.push(path);
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/canary")
            .join(id),
        &mut found,
    );
    assert!(found.is_empty(), "kn- keys in fixtures: {found:?}");
}
