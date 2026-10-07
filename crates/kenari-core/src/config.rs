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

use crate::model::is_valid_model_id;
use crate::paths::write_private_atomic;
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
                    Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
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
        let text = match std::fs::read_to_string(path) {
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
        write_private_atomic(path, text.as_bytes())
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
            Some(Json::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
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
        if *tool == "grok" && roles["main"] != roles["subagents"] {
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
    crate::paths::create_private_dir(&dir)?;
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

/// First-run migration of the v2 config: [`read_v2`], then archive `config.json` under
/// `<legacy_home>/migrated-<ts>/`. The caller saves the returned config.
///
/// Only `config.json` moves. `credentials.json` stays where it is until its key has
/// been imported by the credential store; moving it here would log the user out.
/// If the config is invalid the error names the key and nothing is moved.
pub fn migrate_v2(legacy_home: &Path) -> Result<Option<Config>> {
    migrate_v2_at(legacy_home, unix_now())
}

/// [`migrate_v2`] with an explicit clock (epoch seconds), for tests.
pub fn migrate_v2_at(legacy_home: &Path, now: i64) -> Result<Option<Config>> {
    let Some(config) = read_v2(legacy_home)? else {
        return Ok(None);
    };
    archive_legacy(legacy_home, &["config.json"], now)?;
    Ok(Some(config))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::PresetName;

    const FULL: &str = include_str!("../fixtures/config/full.toml");
    const LEGACY: &str = include_str!("../fixtures/legacy-v2/config.json");

    fn err(text: &str) -> String {
        Config::parse(text).unwrap_err().to_string()
    }

    fn parse(text: &str) -> Config {
        Config::parse(text).unwrap().config
    }

    // ---- v3 parsing

    #[test]
    fn the_documented_example_parses_into_typed_values() {
        let Parsed { config, warnings } = Config::parse(FULL).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.version, 3);
        assert_eq!(config.defaults.model.as_deref(), Some("glm-5-2"));
        assert_eq!(
            config.defaults.small_model.as_deref(),
            Some("deepseek-v4-1-flash")
        );
        assert_eq!(
            config.defaults.preset,
            Some(Preset::Named(PresetName::Agentic))
        );
        assert_eq!(config.defaults.attribution, Some(true));
        assert_eq!(
            config.harness["opencode"]["model"].as_str(),
            Some("gpt-6-sol")
        );
        let roles = config.roles("claude").unwrap();
        assert_eq!(roles["main"], Role::Native);
        assert_eq!(
            roles["sonnet"],
            Role::Model {
                model: "glm-5-2".into(),
                effort: Some("max".into())
            }
        );
        assert_eq!(roles["haiku"], Role::Native);
        assert_eq!(
            config.profiles["cheap"].preset,
            Some(Preset::Named(PresetName::Free))
        );
        assert!(config.roles("opencode").unwrap().is_empty());
    }

    #[test]
    fn a_minimal_config_is_just_a_version() {
        let config = parse("version = 3\n");
        assert_eq!(config, Config::default());
    }

    #[test]
    fn version_is_required_and_must_match() {
        assert!(err("").contains("version is missing"));
        assert!(err("[defaults]\nmodel = \"a\"\n").contains("version is missing"));
        assert!(err("version = \"3\"").contains("version must be an integer"));
        assert!(err("version = 3.0").contains("version must be an integer"));
        assert!(err("version = 2").contains("version 2 is not supported"));
        let newer = err("version = 4");
        assert!(
            newer.contains("version 4 is newer") && newer.contains("kenari update"),
            "{newer}"
        );
    }

    #[test]
    fn syntax_errors_say_which_line() {
        let message = err("version = 3\n\n[defaults\nmodel = 1\n");
        assert!(message.starts_with("invalid config: line 3"), "{message}");
    }

    #[test]
    fn unknown_top_level_keys_are_errors() {
        let message = err("version = 3\nmodels = [\"a\"]\n");
        assert!(message.contains("unknown key \"models\""), "{message}");
    }

    #[test]
    fn defaults_values_are_checked_and_named() {
        let cases = [
            ("model = 5", "defaults.model must be a string"),
            ("model = \"\"", "defaults.model \"\" is not a model id"),
            (
                "model = \"a b\"",
                "defaults.model \"a b\" is not a model id",
            ),
            (
                "model = \"kenari/glm-5-2\"",
                "drop the prefix and write \"glm-5-2\"",
            ),
            (
                "small_model = [\"a\"]",
                "defaults.small_model must be a string",
            ),
            (
                "attribution = \"yes\"",
                "defaults.attribution must be true or false",
            ),
            (
                "preset = \"cheap\"",
                "defaults.preset: unknown preset \"cheap\"",
            ),
            (
                "preset = []",
                "defaults.preset: a preset list must name at least one model id",
            ),
            (
                "preset = [\"a/b\"]",
                "defaults.preset: \"a/b\" is not a model id",
            ),
            ("preset = 3", "defaults.preset:"),
        ];
        for (line, needle) in cases {
            let message = err(&format!("version = 3\n[defaults]\n{line}\n"));
            assert!(message.contains(needle), "{line}: {message}");
        }
        assert!(err("version = 3\ndefaults = 3").contains("defaults must be a table"));
    }

    #[test]
    fn unknown_defaults_keys_warn_instead_of_failing() {
        // A config written by a newer kenari must still load in this one.
        let text = "version = 3\n[defaults]\nmodel = \"a\"\ntheme = \"dark\"\n[profiles.p]\nmodel = \"b\"\ncolor = 1\n";
        let Parsed { config, warnings } = Config::parse(text).unwrap();
        assert_eq!(config.defaults.model.as_deref(), Some("a"));
        assert_eq!(config.profiles["p"].model.as_deref(), Some("b"));
        assert_eq!(
            warnings,
            [
                "defaults.theme is not a known setting and was ignored",
                "profiles.p.color is not a known setting and was ignored"
            ]
        );
    }

    #[test]
    fn presets_parse_names_and_lists() {
        for (value, expected) in [
            ("\"agentic\"", Preset::Named(PresetName::Agentic)),
            ("\"all\"", Preset::Named(PresetName::All)),
            ("\"free\"", Preset::Named(PresetName::Free)),
            (
                "[\"glm-5-2\", \"gpt-6-sol\"]",
                Preset::Ids(vec!["glm-5-2".into(), "gpt-6-sol".into()]),
            ),
        ] {
            let config = parse(&format!("version = 3\n[defaults]\npreset = {value}\n"));
            assert_eq!(config.defaults.preset, Some(expected), "{value}");
        }
    }

    #[test]
    fn harness_entries_must_be_tables_and_roles_are_validated() {
        assert!(err("version = 3\nharness = 1").contains("harness must be a table"));
        assert!(err("version = 3\n[harness]\nopencode = 1")
            .contains("harness.opencode must be a table"));
        assert!(err("version = 3\n[harness.claude]\nroles = \"native\"")
            .contains("harness.claude.roles must be a table"));
        // Keys core does not know are the harness's business, not an error here.
        let config = parse("version = 3\n[harness.opencode]\nanything = [1, 2]\n");
        assert!(config.harness["opencode"].contains_key("anything"));
    }

    #[test]
    fn role_values_are_validated_with_the_key_named() {
        let cases = [
            (
                "main = \"nativ\"",
                "harness.claude.roles.main has unknown value \"nativ\"",
            ),
            ("main = 3", "harness.claude.roles.main must be \"native\""),
            (
                "main = true",
                "harness.claude.roles.main must be \"native\"",
            ),
            ("main = {}", "harness.claude.roles.main needs a model"),
            (
                "main = { effort = \"high\" }",
                "harness.claude.roles.main needs a model",
            ),
            (
                "main = { model = 4 }",
                "harness.claude.roles.main.model must be a string",
            ),
            (
                "main = { model = \"kenari/x\" }",
                "harness.claude.roles.main.model \"kenari/x\" is not a model id; drop the prefix",
            ),
            (
                "main = { model = \"a b\" }",
                "harness.claude.roles.main.model \"a b\" is not a model id",
            ),
            (
                "main = { model = \"x\", effort = \"\" }",
                "harness.claude.roles.main.effort must be a non-empty string",
            ),
            (
                "main = { model = \"x\", effort = \"  \" }",
                "harness.claude.roles.main.effort must be a non-empty string",
            ),
            (
                "main = { model = \"x\", effort = 5 }",
                "harness.claude.roles.main.effort must be a non-empty string",
            ),
            (
                "main = { model = \"x\", mode = \"fixed\" }",
                "harness.claude.roles.main has unknown key \"mode\"",
            ),
        ];
        for (line, needle) in cases {
            let message = err(&format!("version = 3\n[harness.claude.roles]\n{line}\n"));
            assert!(message.contains(needle), "{line}: {message}");
        }
    }

    #[test]
    fn role_values_accept_every_form_and_trim_effort() {
        let config = parse(
            "version = 3\n[harness.codex.roles]\nmain = \"picker\"\nreview = \"inherit\"\nsubagents = \"native\"\nextra = { model = \"glm-5-2\", effort = \" minimal \" }\nplain = { model = \"gpt-6-sol\" }\n",
        );
        let roles = config.roles("codex").unwrap();
        assert_eq!(roles["main"], Role::Picker);
        assert_eq!(roles["review"], Role::Inherit);
        assert_eq!(roles["subagents"], Role::Native);
        assert_eq!(
            roles["extra"],
            Role::Model {
                model: "glm-5-2".into(),
                effort: Some("minimal".into())
            }
        );
        assert_eq!(
            roles["plain"],
            Role::Model {
                model: "gpt-6-sol".into(),
                effort: None
            }
        );
        assert!(roles["main"].routes_to_kenari());
        assert!(!roles["review"].routes_to_kenari());
        assert!(!roles["subagents"].routes_to_kenari());
        assert!(roles["plain"].routes_to_kenari());
    }

    #[test]
    fn profiles_are_defaults_shaped_and_checked() {
        assert!(err("version = 3\nprofiles = 1").contains("profiles must be a table"));
        assert!(err("version = 3\n[profiles]\ncheap = \"free\"")
            .contains("profiles.cheap must be a table"));
        assert!(err("version = 3\n[profiles.cheap]\nmodel = 1")
            .contains("profiles.cheap.model must be a string"));
        assert!(err("version = 3\n[profiles.cheap]\npreset = \"nope\"")
            .contains("profiles.cheap.preset:"));
    }

    // ---- load and save

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config").join("config.toml");
        (dir, file)
    }

    #[test]
    fn a_missing_file_is_none_not_an_error() {
        let (_dir, file) = temp();
        assert_eq!(Config::load(&file).unwrap(), None);
        assert!(Config::load_with_warnings(&file).unwrap().is_none());
    }

    #[test]
    fn save_then_load_round_trips_every_field() {
        let (_dir, file) = temp();
        let mut config = parse(FULL);
        config.defaults.preset = Some(Preset::Ids(vec!["a".into(), "b".into()]));
        config.profiles.insert("empty".into(), Defaults::default());
        config.set_roles(
            "codex",
            &BTreeMap::from([
                ("main".to_owned(), Role::Picker),
                ("review".to_owned(), Role::Inherit),
            ]),
        );
        config.save(&file).unwrap();
        assert_eq!(Config::load(&file).unwrap(), Some(config));
    }

    #[test]
    fn an_empty_config_round_trips_without_empty_tables() {
        let (_dir, file) = temp();
        Config::default().save(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("version = 3") && !text.contains('['),
            "{text}"
        );
        assert_eq!(Config::load(&file).unwrap(), Some(Config::default()));
    }

    #[test]
    fn the_saved_file_uses_the_documented_spellings() {
        let (_dir, file) = temp();
        parse(FULL).save(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("preset = \"agentic\""), "{text}");
        assert!(text.contains("model = \"glm-5-2\""), "{text}");
        assert!(text.contains("effort = \"max\""), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn save_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, file) = temp();
        Config::default().save(&file).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
    }

    #[test]
    fn save_refuses_an_invalid_config_and_keeps_the_old_file() {
        let (_dir, file) = temp();
        Config::default().save(&file).unwrap();
        let before = std::fs::read(&file).unwrap();

        let mut bad = Config::default();
        bad.defaults.model = Some("kenari/glm".into());
        let message = bad.save(&file).unwrap_err().to_string();
        assert!(message.contains("defaults.model"), "{message}");

        let bad = Config {
            version: 2,
            ..Config::default()
        };
        assert!(bad
            .save(&file)
            .unwrap_err()
            .to_string()
            .contains("version 2"));

        let mut bad = Config::default();
        bad.harness.insert(
            "claude".into(),
            Table::from_iter([("roles".to_owned(), Value::String("x".into()))]),
        );
        assert!(bad
            .save(&file)
            .unwrap_err()
            .to_string()
            .contains("harness.claude.roles"));

        let mut bad = Config::default();
        bad.defaults.preset = Some(Preset::Ids(vec![]));
        assert!(bad.save(&file).is_err());

        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn load_errors_name_the_file_the_key_and_the_way_out() {
        let (_dir, file) = temp();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "version = 3\n[defaults]\nattribution = 1\n").unwrap();
        let message = Config::load(&file).unwrap_err().to_string();
        assert!(message.contains("config.toml"), "{message}");
        assert!(
            message.contains("defaults.attribution must be true or false"),
            "{message}"
        );
        assert!(message.contains("kenari setup"), "{message}");
    }

    #[test]
    fn load_reports_unreadable_files() {
        let (_dir, file) = temp();
        // A directory where the file should be.
        std::fs::create_dir_all(&file).unwrap();
        let message = Config::load(&file).unwrap_err().to_string();
        assert!(message.contains("cannot read"), "{message}");
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        assert!(Config::load(&file).is_err(), "not UTF-8");
    }

    #[test]
    fn load_with_warnings_surfaces_what_load_hides() {
        let (_dir, file) = temp();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "version = 3\n[defaults]\nfuture = true\n").unwrap();
        assert_eq!(
            Config::load_with_warnings(&file)
                .unwrap()
                .unwrap()
                .warnings
                .len(),
            1
        );
        assert!(Config::load(&file).unwrap().is_some());
    }

    #[test]
    fn set_roles_keeps_the_harnesss_other_keys() {
        let mut config = parse("version = 3\n[harness.claude]\nsmall = \"x\"\n[harness.claude.roles]\nmain = \"native\"\n");
        config.set_roles(
            "claude",
            &BTreeMap::from([("main".to_owned(), Role::Picker)]),
        );
        assert_eq!(config.harness["claude"]["small"].as_str(), Some("x"));
        assert_eq!(config.roles("claude").unwrap()["main"], Role::Picker);
    }

    #[test]
    fn role_serde_round_trips_through_json() {
        for role in [
            Role::Native,
            Role::Picker,
            Role::Inherit,
            Role::Model {
                model: "glm-5-2".into(),
                effort: None,
            },
            Role::Model {
                model: "glm-5-2".into(),
                effort: Some("max".into()),
            },
        ] {
            let text = serde_json::to_string(&role).unwrap();
            assert_eq!(serde_json::from_str::<Role>(&text).unwrap(), role, "{text}");
        }
        assert!(serde_json::from_str::<Role>("\"fixed\"").is_err());
    }

    // ---- v2 migration (port of validateConfig and the v2 config tests)

    fn v2_roles(tool: &str) -> Json {
        match tool {
            "claude" => json!({
                "main": { "mode": "native" }, "opus": { "mode": "native" }, "sonnet": { "mode": "native" },
                "haiku": { "mode": "native" }, "fable": { "mode": "native" }, "subagents": { "mode": "native" },
            }),
            "grok" => json!({ "main": { "mode": "native" }, "subagents": { "mode": "native" } }),
            _ => {
                json!({ "main": { "mode": "native" }, "review": { "mode": "inherit" }, "subagents": { "mode": "inherit" } })
            }
        }
    }

    fn convert(value: Json) -> std::result::Result<Config, String> {
        convert_v2(&value)
    }

    #[test]
    fn v2_config_validates_complete_roles_and_converts_them_one_to_one() {
        let mut codex = v2_roles("codex");
        codex["main"] = json!({ "mode": "picker" });
        let mut claude = v2_roles("claude");
        claude["sonnet"] = json!({ "mode": "fixed", "model": "kenari/glm-5-2", "effort": " max " });
        let config = convert(json!({
            "version": 2,
            "tools": { "claude": { "roles": claude }, "codex": { "roles": codex } },
        }))
        .unwrap();
        assert_eq!(config.version, 3);
        let claude = config.roles("claude").unwrap();
        assert_eq!(claude.len(), 6);
        assert_eq!(claude["main"], Role::Native);
        assert_eq!(
            claude["sonnet"],
            Role::Model {
                model: "glm-5-2".into(),
                effort: Some("max".into())
            }
        );
        let codex = config.roles("codex").unwrap();
        assert_eq!(codex["main"], Role::Picker);
        assert_eq!(codex["review"], Role::Inherit);
        assert!(
            !config.harness.contains_key("grok"),
            "tools absent from v2 stay absent"
        );
        // And it is a valid v3 config.
        Config::parse(&toml::to_string_pretty(&config).unwrap()).unwrap();
    }

    #[test]
    fn v2_config_rejects_partial_roles_bad_mode_placement_and_unprefixed_fixed_model() {
        let message = convert(json!({ "version": 2, "tools": { "claude": { "roles": { "main": { "mode": "native" } } } } })).unwrap_err();
        assert!(message.contains("missing role"), "{message}");

        let mut claude = v2_roles("claude");
        claude["main"] = json!({ "mode": "picker" });
        let message = convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } }))
            .unwrap_err();
        assert!(message.contains("unsupported mode"), "{message}");

        let mut claude = v2_roles("claude");
        claude["main"] = json!({ "mode": "fixed", "model": "gpt-5" });
        let message = convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } }))
            .unwrap_err();
        assert!(message.contains("kenari"), "{message}");
    }

    #[test]
    fn v2_config_accepts_matching_grok_slots_and_rejects_a_subagents_mismatch() {
        let grok = |main: Json, subagents: Json| {
            convert(
                json!({ "version": 2, "tools": { "grok": { "roles": { "main": main, "subagents": subagents } } } }),
            )
        };
        let native = || json!({ "mode": "native" });
        let glm = || json!({ "mode": "fixed", "model": "kenari/glm-5-2" });
        assert!(grok(native(), native()).is_ok());
        let config = grok(glm(), glm()).unwrap();
        assert_eq!(
            config.roles("grok").unwrap()["main"],
            Role::Model {
                model: "glm-5-2".into(),
                effort: None
            }
        );
        // Grok subagents inherit the parent model, so they cannot differ from main.
        for mismatch in [
            grok(glm(), native()),
            grok(glm(), json!({ "mode": "fixed", "model": "kenari/other" })),
            grok(native(), glm()),
        ] {
            assert!(mismatch.unwrap_err().contains("inherit the parent"));
        }
    }

    #[test]
    fn v2_config_rejects_structural_mistakes_with_the_old_messages() {
        let cases = [
            (json!([]), "root must be an object"),
            (
                json!({ "version": 1, "tools": {} }),
                "unsupported schema version \"1\"",
            ),
            (
                json!({ "tools": {} }),
                "unsupported schema version \"undefined\"",
            ),
            (json!({ "version": 2 }), "tools must be an object"),
            (
                json!({ "version": 2, "tools": [] }),
                "tools must be an object",
            ),
            (
                json!({ "version": 2, "tools": {}, "extra": 1 }),
                "unknown top-level field \"extra\"",
            ),
            (
                json!({ "version": 2, "tools": { "cursor": {} } }),
                "unknown tool \"cursor\"",
            ),
            (
                json!({ "version": 2, "tools": { "grok": { "roles": v2_roles("grok"), "x": 1 } } }),
                "grok must contain only roles",
            ),
            (
                json!({ "version": 2, "tools": { "grok": 3 } }),
                "grok must contain only roles",
            ),
            (
                json!({ "version": 2, "tools": { "grok": {} } }),
                "grok.roles must be an object",
            ),
            (
                json!({ "version": 2, "tools": { "grok": { "roles": { "main": {}, "subagents": {}, "wild": {} } } } }),
                "unknown role \"grok.wild\"",
            ),
        ];
        for (value, needle) in cases {
            let message = convert(value.clone()).unwrap_err();
            assert!(message.contains(needle), "{value}: {message}");
        }
    }

    #[test]
    fn v2_roles_reject_stray_fields_models_and_efforts() {
        let one = |role: Json| {
            let mut claude = v2_roles("claude");
            claude["main"] = role;
            convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } }))
                .unwrap_err()
        };
        assert!(one(json!("native")).contains("claude.main must be an object"));
        assert!(one(json!({ "mode": "native", "color": 1 }))
            .contains("claude.main contains an unknown field"));
        assert!(one(json!({})).contains("has unsupported mode \"undefined\""));
        assert!(one(json!({ "mode": "native", "model": "kenari/x" }))
            .contains("may specify model only in fixed mode"));
        assert!(one(json!({ "mode": "native", "effort": "high" }))
            .contains("may pin effort only in fixed mode"));
        assert!(one(json!({ "mode": "fixed" })).contains("fixed model must use kenari/<model-id>"));
        assert!(
            one(json!({ "mode": "fixed", "model": "kenari/" })).contains("fixed model must use")
        );
        assert!(
            one(json!({ "mode": "fixed", "model": "kenari/a/b" })).contains("fixed model must use")
        );
        assert!(
            one(json!({ "mode": "fixed", "model": "kenari/a b" })).contains("fixed model must use")
        );
        assert!(
            one(json!({ "mode": "fixed", "model": "kenari/x", "effort": " " }))
                .contains("effort must be a non-empty string")
        );
        assert!(
            one(json!({ "mode": "fixed", "model": "kenari/x", "effort": 3 }))
                .contains("effort must be a non-empty string")
        );
    }

    fn legacy_home() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.json"), LEGACY).unwrap();
        std::fs::write(
            dir.path().join("credentials.json"),
            "{\"api_key\":\"kn-secret123\"}",
        )
        .unwrap();
        dir
    }

    /// 2026-10-07T12:34:56Z
    const TS: i64 = 1_791_376_496;

    #[test]
    fn v2_migration_converts_the_config_and_moves_the_original_aside() {
        let home = legacy_home();
        let config = migrate_v2_at(home.path(), TS).unwrap().unwrap();
        let roles = config.roles("claude").unwrap();
        assert_eq!(
            roles["main"],
            Role::Model {
                model: "glm-5-2".into(),
                effort: None
            }
        );
        assert_eq!(
            roles["opus"],
            Role::Model {
                model: "claude-fable-5".into(),
                effort: Some("max".into())
            }
        );
        assert_eq!(roles["haiku"], Role::Native);
        assert_eq!(config.roles("codex").unwrap()["main"], Role::Picker);
        assert_eq!(config.roles("codex").unwrap()["review"], Role::Inherit);
        assert!(config.roles("grok").unwrap().is_empty());

        // Moved, never deleted.
        let archive = home.path().join("migrated-20261007T123456Z");
        assert!(!home.path().join("config.json").exists());
        assert_eq!(
            std::fs::read_to_string(archive.join("config.json")).unwrap(),
            LEGACY
        );
        // Credentials wait for the credential store to import them.
        assert!(home.path().join("credentials.json").exists());
        assert!(!archive.join("credentials.json").exists());
    }

    #[test]
    fn v2_migration_runs_once() {
        let home = legacy_home();
        assert!(migrate_v2_at(home.path(), TS).unwrap().is_some());
        assert_eq!(migrate_v2_at(home.path(), TS + 60).unwrap(), None);
        assert_eq!(
            std::fs::read_dir(home.path())
                .unwrap()
                .filter(|e| e
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("migrated-"))
                .count(),
            1
        );
    }

    #[test]
    fn v2_migration_without_a_legacy_config_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(migrate_v2(dir.path()).unwrap(), None);
        assert_eq!(
            migrate_v2(&dir.path().join("does-not-exist")).unwrap(),
            None
        );
        assert_eq!(read_v2(dir.path()).unwrap(), None);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            0,
            "nothing is created"
        );
    }

    #[test]
    fn an_invalid_v2_config_names_the_key_and_leaves_the_original_in_place() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("config.json");
        let text = json!({ "version": 2, "tools": { "claude": { "roles": { "main": { "mode": "native" } } } } }).to_string();
        std::fs::write(&file, &text).unwrap();
        let message = migrate_v2_at(home.path(), TS).unwrap_err().to_string();
        assert!(
            message.contains("config.json") && message.contains("missing role \"claude.opus\""),
            "{message}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert_eq!(
            std::fs::read_dir(home.path()).unwrap().count(),
            1,
            "no archive directory"
        );
    }

    #[test]
    fn a_corrupt_v2_config_is_reported_not_swallowed() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.json"), "{ oops").unwrap();
        let message = migrate_v2_at(home.path(), TS).unwrap_err().to_string();
        assert!(
            message.contains("is not valid JSON") && message.contains("Fix or remove it"),
            "{message}"
        );
        assert!(home.path().join("config.json").exists());
    }

    #[test]
    fn read_v2_moves_nothing_so_the_caller_can_save_first() {
        let home = legacy_home();
        let config = read_v2(home.path()).unwrap().unwrap();
        assert!(home.path().join("config.json").exists());
        let target = home.path().join("new").join("config.toml");
        config.save(&target).unwrap();
        let dir = archive_legacy(
            home.path(),
            &["config.json", "credentials.json", "never-existed"],
            TS,
        )
        .unwrap();
        assert!(dir.join("config.json").exists() && dir.join("credentials.json").exists());
        assert!(!dir.join("never-existed").exists());
        assert_eq!(Config::load(&target).unwrap(), Some(config));
    }

    #[test]
    fn archives_in_the_same_second_never_collide() {
        let home = tempfile::tempdir().unwrap();
        let first = archive_legacy(home.path(), &[], TS).unwrap();
        let second = archive_legacy(home.path(), &[], TS).unwrap();
        let third = archive_legacy(home.path(), &[], TS).unwrap();
        assert_ne!(first, second);
        assert_ne!(second, third);
        assert_eq!(first.file_name().unwrap(), "migrated-20261007T123456Z");
        assert_eq!(second.file_name().unwrap(), "migrated-20261007T123456Z-2");
        assert_eq!(third.file_name().unwrap(), "migrated-20261007T123456Z-3");
    }

    #[cfg(unix)]
    #[test]
    fn the_archive_directory_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = legacy_home();
        let dir = archive_legacy(home.path(), &["credentials.json"], TS).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn v2_config_persists_securely_after_migration() {
        let home = legacy_home();
        let config = migrate_v2_at(home.path(), TS).unwrap().unwrap();
        let target = home.path().join("config.toml");
        config.save(&target).unwrap();
        assert_eq!(Config::load(&target).unwrap(), Some(config));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn the_clock_wrapper_produces_a_plausible_directory_name() {
        let home = legacy_home();
        migrate_v2(home.path()).unwrap().unwrap();
        let name = std::fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .find(|n| n.starts_with("migrated-"))
            .unwrap();
        assert!(
            name.starts_with("migrated-20") && name.ends_with('Z'),
            "{name}"
        );
    }
}
