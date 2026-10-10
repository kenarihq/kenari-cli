//! `kenari configure [<harness>]` and `kenari reset [harness]`.
//!
//! The three mixed-routing harnesses (Claude Code, Codex, Grok Build) choose which slots
//! use Kenari models, saved as `[harness.<id>.roles]` in `config.toml`. Every other
//! harness that declares a `model` option chooses a default model (and a small model and
//! a level where it takes them), saved as `model`, `small_model` and `effort` under
//! `[harness.<id>]`, from the models its preset selects.
//!
//! A port of `cmdConfigure`, `configureClaude`, `configureCodex`, `configureGrok`,
//! `configureAdvanced`, `pickFixedModel`, `chooseConfigureTools` and `cmdReset` in the
//! Node CLI's `src/cli.js`: the same questions in the same order, the same flags, the
//! same errors. What changed is the file (config v3 instead of `config.json`) and that
//! the slots come from each harness module's option schema instead of a table in the
//! CLI. Pure choices are separate functions over a [`Prompt`], so the flows are tested
//! with scripted answers.

use std::collections::BTreeMap;
use std::time::Duration;

use kenari_core::catalog;
use kenari_core::config::{check_effort, Config, Role};
use kenari_core::model::is_valid_model_id;
use kenari_core::{Error, ModelSpec, Preset, Result};
use kenari_exec::store;
use kenari_plan::Harness;

use crate::cli::ConfigureArgs;
use crate::cmd::harnesses::detect_all;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::routing::{self, ModelChoice, ModelFlags, Slot, CHOICE_KEYS, NO_SMALL_MODEL};
use crate::ctx::{now, say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::fmt;
use crate::prompt::{ask_yes_no, pick_number, Prompt, Stdio};

type Roles = BTreeMap<String, Role>;

const LOCK_WAIT: Duration = Duration::from_secs(5);

/// Where the interactive flows get Kenari models from, loaded once and only when a
/// model must be picked, so a native-only choice needs no login and no catalog.
pub trait ModelList {
    fn models(&mut self) -> Result<&[ModelSpec]>;

    /// The preset the picker follows for `harness`: its own `[harness.<id>] preset`, else
    /// `[defaults] preset`, else agentic (R49).
    fn preset(&self, harness: &str) -> Preset {
        let _ = harness;
        Preset::default()
    }

    /// `[defaults] small_model`, which a harness without its own follows. The small model
    /// picker names it, so "inherit" and "none" are different lines (R67).
    fn default_small_model(&self) -> Option<String> {
        None
    }
}

/// The harnesses `configure` and `reset` know: the ones with slots, and the ones that
/// declare a `model` option.
fn tools() -> Vec<&'static dyn Harness> {
    kenari_harnesses::all()
        .iter()
        .copied()
        .filter(|h| is_configurable(*h))
        .collect()
}

fn is_configurable(harness: &dyn Harness) -> bool {
    routing::is_routed(harness) || routing::declares(harness, "model")
}

fn tool_ids() -> Vec<&'static str> {
    tools().iter().map(|h| h.meta().id).collect()
}

/// A harness by id or alias that `configure` can set up.
pub fn find_tool(name: &str) -> Result<&'static dyn Harness> {
    if let Some(harness) = kenari_harnesses::find(name) {
        crate::cmd::run::refuse_unsupported(harness)?;
    }
    kenari_harnesses::find(name)
        .filter(|h| is_configurable(*h))
        .ok_or_else(|| {
            Error::msg(format!(
                "unknown tool \"{name}\". Known tools: {}",
                tool_ids().join(", ")
            ))
        })
}

// ---- the command ----

pub fn configure(ctx: &Ctx, args: &ConfigureArgs) -> Result<i32> {
    let interactive = stdin_is_tty() && stdout_is_tty();
    let chosen: Vec<&'static dyn Harness> = match &args.harness {
        Some(name) => vec![find_tool(name)?],
        None => {
            if args.yes {
                return Err(Error::msg(format!(
                    "--yes requires an explicit tool: kenari configure {}",
                    tool_ids().join("|")
                )));
            }
            if !interactive {
                return Err(Error::msg(
                    "non-interactive configuration requires an explicit tool",
                ));
            }
            let installed: Vec<&'static str> = detect_all(ctx)
                .into_iter()
                .filter(|row| {
                    row.detection.installed
                        && kenari_harnesses::find(row.meta.id).is_some_and(is_configurable)
                })
                .map(|row| row.meta.id)
                .collect();
            if installed.is_empty() {
                ctx.out.warn(
                    "no supported harness was detected; listing every one that can be configured",
                );
            }
            choose_configure_tools(&installed, &mut Stdio)?
                .into_iter()
                .map(find_tool)
                .collect::<Result<_>>()?
        }
    };

    let flags = Flags::from_args(args);
    let model_flags = model_flags(args);
    // A flag for the other kind of harness would otherwise be ignored in silence.
    for harness in &chosen {
        let id = harness.meta().id;
        if routing::is_routed(*harness) {
            if let Some(given) = model_flags.first_given() {
                return Err(Error::msg(format!(
                    "{given} does not apply to {id}, which has a model per slot. Use the slot flags: kenari configure {id} --yes --main kenari/<model-id> ..."
                )));
            }
        } else if flags.any() {
            return Err(Error::msg(format!(
                "{id} has no model slots to set. It takes --model, --small-model and --effort"
            )));
        }
    }
    let routed_chosen = chosen.iter().any(|h| routing::is_routed(*h));
    if routed_chosen && !args.yes && flags.any() {
        return Err(Error::msg(
            "role flags need --yes (and every role): kenari configure <tool> --yes --main native ...",
        ));
    }
    // A harness with a default model is configured by its flags alone, as `--yes` does
    // for slots; a terminal is needed only to be asked.
    let asks =
        |h: &&'static dyn Harness| !args.yes && (routing::is_routed(*h) || !model_flags.any());
    if !interactive && chosen.iter().any(asks) {
        return Err(Error::msg(if routed_chosen {
            "non-interactive configuration requires --yes and every role"
        } else {
            "non-interactive configuration requires --model (or --yes with a model already saved)"
        }));
    }

    let config = ctx.load_config()?;
    let mut lazy = LazyModels::new(ctx, config.clone());
    let mut summaries: Vec<(&'static dyn Harness, Outcome)> = Vec::new();
    for harness in chosen {
        routing::validate_harness_table(&config, harness)?;
        routing::validate_option_values(&config, harness)?;
        let id = harness.meta().id;
        let outcome = if routing::is_routed(harness) {
            let current = routing::configured(&config, id)?.unwrap_or_default();
            let roles = if args.yes {
                roles_from_flags(harness, &flags)?
            } else {
                configure_interactively(harness, &current, &mut Stdio, &mut lazy)?
            };
            check_models(harness, &roles, &mut lazy, ctx)?;
            Outcome::Roles(roles)
        } else {
            let current = ModelChoice::from_config(&config, id);
            let choice = if args.yes || model_flags.any() {
                choice_from_flags(harness, &current, &model_flags)?
            } else {
                configure_model_harness(harness, &current, &mut Stdio, &mut lazy)?
            };
            check_choice_models(harness, &choice, &mut lazy, ctx)?;
            Outcome::Models(choice)
        };
        summaries.push((harness, outcome));
    }
    for (harness, outcome) in &summaries {
        print_summary(*harness, outcome, config.defaults.small_model.as_deref());
    }
    save_outcomes(ctx, &summaries)?;
    ctx.out.ok(
        if summaries
            .iter()
            .all(|(_, o)| matches!(o, Outcome::Roles(_)))
        {
            "routing configuration saved"
        } else {
            "configuration saved"
        },
    );
    Ok(0)
}

/// What one harness was configured to.
enum Outcome {
    Roles(Roles),
    Models(ModelChoice),
}

/// `--model`, `--small-model` and `--effort` as given to `configure`.
pub fn model_flags(args: &ConfigureArgs) -> ModelFlags {
    ModelFlags {
        model: args.model.clone(),
        small_model: args.small_model.clone(),
        effort: args.effort.clone(),
    }
}

/// `kenari configure <harness> --model M [--small-model M] [--effort L]`: the flags given
/// replace what is saved, and what they leave out stays. A flag for an option the harness
/// does not declare is refused by name (R43).
pub fn choice_from_flags(
    harness: &dyn Harness,
    current: &ModelChoice,
    flags: &ModelFlags,
) -> Result<ModelChoice> {
    let id = harness.meta().id;
    if let Some((flag, key)) = flags.undeclared(harness).first() {
        return Err(Error::msg(format!(
            "{flag} does not apply to {id}, which has no {key} option. It takes: {}",
            routing::declared_flags(harness).join(", ")
        )));
    }
    let model_id = |flag: &str, value: &str| -> Result<String> {
        let bare = routing::bare_id(value);
        if is_valid_model_id(bare) {
            Ok(bare.to_string())
        } else {
            Err(Error::msg(format!(
                "{flag} \"{value}\" is not a model id (<model-id> or kenari/<model-id>, no spaces or further /)"
            )))
        }
    };
    let mut choice = current.clone();
    if let Some(value) = &flags.model {
        choice.model = Some(model_id("--model", value)?);
    }
    if let Some(value) = &flags.small_model {
        // `none` is the one word that is not a model: no small model, whatever
        // `[defaults]` says.
        choice.small_model = Some(if value == NO_SMALL_MODEL {
            NO_SMALL_MODEL.to_string()
        } else {
            model_id("--small-model", value)?
        });
    }
    if let Some(level) = &flags.effort {
        if level.trim().is_empty() {
            return Err(Error::msg("--effort needs a level, for example high"));
        }
        choice.effort = Some(check_effort(level, "--effort")?);
    }
    if choice.model.is_none() && routing::declares(harness, "model") {
        return Err(Error::msg(format!(
            "{id} has no model saved yet: pass --model <model-id> (kenari models lists them)"
        )));
    }
    Ok(choice)
}

/// What `kenari run <harness>` does on a terminal when the harness has no routing yet:
/// ask, save, and go on with what was chosen.
pub fn configure_interactively_and_save(ctx: &Ctx, harness: &'static dyn Harness) -> Result<Roles> {
    let mut lazy = LazyModels::new(ctx, ctx.load_config()?);
    let roles = configure_interactively(harness, &Roles::new(), &mut Stdio, &mut lazy)?;
    check_models(harness, &roles, &mut lazy, ctx)?;
    let outcome = Outcome::Roles(roles.clone());
    print_summary(harness, &outcome, None);
    save_outcomes(ctx, &[(harness, outcome)])?;
    ctx.out.ok("routing configuration saved");
    Ok(roles)
}

/// What `kenari run <harness>` does on a terminal when a harness that needs a model has
/// none: ask over the models already loaded, save the answer, and go on with it.
pub fn configure_model_harness_and_save(
    ctx: &Ctx,
    harness: &'static dyn Harness,
    models: &[ModelSpec],
    config: &Config,
) -> Result<ModelChoice> {
    let mut loaded = Loaded {
        models,
        config: config.clone(),
    };
    let current = ModelChoice::from_config(config, harness.meta().id);
    let choice = configure_model_harness(harness, &current, &mut Stdio, &mut loaded)?;
    let outcome = Outcome::Models(choice.clone());
    print_summary(harness, &outcome, config.defaults.small_model.as_deref());
    save_outcomes(ctx, &[(harness, outcome)])?;
    ctx.out.ok("configuration saved");
    Ok(choice)
}

/// A model list that is already in hand.
struct Loaded<'a> {
    models: &'a [ModelSpec],
    config: Config,
}

impl ModelList for Loaded<'_> {
    fn models(&mut self) -> Result<&[ModelSpec]> {
        Ok(self.models)
    }

    fn preset(&self, harness: &str) -> Preset {
        routing::resolve_preset(&self.config, harness).unwrap_or_default()
    }

    fn default_small_model(&self) -> Option<String> {
        self.config.defaults.small_model.clone()
    }
}

pub fn reset(ctx: &Ctx, harness: Option<&str>) -> Result<i32> {
    let requested = harness.map(find_tool).transpose()?;
    let _lock = store::lock(&ctx.paths, &ctx.paths.config_file(), LOCK_WAIT)?;
    let Some(mut config) = Config::load(&ctx.paths.config_file())? else {
        say!("nothing to reset");
        return Ok(0);
    };
    let is_set = |config: &Config, h: &dyn Harness| {
        let id = h.meta().id;
        if routing::is_routed(h) {
            config
                .harness
                .get(id)
                .is_some_and(|t| t.contains_key("roles"))
        } else {
            !ModelChoice::from_config(config, id).is_empty()
        }
    };
    let targets: Vec<&'static dyn Harness> = match requested {
        Some(h) => vec![h],
        None => tools()
            .into_iter()
            .filter(|h| is_set(&config, *h))
            .collect(),
    };
    for h in &targets {
        if routing::is_routed(*h) {
            config.clear_roles(h.meta().id);
        } else {
            clear_choice(&mut config, h.meta().id);
        }
    }
    config.save(&ctx.paths.config_file())?;
    // The model list is only worth keeping while something routes to Kenari. Login stays.
    let any_routes = tools().into_iter().any(|h| {
        let id = h.meta().id;
        if routing::is_routed(h) {
            routing::configured(&config, id)
                .ok()
                .flatten()
                .is_some_and(|roles| routing::routes_to_kenari(&roles))
        } else {
            !ModelChoice::from_config(&config, id).is_empty()
        }
    });
    if !any_routes {
        let _ = std::fs::remove_file(ctx.paths.catalog_cache());
    }
    ctx.out.ok(&format!(
        "reset {}",
        if targets.is_empty() {
            "configuration".to_string()
        } else {
            targets
                .iter()
                .map(|h| h.meta().id)
                .collect::<Vec<_>>()
                .join(", ")
        }
    ));
    Ok(0)
}

/// Remove the model, small model and level a harness was configured with, leaving its
/// other keys; a table that held nothing else goes with them.
fn clear_choice(config: &mut Config, id: &str) {
    if let Some(table) = config.harness.get_mut(id) {
        for key in CHOICE_KEYS {
            table.remove(key);
        }
        if table.is_empty() {
            config.harness.remove(id);
        }
    }
}

/// Reload under the lock and replace only these harnesses' settings, so a change made
/// while a long interactive session was open is not lost.
fn save_outcomes(ctx: &Ctx, summaries: &[(&'static dyn Harness, Outcome)]) -> Result<()> {
    let _lock = store::lock(&ctx.paths, &ctx.paths.config_file(), LOCK_WAIT)?;
    let mut config = ctx.load_config()?;
    for (harness, outcome) in summaries {
        let id = harness.meta().id;
        match outcome {
            Outcome::Roles(roles) => config.set_roles(id, roles),
            Outcome::Models(choice) => set_choice(&mut config, id, choice),
        }
    }
    config.save(&ctx.paths.config_file())
}

/// Write the three keys a [`ModelChoice`] owns: set where it has a value, removed where it
/// has none.
fn set_choice(config: &mut Config, id: &str, choice: &ModelChoice) {
    let table = config.harness.entry(id.to_string()).or_default();
    for key in CHOICE_KEYS {
        match choice.get(key) {
            Some(value) => {
                table.insert(key.to_string(), toml::Value::String(value.clone()));
            }
            None => {
                table.remove(key);
            }
        }
    }
    if table.is_empty() {
        config.harness.remove(id);
    }
}

/// What was configured, as the lines `status` shows it. `default_small_model` is
/// `[defaults] small_model`, which an unset small model follows.
fn print_summary(harness: &dyn Harness, outcome: &Outcome, default_small_model: Option<&str>) {
    say!("{}", harness.meta().name);
    match outcome {
        Outcome::Roles(roles) => {
            for (slot, role) in routing::effective(harness, roles) {
                say!("  {slot:<12} {}", routing::target_with_pin(&role));
            }
        }
        Outcome::Models(choice) => {
            let default = default_small_model.filter(|_| routing::declares(harness, "small_model"));
            for (label, value) in choice.lines(harness.meta().name, default) {
                say!("  {label:<12} {value}");
            }
        }
    }
}

/// Every Kenari model a set of roles names must be one the gateway lists, and naming
/// one needs a login. A choice that only uses native models needs neither.
fn check_models(
    harness: &dyn Harness,
    roles: &Roles,
    models: &mut dyn ModelList,
    ctx: &Ctx,
) -> Result<()> {
    if !routing::routes_to_kenari(roles) {
        return Ok(());
    }
    if ctx.key()?.is_none() {
        return Err(Error::LoginRequired);
    }
    check_catalog(harness, roles, models.models()?)
}

/// Every Kenari model the roles name must be one the gateway lists.
fn check_catalog(harness: &dyn Harness, roles: &Roles, list: &[ModelSpec]) -> Result<()> {
    for (_, id) in routing::fixed(harness, roles) {
        if !list.iter().any(|m| m.id == id) {
            return Err(Error::msg(format!(
                "model \"kenari/{id}\" is not in the Kenari catalog. Run: kenari models"
            )));
        }
    }
    Ok(())
}

/// The models a [`ModelChoice`] names must be ones the gateway lists and the harness can
/// use, and naming one needs a login.
fn check_choice_models(
    harness: &dyn Harness,
    choice: &ModelChoice,
    models: &mut dyn ModelList,
    ctx: &Ctx,
) -> Result<()> {
    if choice.models().next().is_none() {
        return Ok(());
    }
    if ctx.key()?.is_none() {
        return Err(Error::LoginRequired);
    }
    check_choice_catalog(harness, choice, models.models()?)
}

/// The pure half of [`check_choice_models`]: every model the choice names is listed, and
/// is one the harness speaks a protocol of. Checked before anything is saved, so a choice
/// the launch would refuse is never kept (R67).
pub(crate) fn check_choice_catalog(
    harness: &dyn Harness,
    choice: &ModelChoice,
    list: &[ModelSpec],
) -> Result<()> {
    for id in choice.models() {
        let Some(model) = list.iter().find(|m| m.id == id) else {
            return Err(Error::msg(format!(
                "model \"kenari/{id}\" is not in the Kenari catalog. Run: kenari models"
            )));
        };
        if !routing::can_use(harness, model) {
            return Err(Error::msg(format!(
                "model \"kenari/{id}\" cannot be used with {}: it offers {} and {} speaks {}. Run: kenari models",
                harness.meta().name,
                routing::offers(model),
                harness.meta().name,
                routing::speaks(harness)
            )));
        }
    }
    Ok(())
}

struct LazyModels<'a> {
    ctx: &'a Ctx,
    config: Config,
    loaded: Option<Vec<ModelSpec>>,
}

impl<'a> LazyModels<'a> {
    fn new(ctx: &'a Ctx, config: Config) -> Self {
        LazyModels {
            ctx,
            config,
            loaded: None,
        }
    }
}

impl ModelList for LazyModels<'_> {
    fn models(&mut self) -> Result<&[ModelSpec]> {
        if self.loaded.is_none() {
            if self.ctx.key()?.is_none() {
                return Err(Error::LoginRequired);
            }
            let catalog = load_catalog(self.ctx, false)?;
            // A stale cache or the built-in snapshot is something to say before a choice
            // is made from it (R49).
            warn_on_fallback(self.ctx, &catalog);
            self.loaded = Some(catalog.models);
        }
        Ok(self.loaded.as_deref().unwrap_or_default())
    }

    fn preset(&self, harness: &str) -> Preset {
        // A preset the file spells wrongly is reported by `run`; the picker falls back.
        routing::resolve_preset(&self.config, harness).unwrap_or_default()
    }

    fn default_small_model(&self) -> Option<String> {
        self.config.defaults.small_model.clone()
    }
}

// ---- --yes: roles from flags ----

/// The role flags as given, by slot.
#[derive(Debug, Default, Clone)]
pub struct Flags {
    roles: BTreeMap<&'static str, String>,
    efforts: BTreeMap<&'static str, String>,
}

impl Flags {
    pub fn from_args(args: &ConfigureArgs) -> Flags {
        let mut flags = Flags::default();
        for (slot, value, effort) in args.slot_flags() {
            if let Some(v) = value {
                flags.roles.insert(slot, v);
            }
            if let Some(e) = effort {
                flags.efforts.insert(slot, e);
            }
        }
        flags
    }

    #[cfg(test)]
    pub fn from_pairs(roles: &[(&'static str, &str)], efforts: &[(&'static str, &str)]) -> Flags {
        Flags {
            roles: roles.iter().map(|(k, v)| (*k, v.to_string())).collect(),
            efforts: efforts.iter().map(|(k, v)| (*k, v.to_string())).collect(),
        }
    }

    fn any(&self) -> bool {
        !self.roles.is_empty() || !self.efforts.is_empty()
    }
}

/// One slot's value: `native`, a word the slot allows, or `kenari/<model-id>`.
fn parse_role_value(harness: &dyn Harness, slot: &Slot, value: &str) -> Result<Role> {
    let id = harness.meta().id;
    if value.is_empty() {
        return Err(Error::msg(format!(
            "--{} needs native, inherit, picker, or kenari/<model-id>",
            slot.name
        )));
    }
    if let Some(model) = value.strip_prefix("kenari/") {
        if !is_valid_model_id(model) {
            return Err(Error::msg(format!(
                "--{} \"{value}\" is not a model id (kenari/<model-id>, no spaces or further /)",
                slot.name
            )));
        }
        return Ok(Role::Model {
            model: model.to_string(),
            effort: None,
        });
    }
    match value {
        "native" => Ok(Role::Native),
        "picker" if slot.extras.contains(&"picker") => Ok(Role::Picker),
        "inherit" if slot.extras.contains(&"inherit") => Ok(Role::Inherit),
        "fixed" => Err(Error::msg(format!(
            "--{} fixed needs a model: write kenari/<model-id>",
            slot.name
        ))),
        other => Err(Error::msg(format!(
            "unsupported {id}.{} value \"{other}\"",
            slot.name
        ))),
    }
}

/// `--yes`: every slot from a flag, as the Node CLI required, except one that follows
/// main.
pub fn roles_from_flags(harness: &dyn Harness, flags: &Flags) -> Result<Roles> {
    let id = harness.meta().id;
    let all = routing::slots(harness);
    let known = |name: &str| all.iter().any(|s| s.name == name);
    // A flag for a slot this harness does not have would otherwise be ignored in
    // silence, and the run would look as if it had been honoured.
    for name in flags.roles.keys().chain(flags.efforts.keys()) {
        if !known(name) {
            return Err(Error::msg(format!(
                "{id} has no {name} role. Its roles: {}",
                routing::visible_slots(harness)
                    .iter()
                    .map(|s| s.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    let missing: Vec<String> = routing::visible_slots(harness)
        .iter()
        .filter(|s| !flags.roles.contains_key(s.name))
        .map(|s| format!("--{}", s.name))
        .collect();
    if !missing.is_empty() {
        return Err(Error::msg(format!(
            "--yes requires every {id} role; missing {}",
            missing.join(", ")
        )));
    }
    let mut roles = Roles::new();
    for slot in &all {
        let Some(value) = flags.roles.get(slot.name) else {
            continue;
        };
        let mut role = parse_role_value(harness, slot, value)?;
        // A slot that follows main has no level of its own; see below.
        let own_level = flags
            .efforts
            .get(slot.name)
            .filter(|_| !routing::follows_main(id, slot.name));
        if let Some(level) = own_level {
            let Role::Model { effort, .. } = &mut role else {
                return Err(Error::msg(format!(
                    "--{0}-effort needs --{0} set to a kenari/<model-id>",
                    slot.name
                )));
            };
            if level.trim().is_empty() {
                return Err(Error::msg(format!(
                    "--{}-effort needs a level, for example max",
                    slot.name
                )));
            }
            *effort = Some(check_effort(level, &format!("--{}-effort", slot.name))?);
        }
        roles.insert(slot.name.to_string(), role);
    }
    for slot in &all {
        if routing::follows_main(id, slot.name) {
            apply_follower_effort(harness, slot.name, flags, &mut roles)?;
            // An explicit copy is accepted, so a command line written for the Node CLI
            // still works. A different one is a mistake worth naming; no copy is saved.
            match roles.remove(slot.name) {
                Some(given) if !same_slot(&given, roles.get("main")) => {
                    return Err(Error::msg(format!(
                        "{id}.{} must match {id}.main; {} inherit the parent model",
                        slot.name,
                        harness.meta().name
                    )));
                }
                _ => {}
            }
        }
    }
    Ok(roles)
}

/// `--<slot>-effort` for a slot that follows main (R41). Such a slot inherits main's
/// model and its level, so the flag is not a setting of its own: it sets main's level
/// when main has none, is accepted when it equals the one main has (R57), and is refused
/// when it conflicts with it or when main is not a Kenari model. It used to be accepted and dropped without a word.
fn apply_follower_effort(
    harness: &dyn Harness,
    slot: &str,
    flags: &Flags,
    roles: &mut Roles,
) -> Result<()> {
    let Some(level) = flags.efforts.get(slot) else {
        return Ok(());
    };
    let id = harness.meta().id;
    let name = harness.meta().name;
    let level = level.trim();
    if level.is_empty() {
        return Err(Error::msg(format!(
            "--{slot}-effort needs a level, for example max"
        )));
    }
    match roles.get_mut("main") {
        Some(Role::Model { effort, .. }) => match effort {
            None => {
                *effort = Some(check_effort(level, &format!("--{slot}-effort"))?);
                Ok(())
            }
            Some(current) if current == level => Ok(()),
            Some(current) => Err(Error::msg(format!(
                "--{slot}-effort {level} conflicts with --main-effort {current}: {name} {slot} inherit the parent model and its level, so {id} has one level. Use --main-effort only"
            ))),
        },
        _ => Err(Error::msg(format!(
            "--{slot}-effort needs --main set to a kenari/<model-id>: {name} {slot} inherit main's model and level"
        ))),
    }
}

/// Whether two roles pick the same thing: the same words, or the same model. The pinned
/// level is not compared, as in the Node CLI.
fn same_slot(a: &Role, b: Option<&Role>) -> bool {
    match (a, b) {
        (Role::Model { model: x, .. }, Some(Role::Model { model: y, .. })) => x == y,
        (a, Some(b)) => a == b,
        (_, None) => false,
    }
}

// ---- the interactive flows ----

pub fn configure_interactively(
    harness: &dyn Harness,
    current: &Roles,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Roles> {
    let id = harness.meta().id;
    if id == "grok" {
        return configure_grok(harness, current, prompt, models);
    }
    let advanced = ask_yes_no(
        prompt,
        &format!("Use advanced {id} role configuration?"),
        false,
    )?;
    if advanced {
        configure_advanced(harness, current, prompt, models)
    } else if id == "claude" {
        configure_claude(harness, current, prompt, models)
    } else {
        configure_codex(harness, current, prompt, models)
    }
}

fn default_roles(harness: &dyn Harness) -> Roles {
    routing::slots(harness)
        .into_iter()
        .map(|slot| (slot.name.to_string(), slot.default_role()))
        .collect()
}

/// "Configure which tool?" with one entry per detected tool and a last one for all of
/// them, which is the default. A single detected tool skips the question; none detected
/// lists every tool that can be configured.
pub fn choose_configure_tools(
    installed: &[&'static str],
    prompt: &mut dyn Prompt,
) -> Result<Vec<&'static str>> {
    if let [only] = installed {
        return Ok(vec![only]);
    }
    let shown: Vec<&'static dyn Harness> = if installed.is_empty() {
        tools()
    } else {
        installed
            .iter()
            .filter_map(|id| kenari_harnesses::find(id))
            .collect()
    };
    let all: Vec<&'static str> = shown.iter().map(|h| h.meta().id).collect();
    let mut labels: Vec<String> = shown.iter().map(|h| h.meta().name.to_string()).collect();
    labels.push(if all.len() == 2 { "Both" } else { "All" }.to_string());
    let last = labels.len() - 1;
    let picked = pick_number(prompt, "Configure which tool?", &labels, last)?;
    Ok(if picked == last {
        all
    } else {
        vec![all[picked]]
    })
}

fn configure_claude(
    harness: &dyn Harness,
    current: &Roles,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Roles> {
    let slots = routing::visible_slots(harness);
    let names: Vec<&str> = slots.iter().map(|s| s.name).collect();
    let prior: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| matches!(current.get(*n), Some(Role::Model { .. })))
        .collect();
    let shown_prior = if prior.is_empty() {
        "none".to_string()
    } else {
        prior.join(",")
    };
    let answer = prompt.ask(&format!(
        "Claude roles to use Kenari ({}) [Enter = {shown_prior}]: ",
        names.join(", ")
    ))?;
    let selected: Vec<String> = if answer.is_empty() {
        prior.iter().map(|s| s.to_string()).collect()
    } else if answer.eq_ignore_ascii_case("none") {
        Vec::new()
    } else {
        answer
            .split(',')
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    };
    if let Some(unknown) = selected.iter().find(|r| !names.contains(&r.as_str())) {
        return Err(Error::msg(format!("unknown Claude role \"{unknown}\"")));
    }
    let mut roles = default_roles(harness);
    for role in &selected {
        let picked = pick_fixed_model(harness, role, current.get(role), prompt, models)?;
        roles.insert(role.clone(), picked);
    }
    Ok(roles)
}

fn configure_codex(
    harness: &dyn Harness,
    current: &Roles,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Roles> {
    let mut roles = default_roles(harness);
    let modes = ["native", "picker", "fixed"];
    let default_index = match current.get("main") {
        Some(Role::Native) => 0,
        Some(Role::Picker) => 1,
        Some(Role::Model { .. }) => 2,
        _ => 1,
    };
    let labels = [
        "native only".to_string(),
        "native and Kenari picker".to_string(),
        "fixed Kenari model".to_string(),
    ];
    let selected = modes[pick_number(
        prompt,
        "Codex: add Kenari models to the active model selection?",
        &labels,
        default_index,
    )?];
    let main = match selected {
        "fixed" => pick_fixed_model(harness, "main", current.get("main"), prompt, models)?,
        "picker" => Role::Picker,
        _ => Role::Native,
    };
    roles.insert("main".into(), main.clone());
    if ask_yes_no(
        prompt,
        "Configure review and subagent roles independently?",
        false,
    )? {
        let mut seed = current.clone();
        seed.insert("main".into(), main);
        return configure_advanced(harness, &seed, prompt, models);
    }
    Ok(roles)
}

fn configure_grok(
    harness: &dyn Harness,
    current: &Roles,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Roles> {
    let default_index = usize::from(matches!(current.get("main"), Some(Role::Model { .. })));
    let labels = ["native only".to_string(), "fixed Kenari model".to_string()];
    let selected = pick_number(
        prompt,
        "Grok: route the session through Kenari?",
        &labels,
        default_index,
    )?;
    let main = if selected == 1 {
        pick_fixed_model(harness, "main", current.get("main"), prompt, models)?
    } else {
        Role::Native
    };
    Ok(Roles::from([("main".to_string(), main)]))
}

/// Every slot, one question each.
fn configure_advanced(
    harness: &dyn Harness,
    current: &Roles,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Roles> {
    let id = harness.meta().id;
    let mut roles = Roles::new();
    for slot in routing::visible_slots(harness) {
        let modes = slot.modes();
        let labels: Vec<String> = modes
            .iter()
            .map(|m| {
                if *m == "fixed" {
                    "fixed Kenari model".to_string()
                } else {
                    (*m).to_string()
                }
            })
            .collect();
        let previous = match current.get(slot.name) {
            Some(Role::Native) => Some("native"),
            Some(Role::Picker) => Some("picker"),
            Some(Role::Inherit) => Some("inherit"),
            Some(Role::Model { .. }) => Some("fixed"),
            None => None,
        };
        let default_index = previous
            .and_then(|p| modes.iter().position(|m| *m == p))
            .unwrap_or(0);
        let index = pick_number(
            prompt,
            &format!("{id}: {}", slot.name),
            &labels,
            default_index,
        )?;
        let role = match modes[index] {
            "fixed" => {
                pick_fixed_model(harness, slot.name, current.get(slot.name), prompt, models)?
            }
            "picker" => Role::Picker,
            "inherit" => Role::Inherit,
            _ => Role::Native,
        };
        roles.insert(slot.name.to_string(), role);
    }
    Ok(roles)
}

/// A model from the catalog for one slot, and optionally a pinned level.
fn pick_fixed_model(
    harness: &dyn Harness,
    slot: &str,
    current: Option<&Role>,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Role> {
    let current_model = match current {
        Some(Role::Model { model, .. }) => Some(model.as_str()),
        _ => None,
    };
    let Picked::Model(picked) =
        choose_model(harness, slot, current_model, Skip::No, prompt, models)?
    else {
        unreachable!("a model was required")
    };
    // Offered per slot because Claude Code's effort is one session-wide setting, which
    // cannot express "this level on the delegated slot only".
    let prior = match current {
        Some(Role::Model { model, effort }) if *model == picked.id => effort.clone(),
        _ => None,
    };
    let effort = ask_effort(harness, slot, &picked, prior, prompt)?;
    Ok(Role::Model {
        model: picked.id.clone(),
        effort,
    })
}

/// Whether a choice may be "no model", for a slot the harness can do without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Skip {
    No,
    /// The small model: unset follows `[defaults]`, and `none` is its own answer.
    SmallModel,
}

/// What a picker answered.
enum Picked {
    Model(Box<ModelSpec>),
    /// Leave the option out: whatever `[defaults]` says applies, or the harness decides.
    Inherit,
    /// Explicitly no model, whatever `[defaults]` says ([`NO_SMALL_MODEL`]).
    NoModel,
}

/// One model from the catalog for `what`: the models the harness's preset selects, plus
/// the one already chosen. For a harness with a default model only the models it can use
/// (a chat model speaking a protocol it renders) are offered, so a choice that the launch
/// would refuse is never saved (R67). With [`Skip::SmallModel`] the first entries are the
/// "no model" answers: one that follows `[defaults] small_model` when there is one, and one
/// that overrides it.
fn choose_model(
    harness: &dyn Harness,
    what: &str,
    current_model: Option<&str>,
    skip: Skip,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<Picked> {
    let id = harness.meta().id;
    let name = harness.meta().name;
    // A harness with slots goes through the router, which translates between protocols.
    let routed = routing::is_routed(harness);
    let usable = |m: &ModelSpec| routed || routing::can_use(harness, m);
    let preset = models.preset(id);
    let default_small = models.default_small_model();
    let all = models.models()?;
    if all.is_empty() {
        return Err(Error::msg("the Kenari catalog returned no models"));
    }
    // The models the harness is meant to be given, plus the one already chosen, so a
    // working choice is never offered away just because a preset changed.
    let by_preset: Vec<&ModelSpec> = catalog::select(all, &preset, now());
    let mut list: Vec<&ModelSpec> = by_preset.iter().copied().filter(|m| usable(m)).collect();
    if let Some(chosen) = current_model
        .and_then(|m| all.iter().find(|spec| spec.id == m))
        .filter(|spec| usable(spec))
    {
        if !list.iter().any(|spec| spec.id == chosen.id) {
            list.push(chosen);
        }
    }
    if list.is_empty() {
        // R56: said plainly, and the whole chat catalog is offered only when asked for.
        let label = match &preset {
            Preset::Named(name) => name.as_str().to_string(),
            Preset::Ids(ids) => ids.join(", "),
        };
        let message = if by_preset.is_empty() {
            format!("no models match preset {label}")
        } else {
            format!(
                "no model in preset {label} speaks {}, which {name} needs",
                routing::speaks(harness)
            )
        };
        prompt.say(&message);
        if !ask_yes_no(prompt, "Show all chat models instead?", false)? {
            return Err(Error::msg(format!(
                "{message}. Choose another preset (`preset` under [defaults] or [harness.{id}]), or answer y to see every chat model"
            )));
        }
        list = all.iter().filter(|m| m.is_chat() && usable(m)).collect();
        if list.is_empty() {
            return Err(Error::msg(if routed {
                "the Kenari catalog has no chat models".to_string()
            } else {
                format!(
                    "the Kenari catalog has no chat models {name} can use (it speaks {})",
                    routing::speaks(harness)
                )
            }));
        }
    }
    // The answers that are not a model come first.
    let mut items: Vec<String> = Vec::new();
    let mut leading: Vec<Picked> = Vec::new();
    match (skip, default_small.as_deref()) {
        (Skip::No, _) => {}
        (Skip::SmallModel, Some(default)) => {
            items.push(format!(
                "inherit kenari/{} ([defaults] small_model)",
                routing::bare_id(default)
            ));
            leading.push(Picked::Inherit);
            items.push(format!(
                "none (no small model, not even the [defaults] one; {name} decides)"
            ));
            leading.push(Picked::NoModel);
        }
        (Skip::SmallModel, None) => {
            items.push(format!("none (let {name} decide)"));
            leading.push(Picked::Inherit);
        }
    }
    let offset = items.len();
    items.extend(list.iter().map(|m| model_line(m)));
    let default_index = match current_model {
        Some(NO_SMALL_MODEL) if skip == Skip::SmallModel => offset.saturating_sub(1),
        Some(c) => list
            .iter()
            .position(|m| m.id == c)
            .map_or(0, |at| at + offset),
        None => 0,
    };
    let picked = pick_number(prompt, &format!("{id}: {what}"), &items, default_index)?;
    Ok(match picked.checked_sub(offset) {
        Some(at) => Picked::Model(Box::new(list[at].clone())),
        None => leading.swap_remove(picked),
    })
}

/// The level to pin on `picked`, `None` to let the session decide. Not asked for a model
/// the gateway says has no levels.
fn ask_effort(
    harness: &dyn Harness,
    what: &str,
    picked: &ModelSpec,
    prior: Option<String>,
    prompt: &mut dyn Prompt,
) -> Result<Option<String>> {
    let id = harness.meta().id;
    let advertised = picked.reasoning.efforts.as_ref();
    if advertised.is_some_and(|levels| levels.is_empty()) {
        return Ok(None);
    }
    let known = match advertised {
        None => "gateway reports no capability".to_string(),
        Some(levels) => levels
            .iter()
            .map(|e| e.as_str())
            .collect::<Vec<_>>()
            .join(", "),
    };
    let answer = prompt.ask(&format!(
        "{id}: {what} effort [Enter = {}; {known}]: ",
        prior.as_deref().unwrap_or("let the session decide")
    ))?;
    Ok(if answer.is_empty() {
        prior
    } else if answer.eq_ignore_ascii_case("none") {
        None
    } else {
        // R52: the same refusal as the flag and the config, for what is typed at a prompt.
        Some(check_effort(&answer, "the effort")?)
    })
}

/// A harness with a default model: which model, which small model where it has one, and
/// which level where it takes one, from the models its preset selects.
pub fn configure_model_harness(
    harness: &dyn Harness,
    current: &ModelChoice,
    prompt: &mut dyn Prompt,
    models: &mut dyn ModelList,
) -> Result<ModelChoice> {
    let mut choice = ModelChoice::default();
    let mut picked_main: Option<ModelSpec> = None;
    if routing::declares(harness, "model") {
        let Picked::Model(picked) = choose_model(
            harness,
            "model",
            current.model.as_deref(),
            Skip::No,
            prompt,
            models,
        )?
        else {
            unreachable!("a model was required")
        };
        choice.model = Some(picked.id.clone());
        picked_main = Some(*picked);
    }
    if routing::declares(harness, "small_model") {
        choice.small_model = match choose_model(
            harness,
            "small model",
            current.small_model.as_deref(),
            Skip::SmallModel,
            prompt,
            models,
        )? {
            Picked::Model(m) => Some(m.id),
            Picked::NoModel => Some(NO_SMALL_MODEL.to_string()),
            Picked::Inherit => None,
        };
    }
    if routing::declares(harness, "effort") {
        if let Some(main) = &picked_main {
            let prior = current
                .model
                .as_deref()
                .filter(|m| *m == main.id)
                .and(current.effort.clone());
            choice.effort = ask_effort(harness, "model", main, prior, prompt)?;
        }
    }
    Ok(choice)
}

fn model_line(model: &ModelSpec) -> String {
    let price = |pick: fn(&kenari_core::Price) -> Option<i64>| match &model.price {
        Some(p) if p.free => fmt::rp(0),
        Some(p) => pick(p).map_or("-".into(), fmt::rp_from_micro),
        None => "-".into(),
    };
    format!(
        "kenari/{}  {} in  {} out  {} context",
        model.id,
        price(|p| p.input),
        price(|p| p.output),
        model.context.map_or("-".into(), |c| c.to_string()),
    )
}

#[cfg(test)]
mod tests;
