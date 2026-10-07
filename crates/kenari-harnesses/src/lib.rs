//! Every supported coding tool. DESIGN.md §13. Harness modules are pure: see
//! `kenari_plan::Harness`.

use kenari_plan::Harness;

pub mod aider;
pub mod claude;
pub mod cline;
pub mod codex;
pub mod grok;
pub mod hermes;

mod common;
mod modelmap;
mod roles;
#[cfg(test)]
mod testkit;

/// All harnesses, in the order `kenari harnesses` lists them.
pub fn all() -> &'static [&'static dyn Harness] {
    &[
        &claude::Claude,
        &codex::Codex,
        &grok::Grok,
        &aider::Aider,
        &hermes::Hermes,
        &cline::Cline,
    ]
}

pub fn find(id_or_alias: &str) -> Option<&'static dyn Harness> {
    let needle = id_or_alias.to_ascii_lowercase();
    all()
        .iter()
        .copied()
        .find(|h| h.meta().id == needle || h.meta().aliases.contains(&needle.as_str()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{json, Value};

    use super::*;

    fn table(value: Value) -> BTreeMap<String, Value> {
        match value {
            Value::Object(map) => map.into_iter().collect(),
            other => panic!("not a table: {other}"),
        }
    }

    // R44: a tested range has an upper bound below the next minor, so a release nobody
    // ran the module against is reported as outside it. `None` is "not verified yet".
    #[test]
    fn tested_ranges_are_bounded_or_absent() {
        for harness in all() {
            let id = harness.meta().id;
            if let Some(range) = harness.tested() {
                for far in ["99.0.0", "0.999.0", "2.99.0"] {
                    assert!(
                        !range.matches(&far.parse().unwrap()),
                        "{id}: {range} claims {far} was tested"
                    );
                }
            }
        }
        assert!(find("grok").unwrap().tested().is_none());
        let codex = find("codex").unwrap().tested().unwrap();
        assert!(codex.matches(&"0.144.1".parse().unwrap()));
        assert!(codex.matches(&"0.144.9".parse().unwrap()));
        assert!(!codex.matches(&"0.145.0".parse().unwrap()));
        let claude = find("claude").unwrap().tested().unwrap();
        assert!(claude.matches(&"2.1.290".parse().unwrap()));
        assert!(!claude.matches(&"2.2.0".parse().unwrap()));
    }

    // R43 through the real schemas: F6's example, `role` for `roles`, must be refused
    // by name instead of launching with native roles.
    #[test]
    fn a_misspelled_roles_key_is_refused_by_every_harness() {
        for harness in all() {
            let id = harness.meta().id;
            let err = harness
                .validate_options(&table(json!({"roles": {}, "role": {"sonnet": {}}})))
                .expect_err(id)
                .to_string();
            assert!(
                err.contains(&format!("unknown key \"harness.{id}.role\"")),
                "{err}"
            );
            // Only the slot-routed harnesses (Claude Code, Codex, Grok) take `roles`; the
            // others list their own keys, which never include a slot.
            let accepted: Vec<&str> = harness.options().specs.iter().map(|s| s.key).collect();
            assert!(
                err.contains(&format!("accepted keys: {}", accepted.join(", "))),
                "{err}"
            );
            if accepted.iter().any(|k| k.starts_with("roles.")) {
                assert!(err.contains("accepted keys: roles.main"), "{err}");
            }
        }
    }

    #[test]
    fn an_unknown_slot_is_refused_with_the_slot_list() {
        let err = find("claude")
            .unwrap()
            .validate_options(&table(json!({"roles": {"sonet": "native"}})))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("unknown key \"harness.claude.roles.sonet\""),
            "{err}"
        );
        assert!(err.contains("roles.sonnet"), "{err}");
    }

    #[test]
    fn every_key_a_harness_declares_is_accepted() {
        for harness in all() {
            let mut roles = serde_json::Map::new();
            let mut table_ = serde_json::Map::new();
            for spec in harness.options().specs {
                match spec.key.strip_prefix("roles.") {
                    Some(slot) => {
                        roles.insert(slot.to_string(), json!("native"));
                    }
                    None => {
                        table_.insert(spec.key.to_string(), json!("x"));
                    }
                }
            }
            if !roles.is_empty() {
                table_.insert("roles".into(), Value::Object(roles));
            }
            harness
                .validate_options(&table(Value::Object(table_)))
                .unwrap_or_else(|e| panic!("{}: {e}", harness.meta().id));
        }
    }
}
