//! The routing decision for one request: which upstream, which body. Pure and
//! synchronous, so it can run on a blocking thread for a large body and is tested
//! without a socket. The `router.js` request handler is the spec.

use std::collections::HashSet;

use bytes::Bytes;
use http::{HeaderMap, Method};
use serde_json::{json, Map, Value};

use crate::claude::strip_claude_one_m_marker;
use crate::hooks::RouterHooks;

pub(crate) const KENARI_PREFIX: &str = "kenari/";

/// A request the router answers itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reject {
    pub status: u16,
    pub message: String,
}

impl Reject {
    fn new(status: u16, message: impl Into<String>) -> Reject {
        Reject {
            status,
            message: message.into(),
        }
    }
}

/// A request that goes upstream.
#[derive(Debug, Clone)]
pub(crate) struct Forward {
    /// Kenari's request (key, attribution, `kenari_base`), else native.
    pub kenari: bool,
    /// A `GET .../models` whose answer gets `kenari/` ids.
    pub catalog_list: bool,
    /// The body to send: the client's bytes untouched unless something was rewritten.
    pub payload: Bytes,
    /// The model id on a Kenari inference request (prefix and `[1m]` removed), the
    /// key of the effort record.
    pub model: Option<String>,
    /// The level the pin set, if one applied.
    pub pinned: Option<String>,
    /// The level the upstream is asked for: the pin, else what the client sent.
    pub asked: Option<String>,
}

pub(crate) struct Planner {
    pub hooks: Box<dyn RouterHooks>,
    pub models: HashSet<String>,
    pub has_key: bool,
    /// False when every request is Kenari's.
    pub has_native: bool,
}

fn models_list_path(path_only: &str) -> bool {
    path_only.ends_with("/models") || path_only.ends_with("/models/")
}

/// True when the request names a content type that is not JSON. No header, an
/// unreadable one, `application/json` and `+json` types all count as JSON.
fn declares_other_type(headers: &HeaderMap) -> bool {
    let Some(value) = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let media = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    !(media.is_empty() || media == "application/json" || media.ends_with("+json"))
}

impl Planner {
    pub fn plan(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        raw: Bytes,
    ) -> Result<Forward, Reject> {
        let path_only = path.split('?').next().unwrap_or("/");
        // An empty body is `{}`. JSON that is not an object has no `model` to route on
        // and is forwarded untouched, as is a body that declares another content type.
        // A body that claims to be JSON (or claims nothing) and does not parse is a
        // 400 (R37): serde_json refuses nesting past 128 levels, and treating that as
        // "no model" would send a valid Kenari request, prompt and all, to the native
        // provider.
        let mut body: Option<Value> = if raw.is_empty() {
            Some(Value::Object(Map::new()))
        } else {
            match serde_json::from_slice(&raw) {
                Ok(value) => Some(value),
                Err(_) if declares_other_type(headers) => None,
                Err(_) => return Err(Reject::new(400, "request body is not valid JSON")),
            }
        };
        let mut dirty = false;

        let catalog_list = self.hooks.serve_kenari_catalog()
            && method == Method::GET
            && models_list_path(path_only);

        if !catalog_list {
            if let Some(Value::Object(map)) = body.as_mut() {
                if let Some(Value::String(model)) = map.get("model") {
                    let remapped = self.hooks.remap_model(model, headers);
                    if remapped != *model {
                        map.insert("model".into(), Value::String(remapped));
                        dirty = true;
                    }
                }
            }
        }

        let selected: String = if catalog_list {
            String::new()
        } else {
            body.as_ref()
                .and_then(|b| b.get("model"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let has_model = !catalog_list
            && body
                .as_ref()
                .is_some_and(|b| b.get("model").is_some_and(Value::is_string));
        let prefixed = !catalog_list && selected.starts_with(KENARI_PREFIX);
        // With no native upstream every request is Kenari's, prefixed or not (a
        // `kenari trace` on a harness that already talks to Kenari).
        let kenari = catalog_list || prefixed || !self.has_native;
        let id: &str = if prefixed {
            strip_claude_one_m_marker(&selected[KENARI_PREFIX.len()..])
        } else {
            &selected
        };

        if prefixed && (id.is_empty() || !self.models.contains(id)) {
            return Err(Reject::new(
                400,
                format!("unknown or unavailable Kenari model \"{selected}\""),
            ));
        }
        if kenari && !self.has_key {
            return Err(Reject::new(401, "Kenari login required. Run: kenari login"));
        }

        let mut pinned = None;
        let mut asked = None;
        if kenari && has_model {
            if let Some(Value::Object(map)) = body.as_mut() {
                asked = map
                    .get("output_config")
                    .and_then(|c| c.get("effort"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if prefixed {
                    map.insert("model".into(), Value::String(id.to_string()));
                    dirty = true;
                }
                if self.inject_tools(map) {
                    dirty = true;
                }
                // A pinned slot wins over whatever the session sent. Claude Code's
                // effort is a single session-wide setting, so a user running a native
                // orchestrator that delegates to a Kenari slot has no way to ask for a
                // level on that slot alone. The pin is that missing control, and it is
                // the user's own configuration, not the router second-guessing a
                // request. Native routes are never touched.
                if let Some(level) = self.hooks.effort_pin(id) {
                    let mut config = match map.get("output_config") {
                        Some(Value::Object(existing)) => existing.clone(),
                        _ => Map::new(),
                    };
                    config.insert("effort".into(), Value::String(level.to_string()));
                    map.insert("output_config".into(), Value::Object(config));
                    pinned = Some(level.to_string());
                    asked = pinned.clone();
                    dirty = true;
                }
            }
        }

        let payload = if dirty {
            // Cannot fail: it is a `Value` we parsed or edited.
            Bytes::from(serde_json::to_vec(&body).unwrap_or_default())
        } else {
            raw
        };
        Ok(Forward {
            kenari,
            catalog_list,
            payload,
            model: (kenari && has_model).then(|| id.to_string()),
            pinned,
            asked,
        })
    }

    /// Appends the hook's server tools that the request does not already carry.
    /// Returns whether the body changed.
    fn inject_tools(&self, map: &mut Map<String, Value>) -> bool {
        let types = self.hooks.inject_tools();
        if types.is_empty() {
            return false;
        }
        let existing = map.get("tools").and_then(Value::as_array);
        let was_array = existing.is_some();
        let mut tools = existing.cloned().unwrap_or_default();
        let before = tools.len();
        for kind in types {
            let present = tools
                .iter()
                .any(|tool| tool.get("type").and_then(Value::as_str) == Some(kind.as_str()));
            if !present {
                tools.push(json!({ "type": kind }));
            }
        }
        if was_array && tools.len() == before {
            return false;
        }
        map.insert("tools".into(), Value::Array(tools));
        true
    }
}

/// Prefix every id of a `/models` answer with `kenari/`. A body that is not JSON, or
/// has neither `data` nor `models`, comes back unchanged.
pub(crate) fn prefix_kenari_catalog(raw: Bytes) -> Bytes {
    let Ok(mut parsed) = serde_json::from_slice::<Value>(&raw) else {
        return raw;
    };
    let list = match parsed.get_mut("data") {
        Some(Value::Array(list)) => Some(list),
        _ => match parsed.get_mut("models") {
            Some(Value::Array(list)) => Some(list),
            _ => None,
        },
    };
    let Some(list) = list else {
        return raw;
    };
    for entry in list {
        if let Some(Value::String(id)) = entry.get_mut("id") {
            if !id.starts_with(KENARI_PREFIX) {
                *id = format!("{KENARI_PREFIX}{id}");
            }
        }
    }
    Bytes::from(serde_json::to_vec(&parsed).unwrap_or_default())
}

#[cfg(test)]
mod tests;
