//! The fake targets, which are also the model of a target module's tests
//! (docs/m4-platform.md): detection, plan snapshots over the three catalog fixtures, the
//! setup, sync, remove contract on canary HOMEs, drift both ways, and the key rules.

use std::path::{Path, PathBuf};

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement};

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";

fn fixture(id: &str, scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary")
        .join(id)
        .join(scenario)
        .join("home")
}

fn canary(id: &str, scenario: &str) -> Canary {
    Canary::from_fixture(&fixture(id, scenario))
}

fn world(c: &Canary, catalog_name: &str) -> World {
    World::new(catalog(catalog_name)).at_home(&c.home)
}

// ---- detection ----

#[test]
fn a_target_is_installed_when_its_directory_is_and_its_version_is_in_a_file() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.config/fake-literal/VERSION", "1.2.3\n")
        .with_file("/home/u/.config/fake-literal/settings.jsonc", "{}");
    let found = LITERAL.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(
        found.version.as_ref().map(ToString::to_string).as_deref(),
        Some("1.2.3")
    );
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.config/fake-literal/settings.jsonc")]
    );
    let absent = LITERAL.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!absent.installed && absent.version.is_none());
}

#[test]
fn the_fakes_are_persistent_only_and_declare_how_they_hold_the_key() {
    for (fake, placements) in [
        (&LITERAL, vec![KeyPlacement::Literal, KeyPlacement::Paste]),
        (&PASTE, vec![KeyPlacement::Paste]),
        (&ENV, vec![KeyPlacement::Env(ENV_KEY_VARIABLE)]),
    ] {
        assert!(
            fake.can_persist() && !fake.can_launch(),
            "{}",
            fake.meta().id
        );
        assert_eq!(fake.key_placements(), placements.as_slice());
        assert!(fake.launch_is_unsupported());
    }
}

trait LaunchUnsupported {
    fn launch_is_unsupported(&self) -> bool;
}
impl LaunchUnsupported for Fake {
    fn launch_is_unsupported(&self) -> bool {
        let w = World::new(Vec::new());
        w.launch(self, &[]).is_err()
    }
}

#[test]
fn the_manual_fake_has_neither_a_launch_nor_a_persistent_route_and_only_steps() {
    assert!(!MANUAL.can_launch() && !MANUAL.can_persist());
    assert!(MANUAL.key_placements().is_empty());
    let c = Canary::empty();
    let w = world(&c, "rich");
    assert!(w.install(&MANUAL, KeyPlacement::Paste).is_err());
    assert!(!MANUAL.guide(&w.shared()).steps.is_empty());
}

#[test]
fn a_placement_the_target_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    assert!(w.install(&PASTE, KeyPlacement::Literal).is_err());
    assert!(w.install(&ENV, KeyPlacement::Paste).is_err());
    assert!(w.install(&LITERAL, KeyPlacement::Env("X")).is_err());
}

// ---- plan snapshots over the catalog fixtures ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty"] {
        let c = Canary::empty();
        let w = world(&c, name);
        let home = c.home.display().to_string();
        let shown = |plan: &kenari_plan::InstallPlan| {
            serde_json::to_string_pretty(plan)
                .unwrap()
                .replace(&home, "<home>")
        };
        let literal = w.install(&LITERAL, KeyPlacement::Literal).unwrap();
        let paste = w.install(&LITERAL, KeyPlacement::Paste).unwrap();
        let env = w
            .install(&ENV, KeyPlacement::Env(ENV_KEY_VARIABLE))
            .unwrap();
        insta::assert_snapshot!(format!("literal_{name}"), shown(&literal));
        insta::assert_snapshot!(format!("paste_{name}"), shown(&paste));
        insta::assert_snapshot!(format!("env_{name}"), shown(&env));
    }
}

#[test]
fn each_placement_yields_one_delivery() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    assert_eq!(
        w.install(&LITERAL, KeyPlacement::Literal)
            .unwrap()
            .delivery(),
        KeyDelivery::Literal
    );
    assert!(matches!(
        w.install(&LITERAL, KeyPlacement::Paste).unwrap().delivery(),
        KeyDelivery::Paste { .. }
    ));
    assert!(matches!(
        w.install(&ENV, KeyPlacement::Env(ENV_KEY_VARIABLE))
            .unwrap()
            .delivery(),
        KeyDelivery::Env { .. }
    ));
}

#[test]
fn an_empty_catalog_installs_an_empty_list_and_says_so() {
    let c = Canary::empty();
    let plan = world(&c, "empty")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    assert_eq!(plan.notices.len(), 1);
    assert!(
        plan.notices[0].text.contains("no model"),
        "{:?}",
        plan.notices
    );
}

// ---- setup then remove: byte-identical on the canary HOMEs ----

#[test]
fn literal_setup_then_remove_is_byte_identical_on_a_home_with_the_users_own_providers_and_comments()
{
    let c = canary("fake-literal", "existing");
    let plan = world(&c, "rich")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    let installed = targetkit::assert_roundtrip(&c, "fake-literal", &plan, KEY);
    assert!(!installed.0.is_empty());
}

#[test]
fn the_users_own_content_is_kept_while_kenari_is_set_up() {
    let c = canary("fake-literal", "existing");
    let plan = world(&c, "rich")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    targetkit::install(&c, "fake-literal", &plan, KEY);
    let text = c.read(".config/fake-literal/settings.jsonc");
    for kept in [
        "// Fake Literal settings. My own providers, and my own comments.",
        "\"theme\": \"solarized\", // do not touch",
        "\"api_key\": \"sk-not-a-kenari-key\" // for the local proxy",
        "\"default_provider\"",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    assert!(text.contains(KEY), "the copy the person agreed to is there");
}

#[test]
fn paste_setup_writes_no_key_anywhere_and_removes_cleanly() {
    let c = canary("fake-literal", "existing");
    let plan = world(&c, "rich")
        .install(&LITERAL, KeyPlacement::Paste)
        .unwrap();
    targetkit::assert_roundtrip(&c, "fake-literal", &plan, KEY);
    let c = canary("fake-paste", "fresh");
    let plan = world(&c, "live")
        .install(&PASTE, KeyPlacement::Paste)
        .unwrap();
    targetkit::install(&c, "fake-paste", &plan, KEY);
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
    assert!(c.manifest().harnesses["fake-paste"]
        .manual_steps()
        .iter()
        .any(|s| s.contains("Paste the Kenari key")));
    targetkit::remove(&c, "fake-paste");
}

#[test]
fn env_setup_names_the_variable_and_holds_no_copy_and_leaves_the_users_other_files() {
    let c = canary("fake-env", "existing");
    let plan = world(&c, "rich")
        .install(&ENV, KeyPlacement::Env(ENV_KEY_VARIABLE))
        .unwrap();
    targetkit::assert_roundtrip(&c, "fake-env", &plan, KEY);
    targetkit::install(&c, "fake-env", &plan, KEY);
    assert!(c
        .read(".config/fake-env/kenari.toml")
        .contains(ENV_KEY_VARIABLE));
    assert!(c.files_holding(KEY).is_empty());
    assert!(c
        .read(".config/fake-env/other.toml")
        .contains("provider.mine"));
}

#[test]
fn a_fresh_home_with_only_the_app_directory_round_trips_and_leaves_no_directory_behind() {
    let c = canary("fake-literal", "fresh");
    let plan = world(&c, "sparse")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    targetkit::assert_roundtrip(&c, "fake-literal", &plan, KEY);
    // A HOME with no app directory at all: the app was never started. The directory
    // kenari makes is taken away again.
    let c = Canary::empty();
    let plan = world(&c, "rich")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    targetkit::assert_roundtrip(&c, "fake-literal", &plan, KEY);
}

#[test]
fn an_empty_catalog_round_trips_too() {
    let c = canary("fake-literal", "existing");
    let plan = world(&c, "empty")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    targetkit::assert_roundtrip(&c, "fake-literal", &plan, KEY);
}

// ---- sync and drift (DESIGN 5.6) ----

fn settings(c: &Canary) -> PathBuf {
    c.at(".config/fake-literal/settings.jsonc")
}

fn set_up(c: &Canary, catalog_name: &str) -> kenari_plan::InstallPlan {
    let plan = world(c, catalog_name)
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    targetkit::install(c, "fake-literal", &plan, KEY);
    plan
}

#[test]
fn sync_re_renders_a_new_catalog_over_the_recorded_setup() {
    let c = canary("fake-literal", "existing");
    set_up(&c, "sparse");
    let rich = world(&c, "rich")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    let report = targetkit::sync(&c, "fake-literal", &rich, KEY);
    assert!(report.changed());
    targetkit::remove(&c, "fake-literal");
    // The first user file is back exactly: the setup's own earlier values are not what remove restores.
    assert!(c
        .read(".config/fake-literal/settings.jsonc")
        .contains("sk-not-a-kenari-key"));
}

#[test]
fn an_edit_inside_kenaris_keys_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("fake-literal", "existing");
    let plan = set_up(&c, "rich");
    let text = std::fs::read_to_string(settings(&c)).unwrap();
    std::fs::write(
        settings(&c),
        text.replace("\"name\": \"Kenari\"", "\"name\": \"My Kenari\""),
    )
    .unwrap();
    let edited = std::fs::read(settings(&c)).unwrap();

    let opts = targetkit::opts_for(&plan);
    let err = install::sync("fake-literal", &plan, KEY, &c.paths, &opts)
        .unwrap_err()
        .to_string();
    assert!(err.contains("/providers/kenari"), "{err}");
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("My Kenari"), "{err}");
    assert_eq!(
        std::fs::read(settings(&c)).unwrap(),
        edited,
        "sync wrote nothing"
    );

    let err = install::remove("fake-literal", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("My Kenari"), "{err}");
    assert_eq!(
        std::fs::read(settings(&c)).unwrap(),
        edited,
        "remove wrote nothing"
    );
    assert!(
        c.manifest().harnesses.contains_key("fake-literal"),
        "and the record stays"
    );
}

#[test]
fn an_edit_outside_kenaris_keys_survives_sync_and_remove() {
    let c = canary("fake-literal", "existing");
    let plan = set_up(&c, "rich");
    let text = std::fs::read_to_string(settings(&c)).unwrap();
    std::fs::write(settings(&c), text.replace("solarized", "gruvbox")).unwrap();
    let again = targetkit::sync(&c, "fake-literal", &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    assert!(c
        .read(".config/fake-literal/settings.jsonc")
        .contains("gruvbox"));
    targetkit::remove(&c, "fake-literal");
    let after = c.read(".config/fake-literal/settings.jsonc");
    assert!(
        after.contains("gruvbox") && !after.contains("solarized"),
        "{after}"
    );
    assert!(!after.contains("Kenari"), "{after}");
}

#[test]
fn rotating_the_key_rewrites_the_copy_and_the_old_one_stays_only_in_a_tracked_backup() {
    let c = canary("fake-literal", "existing");
    let plan = set_up(&c, "rich");
    let new_key = "kn-d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2";
    let report = targetkit::sync(&c, "fake-literal", &plan, new_key);
    assert!(report.changed());
    assert_eq!(c.files_holding(new_key), vec![settings(&c)]);
    // The old key survives only in the backup kenari took of the file before rewriting it,
    // which the manifest tracks as a secret copy so remove and logout purge it.
    let old: Vec<PathBuf> = c.files_holding(KEY);
    assert!(old.iter().all(|p| p.starts_with(&c.paths.state)), "{old:?}");
    let tracked: Vec<PathBuf> = c.manifest().harnesses["fake-literal"]
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert!(
        old.iter().all(|p| tracked.contains(p)),
        "{old:?} not in {tracked:?}"
    );
    targetkit::remove(&c, "fake-literal");
    assert!(c.files_holding(new_key).is_empty() && c.files_holding(KEY).is_empty());
}

// ---- the secret-copy rules ----

#[test]
fn the_key_is_only_where_the_plan_declared_a_copy_and_remove_purges_it() {
    let c = canary("fake-literal", "existing");
    let plan = set_up(&c, "rich");
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    assert_eq!(plan.secret_copies.len(), 1);
    // A second install over the first keeps a backup of the file; it is purged by remove.
    targetkit::sync(
        &c,
        "fake-literal",
        &world(&c, "sparse")
            .install(&LITERAL, KeyPlacement::Literal)
            .unwrap(),
        KEY,
    );
    targetkit::remove(&c, "fake-literal");
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("fake-literal", "existing");
    let plan = world(&c, "rich")
        .install(&LITERAL, KeyPlacement::Literal)
        .unwrap();
    let before = c.snapshot();
    let err = install::install(
        "fake-literal",
        &plan,
        KEY,
        &c.paths,
        &InstallOpts::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}
