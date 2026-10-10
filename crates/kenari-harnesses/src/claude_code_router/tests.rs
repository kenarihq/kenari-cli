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

/// What detection says of a machine with the CCR 3 release the module was tested on.
fn ccr3() -> Detection {
    Detection {
        installed: true,
        version: Some("3.1.3".parse().unwrap()),
        ..Detection::default()
    }
}

fn plan_with(
    w: &World,
    detection: &Detection,
) -> Result<kenari_plan::InstallPlan, kenari_plan::PlanError> {
    ClaudeCodeRouter.install(&kenari_plan::InstallCx {
        shared: w.shared(),
        detection,
        placement: KeyPlacement::Paste,
    })
}

fn plan_for(w: &World) -> kenari_plan::InstallPlan {
    plan_with(w, &ccr3()).expect("a valid plan")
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

// ---- M4-21: only a CCR that handles the link is sent one ----
//
// `ccr://` is registered by the desktop app of CCR 3 (electron-builder `protocols`, present from
// v3.0.0: `src/shared/deep-link.ts` and `src/main/provider-manifest-service.ts` exist at that tag and
// not at v2.0.0). The npm package `@musistudio/claude-code-router` is the same version line, but 1.x
// and 2.x are a CLI with a JSON config and no handler, and `ccr` has no `--version`.

const PACKAGE: &str = "/opt/n/lib/node_modules/@musistudio/claude-code-router/package.json";

fn ccr_cli(version: &str) -> FakeProbe {
    FakeProbe::new()
        .with_binary("ccr")
        .with_link(
            "/usr/bin/ccr",
            "/opt/n/lib/node_modules/@musistudio/claude-code-router/dist/main/cli.js",
        )
        .with_file(
            PACKAGE,
            &format!(r#"{{"name":"@musistudio/claude-code-router","version":"{version}"}}"#),
        )
}

#[test]
fn the_version_is_read_from_the_package_the_ccr_program_belongs_to() {
    let found = ClaudeCodeRouter.detect(&ccr_cli("3.1.3"), Depth::Quick);
    assert_eq!(found.version.unwrap().to_string(), "3.1.3");
    let old = ClaudeCodeRouter.detect(&ccr_cli("1.0.73"), Depth::Quick);
    assert_eq!(old.version.unwrap().to_string(), "1.0.73");
    // A package.json of another package on the way up is not CCR's.
    let other = FakeProbe::new()
        .with_binary("ccr")
        .with_link("/usr/bin/ccr", "/opt/n/lib/node_modules/other/cli.js")
        .with_file(
            "/opt/n/lib/node_modules/other/package.json",
            r#"{"name":"other","version":"9.9.9"}"#,
        );
    assert!(ClaudeCodeRouter
        .detect(&other, Depth::Quick)
        .version
        .is_none());
    // The macOS app bundle names its version in Info.plist.
    let mac = FakeProbe::new().with_file(
        "/Applications/Claude Code Router.app/Contents/Info.plist",
        "<plist><dict><key>CFBundleName</key><string>Claude Code Router</string>\n<key>CFBundleShortVersionString</key>\n<string>3.1.2</string></dict></plist>",
    );
    let found = ClaudeCodeRouter.detect(&mac, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.version.unwrap().to_string(), "3.1.2");
    // A database alone (the desktop app on Linux or Windows, or the CLI's own) names no version.
    let db = FakeProbe::new().with_file("/home/u/.claude-code-router/config.sqlite", "SQLite");
    assert!(ClaudeCodeRouter.detect(&db, Depth::Quick).version.is_none());
}

#[test]
fn an_older_or_unknown_version_gets_a_manual_step_and_no_key() {
    let w = World::new(catalog("rich"));
    let mut cases = vec![(None, "could not read the version")];
    for old in ["1.0.73", "2.0.0"] {
        cases.push((Some(old), "older than 3.0.0"));
    }
    for (version, reason) in cases {
        let detection = Detection {
            installed: true,
            version: version.map(|v| v.parse().unwrap()),
            ..Detection::default()
        };
        let plan = plan_with(&w, &detection).unwrap();
        assert_eq!(
            plan.delivery(),
            KeyDelivery::None,
            "{version:?}: no key is minted"
        );
        assert!(
            plan.ops.iter().all(|op| !matches!(op, Op::OpenUrl { .. })),
            "{version:?}: the link goes nowhere on a CCR that cannot take it"
        );
        let steps: Vec<String> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Instruct { steps } => Some(steps.join("\n")),
                _ => None,
            })
            .collect();
        let steps = steps.join("\n");
        assert!(
            steps.contains("3.0.0") && steps.contains("API Keys") && steps.contains(LINK),
            "{version:?}: {steps}"
        );
        assert!(
            plan.notices.iter().any(|n| n.text.contains(reason)),
            "{version:?}: {:?}",
            plan.notices
        );
    }
    // 3.0.0 and later get the link and a key.
    for good in ["3.0.0", "3.1.3", "3.2.0"] {
        let detection = Detection {
            installed: true,
            version: Some(good.parse().unwrap()),
            ..Detection::default()
        };
        let plan = plan_with(&w, &detection).unwrap();
        assert!(
            matches!(plan.delivery(), KeyDelivery::Paste { .. }),
            "{good}"
        );
        assert_eq!(link_of(&plan), LINK);
    }
}
