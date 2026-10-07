//! Model slots ("roles") for the three harnesses that mix native and Kenari models:
//! Claude Code, Codex and Grok Build. DESIGN.md §5.5.
//!
//! The user's choice arrives as `[harness.<id>.roles]` in `Choices::options["roles"]`,
//! already shaped the way core's config writes it: `"native"`, `"picker"`, `"inherit"`
//! or `{ model = "<id>", effort = "<level>" }`. This module checks it against the
//! slots a harness has, turns it into one value everything else reads, and renders the
//! JSON the router hooks are configured with.

use std::collections::BTreeMap;

use kenari_core::config::Role;
use kenari_core::model::is_valid_model_id;
use kenari_plan::{OptionSpec, OptionValueKind, PlanError, SharedCx};
use serde_json::{json, Map, Value};

/// One slot a harness has, and what it may be set to besides `native` and a model.
pub(crate) struct SlotDef {
    pub name: &'static str,
    /// `"picker"` and `"inherit"`, where the harness has them.
    pub extras: &'static [&'static str],
    pub default: Role,
    pub help: &'static str,
}

impl SlotDef {
    pub(crate) fn spec(&self, key: &'static str) -> OptionSpec {
        OptionSpec {
            key,
            kind: OptionValueKind::Role { extra: self.extras },
            help: self.help,
        }
    }
}

/// A slot routed to a Kenari model.
pub(crate) struct Fixed<'a> {
    pub slot: &'static str,
    /// The bare id, without `kenari/`.
    pub model: &'a str,
    pub effort: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub(crate) struct Roles {
    harness: &'static str,
    /// In the harness's own slot order.
    slots: Vec<(&'static str, Role)>,
}

impl Roles {
    /// Validate `options["roles"]` against `defs`. Slots the user left out take the
    /// slot's default (`native`, or `inherit` for Codex review and subagents).
    pub(crate) fn resolve(
        harness: &'static str,
        options: &BTreeMap<String, Value>,
        defs: &[SlotDef],
    ) -> Result<Roles, PlanError> {
        let given = match options.get("roles") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => {
                return Err(PlanError::Invalid(format!(
                    "harness.{harness}.roles must be a table of slots"
                )))
            }
        };
        let known: Vec<&str> = defs.iter().map(|d| d.name).collect();
        if let Some(unknown) = given.keys().find(|k| !known.contains(&k.as_str())) {
            return Err(PlanError::Invalid(format!(
                "unknown role \"{harness}.{unknown}\"; {harness} has {}",
                known.join(", ")
            )));
        }
        let mut slots = Vec::with_capacity(defs.len());
        for def in defs {
            let role = match given.get(def.name) {
                None => def.default.clone(),
                Some(value) => parse_role(harness, def, value)?,
            };
            slots.push((def.name, role));
        }
        Ok(Roles { harness, slots })
    }

    pub(crate) fn get(&self, slot: &str) -> &Role {
        self.slots
            .iter()
            .find(|(name, _)| *name == slot)
            .map(|(_, role)| role)
            .unwrap_or(&Role::Native)
    }

    pub(crate) fn set(&mut self, slot: &str, role: Role) {
        if let Some(entry) = self.slots.iter_mut().find(|(name, _)| *name == slot) {
            entry.1 = role;
        }
    }

    /// Leave a slot out of what is shown to the user (Grok's follow-the-parent slot).
    pub(crate) fn hide(&mut self, slot: &str) {
        self.slots.retain(|(name, _)| *name != slot);
    }

    /// The model and pinned effort of a slot that runs on Kenari.
    pub(crate) fn fixed(&self, slot: &str) -> Option<(&str, Option<&str>)> {
        match self.get(slot) {
            Role::Model { model, effort } => Some((model.as_str(), effort.as_deref())),
            _ => None,
        }
    }

    pub(crate) fn is_fixed(&self, slot: &str) -> bool {
        self.fixed(slot).is_some()
    }

    pub(crate) fn fixed_slots(&self) -> impl Iterator<Item = Fixed<'_>> {
        self.slots.iter().filter_map(|(slot, role)| match role {
            Role::Model { model, effort } => Some(Fixed {
                slot,
                model: model.as_str(),
                effort: effort.as_deref(),
            }),
            _ => None,
        })
    }

    pub(crate) fn any_fixed(&self) -> bool {
        self.fixed_slots().next().is_some()
    }

    /// Whether any slot sends traffic to Kenari: a fixed model, or a picker that lists
    /// Kenari models next to the native ones.
    pub(crate) fn routes_to_kenari(&self) -> bool {
        self.slots.iter().any(|(_, role)| role.routes_to_kenari())
    }

    pub(crate) fn all_fixed(&self) -> bool {
        self.slots
            .iter()
            .all(|(_, role)| matches!(role, Role::Model { .. }))
    }

    /// Every fixed model must be one the gateway lists: a model that was removed fails
    /// closed here instead of as a 400 mid-session.
    pub(crate) fn check_catalog(&self, cx: &SharedCx<'_>) -> Result<(), PlanError> {
        for fixed in self.fixed_slots() {
            if cx.model(fixed.model).is_none() {
                return Err(PlanError::Invalid(format!(
                    "model \"kenari/{}\" ({}.{}) is not in the Kenari catalog. Run: kenari models",
                    fixed.model, self.harness, fixed.slot
                )));
            }
        }
        Ok(())
    }

    /// `{ "<model id>": "<effort>" }` for every fixed slot that pins a level. When two
    /// slots share a model the later slot's pin wins, as in the Node CLI.
    pub(crate) fn effort_pins(&self) -> Value {
        let mut pins = Map::new();
        for fixed in self.fixed_slots() {
            if let Some(effort) = fixed.effort {
                pins.insert(fixed.model.to_string(), json!(effort));
            }
        }
        Value::Object(pins)
    }

    /// The configuration a router hook set is built from, in the shape the Node CLI's
    /// config used so the router port is mechanical:
    ///
    /// ```json
    /// { "roles": { "main": {"mode": "native"},
    ///              "sonnet": {"mode": "fixed", "model": "kenari/glm-5-2", "effort": "max"} },
    ///   "effort_pins": { "glm-5-2": "max" } }
    /// ```
    ///
    /// A fixed role's `model` keeps the `kenari/` prefix, because that prefix is what
    /// marks a request as Kenari's. `effort_pins` is keyed by the bare model id.
    pub(crate) fn hooks_config(&self) -> Value {
        let mut roles = Map::new();
        for (slot, role) in &self.slots {
            let value = match role {
                Role::Native => json!({"mode": "native"}),
                Role::Picker => json!({"mode": "picker"}),
                Role::Inherit => json!({"mode": "inherit"}),
                Role::Model { model, effort } => {
                    let mut fixed = json!({"mode": "fixed", "model": format!("kenari/{model}")});
                    if let Some(effort) = effort {
                        fixed["effort"] = json!(effort);
                    }
                    fixed
                }
            };
            roles.insert((*slot).to_string(), value);
        }
        json!({ "roles": roles, "effort_pins": self.effort_pins() })
    }
}

fn parse_role(harness: &str, def: &SlotDef, value: &Value) -> Result<Role, PlanError> {
    let at = format!("harness.{harness}.roles.{}", def.name);
    let mut allowed = vec!["\"native\"".to_string()];
    allowed.extend(def.extras.iter().map(|e| format!("\"{e}\"")));
    allowed.push("{ model = \"<id>\" }".to_string());
    let allowed = allowed.join(", ");
    match value {
        Value::String(word) => match word.as_str() {
            "native" => Ok(Role::Native),
            "picker" | "inherit" if def.extras.contains(&word.as_str()) => {
                Ok(if word == "picker" {
                    Role::Picker
                } else {
                    Role::Inherit
                })
            }
            other => Err(PlanError::Invalid(format!(
                "unsupported {harness}.{} value \"{other}\" ({at}); use {allowed}",
                def.name
            ))),
        },
        Value::Object(table) => {
            if let Some(key) = table
                .keys()
                .find(|k| !["model", "effort"].contains(&k.as_str()))
            {
                return Err(PlanError::Invalid(format!(
                    "{at} has unknown key \"{key}\"; a role table takes model and effort"
                )));
            }
            let model = match table.get("model") {
                Some(Value::String(id)) if is_valid_model_id(id) => id.clone(),
                Some(Value::String(id)) => {
                    let hint = id
                        .strip_prefix("kenari/")
                        .map(|bare| format!(" Write the id without the prefix: \"{bare}\"."))
                        .unwrap_or_default();
                    return Err(PlanError::Invalid(format!(
                        "{at}.model \"{id}\" is not a model id (no empty strings, `/` or spaces).{hint}"
                    )));
                }
                _ => {
                    return Err(PlanError::Invalid(format!(
                        "{at} needs a model: {{ model = \"<id>\" }}"
                    )))
                }
            };
            // Not checked against a level list. The vocabulary is the gateway's and it
            // is open (seven levels in production including minimal), so a client-side
            // allowlist would reject levels that work. The gateway clamps what a model
            // cannot do.
            let effort = match table.get("effort") {
                None | Some(Value::Null) => None,
                Some(Value::String(level)) if !level.trim().is_empty() => {
                    Some(level.trim().to_string())
                }
                Some(_) => {
                    return Err(PlanError::Invalid(format!(
                        "{at}.effort must be a non-empty string"
                    )))
                }
            };
            Ok(Role::Model { model, effort })
        }
        _ => Err(PlanError::Invalid(format!("{at} must be {allowed}"))),
    }
}
