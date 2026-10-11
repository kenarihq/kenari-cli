//! `config.toml`, schema version 3. DESIGN.md §9.
//!
//! ```toml
//! version = 3
//! [defaults]
//! model = "glm-5-2"
//! small_model = "deepseek-v4-1-flash"
//! preset = "agentic"            # agentic | all | free | ["id", ...]
//! attribution = true
//! [harness.opencode]
//! model = "gpt-6-sol"
//! [harness.claude.roles]
//! main = "native"
//! sonnet = { model = "glm-5-2", effort = "max" }
//! [profiles.cheap]
//! model = "deepseek-v4-1-flash"
//! preset = "free"
//! ```
//!
//! Validation is strict with errors that name the key. Unknown keys inside
//! `[harness.*]` are errors (each harness validates its own options through its
//! `OptionSchema`); unknown keys in `[defaults]` are warnings so a newer config still
//! loads in an older binary. Core cannot know a harness's keys, so here it checks only
//! the shape of `roles`; the rejection of other unknown keys is the harness's.
//!
//! Migration from the v2 Node CLI (`<legacy_home>/config.json`, `version: 2`, tools
//! claude/codex/grok with `roles`) maps each role 1:1: `{mode:"native"}` → `"native"`,
//! `{mode:"fixed", model:"kenari/x", effort?}` → `{ model = "x", effort = ? }`,
//! `picker`/`inherit` kept as strings. The originals move to
//! `<legacy_home>/migrated-<ts>/`, never deleted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use toml::{Table, Value};

use crate::fsx::{self, Mode};
use crate::model::is_valid_model_id;
use crate::{Error, Preset, Result};

pub const CONFIG_VERSION: u32 = 3;

/// A parsed, validated `config.toml`. Build one with [`Config::parse`] or
/// [`Config::load`]: the `Deserialize` impl is plain serde and checks nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Defaults::is_empty")]
    pub defaults: Defaults,
    /// Raw per-harness tables; each harness validates its own. Core checks only the
    /// shape of `roles` (see [`Config::roles`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness: BTreeMap<String, Table>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, Defaults>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Defaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub small_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<bool>,
}

impl Defaults {
    pub fn is_empty(&self) -> bool {
        *self == Defaults::default()
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: CONFIG_VERSION,
            defaults: Defaults::default(),
            harness: BTreeMap::new(),
            profiles: BTreeMap::new(),
        }
    }
}

/// A loaded config plus the non-fatal notes found on the way (unknown `[defaults]`
/// keys). The caller decides how to show them.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub config: Config,
    pub warnings: Vec<String>,
}

/// Where a model slot of a harness gets its model. `[harness.<id>.roles]` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// The harness's own provider.
    Native,
    /// Let the user choose in the harness (Codex `main`).
    Picker,
    /// Follow the main slot (Codex `review`, `subagents`).
    Inherit,
    /// A Kenari model, optionally with a pinned reasoning level.
    Model {
        model: String,
        effort: Option<String>,
    },
}

/// An effort level, trimmed. R52: a value shaped like a Kenari key is a mistake, and
/// the message does not repeat it (levels are printed in notices and recorded). `at` names
/// where the value came from (`--effort`, `harness.aider.effort`). Public so every path a
/// level can arrive by (a flag, a prompt, a saved config) says the same thing (R67).
pub fn check_effort(text: &str, at: &str) -> Result<String> {
    let text = text.trim();
    if crate::redact::redact(text) != text {
        return Err(config_error(format!(
            "{at} looks like a Kenari key; an effort is a level such as \"high\""
        )));
    }
    Ok(text.to_owned())
}

impl Role {
    fn from_toml(value: &Value, path: &str) -> Result<Role> {
        const WORDS: &str = "\"native\", \"picker\", \"inherit\" or { model = \"<id>\" }";
        match value {
            Value::String(s) => match s.as_str() {
                "native" => Ok(Role::Native),
                "picker" => Ok(Role::Picker),
                "inherit" => Ok(Role::Inherit),
                other => Err(config_error(format!(
                    "{path} has unknown value \"{other}\"; use {WORDS}"
                ))),
            },
            Value::Table(table) => {
                if let Some(key) = table
                    .keys()
                    .find(|k| !["model", "effort"].contains(&k.as_str()))
                {
                    return Err(config_error(format!(
                        "{path} has unknown key \"{key}\"; a role table takes model and effort"
                    )));
                }
                let model = match table.get("model") {
                    None => {
                        return Err(config_error(format!(
                            "{path} needs a model: {{ model = \"<id>\" }}"
                        )))
                    }
                    Some(v) => model_id(v, &format!("{path}.model"))?,
                };
                let effort = match table.get("effort") {
                    None => None,
                    // Not checked against a level list. The vocabulary is the gateway's
                    // and it is open (seven levels in production including minimal), so
                    // a client-side allowlist would reject levels that work. The
                    // gateway clamps what a model cannot do.
                    Some(Value::String(s)) if !s.trim().is_empty() => {
                        Some(check_effort(s, &format!("{path}.effort"))?)
                    }
                    Some(_) => {
                        return Err(config_error(format!(
                            "{path}.effort must be a non-empty string"
                        )))
                    }
                };
                Ok(Role::Model { model, effort })
            }
            _ => Err(config_error(format!("{path} must be {WORDS}"))),
        }
    }

    fn to_toml(&self) -> Value {
        match self {
            Role::Native => Value::String("native".into()),
            Role::Picker => Value::String("picker".into()),
            Role::Inherit => Value::String("inherit".into()),
            Role::Model { model, effort } => {
                let mut table = Table::new();
                table.insert("model".into(), Value::String(model.clone()));
                if let Some(effort) = effort {
                    table.insert("effort".into(), Value::String(effort.clone()));
                }
                Value::Table(table)
            }
        }
    }

    /// Whether this slot sends traffic to Kenari (anything but native or inherit).
    pub fn routes_to_kenari(&self) -> bool {
        matches!(self, Role::Picker | Role::Model { .. })
    }
}

impl Serialize for Role {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.to_toml().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Role {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Role::from_toml(&value, "role").map_err(serde::de::Error::custom)
    }
}

fn config_error(message: impl Into<String>) -> Error {
    Error::Config(message.into())
}

/// A model id in a config value. A provider prefix gets its own hint: v2 configs and
/// other tools write `kenari/glm-5-2`, and the fix is to drop it.
fn model_id(value: &Value, path: &str) -> Result<String> {
    let Value::String(id) = value else {
        return Err(config_error(format!("{path} must be a string")));
    };
    if is_valid_model_id(id) {
        return Ok(id.clone());
    }
    Err(config_error(
        if let Some((_, bare)) = id.split_once('/').filter(|(_, b)| is_valid_model_id(b)) {
            format!("{path} \"{id}\" is not a model id; drop the prefix and write \"{bare}\"")
        } else {
            format!("{path} \"{id}\" is not a model id (not empty, no `/` or spaces)")
        },
    ))
}

fn parse_defaults(table: &Table, path: &str, warnings: &mut Vec<String>) -> Result<Defaults> {
    let mut defaults = Defaults::default();
    for (key, value) in table {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "model" => defaults.model = Some(model_id(value, &at)?),
            "small_model" => defaults.small_model = Some(model_id(value, &at)?),
            "preset" => {
                defaults.preset = Some(
                    value
                        .clone()
                        .try_into::<Preset>()
                        .map_err(|e| config_error(format!("{at}: {}", e.message())))?,
                );
            }
            "attribution" => match value {
                Value::Boolean(b) => defaults.attribution = Some(*b),
                _ => return Err(config_error(format!("{at} must be true or false"))),
            },
            // A newer kenari may add keys. Refusing them would make downgrading a
            // config error instead of a no-op.
            _ => warnings.push(format!("{at} is not a known setting and was ignored")),
        }
    }
    Ok(defaults)
}

/// `table.get(key)` that must be a table when present.
fn table_value<'a>(value: &'a Value, path: &str) -> Result<&'a Table> {
    value
        .as_table()
        .ok_or_else(|| config_error(format!("{path} must be a table")))
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

impl Config {
    /// Parse and strictly validate `text`. Errors name the offending key.
    pub fn parse(text: &str) -> Result<Parsed> {
        let root: Table = text.parse().map_err(|e: toml::de::Error| {
            let place = e
                .span()
                .map(|s| format!("line {}: ", line_of(text, s.start)))
                .unwrap_or_default();
            config_error(format!("{place}{}", e.message()))
        })?;

        match root.get("version") {
            None => {
                return Err(config_error(format!(
                    "version is missing; add `version = {CONFIG_VERSION}` at the top"
                )))
            }
            Some(Value::Integer(v)) if *v == i64::from(CONFIG_VERSION) => {}
            Some(Value::Integer(v)) if *v > i64::from(CONFIG_VERSION) => {
                return Err(config_error(format!(
                    "version {v} is newer than this kenari understands (version {CONFIG_VERSION}). Run: kenari update"
                )))
            }
            Some(Value::Integer(v)) => {
                return Err(config_error(format!(
                    "version {v} is not supported; this kenari reads version {CONFIG_VERSION}"
                )))
            }
            Some(_) => return Err(config_error("version must be an integer")),
        }
        if let Some(key) = root
            .keys()
            .find(|k| !["version", "defaults", "harness", "profiles"].contains(&k.as_str()))
        {
            return Err(config_error(format!(
                "unknown key \"{key}\"; the top level takes version, defaults, harness and profiles"
            )));
        }

        let mut warnings = Vec::new();
        let defaults = match root.get("defaults") {
            None => Defaults::default(),
            Some(v) => parse_defaults(table_value(v, "defaults")?, "defaults", &mut warnings)?,
        };

        let mut harness = BTreeMap::new();
        if let Some(v) = root.get("harness") {
            for (name, value) in table_value(v, "harness")? {
                let at = format!("harness.{name}");
                let table = table_value(value, &at)?;
                // Core cannot know a harness's other keys, but the roles shape is shared.
                if let Some(roles) = table.get("roles") {
                    parse_roles(roles, &format!("{at}.roles"))?;
                }
                harness.insert(name.clone(), table.clone());
            }
        }

        let mut profiles = BTreeMap::new();
        if let Some(v) = root.get("profiles") {
            for (name, value) in table_value(v, "profiles")? {
                let at = format!("profiles.{name}");
                profiles.insert(
                    name.clone(),
                    parse_defaults(table_value(value, &at)?, &at, &mut warnings)?,
                );
            }
        }

        Ok(Parsed {
            config: Config {
                version: CONFIG_VERSION,
                defaults,
                harness,
                profiles,
            },
            warnings,
        })
    }

    /// Read and validate the config at `path`. A missing file is `None` (first run),
    /// anything else wrong is an error that names the file and the key.
    pub fn load_with_warnings(path: &Path) -> Result<Option<Parsed>> {
        let text = match crate::fsx::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Error::File {
                    path: path.to_path_buf(),
                    message: format!("cannot read: {e}"),
                })
            }
        };
        match Config::parse(&text) {
            Ok(parsed) => Ok(Some(parsed)),
            Err(Error::Config(message)) => Err(Error::Config(format!(
                "{}: {message}. Fix the file, or move it aside and run: kenari setup",
                path.display()
            ))),
            Err(other) => Err(other),
        }
    }

    /// [`Config::load_with_warnings`] without the warnings.
    pub fn load(path: &Path) -> Result<Option<Config>> {
        Ok(Config::load_with_warnings(path)?.map(|p| p.config))
    }

    /// Validate and write atomically, mode 0600 on Unix. A config that fails
    /// validation is never written, so a bug upstream cannot replace a good file with
    /// one the next run refuses to load.
    ///
    /// The file is rewritten from the data, so comments in it are not preserved.
    pub fn save(&self, path: &Path) -> Result<()> {
        let body = toml::to_string_pretty(self)
            .map_err(|e| config_error(format!("cannot serialize config: {e}")))?;
        // Validation is the loader: what we write is exactly what we will accept.
        Config::parse(&body)?;
        let text = format!(
            "# Managed by kenari. Rewritten on save, so comments here are not kept.\n{body}"
        );
        fsx::write_atomic(path, text.as_bytes(), Mode::Private)
    }

    /// The typed `[harness.<harness>.roles]`, empty when the harness has none.
    pub fn roles(&self, harness: &str) -> Result<BTreeMap<String, Role>> {
        match self.harness.get(harness).and_then(|t| t.get("roles")) {
            None => Ok(BTreeMap::new()),
            Some(value) => parse_roles(value, &format!("harness.{harness}.roles")),
        }
    }

    /// Replace `[harness.<harness>.roles]`, leaving the harness's other keys alone.
    pub fn set_roles(&mut self, harness: &str, roles: &BTreeMap<String, Role>) {
        let table: Table = roles
            .iter()
            .map(|(k, v)| (k.clone(), v.to_toml()))
            .collect();
        self.harness
            .entry(harness.to_owned())
            .or_default()
            .insert("roles".into(), Value::Table(table));
    }

    /// Remove `[harness.<harness>.roles]`, leaving the harness's other keys alone. A
    /// harness table that held nothing else goes with it, so a reset leaves no empty
    /// `[harness.claude]` behind. Returns whether there was anything to remove.
    pub fn clear_roles(&mut self, harness: &str) -> bool {
        let Some(table) = self.harness.get_mut(harness) else {
            return false;
        };
        let had = table.remove("roles").is_some();
        if table.is_empty() {
            self.harness.remove(harness);
        }
        had
    }
}

fn parse_roles(value: &Value, path: &str) -> Result<BTreeMap<String, Role>> {
    let table = table_value(value, path)?;
    table
        .iter()
        .map(|(role, v)| Ok((role.clone(), Role::from_toml(v, &format!("{path}.{role}"))?)))
        .collect()
}

// ---- migration from the v2 Node CLI ----

/// A v2 role name and the modes it allows.
type V2Role = (&'static str, &'static [&'static str]);

/// Roles and the modes each allows, per tool. The v2 schema was closed: every tool
/// listed all its roles.
const V2_ROLES: &[(&str, &[V2Role])] = &[
    (
        "claude",
        &[
            ("main", &["native", "fixed"]),
            ("opus", &["native", "fixed"]),
            ("sonnet", &["native", "fixed"]),
            ("haiku", &["native", "fixed"]),
            ("fable", &["native", "fixed"]),
            ("subagents", &["native", "fixed"]),
        ],
    ),
    (
        "codex",
        &[
            ("main", &["native", "fixed", "picker"]),
            ("review", &["native", "fixed", "inherit"]),
            ("subagents", &["native", "fixed", "inherit"]),
        ],
    ),
    (
        "grok",
        &[
            ("main", &["native", "fixed"]),
            ("subagents", &["native", "fixed"]),
        ],
    ),
];

fn v2_role(
    tool: &str,
    role: &str,
    modes: &[&str],
    value: &Json,
) -> std::result::Result<Role, String> {
    let at = format!("{tool}.{role}");
    let Some(object) = value.as_object() else {
        return Err(format!("{at} must be an object"));
    };
    if object
        .keys()
        .any(|k| !["mode", "model", "effort"].contains(&k.as_str()))
    {
        return Err(format!("{at} contains an unknown field"));
    }
    let mode = object.get("mode").and_then(Json::as_str);
    let Some(mode) = mode.filter(|m| modes.contains(m)) else {
        let shown = object.get("mode").map_or_else(
            || "undefined".to_owned(),
            |m| m.as_str().map_or_else(|| m.to_string(), str::to_owned),
        );
        return Err(format!("{at} has unsupported mode \"{shown}\""));
    };
    if mode == "fixed" {
        let model = object
            .get("model")
            .and_then(Json::as_str)
            .and_then(|m| m.strip_prefix("kenari/"))
            .filter(|m| is_valid_model_id(m))
            .ok_or_else(|| format!("{at} fixed model must use kenari/<model-id>"))?;
        let effort = match object.get("effort") {
            None => None,
            Some(Json::String(s)) if !s.trim().is_empty() => Some(
                check_effort(s, &format!("{at}.effort"))
                    .map_err(|e| e.to_string().replace(".effort", " effort"))?,
            ),
            Some(_) => return Err(format!("{at} effort must be a non-empty string")),
        };
        return Ok(Role::Model {
            model: model.to_owned(),
            effort,
        });
    }
    if object.contains_key("model") {
        return Err(format!("{at} may specify model only in fixed mode"));
    }
    if object.contains_key("effort") {
        return Err(format!("{at} may pin effort only in fixed mode"));
    }
    Ok(match mode {
        "picker" => Role::Picker,
        "inherit" => Role::Inherit,
        _ => Role::Native,
    })
}

/// Whether two Grok roles pick the same thing. Compares the mode and the fixed model's
/// id, not the effort: the Node CLI's `validateConfig` (`src/config.js:95-96`) never
/// compared effort, so a config pinning `high` for main and `low` for subagents is valid
/// there and must migrate here, with both values kept.
fn same_grok_slot(main: &Role, subagents: &Role) -> bool {
    match (main, subagents) {
        (Role::Model { model: a, .. }, Role::Model { model: b, .. }) => a == b,
        (a, b) => a == b,
    }
}

/// Port of `validateConfig` in kenarihq/cli `src/config.js`, producing the v3 shape.
fn convert_v2(value: &Json) -> std::result::Result<Config, String> {
    let root = value.as_object().ok_or("root must be an object")?;
    match root.get("version") {
        Some(Json::Number(n)) if n.as_i64() == Some(2) => {}
        other => {
            let shown = other.map_or_else(
                || "undefined".to_owned(),
                |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned),
            );
            return Err(format!("unsupported schema version \"{shown}\""));
        }
    }
    let tools = root
        .get("tools")
        .and_then(Json::as_object)
        .ok_or("tools must be an object")?;
    if let Some(key) = root
        .keys()
        .find(|k| !["version", "tools"].contains(&k.as_str()))
    {
        return Err(format!("unknown top-level field \"{key}\""));
    }
    if let Some(tool) = tools
        .keys()
        .find(|t| !V2_ROLES.iter().any(|(name, _)| name == t))
    {
        return Err(format!("unknown tool \"{tool}\""));
    }

    let mut config = Config::default();
    for (tool, definition) in V2_ROLES {
        let Some(entry) = tools.get(*tool) else {
            continue;
        };
        let roles_value = entry
            .as_object()
            .filter(|o| o.keys().all(|k| k == "roles"))
            .ok_or_else(|| format!("{tool} must contain only roles"))?
            .get("roles");
        let roles_value = roles_value
            .and_then(Json::as_object)
            .ok_or_else(|| format!("{tool}.roles must be an object"))?;
        if let Some(role) = roles_value
            .keys()
            .find(|r| !definition.iter().any(|(name, _)| name == r))
        {
            return Err(format!("unknown role \"{tool}.{role}\""));
        }
        let mut roles = BTreeMap::new();
        for (role, modes) in *definition {
            let value = roles_value
                .get(*role)
                .ok_or_else(|| format!("missing role \"{tool}.{role}\""))?;
            roles.insert((*role).to_owned(), v2_role(tool, role, modes, value)?);
        }
        if *tool == "grok" && !same_grok_slot(&roles["main"], &roles["subagents"]) {
            return Err(
                "grok.subagents must match grok.main; Grok subagents inherit the parent model"
                    .into(),
            );
        }
        config.set_roles(tool, &roles);
    }
    Ok(config)
}

/// Read `<legacy_home>/config.json` (the v2 Node CLI's config) as a v3 [`Config`],
/// touching nothing. `None` when there is no such file. Prefer this, then
/// [`Config::save`], then [`archive_legacy`]: nothing is moved until the new config is
/// safely on disk.
pub fn read_v2(legacy_home: &Path) -> Result<Option<Config>> {
    let file = legacy_home.join("config.json");
    let raw = match std::fs::read_to_string(&file) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Error::File {
                path: file,
                message: format!("cannot read: {e}"),
            })
        }
    };
    let json: Json = serde_json::from_str(&raw).map_err(|_| Error::File {
        path: file.clone(),
        message: "is not valid JSON. Fix or remove it, then retry.".into(),
    })?;
    convert_v2(&json)
        .map(Some)
        .map_err(|message| config_error(format!("{}: {message}", file.display())))
}

/// Move `names` (those that exist) from `legacy_home` into a new
/// `<legacy_home>/migrated-<UTC timestamp>/`, and return that directory. Nothing is
/// deleted, and an existing directory of the same name is never reused.
pub fn archive_legacy(legacy_home: &Path, names: &[&str], now: i64) -> Result<PathBuf> {
    let stamp = time::OffsetDateTime::from_unix_timestamp(now)
        .map_err(|_| Error::msg("the system clock is out of range"))?
        .format(time::macros::format_description!(
            "[year][month][day]T[hour][minute][second]Z"
        ))
        .map_err(|e| Error::msg(format!("cannot format the migration timestamp: {e}")))?;
    let mut dir = legacy_home.join(format!("migrated-{stamp}"));
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = legacy_home.join(format!("migrated-{stamp}-{n}"));
    }
    fsx::ensure_private_dir(&dir)?;
    for name in names {
        let from = legacy_home.join(name);
        if std::fs::symlink_metadata(&from).is_err() {
            continue;
        }
        std::fs::rename(&from, dir.join(name)).map_err(|e| Error::File {
            path: from,
            message: format!("cannot move into {}: {e}", dir.display()),
        })?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests;
