//! Claude Code Router (docs/m4-spec.md D3): a `ccr://provider?manifest=...` link and one manual
//! step, no file written. Detection, the plan over the three catalog fixtures, the link, the
//! gateways CCR can import from, and the setup, sync, remove contract on canary HOMEs
//! (docs/m4-platform.md section 6).

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement, Op, Strategy};

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const ID: &str = "claude-code-router";
const LINK: &str =
    "ccr://provider?manifest=https%3A%2F%2Fkenari.id%2F.well-known%2Fccr-provider.json";

fn fixture(scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary/claude-code-router")
        .join(scenario)
        .join("home")
}

fn plan_for(w: &World) -> kenari_plan::InstallPlan {
    w.install(&ClaudeCodeRouter, KeyPlacement::Paste)
        .expect("a valid plan")
}

fn link_of(plan: &kenari_plan::InstallPlan) -> String {
    plan.ops
        .iter()
        .find_map(|op| match op {
            Op::OpenUrl { url } => Some(url.clone()),
            _ => None,
        })
        .expect("a link")
}

// ---- detection ----

#[test]
fn the_app_database_or_the_ccr_program_makes_it_installed() {
    let db = FakeProbe::new().with_file(
        "/home/u/.claude-code-router/config.sqlite",
        "SQLite format 3",
    );
    let found = ClaudeCodeRouter.detect(&db, Depth::Quick);
    assert!(found.installed && found.binary.is_none());
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.claude-code-router/config.sqlite")]
    );
    let cli = FakeProbe::new().with_binary("ccr");
    let found = ClaudeCodeRouter.detect(&cli, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.binary, Some(PathBuf::from("/usr/bin/ccr")));
    assert!(
        !ClaudeCodeRouter
            .detect(&FakeProbe::new(), Depth::Quick)
            .installed
    );
}

#[test]
fn the_database_is_where_ccr_keeps_it_on_each_platform() {
    use kenari_core::paths::Os;
    let none = |_: &str| None;
    let home = Path::new("/home/u");
    assert_eq!(
        database_file(Os::Linux, home, &none),
        Path::new("/home/u/.claude-code-router/config.sqlite")
    );
    assert_eq!(
        database_file(Os::MacOs, home, &none),
        Path::new("/home/u/.claude-code-router/config.sqlite")
    );
    assert_eq!(
        database_file(Os::Windows, home, &|n| (n == "APPDATA")
            .then(|| "C:/Users/u/AppData/Roaming".to_string())),
        Path::new("C:/Users/u/AppData/Roaming/claude-code-router/config.sqlite")
    );
}

// ---- what the module declares ----

#[test]
fn ccr_is_a_persistent_only_deep_link_target_that_holds_its_key_by_paste() {
    let meta = ClaudeCodeRouter.meta();
    assert_eq!(
        (meta.id, meta.name),
        ("claude-code-router", "Claude Code Router")
    );
    assert_eq!(meta.aliases, ["ccr"]);
    assert_eq!(meta.tier, kenari_plan::Tier::Three);
    assert_eq!(meta.kind, kenari_plan::Kind::App);
    assert!(ClaudeCodeRouter.can_persist() && !ClaudeCodeRouter.can_launch());
    assert_eq!(ClaudeCodeRouter.strategies(None), &[Strategy::DeepLink]);
    assert_eq!(ClaudeCodeRouter.key_placements(), &[KeyPlacement::Paste]);
    assert_eq!(
        ClaudeCodeRouter.protocols().len(),
        3,
        "CCR takes all three wires"
    );
    let range = ClaudeCodeRouter.tested().unwrap();
    assert!(range.matches(&"3.1.3".parse().unwrap()));
    assert!(!range.matches(&"3.2.0".parse().unwrap()));
}

#[test]
fn a_placement_the_target_does_not_offer_is_refused() {
    let w = World::new(catalog("rich"));
    for placement in [KeyPlacement::Literal, KeyPlacement::Env("KENARI_API_KEY")] {
        let err = w
            .install(&ClaudeCodeRouter, placement)
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot hold the key that way"), "{err}");
    }
}

// ---- the plan ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    // The link does not depend on the catalog (the model list is the manifest's, live), so
    // the three plans are the same; the snapshots pin that.
    for name in ["rich", "sparse", "empty"] {
        let w = World::new(catalog(name));
        insta::assert_snapshot!(
            format!("paste_{name}"),
            serde_json::to_string_pretty(&plan_for(&w)).unwrap()
        );
    }
}

#[test]
fn the_link_is_the_manifest_of_the_gateway_and_carries_no_key() {
    let plan = plan_for(&World::new(catalog("rich")));
    assert_eq!(link_of(&plan), LINK);
    let text = serde_json::to_string(&plan).unwrap();
    assert!(
        !text.contains("kn-") && !text.contains(kenari_plan::KEY_PLACEHOLDER),
        "{text}"
    );
    assert!(plan.secret_copies.is_empty());
    assert!(matches!(plan.delivery(), KeyDelivery::Paste { .. }));
    assert!(plan.ops.iter().any(|op| matches!(op, Op::Instruct { .. })));
    // No file is written: the app keeps its provider in a database of its own.
    assert!(plan
        .ops
        .iter()
        .all(|op| matches!(op, Op::OpenUrl { .. } | Op::Instruct { .. })));
}

#[test]
fn the_steps_name_the_dialog_and_where_the_key_is_pasted() {
    let plan = plan_for(&World::new(catalog("rich")));
    let steps: String = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::Instruct { steps } => Some(steps.join("\n")),
            _ => None,
        })
        .collect();
    assert!(
        steps.contains("Confirm") && steps.contains("Kenari"),
        "{steps}"
    );
    assert!(
        steps.contains("Paste the Kenari key into: Claude Code Router"),
        "{steps}"
    );
    let into = plan.paste.as_ref().unwrap().into.clone();
    assert!(steps.contains(&into));
    let notices: Vec<&str> = plan.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(
        notices
            .iter()
            .any(|t| t.contains("kenari remove") && t.contains("delete the provider")),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|t| t.contains("live") && t.contains("manifest")),
        "{notices:?}"
    );
}

#[test]
fn a_gateway_ccr_could_not_import_from_is_refused_with_the_reason() {
    // CCR fetches the manifest itself: https only, never a private or local host
    // (`manifest-service.ts`), so a link to such a gateway would only fail in the app.
    for origin in [
        "http://127.0.0.1:4455",
        "http://kenari.example",
        "https://localhost:8443",
        "https://192.168.1.20",
        "https://10.0.0.3:8443",
        "https://127.0.0.1",
        "https://[::1]:8443",
        "https://gw.internal",
        "https://box.local",
    ] {
        let mut w = World::new(catalog("rich"));
        w.gateway = Gateway::parse(origin, true).unwrap();
        let err = w
            .install(&ClaudeCodeRouter, KeyPlacement::Paste)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Claude Code Router") && err.contains(origin),
            "{origin}: {err}"
        );
        assert!(
            err.contains("https") && err.contains("public"),
            "{origin}: {err}"
        );
    }
}

#[test]
fn another_public_https_gateway_gets_its_own_manifest() {
    let mut w = World::new(catalog("rich"));
    w.gateway = Gateway::parse("https://gateway.example.org", false).unwrap();
    assert_eq!(
        link_of(&plan_for(&w)),
        "ccr://provider?manifest=https%3A%2F%2Fgateway.example.org%2F.well-known%2Fccr-provider.json"
    );
    w.gateway = Gateway::parse("https://gw.example.org:8443", false).unwrap();
    assert_eq!(
        link_of(&plan_for(&w)),
        "ccr://provider?manifest=https%3A%2F%2Fgw.example.org%3A8443%2F.well-known%2Fccr-provider.json"
    );
}

// ---- setup then remove ----

#[test]
fn setup_changes_no_file_and_remove_leaves_none_behind_on_a_home_with_ccr() {
    let c = Canary::from_fixture(&fixture("existing"));
    let plan = plan_for(&World::new(catalog("rich")).at_home(&c.home));
    let before = c.snapshot();
    targetkit::install(&c, ID, &plan, KEY);
    assert!(
        before.diff(&c.snapshot()).is_empty(),
        "the app's database is not touched: {:?}",
        before.diff(&c.snapshot())
    );
    // The record keeps the link and the manual step, for `status` and `remove`.
    let record = &c.manifest().harnesses[ID];
    assert!(record
        .manual_steps()
        .iter()
        .any(|s| s.contains("Paste the Kenari key")));
    assert!(c.files_holding(KEY).is_empty());
    targetkit::remove(&c, ID);
    assert!(before.diff(&c.snapshot()).is_empty());
    assert!(!c.manifest().harnesses.contains_key(ID));
}

#[test]
fn the_roundtrip_contract_holds_on_both_homes() {
    let c = Canary::from_fixture(&fixture("existing"));
    let plan = plan_for(&World::new(catalog("rich")).at_home(&c.home));
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    let c = Canary::empty();
    let plan = plan_for(&World::new(catalog("empty")).at_home(&c.home));
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
}

#[test]
fn sync_changes_nothing_because_the_link_is_the_same() {
    let c = Canary::from_fixture(&fixture("existing"));
    let plan = plan_for(&World::new(catalog("rich")).at_home(&c.home));
    targetkit::install(&c, ID, &plan, KEY);
    let again = targetkit::sync(
        &c,
        ID,
        &plan_for(&World::new(catalog("sparse")).at_home(&c.home)),
        KEY,
    );
    assert!(!again.changed(), "{:?}", again.changes);
    targetkit::remove(&c, ID);
}

#[test]
fn the_link_is_never_opened_by_the_test_helpers_and_is_reported() {
    let c = Canary::empty();
    let plan = plan_for(&World::new(catalog("rich")).at_home(&c.home));
    let report = targetkit::install(&c, ID, &plan, KEY);
    let shown = format!("{report:?}");
    assert!(shown.contains("ccr://provider?manifest="), "{shown}");
    targetkit::remove(&c, ID);
}

#[test]
fn the_guide_says_how_to_import_by_hand_and_that_ccr_may_hold_the_key_itself() {
    let w = World::new(catalog("rich"));
    let guide = ClaudeCodeRouter.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("ccr://provider?manifest="), "{text}");
    assert!(text.contains("API key") && text.contains("kenari setup claude-code-router"));
    assert!(!text.contains("kn-"));
    assert!(!guide.links.is_empty());
    assert!(guide
        .links
        .iter()
        .all(|(_, url)| url.starts_with("https://")));
}
