//! The `roles` table of a hook set's configuration, in the shape the v2 CLI stored it
//! (`config.js`): a slot is `{"mode":"native"}` or
//! `{"mode":"fixed","model":"kenari/<id>","effort":"<level>"}`. Codex also uses the
//! words `inherit` and `picker`, and the v3 config's `{"model":"<id>"}` (no `mode`, no
//! prefix) is accepted too, so the harness crate can pass either shape through.
//!
//! The router cares about two things only: which slots are fixed (Claude's remap and
//! Grok's all-Kenari catalog) and which fixed models pin an effort level.

use std::collections::HashMap;

use kenari_core::model::is_valid_model_id;
use serde_json::Value;

use crate::RouterError;

const KENARI_PREFIX: &str = "kenari/";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fixed {
    /// Without the `kenari/` prefix.
    id: String,
}

/// The parsed `roles` table. Slots that are not fixed are kept only so unknown words
/// fail loudly at start instead of silently meaning "native".
#[derive(Debug, Clone, Default)]
pub struct Roles {
    slots: HashMap<String, Option<Fixed>>,
    /// Fixed model id to pinned effort. When two slots pin one model the later one in
    /// the configuration wins, as `Object.fromEntries` did in the Node CLI.
    pins: HashMap<String, String>,
}

impl Roles {
    /// Parse `{"roles": {...}}`. `null` and a missing `roles` key are an empty table.
    pub fn from_config(config: &Value) -> Result<Roles, RouterError> {
        let cfg_err = |message: String| RouterError::Config(message);
        let roles = match config {
            Value::Null => return Ok(Roles::default()),
            Value::Object(map) => match map.get("roles") {
                None | Some(Value::Null) => return Ok(Roles::default()),
                Some(Value::Object(roles)) => roles,
                Some(_) => return Err(cfg_err("\"roles\" must be an object".into())),
            },
            _ => return Err(cfg_err("hook configuration must be an object".into())),
        };
        let mut out = Roles::default();
        for (name, value) in roles {
            let fixed = parse_slot(name, value)?;
            if let Some((fixed, Some(effort))) = &fixed {
                out.pins.insert(fixed.id.clone(), effort.clone());
            }
            out.slots
                .insert(name.clone(), fixed.map(|(fixed, _)| fixed));
        }
        Ok(out)
    }

    /// True when `role` is fixed to a Kenari model.
    pub fn fixed(&self, role: &str) -> Option<&str> {
        self.slots
            .get(role)
            .and_then(|slot| slot.as_ref())
            .map(|fixed| fixed.id.as_str())
    }

    /// The fixed model of `role` as the harness sees it: `kenari/<id>`.
    pub fn fixed_model(&self, role: &str) -> Option<String> {
        self.fixed(role).map(|id| format!("{KENARI_PREFIX}{id}"))
    }

    /// The effort pinned on a Kenari model id, if any slot pins one.
    pub fn pin(&self, id: &str) -> Option<&str> {
        self.pins.get(id).map(String::as_str)
    }
}

fn parse_slot(name: &str, value: &Value) -> Result<Option<(Fixed, Option<String>)>, RouterError> {
    let err = |message: String| RouterError::Config(format!("roles.{name}: {message}"));
    match value {
        Value::String(word) => match word.as_str() {
            "native" | "inherit" | "picker" => Ok(None),
            other => Err(err(format!(
                "unknown value \"{other}\"; use \"native\", \"inherit\", \"picker\" or an object"
            ))),
        },
        Value::Object(map) => {
            if let Some(key) = map
                .keys()
                .find(|key| !["mode", "model", "effort"].contains(&key.as_str()))
            {
                return Err(err(format!("unknown key \"{key}\"")));
            }
            let mode = match map.get("mode") {
                None => None,
                Some(Value::String(mode)) => Some(mode.as_str()),
                Some(_) => return Err(err("mode must be a string".into())),
            };
            match mode {
                Some("native" | "inherit" | "picker") => {
                    if map.contains_key("model") || map.contains_key("effort") {
                        return Err(err("only a fixed slot has a model or an effort".into()));
                    }
                    return Ok(None);
                }
                Some("fixed") | None => {}
                Some(other) => return Err(err(format!("unknown mode \"{other}\""))),
            }
            let model = match map.get("model") {
                Some(Value::String(model)) => model.as_str(),
                _ => return Err(err("a fixed slot needs a model".into())),
            };
            let id = model.strip_prefix(KENARI_PREFIX).unwrap_or(model);
            if !is_valid_model_id(id) {
                return Err(err(format!("\"{model}\" is not a Kenari model id")));
            }
            let effort = match map.get("effort") {
                None => None,
                Some(Value::String(effort)) if !effort.trim().is_empty() => {
                    Some(effort.trim().to_string())
                }
                Some(_) => return Err(err("effort must be a non-empty string".into())),
            };
            Ok(Some((Fixed { id: id.to_string() }, effort)))
        }
        _ => Err(err("must be a string or an object".into())),
    }
}
