use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::PlanError;

/// The options a harness accepts in `[harness.<id>]` and `kenari configure <id>`.
#[derive(Debug, Clone, Serialize)]
pub struct OptionSchema {
    pub specs: Vec<OptionSpec>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OptionSpec {
    pub key: &'static str,
    pub kind: OptionValueKind,
    pub help: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub enum OptionValueKind {
    /// A Kenari model id, checked against the catalog.
    Model,
    Effort,
    Preset,
    Bool,
    Choice {
        values: &'static [&'static str],
    },
    /// A routed slot (Claude Code, Codex, Grok): `"native"`, one of `extra`, or
    /// `{ model = "<id>", effort = "<level>" }`.
    Role {
        extra: &'static [&'static str],
    },
}

impl OptionSchema {
    /// `model`, `small_model`, `preset`, `effort`: what most harnesses need.
    pub fn default_models() -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "default Kenari model",
                },
                OptionSpec {
                    key: "small_model",
                    kind: OptionValueKind::Model,
                    help: "model for background tasks, if the harness has one",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which models the harness lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning level to pin, if the harness supports it",
                },
            ],
        }
    }
}

/// Check a `[harness.<id>]` table against `schema` before any plan is built (DESIGN.md
/// §9: unknown keys are errors in `[harness.*]`). Core leaves harness-specific keys to
/// the harness, and a misspelled routing option (`role` for `roles`) otherwise runs a
/// different route without a word.
///
/// A key is accepted when the schema declares it, or declares a dotted key under it
/// (`roles` for `roles.main`); inside such a section, only the declared names are.
/// The error names the offending key and lists every accepted one. Values are not
/// checked here: their shape is the business of whatever reads them.
pub fn validate_options(
    schema: &OptionSchema,
    table: &BTreeMap<String, Value>,
) -> Result<(), PlanError> {
    check_options(schema, table, "")
}

pub(crate) fn check_options(
    schema: &OptionSchema,
    table: &BTreeMap<String, Value>,
    path: &str,
) -> Result<(), PlanError> {
    let at = |key: &str| {
        if path.is_empty() {
            key.to_string()
        } else {
            format!("{path}.{key}")
        }
    };
    let unknown = |key: &str| {
        let accepted: Vec<&str> = schema.specs.iter().map(|spec| spec.key).collect();
        PlanError::Invalid(format!(
            "unknown key \"{}\"; accepted keys: {}",
            at(key),
            accepted.join(", ")
        ))
    };
    for (key, value) in table {
        let section: Vec<&str> = schema
            .specs
            .iter()
            .filter_map(|spec| spec.key.strip_prefix(key.as_str())?.strip_prefix('.'))
            .collect();
        if section.is_empty() {
            if !schema.specs.iter().any(|spec| spec.key == key) {
                return Err(unknown(key));
            }
            continue;
        }
        match value {
            Value::Null => {}
            Value::Object(inner) => {
                if let Some(bad) = inner.keys().find(|k| !section.contains(&k.as_str())) {
                    return Err(unknown(&format!("{key}.{bad}")));
                }
            }
            _ => {
                return Err(PlanError::Invalid(format!(
                    "{} must be a table with {}",
                    at(key),
                    section.join(", ")
                )))
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
