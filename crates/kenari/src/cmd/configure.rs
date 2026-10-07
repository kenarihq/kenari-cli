//! `kenari configure [claude|codex|grok]` and `kenari reset [harness]`: which slots of
//! the three mixed-routing harnesses use Kenari models, saved as
//! `[harness.<id>.roles]` in `config.toml`.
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
use kenari_core::config::{Config, Role};
use kenari_core::model::is_valid_model_id;
use kenari_core::{Error, ModelSpec, Preset, Result};
use kenari_exec::store;
use kenari_plan::Harness;

use crate::cli::ConfigureArgs;
use crate::cmd::harnesses::detect_all;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::routing::{self, Slot};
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
}

/// The harnesses `configure` and `reset` know: the ones with slots.
fn tools() -> Vec<&'static dyn Harness> {
    kenari_harnesses::all()
        .iter()
        .copied()
        .filter(|h| routing::is_routed(*h))
        .collect()
}

fn tool_ids() -> Vec<&'static str> {
    tools().iter().map(|h| h.meta().id).collect()
}

/// A harness by id or alias that `configure` can set up.
pub fn find_tool(name: &str) -> Result<&'static dyn Harness> {
    kenari_harnesses::find(name)
        .filter(|h| routing::is_routed(*h))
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
                .filter(|row| row.detection.installed && routing::is_routed_id(row.meta.id))
                .map(|row| row.meta.id)
                .collect();
            if installed.is_empty() {
                let names: Vec<String> =
                    tools().iter().map(|h| h.meta().name.to_string()).collect();
                ctx.out
                    .warn(&format!("{} were not detected", join_english(&names)));
            }
            choose_configure_tools(&installed, &mut Stdio)?
                .into_iter()
                .map(find_tool)
                .collect::<Result<_>>()?
        }
    };

    let flags = Flags::from_args(args);
    if !args.yes && flags.any() {
        return Err(Error::msg(
            "role flags need --yes (and every role): kenari configure <tool> --yes --main native ...",
        ));
    }
    if !args.yes && !interactive {
        return Err(Error::msg(
            "non-interactive configuration requires --yes and every role",
        ));
    }

    let config = ctx.load_config()?;
    let mut lazy = LazyModels::new(ctx, config.clone());
    let mut summaries: Vec<(&'static dyn Harness, Roles)> = Vec::new();
    for harness in chosen {
        routing::validate_harness_table(&config, harness)?;
        let current = routing::configured(&config, harness.meta().id)?.unwrap_or_default();
        let roles = if args.yes {
            roles_from_flags(harness, &flags)?
        } else {
            configure_interactively(harness, &current, &mut Stdio, &mut lazy)?
        };
        check_models(harness, &roles, &mut lazy, ctx)?;
        summaries.push((harness, roles));
    }
    for (harness, roles) in &summaries {
        print_summary(*harness, roles);
    }
    save_roles(ctx, &summaries)?;
    ctx.out.ok("routing configuration saved");
    Ok(0)
}

/// What `kenari run <harness>` does on a terminal when the harness has no routing yet:
/// ask, save, and go on with what was chosen.
pub fn configure_interactively_and_save(ctx: &Ctx, harness: &'static dyn Harness) -> Result<Roles> {
    let mut lazy = LazyModels::new(ctx, ctx.load_config()?);
    let roles = configure_interactively(harness, &Roles::new(), &mut Stdio, &mut lazy)?;
    check_models(harness, &roles, &mut lazy, ctx)?;
    print_summary(harness, &roles);
    save_roles(ctx, &[(harness, roles.clone())])?;
    ctx.out.ok("routing configuration saved");
    Ok(roles)
}

pub fn reset(ctx: &Ctx, harness: Option<&str>) -> Result<i32> {
    let requested = harness.map(find_tool).transpose()?;
    let _lock = store::lock(&ctx.paths, &ctx.paths.config_file(), LOCK_WAIT)?;
    let Some(mut config) = Config::load(&ctx.paths.config_file())? else {
        say!("nothing to reset");
        return Ok(0);
    };
    let targets: Vec<&'static str> = match requested {
        Some(h) => vec![h.meta().id],
        None => tool_ids()
            .into_iter()
            .filter(|id| {
                config
                    .harness
                    .get(*id)
                    .is_some_and(|t| t.contains_key("roles"))
            })
            .collect(),
    };
    for id in &targets {
        config.clear_roles(id);
    }
    config.save(&ctx.paths.config_file())?;
    // The model list is only worth keeping while something routes to Kenari. Login stays.
    let any_routes = tool_ids().into_iter().any(|id| {
        routing::configured(&config, id)
            .ok()
            .flatten()
            .is_some_and(|roles| routing::routes_to_kenari(&roles))
    });
    if !any_routes {
        let _ = std::fs::remove_file(ctx.paths.catalog_cache());
    }
    ctx.out.ok(&format!(
        "reset {}",
        if targets.is_empty() {
            "routing configuration".to_string()
        } else {
            targets.join(", ")
        }
    ));
    Ok(0)
}

/// Reload under the lock and replace only these harnesses' roles, so a change made
/// while a long interactive session was open is not lost.
fn save_roles(ctx: &Ctx, summaries: &[(&'static dyn Harness, Roles)]) -> Result<()> {
    let _lock = store::lock(&ctx.paths, &ctx.paths.config_file(), LOCK_WAIT)?;
    let mut config = ctx.load_config()?;
    for (harness, roles) in summaries {
        config.set_roles(harness.meta().id, roles);
    }
    config.save(&ctx.paths.config_file())
}

fn print_summary(harness: &dyn Harness, roles: &Roles) {
    say!("{}", harness.meta().name);
    for (slot, role) in routing::effective(harness, roles) {
        say!("  {slot:<12} {}", routing::target_with_pin(&role));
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
            *effort = Some(level.trim().to_string());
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
                *effort = Some(level.to_string());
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

/// "Configure which tool?" with one entry per tool and a last one for all of them,
/// which is the default. A single detected tool skips the question.
pub fn choose_configure_tools(
    installed: &[&'static str],
    prompt: &mut dyn Prompt,
) -> Result<Vec<&'static str>> {
    if let [only] = installed {
        return Ok(vec![only]);
    }
    let all = tool_ids();
    let mut labels: Vec<String> = tools().iter().map(|h| h.meta().name.to_string()).collect();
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
    let id = harness.meta().id;
    let preset = models.preset(id);
    let all = models.models()?;
    if all.is_empty() {
        return Err(Error::msg("the Kenari catalog returned no models"));
    }
    let current_model = match current {
        Some(Role::Model { model, .. }) => Some(model.as_str()),
        _ => None,
    };
    // The models the harness is meant to be given, plus the one already chosen, so a
    // working choice is never offered away just because a preset changed.
    let mut list: Vec<&ModelSpec> = catalog::select(all, &preset, now());
    if let Some(chosen) = current_model.and_then(|m| all.iter().find(|spec| spec.id == m)) {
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
        let message = format!("no models match preset {label}");
        prompt.say(&message);
        if !ask_yes_no(prompt, "Show all chat models instead?", false)? {
            return Err(Error::msg(format!(
                "{message}. Choose another preset (`preset` under [defaults] or [harness.{id}]), or answer y to see every chat model"
            )));
        }
        list = all.iter().filter(|m| m.is_chat()).collect();
        if list.is_empty() {
            return Err(Error::msg("the Kenari catalog has no chat models"));
        }
    }
    let items: Vec<String> = list.iter().map(|m| model_line(m)).collect();
    let default_index = current_model
        .and_then(|c| list.iter().position(|m| m.id == c))
        .unwrap_or(0);
    let picked = list[pick_number(prompt, &format!("{id}: {slot}"), &items, default_index)?];

    // Offered per slot because Claude Code's effort is one session-wide setting, which
    // cannot express "this level on the delegated slot only".
    let mut effort = None;
    let advertised = picked.reasoning.efforts.as_ref();
    if advertised.is_none_or(|levels| !levels.is_empty()) {
        let known = match advertised {
            None => "gateway reports no capability".to_string(),
            Some(levels) => levels
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        };
        let prior = match current {
            Some(Role::Model { model, effort }) if *model == picked.id => effort.clone(),
            _ => None,
        };
        let answer = prompt.ask(&format!(
            "{id}: {slot} effort [Enter = {}; {known}]: ",
            prior.as_deref().unwrap_or("let the session decide")
        ))?;
        effort = if answer.is_empty() {
            prior
        } else if answer.eq_ignore_ascii_case("none") {
            None
        } else {
            Some(answer)
        };
    }
    Ok(Role::Model {
        model: picked.id.clone(),
        effort,
    })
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

fn join_english(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

#[cfg(test)]
mod tests;
