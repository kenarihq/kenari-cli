//! What the three mixed-routing harnesses (Claude Code, Codex, Grok Build) have in
//! common for the CLI: their slots, read from each module's `OptionSchema`, and how a
//! slot's routing is worded. Used by `configure`, `reset`, `run` and `status`.

use std::collections::BTreeMap;

use kenari_core::config::{check_effort, Config, Role};
use kenari_core::{ModelSpec, Result};
use kenari_plan::{Harness, OptionValueKind};

use crate::i18n::t;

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
        .map_err(|e| kenari_core::Error::Config(t!("config.fix_or_remove", why = e)))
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
        Err(kenari_core::Error::Config(t!(
            "config.must_be",
            id = id,
            key = key,
            want = want
        )))
    };
    for spec in harness.options().specs {
        let Some(value) = table.get(spec.key) else {
            continue;
        };
        match spec.kind {
            OptionValueKind::Model | OptionValueKind::Effort => match value.as_str() {
                // R52: a level shaped like a key is refused wherever it is read from.
                Some(text) if !text.trim().is_empty() => {
                    if matches!(spec.kind, OptionValueKind::Effort) {
                        check_effort(text, &format!("harness.{id}.{}", spec.key))?;
                    }
                }
                _ => return fail(spec.key, &t!("config.want.string")),
            },
            OptionValueKind::Bool if !value.is_bool() => {
                return fail(spec.key, &t!("config.want.bool"))
            }
            OptionValueKind::Choice { values } => match value.as_str() {
                Some(text) if values.contains(&text) => {}
                _ => {
                    return fail(
                        spec.key,
                        &t!("config.want.one_of", values = values.join(", ")),
                    )
                }
            },
            _ => {}
        }
    }
    Ok(())
}

// ---- the generic model options (R67) ----

/// The words a Kenari model id may be written with: `kenari/glm-5-2` is `glm-5-2`.
pub fn bare_id(id: &str) -> &str {
    id.strip_prefix("kenari/").unwrap_or(id)
}

/// What `small_model` holds when the person chose to have none: an explicit "do not
/// override", which is not the same as leaving it out (R67). Leaving it out follows
/// `[defaults] small_model`; this does not. A catalog id is never this word, because ids
/// are checked against the gateway's list and the picker offers it only as its own line.
pub const NO_SMALL_MODEL: &str = "none";

/// The model options the generic harnesses share, as flags: the flag and the
/// `[harness.<id>]` key each one sets. One list for `run` and `configure`.
pub const MODEL_FLAGS: [(&str, &str); 3] = [
    ("--model", "model"),
    ("--small-model", "small_model"),
    ("--effort", "effort"),
];

/// `--model`, `--small-model` and `--effort` as given to `run` or `configure`.
#[derive(Debug, Default, Clone)]
pub struct ModelFlags {
    pub model: Option<String>,
    pub small_model: Option<String>,
    pub effort: Option<String>,
}

impl ModelFlags {
    /// The flags that were given, with the `[harness.<id>]` key each sets.
    pub fn given(&self) -> Vec<(&'static str, &'static str)> {
        [&self.model, &self.small_model, &self.effort]
            .into_iter()
            .zip(MODEL_FLAGS)
            .filter_map(|(value, flag)| value.is_some().then_some(flag))
            .collect()
    }

    pub fn any(&self) -> bool {
        !self.given().is_empty()
    }

    pub fn first_given(&self) -> Option<&'static str> {
        self.given().first().map(|(flag, _)| *flag)
    }

    /// The flags given that `harness` does not declare: they would be dropped without a
    /// word, and the run would look as if they had been honoured (R43).
    pub fn undeclared(&self, harness: &dyn Harness) -> Vec<(&'static str, &'static str)> {
        self.given()
            .into_iter()
            .filter(|(_, key)| !declares(harness, key))
            .collect()
    }
}

/// The flags `harness` takes, in order.
pub fn declared_flags(harness: &dyn Harness) -> Vec<&'static str> {
    MODEL_FLAGS
        .into_iter()
        .filter(|(_, key)| declares(harness, key))
        .map(|(flag, _)| flag)
        .collect()
}

/// What a harness with a default model keeps under `[harness.<id>]`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub model: Option<String>,
    pub small_model: Option<String>,
    pub effort: Option<String>,
}

/// The `[harness.<id>]` keys a [`ModelChoice`] owns. `preset` and everything else a person
/// wrote there is left alone.
pub const CHOICE_KEYS: [&str; 3] = ["model", "small_model", "effort"];

impl ModelChoice {
    /// What `[harness.<id>]` holds. A model written `kenari/<id>` reads as `<id>`, the
    /// same as it does for a launch.
    pub fn from_config(config: &Config, id: &str) -> ModelChoice {
        let string = |key: &str| {
            config
                .harness
                .get(id)
                .and_then(|t| t.get(key))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        ModelChoice {
            model: string("model").map(|m| bare_id(&m).to_string()),
            small_model: string("small_model").map(|m| bare_id(&m).to_string()),
            effort: string("effort"),
        }
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        match key {
            "model" => self.model.as_ref(),
            "small_model" => self.small_model.as_ref(),
            _ => self.effort.as_ref(),
        }
    }

    /// The Kenari models it names: not the word that means "no small model".
    pub fn models(&self) -> impl Iterator<Item = &str> {
        [&self.model, &self.small_model]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|m| *m != NO_SMALL_MODEL)
    }

    pub fn is_empty(&self) -> bool {
        *self == ModelChoice::default()
    }

    /// The lines that show it, `(label, value)`: the model, the small model and the level,
    /// each only when there is something to say. A small model left unset says which
    /// `[defaults]` one it follows; `none` says it overrides that one.
    pub fn lines(
        &self,
        harness_name: &str,
        default_small_model: Option<&str>,
    ) -> Vec<(String, String)> {
        let mut lines = Vec::new();
        if let Some(model) = &self.model {
            lines.push((t!("label.model"), format!("kenari/{model}")));
        }
        match (self.small_model.as_deref(), default_small_model) {
            (Some(NO_SMALL_MODEL), Some(default)) => lines.push((
                t!("label.small_model"),
                t!("model_line.none_with_default", default = bare_id(default)),
            )),
            (Some(NO_SMALL_MODEL), None) => lines.push((
                t!("label.small_model"),
                t!("model_line.none_harness_decides", harness = harness_name),
            )),
            (Some(model), _) => lines.push((t!("label.small_model"), format!("kenari/{model}"))),
            (None, Some(default)) => lines.push((
                t!("label.small_model"),
                t!("model_line.from_defaults", default = bare_id(default)),
            )),
            (None, None) => {}
        }
        if let Some(effort) = &self.effort {
            lines.push((t!("label.effort"), effort.clone()));
        }
        lines
    }
}

/// Whether `harness` can be given `model`: a chat model that speaks a protocol the harness
/// renders. A model the gateway lists with `protocols: []`, or without a chat endpoint, is
/// not one (R62).
pub fn can_use(harness: &dyn Harness, model: &ModelSpec) -> bool {
    model.is_chat()
        && harness
            .protocols()
            .iter()
            .any(|p| model.protocols.contains(p))
}

/// The protocols a harness speaks, as the gateway names them: `openai-chat or openai-responses`.
pub fn speaks(harness: &dyn Harness) -> String {
    let names: Vec<&str> = harness.protocols().iter().map(|p| p.wire_name()).collect();
    crate::i18n::join_or(&names)
}

/// The protocols a model offers, as the gateway names them, or `none`.
pub fn offers(model: &ModelSpec) -> String {
    if model.protocols.is_empty() {
        return t!("routing.offers_none");
    }
    model
        .protocols
        .iter()
        .map(|p| p.wire_name())
        .collect::<Vec<_>>()
        .join(", ")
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
        } => t!("routing.pinned", target = target(role), level = level),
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

#[cfg(test)]
mod model_choice_tests {
    use super::*;

    fn config(text: &str) -> Config {
        Config::parse(text).unwrap().config
    }

    #[test]
    fn a_saved_model_reads_without_the_kenari_prefix() {
        let c = ModelChoice::from_config(
            &config(
                "version = 3\n[harness.opencode]\nmodel = \"kenari/glm-5-2\"\nsmall_model = \"kenari/agnes\"\neffort = \"high\"\n",
            ),
            "opencode",
        );
        assert_eq!(c.model.as_deref(), Some("glm-5-2"));
        assert_eq!(c.small_model.as_deref(), Some("agnes"));
        assert_eq!(c.effort.as_deref(), Some("high"));
        assert_eq!(bare_id("kenari/a"), "a");
        assert_eq!(bare_id("a"), "a");
        assert_eq!(bare_id("kenari/kenari/a"), "kenari/a");
    }

    #[test]
    fn the_lines_show_the_default_an_unset_small_model_follows_and_the_one_none_overrides() {
        let line = |c: &ModelChoice, default| {
            c.lines("OpenCode", default)
                .into_iter()
                .find(|(label, _)| *label == "small model")
                .map(|(_, v)| v)
        };
        let unset = ModelChoice {
            model: Some("m".into()),
            ..ModelChoice::default()
        };
        assert_eq!(line(&unset, None), None);
        assert_eq!(
            line(&unset, Some("kenari/d")).as_deref(),
            Some("kenari/d (from [defaults])")
        );
        let none = ModelChoice {
            small_model: Some(NO_SMALL_MODEL.into()),
            ..unset.clone()
        };
        assert_eq!(
            line(&none, None).as_deref(),
            Some("none (OpenCode decides)")
        );
        assert!(line(&none, Some("d"))
            .unwrap()
            .contains("kenari/d, is not used"));
        let own = ModelChoice {
            small_model: Some("s".into()),
            ..unset
        };
        assert_eq!(line(&own, Some("d")).as_deref(), Some("kenari/s"));
    }

    #[test]
    fn a_harness_can_use_a_chat_model_that_speaks_one_of_its_protocols() {
        use kenari_core::Protocol::*;
        let aider = kenari_harnesses::find("aider").unwrap();
        let spec = |endpoints: &[&str], protocols: &[kenari_core::Protocol]| {
            let mut m: ModelSpec =
                serde_json::from_value(serde_json::json!({"id": "m", "endpoints": endpoints}))
                    .unwrap();
            m.protocols = protocols.iter().copied().collect();
            m
        };
        assert!(can_use(
            aider,
            &spec(&["chat"], &[OpenAiChat, OpenAiResponses])
        ));
        assert!(!can_use(aider, &spec(&["chat"], &[OpenAiResponses])));
        assert!(!can_use(aider, &spec(&["chat"], &[])));
        assert!(!can_use(aider, &spec(&["images"], &[OpenAiChat])));
        assert_eq!(speaks(aider), "openai-chat");
        assert_eq!(offers(&spec(&["chat"], &[])), "none");
    }

    #[test]
    fn the_model_flags_know_which_are_given_and_which_a_harness_lacks() {
        let flags = ModelFlags {
            model: Some("m".into()),
            small_model: Some("s".into()),
            effort: None,
        };
        assert_eq!(flags.first_given(), Some("--model"));
        let aider = kenari_harnesses::find("aider").unwrap();
        let droid = kenari_harnesses::find("droid").unwrap();
        assert_eq!(
            flags.undeclared(droid),
            [("--small-model", "small_model")],
            "droid has no small model"
        );
        assert!(!ModelFlags::default().any());
        assert_eq!(declared_flags(droid), ["--model", "--effort"]);
        let _ = aider;
    }
}
