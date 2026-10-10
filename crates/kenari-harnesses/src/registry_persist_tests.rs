//! Registry tests for the persistent half of the harnesses (docs/m4-platform.md): properties
//! every registered target must have, whoever wrote the module.

use kenari_plan::{KeyPlacement, Op};
use serde_json::Value;

use crate::testkit::{catalog, World};

/// M4-35 (P13). `env --harness` refuses every launch-capable harness (R90), and `setup`
/// prints `eval "$(kenari env --harness <id>)"` for an `Env` placement. A module that could
/// both launch and offer `Env` would get advice that the command then refuses.
#[test]
fn a_launch_capable_harness_never_offers_an_env_placement() {
    for harness in crate::all() {
        let meta = harness.meta();
        if !harness.can_launch() {
            continue;
        }
        let env: Vec<&KeyPlacement> = harness
            .key_placements()
            .iter()
            .filter(|p| matches!(p, KeyPlacement::Env(_)))
            .collect();
        assert!(
            env.is_empty(),
            "{} can launch through kenari, so `kenari env --harness {}` refuses it (R90), and it offers {env:?}",
            meta.id,
            meta.id
        );
    }
}

/// Why `pointer` does not address a scalar of `doc`, if it does not.
fn not_a_scalar(doc: &Value, pointer: &str) -> Option<String> {
    match doc.pointer(pointer) {
        None => Some("the value kenari writes has nothing there".to_string()),
        Some(Value::Object(_)) => Some("it is an object".to_string()),
        Some(Value::Array(_)) => Some("it is a list".to_string()),
        Some(_) => None,
    }
}

#[test]
fn the_check_has_teeth() {
    let doc = serde_json::json!({"p": {"updatedAt": "t", "list": [1], "name": "x"}});
    assert_eq!(not_a_scalar(&doc, "/p/updatedAt"), None);
    assert!(not_a_scalar(&doc, "/p").unwrap().contains("object"));
    assert!(not_a_scalar(&doc, "/p/list").unwrap().contains("list"));
    assert!(not_a_scalar(&doc, "/p/missing").is_some());
}

/// M4-33 (F5). M4-1 lets a module list the keys its app rewrites in normal use, and a
/// change to one is not drift. A pointer that names an object hides every edit inside it,
/// so each must address a scalar in the value the module's own plan writes.
#[test]
fn every_volatile_pointer_addresses_a_scalar_in_the_value_kenari_writes() {
    let mut checked = 0;
    for harness in crate::all() {
        let id = harness.meta().id;
        for catalog_name in ["rich", "sparse", "live"] {
            for placement in harness.key_placements() {
                let world = World::new(catalog(catalog_name));
                let Ok(plan) = world.install(*harness, *placement) else {
                    continue;
                };
                for op in &plan.ops {
                    let Op::Patch {
                        path,
                        format,
                        edits,
                        volatile,
                        ..
                    } = op
                    else {
                        continue;
                    };
                    if volatile.is_empty() {
                        continue;
                    }
                    let (text, _) = kenari_edit::apply(*format, "", edits).unwrap_or_else(|e| {
                        panic!("{id}: its edits do not apply to an empty file: {e}")
                    });
                    let doc = kenari_edit::parse(*format, &text).unwrap();
                    for pointer in volatile {
                        checked += 1;
                        if let Some(why) = not_a_scalar(&doc, pointer) {
                            panic!(
                                "{id} ({catalog_name}, {placement:?}) marks {pointer} of {} as a key the app rewrites, but {why}. List only the scalars the app was seen to rewrite (M4-1, M4-33)",
                                path.display()
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(
        checked > 0,
        "no module marks a volatile key, so the check ran on nothing; Cline (VS Code) marks updatedAt"
    );
}
