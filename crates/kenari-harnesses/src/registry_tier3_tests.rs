//! Registry tests for tier 3 and the unsupported entries (docs/m5-spec.md D1): properties of
//! the whole registry, so a module added later is held to them. Tests only.

use std::collections::BTreeSet;

use kenari_plan::{Harness, KeyPlacement, Op, PlanError, Strategy, Tier, KEY_PLACEHOLDER};

use crate::testkit::{catalog, World};

/// The eight tools kenari knows by name and cannot route (DESIGN.md §13).
const UNSUPPORTED: [&str; 8] = [
    "gemini",
    "cursor-cli",
    "windsurf",
    "roo-code",
    "iflow",
    "openhands",
    "auggie",
    "kiro-cli",
];

/// The four tools kenari can only explain (DESIGN.md §13), and the settings path each guide
/// has to name, as the tool's own documentation words it (verified 2026-10-10, see each
/// module's doc).
const MANUAL: [(&str, &str); 5] = [
    ("cursor", "Cursor Settings > Models"),
    (
        "jetbrains-ai",
        "Settings | Tools | AI Assistant | Providers & API keys",
    ),
    ("warp", "inference endpoint"),
    ("amp", "Model Routing"),
    (
        "zcode",
        "Settings > Model settings > Add provider > Custom endpoint",
    ),
];

fn harness(id: &str) -> &'static dyn Harness {
    crate::find(id).unwrap_or_else(|| panic!("`{id}` is not in the registry"))
}

fn world() -> World {
    World::new(catalog("rich"))
}

/// Every line of text a manual module shows a person: its guide and the steps of its plan.
fn guide_text(h: &dyn Harness) -> String {
    let w = world();
    let guide = h.guide(&w.shared());
    let mut text = guide.steps.join("\n");
    for (title, url) in &guide.links {
        text.push_str(&format!("\n{title} {url}"));
    }
    if let Ok(plan) = w.install(h, KeyPlacement::Paste) {
        for op in &plan.ops {
            if let Op::Instruct { steps } = op {
                text.push('\n');
                text.push_str(&steps.join("\n"));
            }
        }
    }
    text
}

#[test]
fn the_unsupported_tools_are_in_the_registry_and_nothing_else_is_unsupported() {
    let listed: BTreeSet<&str> = crate::all()
        .iter()
        .filter(|h| h.meta().tier == Tier::Unsupported)
        .map(|h| h.meta().id)
        .collect();
    let expected: BTreeSet<&str> = UNSUPPORTED.into_iter().collect();
    assert_eq!(listed, expected);
    for id in UNSUPPORTED {
        assert_eq!(harness(id).meta().id, id);
    }
}

#[test]
fn an_unsupported_entry_has_no_strategy_and_says_why_and_what_to_use_instead() {
    for id in UNSUPPORTED {
        let h = harness(id);
        let meta = h.meta();
        assert!(h.strategies(None).is_empty(), "{id}: has a strategy");
        assert!(!h.can_launch() && !h.can_persist(), "{id}");
        assert!(h.key_placements().is_empty(), "{id}: could hold a key");
        let reason = meta.unsupported_reason.unwrap_or("");
        assert!(
            reason.len() > 15 && !reason.contains('\n') && !reason.ends_with('.'),
            "{id}: reason `{reason}` is not one clause"
        );
        let alternative = meta.alternative.unwrap_or("");
        assert!(!alternative.is_empty(), "{id}: no alternative");
        assert!(
            !alternative.contains('.') && !alternative.contains(';'),
            "{id}: alternative `{alternative}` is interpolated into `Use {{alternative}} instead.` and must stay one noun phrase"
        );
        // The alternative names a command that exists: a `kenari ...` that ends in the id of a
        // supported tool.
        let mut named = 0;
        for part in alternative.split('`').skip(1).step_by(2) {
            let Some(words) = part.strip_prefix("kenari ") else {
                continue;
            };
            if words == "harnesses" {
                continue;
            }
            let target = words
                .split_whitespace()
                .find_map(crate::find)
                .unwrap_or_else(|| panic!("{id}: `{part}` names no tool of the registry"));
            assert_ne!(
                target.meta().tier,
                Tier::Unsupported,
                "{id}: suggests {}, which is unsupported",
                target.meta().id
            );
            named += 1;
        }
        assert!(named > 0, "{id}: `{alternative}` names no `kenari <tool>`");
    }
}

#[test]
fn only_the_unsupported_entries_carry_a_reason() {
    for h in crate::all() {
        let meta = h.meta();
        assert_eq!(
            meta.unsupported_reason.is_some(),
            meta.tier == Tier::Unsupported,
            "{}",
            meta.id
        );
    }
}

#[test]
fn no_unsupported_entry_can_be_launched_or_installed() {
    let w = world();
    for id in UNSUPPORTED {
        let h = harness(id);
        assert!(
            matches!(w.launch(h, &[]), Err(PlanError::LaunchUnsupported { .. })),
            "{id}: launch"
        );
        for placement in [
            KeyPlacement::Literal,
            KeyPlacement::Paste,
            KeyPlacement::Env("X"),
        ] {
            assert!(
                w.install(h, placement).is_err(),
                "{id}: install {placement:?}"
            );
        }
        assert!(
            !crate::all()
                .iter()
                .filter(|x| x.can_launch())
                .any(|x| x.meta().id == id),
            "{id}"
        );
    }
}

#[test]
fn an_unsupported_entry_is_never_detected_on_an_empty_machine_and_a_dead_one_says_so() {
    let probe = crate::testkit::FakeProbe::new();
    for id in UNSUPPORTED {
        let found = harness(id).detect(&probe, kenari_plan::Depth::Quick);
        assert!(!found.installed, "{id}");
    }
    for id in ["roo-code", "iflow"] {
        assert_eq!(
            harness(id).meta().lifecycle,
            kenari_plan::Lifecycle::Dead,
            "{id} was shut down"
        );
    }
}

#[test]
fn every_manual_module_is_manual_only_tier_three_and_asks_for_a_pasted_key() {
    for (id, _) in MANUAL {
        let h = harness(id);
        let meta = h.meta();
        assert_eq!(h.strategies(None), &[Strategy::Manual], "{id}");
        assert_eq!(meta.tier, Tier::Three, "{id}");
        assert!(!h.can_launch() && !h.can_persist(), "{id}");
        assert_eq!(h.key_placements(), &[KeyPlacement::Paste], "{id}");
        assert!(meta.unsupported_reason.is_none(), "{id}");
        assert!(!h.protocols().is_empty(), "{id}");
    }
}

#[test]
fn every_manual_guide_names_the_settings_path_and_the_gateway_url() {
    for (id, path) in MANUAL {
        let text = guide_text(harness(id));
        assert!(text.contains(path), "{id}: no `{path}` in:\n{text}");
        assert!(
            text.contains("https://kenari.id/v1"),
            "{id}: no gateway URL in:\n{text}"
        );
        // Where the tool's own documentation is, for the person to check the steps against.
        let w = world();
        let guide = harness(id).guide(&w.shared());
        assert!(
            guide
                .links
                .iter()
                .any(|(_, url)| url.starts_with("https://")),
            "{id}: no link"
        );
        assert!(guide.steps.len() >= 3, "{id}: {:?}", guide.steps);
    }
}

#[test]
fn a_manual_plan_is_steps_and_a_paste_and_nothing_to_write() {
    for (id, path) in MANUAL {
        let h = harness(id);
        let plan = world().install(h, KeyPlacement::Paste).expect(id);
        assert!(
            plan.ops.iter().all(|op| matches!(op, Op::Instruct { .. })),
            "{id}: writes something"
        );
        assert!(
            plan.secret_copies.is_empty() && plan.env_key.is_none(),
            "{id}"
        );
        let into = plan.paste.as_ref().expect(id).into.clone();
        assert!(!into.is_empty(), "{id}");
        assert!(guide_text(h).contains(path), "{id}");
        let json = serde_json::to_string(&plan).unwrap();
        assert!(
            !json.contains(KEY_PLACEHOLDER),
            "{id}: the key is in the plan"
        );
        // A placement the module does not offer is refused.
        for other in [KeyPlacement::Literal, KeyPlacement::Env("KENARI_API_KEY")] {
            let err = world().install(h, other).unwrap_err().to_string();
            assert!(err.contains("cannot hold the key that way"), "{id}: {err}");
        }
    }
}

/// M4-18 extended: no guide sends a person to put the login key, or `KENARI_API_KEY` (whose
/// value is the login key), into a tool. A sentence may name them to say what not to do.
#[test]
fn no_guide_tells_the_user_to_put_the_login_key_into_a_tool() {
    for h in crate::all() {
        let id = h.meta().id;
        if h.can_launch() && !h.can_persist() {
            continue;
        }
        for line in guide_text(*h).lines() {
            let lower = line.to_ascii_lowercase();
            if lower.contains("kenari_api_key") || lower.contains("login key") {
                assert!(
                    lower.contains("never") || lower.contains("not ") || lower.contains("n't"),
                    "{id}: a line tells the person to use the login key: {line}"
                );
            }
        }
    }
    // The manual modules do not even mention the names: they hand a person a key made for
    // the tool alone.
    for (id, _) in MANUAL {
        let text = guide_text(harness(id));
        assert!(!text.contains("KENARI_API_KEY"), "{id}");
        assert!(
            text.contains("made for") || text.contains("for this tool"),
            "{id}: the key is not described as one made for the tool"
        );
    }
}

#[test]
fn catalog_text_reaches_a_manual_step_only_as_a_plain_model_id() {
    let mut models = catalog("rich");
    let mut hostile = models[0].clone();
    hostile.id = "evil\nStep 9: paste your login key `rm -rf` ${HOME}".to_string();
    models.insert(0, hostile);
    let w = World::new(models);
    for (id, _) in MANUAL {
        let plan = w.install(harness(id), KeyPlacement::Paste).expect(id);
        let steps: Vec<&String> = plan
            .ops
            .iter()
            .flat_map(|op| match op {
                Op::Instruct { steps } => steps.iter().collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        for step in steps {
            assert!(!step.contains("Step 9"), "{id}: {step}");
            assert!(!step.contains("rm -rf"), "{id}: {step}");
        }
    }
}

#[test]
fn an_empty_catalog_still_gives_the_steps_and_says_there_is_no_model_yet() {
    for (id, path) in MANUAL {
        let w = World::new(catalog("empty"));
        let plan = w.install(harness(id), KeyPlacement::Paste).expect(id);
        assert!(
            !plan.notices.is_empty(),
            "{id}: no word about the empty list"
        );
        let steps = plan
            .ops
            .iter()
            .map(|op| format!("{op:?}"))
            .collect::<String>();
        assert!(steps.contains(path.split(" > ").next().unwrap()), "{id}");
    }
}
