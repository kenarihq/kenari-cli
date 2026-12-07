//! Every supported coding tool. DESIGN.md §13. Harness modules are pure: see
//! `kenari_plan::Harness`.

use kenari_plan::Harness;

pub mod aider;
pub mod amp;
pub mod claude;
pub mod claude_code_router;
pub mod cline;
pub mod cline_vscode;
pub mod codex;
pub mod continue_ide;
pub mod copilot;
pub mod copilot_cli;
pub mod crush;
pub mod cursor;
pub mod droid;
pub mod dsh;
pub mod goose;
pub mod grok;
pub mod hermes;
pub mod jetbrains_ai;
pub mod junie;
pub mod kilo;
pub mod kimi;
pub mod omp;
pub mod openclaw;
pub mod opencode;
pub mod pi;
pub mod qwen;
pub mod unsupported;
pub mod vibe;
pub mod warp;
pub mod zcode;
pub mod zed;
pub mod zoo_code;

mod common;
#[cfg(feature = "fake-target")]
pub mod fake_target;
mod gwmodel;
pub mod install_cmd;
mod manual;

pub use install_cmd::{install_command, InstallCommand};
#[cfg(test)]
mod manual_tests;
mod ocfamily;
mod persist;
#[cfg(test)]
mod persist_testkit;
#[cfg(test)]
mod registry_persist_tests;
#[cfg(test)]
mod registry_tests;
#[cfg(test)]
mod registry_tier3_tests;
mod roles;
#[cfg(test)]
mod testkit;
mod vscode;

/// All harnesses, in the order `kenari harnesses` lists them.
pub fn all() -> &'static [&'static dyn Harness] {
    #[cfg(feature = "fake-target")]
    if fake_target::enabled() {
        return fake_target::registry();
    }
    builtin()
}

fn builtin() -> &'static [&'static dyn Harness] {
    // A static, not a promoted constant: the unsupported entries are statics themselves.
    static REGISTRY: &[&dyn Harness] = &[
        &claude::Claude,
        &codex::Codex,
        &grok::Grok,
        &opencode::OpenCode,
        &kilo::Kilo,
        &crush::Crush,
        &kimi::Kimi,
        &pi::Pi,
        &vibe::Vibe,
        &droid::Droid,
        &qwen::Qwen,
        &goose::Goose,
        &aider::Aider,
        &hermes::Hermes,
        &cline::Cline,
        &copilot_cli::CopilotCli,
        &dsh::Dsh,
        &omp::Omp,
        &cline_vscode::ClineVsCode,
        &zoo_code::ZooCode,
        &continue_ide::Continue,
        &claude_code_router::ClaudeCodeRouter,
        &junie::Junie,
        &openclaw::OpenClaw,
        &zed::Zed,
        &copilot::Copilot,
        &cursor::Cursor,
        &jetbrains_ai::JetBrainsAi,
        &warp::Warp,
        &amp::Amp,
        &zcode::ZCode,
        &unsupported::GEMINI,
        &unsupported::CURSOR_CLI,
        &unsupported::WINDSURF,
        &unsupported::ROO_CODE,
        &unsupported::IFLOW,
        &unsupported::OPENHANDS,
        &unsupported::AUGGIE,
        &unsupported::KIRO_CLI,
    ];
    REGISTRY
}

/// The passthrough guard each harness declares (R61), by registry id. A harness added
/// without one fails the registry test that asks for it.
#[cfg(test)]
pub(crate) fn guard_of(id: &str) -> &'static common::Guard {
    match id {
        "claude" => &claude::GUARD,
        "codex" => &codex::GUARD,
        "grok" => &grok::GUARD,
        "opencode" => &opencode::GUARD,
        "kilo" => &kilo::GUARD,
        "crush" => &crush::GUARD,
        "kimi" => &kimi::GUARD,
        "pi" => &pi::GUARD,
        "vibe" => &vibe::GUARD,
        "droid" => &droid::GUARD,
        "qwen" => &qwen::GUARD,
        "goose" => &goose::GUARD,
        "aider" => &aider::GUARD,
        "hermes" => &hermes::GUARD,
        "cline" => &cline::GUARD,
        "copilot-cli" => &copilot_cli::GUARD,
        "dsh" => &dsh::GUARD,
        "omp" => &omp::GUARD,
        other => panic!("{other} declares no passthrough guard: add it to `guard_of`"),
    }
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
        assert!(codex.matches(&"0.162.1".parse().unwrap()));
        assert!(!codex.matches(&"0.163.0".parse().unwrap()));
        let claude = find("claude").unwrap().tested().unwrap();
        assert!(claude.matches(&"2.1.290".parse().unwrap()));
        assert!(!claude.matches(&"2.2.0".parse().unwrap()));
    }

    // R43 through the real schemas: F6's example, `role` for `roles`, must be refused
    // by name instead of launching with native roles. Harnesses without slots have no
    // `roles` to misspell, but the same typo is an unknown key there too.
    #[test]
    fn a_misspelled_roles_key_is_refused_by_every_harness() {
        for harness in all() {
            let id = harness.meta().id;
            let has_slots = harness
                .options()
                .specs
                .iter()
                .any(|spec| spec.key.starts_with("roles."));
            let given = if has_slots {
                json!({"roles": {}, "role": {"sonnet": {}}})
            } else {
                json!({"role": {"sonnet": {}}})
            };
            let err = harness
                .validate_options(&table(given))
                .expect_err(id)
                .to_string();
            assert!(
                err.contains(&format!("unknown key \"harness.{id}.role\"")),
                "{err}"
            );
            // An unsupported entry takes no option at all, so it has no accepted key to list.
            if let Some(spec) = harness.options().specs.first() {
                assert!(
                    err.contains(&format!("accepted keys: {}", spec.key)),
                    "{err}"
                );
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
