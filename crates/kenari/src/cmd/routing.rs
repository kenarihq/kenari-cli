//! What the three mixed-routing harnesses (Claude Code, Codex, Grok Build) have in
//! common for the CLI: their slots, read from each module's `OptionSchema`, and how a
//! slot's routing is worded. Used by `configure`, `reset`, `run` and `status`.

use std::collections::BTreeMap;

use kenari_core::config::{Config, Role};
use kenari_core::Result;
use kenari_plan::{Harness, OptionValueKind};

/// A model slot of a harness and the words it accepts besides `native` and a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub name: &'static str,
    /// `"picker"` and `"inherit"`, where the harness has them.
    pub extras: &'static [&'static str],
}

impl Slot {
    /// What a slot not mentioned in the config is: Codex's review and subagents follow
    /// main, everything else is the harness's own model.
    pub fn default_role(&self) -> Role {
        if self.extras.contains(&"inherit") {
            Role::Inherit
        } else {
            Role::Native
        }
    }

    /// The modes in the order the interactive flow lists them: native, a fixed Kenari
    /// model, then the harness's extra words.
    pub fn modes(&self) -> Vec<&'static str> {
        let mut modes = vec!["native", "fixed"];
        modes.extend(self.extras);
        modes
    }
}

/// Grok's subagents inherit the parent session's model, so the slot exists only so
/// configs migrated from the Node CLI load. It is never asked for and never shown.
const FOLLOWS_MAIN: &[(&str, &str)] = &[("grok", "subagents")];

/// The `[harness.<id>]` table as the options a harness reads: the same map `run` hands to
/// the harness module as `Choices::options`.
pub fn harness_options(config: &Config, id: &str) -> BTreeMap<String, serde_json::Value> {
    match config.harness.get(id).map(serde_json::to_value) {
        Some(Ok(serde_json::Value::Object(map))) => map.into_iter().collect(),
        _ => BTreeMap::new(),
    }
}

/// The preset a harness runs with: its own `[harness.<id>] preset`, else
/// `[defaults] preset`, else agentic. Shared by `run` and the `configure` picker.
pub fn resolve_preset(config: &Config, id: &str) -> Result<kenari_core::Preset> {
    match config.harness.get(id).and_then(|t| t.get("preset")) {
        Some(value) => value
            .clone()
            .try_into::<kenari_core::Preset>()
            .map_err(|e| kenari_core::Error::Config(format!("harness.{id}.preset: {e}"))),
        None => Ok(config.defaults.preset.clone().unwrap_or_default()),
    }
}

/// Unknown keys in `[harness.<id>]` are errors (DESIGN §9, R43), checked against what the
/// harness declares before any plan is built or any file is written. Without it a
/// misspelled `role` for `roles` ran a different route without a word.
pub fn validate_harness_table(config: &Config, harness: &dyn Harness) -> Result<()> {
    harness
        .validate_options(&harness_options(config, harness.meta().id))
        .map_err(|e| kenari_core::Error::Config(format!("{e}. Fix or remove it in config.toml")))
}

/// Whether the harness declares `key` in its option schema.
pub fn declares(harness: &dyn Harness, key: &str) -> bool {
    harness.options().specs.iter().any(|spec| spec.key == key)
}

/// The values of `[harness.<id>]` against the kinds the harness declared (R43). Keys were
/// checked by `validate_harness_table`; this checks what is written under them, so a
/// number where a model id belongs fails here, by name, instead of being read as unset.
/// Presets and roles are parsed by their own readers, which already name the key.
pub fn validate_option_values(config: &Config, harness: &dyn Harness) -> Result<()> {
    let id = harness.meta().id;
    let Some(table) = config.harness.get(id) else {
        return Ok(());
    };
    let fail = |key: &str, want: &str| {
        Err(kenari_core::Error::Config(format!(
            "harness.{id}.{key} must be {want}. Fix or remove it in config.toml"
        )))
    };
    for spec in harness.options().specs {
        let Some(value) = table.get(spec.key) else {
            continue;
        };
        match spec.kind {
            OptionValueKind::Model | OptionValueKind::Effort => match value.as_str() {
                Some(text) if !text.trim().is_empty() => {}
                _ => return fail(spec.key, "a non-empty string"),
            },
            OptionValueKind::Bool if !value.is_bool() => return fail(spec.key, "true or false"),
            OptionValueKind::Choice { values } => match value.as_str() {
                Some(text) if values.contains(&text) => {}
                _ => return fail(spec.key, &format!("one of {}", values.join(", "))),
            },
            _ => {}
        }
    }
    Ok(())
}

/// Every slot, in the order the harness lists them. Empty for a harness that has none
/// (it takes `model` and `small_model` instead).
pub fn slots(harness: &dyn Harness) -> Vec<Slot> {
    harness
        .options()
        .specs
        .iter()
        .filter_map(|spec| {
            let name = spec.key.strip_prefix("roles.")?;
            match spec.kind {
                OptionValueKind::Role { extra } => Some(Slot {
                    name,
                    extras: extra,
                }),
                _ => None,
            }
        })
        .collect()
}

/// Whether this harness mixes native and Kenari models by slot.
pub fn is_routed(harness: &dyn Harness) -> bool {
    !slots(harness).is_empty()
}

/// The slots a person is asked about and shown.
pub fn visible_slots(harness: &dyn Harness) -> Vec<Slot> {
    let id = harness.meta().id;
    slots(harness)
        .into_iter()
        .filter(|s| !FOLLOWS_MAIN.contains(&(id, s.name)))
        .collect()
}

/// Whether `slot` of `harness_id` always follows `main`.
pub fn follows_main(harness_id: &str, slot: &str) -> bool {
    FOLLOWS_MAIN.contains(&(harness_id, slot))
}

/// `native`, `picker`, `inherit` or `kenari/<id>`.
pub fn target(role: &Role) -> String {
    match role {
        Role::Native => "native".into(),
        Role::Picker => "picker".into(),
        Role::Inherit => "inherit".into(),
        Role::Model { model, .. } => format!("kenari/{model}"),
    }
}

/// [`target`], plus the pinned level when there is one.
pub fn target_with_pin(role: &Role) -> String {
    match role {
        Role::Model {
            effort: Some(level),
            ..
        } => format!("{} (effort {level})", target(role)),
        other => target(other),
    }
}

/// The Kenari models a set of roles is fixed to, with the slot each is for, in slot
/// order. A model several slots use appears once per slot.
pub fn fixed<'a>(
    harness: &dyn Harness,
    roles: &'a BTreeMap<String, Role>,
) -> Vec<(&'static str, &'a str)> {
    visible_slots(harness)
        .into_iter()
        .filter_map(|slot| match roles.get(slot.name) {
            Some(Role::Model { model, .. }) => Some((slot.name, model.as_str())),
            _ => None,
        })
        .collect()
}

/// Whether any slot sends traffic to Kenari: a fixed model, or a picker that lists
/// Kenari models beside the native ones.
pub fn routes_to_kenari(roles: &BTreeMap<String, Role>) -> bool {
    roles.values().any(Role::routes_to_kenari)
}

/// The roles configured for `harness_id`, `None` when the config has no
/// `[harness.<id>.roles]`.
pub fn configured(config: &Config, harness_id: &str) -> Result<Option<BTreeMap<String, Role>>> {
    let has_table = config
        .harness
        .get(harness_id)
        .is_some_and(|table| table.contains_key("roles"));
    if !has_table {
        return Ok(None);
    }
    config.roles(harness_id).map(Some)
}

/// Every slot of `harness` with what it is set to (the default for a slot the config
/// leaves out), in slot order, for display.
pub fn effective(
    harness: &dyn Harness,
    roles: &BTreeMap<String, Role>,
) -> Vec<(&'static str, Role)> {
    visible_slots(harness)
        .into_iter()
        .map(|slot| {
            let role = roles
                .get(slot.name)
                .cloned()
                .unwrap_or_else(|| slot.default_role());
            (slot.name, role)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness(id: &str) -> &'static dyn Harness {
        kenari_harnesses::find(id).unwrap()
    }

    fn names(id: &str) -> Vec<&'static str> {
        slots(harness(id)).iter().map(|s| s.name).collect()
    }

    #[test]
    fn the_three_harnesses_have_the_slots_the_node_cli_had() {
        assert_eq!(
            names("claude"),
            ["main", "opus", "sonnet", "haiku", "fable", "subagents"]
        );
        assert_eq!(names("codex"), ["main", "review", "subagents"]);
        assert_eq!(names("grok"), ["main", "subagents"]);
    }

    #[test]
    fn the_extra_words_are_where_the_node_cli_allowed_them() {
        let codex = slots(harness("codex"));
        assert_eq!(codex[0].extras, ["picker"]);
        assert_eq!(codex[0].modes(), ["native", "fixed", "picker"]);
        assert_eq!(codex[1].modes(), ["native", "fixed", "inherit"]);
        assert_eq!(slots(harness("claude"))[0].modes(), ["native", "fixed"]);
    }

    #[test]
    fn unconfigured_slots_default_like_the_node_cli() {
        let codex = slots(harness("codex"));
        assert_eq!(codex[0].default_role(), Role::Native);
        assert_eq!(codex[1].default_role(), Role::Inherit);
        assert_eq!(codex[2].default_role(), Role::Inherit);
    }

    #[test]
    fn groks_subagents_are_not_shown_or_asked() {
        let visible: Vec<_> = visible_slots(harness("grok"))
            .iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(visible, ["main"]);
        assert!(follows_main("grok", "subagents"));
        assert!(!follows_main("claude", "subagents"));
    }

    #[test]
    fn a_harness_without_slots_is_not_routed() {
        struct Plain;
        impl Harness for Plain {
            fn meta(&self) -> &'static kenari_plan::Meta {
                kenari_harnesses::find("claude").unwrap().meta()
            }
            fn detect(
                &self,
                _: &dyn kenari_plan::Probe,
                _: kenari_plan::Depth,
            ) -> kenari_plan::Detection {
                Default::default()
            }
            fn protocols(&self) -> &'static [kenari_core::Protocol] {
                &[]
            }
            fn tested(&self) -> Option<semver::VersionReq> {
                None
            }
            fn strategies(&self, _: Option<&semver::Version>) -> &'static [kenari_plan::Strategy] {
                &[]
            }
            fn guide(&self, _: &kenari_plan::SharedCx<'_>) -> kenari_plan::Guide {
                Default::default()
            }
        }
        assert!(!is_routed(&Plain));
        assert!(is_routed(harness("claude")));
    }

    #[test]
    fn routing_is_worded_the_way_the_node_cli_worded_it() {
        let model = Role::Model {
            model: "glm-5-2".into(),
            effort: Some("max".into()),
        };
        assert_eq!(target(&model), "kenari/glm-5-2");
        assert_eq!(target_with_pin(&model), "kenari/glm-5-2 (effort max)");
        assert_eq!(target(&Role::Picker), "picker");
        assert!(routes_to_kenari(&BTreeMap::from([("main".into(), model)])));
        assert!(routes_to_kenari(&BTreeMap::from([(
            "main".into(),
            Role::Picker
        )])));
        assert!(!routes_to_kenari(&BTreeMap::from([
            ("main".into(), Role::Native),
            ("review".into(), Role::Inherit)
        ])));
    }
}
