//! `kenari run <harness>` and the `kenari <harness>` shorthand.
//!
//! Resolves the harness from the registry, builds the typed context (flags over
//! `[harness.<id>]` over `[defaults]`), asks the harness for a plan and hands it to the
//! executor. The harness module never touches the machine; this file is the glue.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use kenari_core::config::{Config, Role};
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Effort, Error, ModelSpec, Result};
use kenari_exec::describe::describe_launch;
use kenari_exec::launch::{launch, RouterInputs};
use kenari_plan::{Choices, Depth, Harness, LaunchCx, SharedCx};

use crate::cli::RunArgs;
use crate::cmd::configure::{configure_interactively_and_save, configure_model_harness_and_save};
use crate::cmd::harnesses::real_probe;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::routing;
use crate::ctx::{now, say, stdin_is_tty, stdout_is_tty, Ctx};

pub fn run(ctx: &Ctx, args: &RunArgs) -> Result<i32> {
    run_harness(ctx, &Options::from(args))
}

/// `kenari <harness> [args...]`: every word after the harness id belongs to the harness.
pub fn shorthand(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let (id, rest) = words
        .split_first()
        .ok_or_else(|| Error::msg("no harness given. Run: kenari harnesses"))?;
    run_harness(
        ctx,
        &Options {
            harness: id.clone(),
            model: None,
            small_model: None,
            effort: None,
            trace: false,
            dry_run: false,
            args: rest.to_vec(),
        },
    )
}

struct Options {
    harness: String,
    model: Option<String>,
    small_model: Option<String>,
    effort: Option<String>,
    trace: bool,
    dry_run: bool,
    args: Vec<String>,
}

impl From<&RunArgs> for Options {
    fn from(a: &RunArgs) -> Options {
        Options {
            harness: a.harness.clone(),
            model: a.model.clone(),
            small_model: a.small_model.clone(),
            effort: a.effort.clone(),
            trace: a.trace,
            dry_run: a.dry_run,
            args: a.args.clone(),
        }
    }
}

/// The error for an id that is neither a command nor a harness.
pub fn unknown_harness(id: &str) -> Error {
    let suggestion = nearest(id, crate::cli::reserved_names().iter().map(String::as_str))
        .map(|name| format!(" Did you mean `kenari {name}`?"))
        .unwrap_or_default();
    Error::msg(format!(
        "unknown command or harness `{id}`.{suggestion} Run `kenari harnesses` to see what is supported, or `kenari --help` for the commands."
    ))
}

fn run_harness(ctx: &Ctx, opts: &Options) -> Result<i32> {
    let harness: &'static dyn Harness =
        kenari_harnesses::find(&opts.harness).ok_or_else(|| unknown_harness(&opts.harness))?;
    let meta = harness.meta();

    // Resolved first only so the probe commands can be kept from inheriting it (R35); a
    // malformed key is reported where it always was, after detection.
    let key = ctx.key();
    let probe = real_probe(
        ctx,
        key.as_ref().ok().and_then(Option::as_ref).map(|(k, _)| k),
    );
    let detection = harness.detect(&probe, Depth::Full);
    if !detection.installed {
        return Err(Error::msg(format!(
            "{} is not installed (no `{}` found on PATH). Install it, then run: kenari {}",
            meta.name, meta.id, meta.id
        )));
    }
    if let Some(version) = &detection.version {
        match harness.tested() {
            Some(range) if !range.matches(version) => ctx.out.warn(&format!(
                "{} {version} is outside the tested range ({range}); continuing",
                meta.name
            )),
            Some(_) => {}
            None => ctx.out.warn(&format!(
                "{} {version} is not yet verified by the canary; continuing",
                meta.name
            )),
        }
    }

    let mut config = ctx.load_config()?;
    routing::validate_harness_table(&config, harness)?;
    routing::validate_option_values(&config, harness)?;

    // Claude Code, Codex and Grok Build mix native and Kenari models by slot. What each
    // slot does is `[harness.<id>.roles]`, written by `kenari configure`; the model
    // flags of the other harnesses have no meaning for them.
    let mut routed: Option<BTreeMap<String, Role>> = None;
    if routing::is_routed(harness) {
        reject_model_flags(meta.id, opts)?;
        let roles = match routing::configured(&config, meta.id)? {
            Some(roles) => roles,
            // A preview must not ask questions or write a file.
            None if opts.dry_run => BTreeMap::new(),
            None if stdin_is_tty() && stdout_is_tty() => {
                configure_interactively_and_save(ctx, harness)?;
                config = ctx.load_config()?;
                routing::configured(&config, meta.id)?.unwrap_or_default()
            }
            None => {
                return Err(Error::msg(format!(
                    "missing {0} configuration, run: kenari configure {0}",
                    meta.id
                )))
            }
        };
        routed = Some(roles);
    } else {
        reject_undeclared_flags(harness, opts)?;
    }

    // A native-only launch needs no login and no model list. Anything that sends a
    // request to Kenari needs both.
    let needs_kenari = routed.as_ref().is_none_or(routing::routes_to_kenari);
    let key = key?.map(|(key, _)| key);
    if needs_kenari && key.is_none() && !opts.dry_run {
        return Err(Error::LoginRequired);
    }
    let models: Vec<ModelSpec> = if needs_kenari {
        let catalog = load_catalog(ctx, false)?;
        warn_on_fallback(ctx, &catalog);
        catalog.models
    } else {
        Vec::new()
    };
    if let Some(roles) = &routed {
        for (_, id) in routing::fixed(harness, roles) {
            if !models.iter().any(|m| m.id == id) {
                return Err(Error::msg(format!(
                    "selected model \"kenari/{id}\" is unavailable. Run: kenari configure {}",
                    meta.id
                )));
            }
        }
    }

    let mut choices = resolve_choices(&config, harness, opts)?;
    // The default model and small model belong to harnesses that take one of each (R47).
    // A slot-routed harness never reads them, and an unrelated default the catalog lacks
    // must not stop it, all native or mixed.
    if routed.is_none() {
        for id in [&choices.model, &choices.small_model].into_iter().flatten() {
            if !models.iter().any(|m| &m.id == id) {
                return Err(Error::msg(format!(
                    "model `{id}` is not in Kenari's catalog. Run: kenari models"
                )));
            }
        }
    }

    let home = RealEnv
        .home_dir()
        .unwrap_or_else(|| ctx.paths.legacy_home.clone());
    // `std::env::vars()` panics on a value that is not Unicode, which is legal on Unix. The
    // harness module's view of the environment is text; the harness itself inherits the
    // whole environment untouched from the executor.
    let env = text_env(std::env::vars_os());
    // The harness inherits kenari's working directory, so that is its project directory.
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let client = format!("kenari/{}", env!("CARGO_PKG_VERSION"));
    let attribution_on = config.defaults.attribution.unwrap_or(true);
    let build = |choices: &Choices| -> Result<(kenari_plan::LaunchPlan, Vec<(String, String)>)> {
        let shared = SharedCx {
            gateway: &ctx.gateway,
            catalog: &models,
            now: now(),
            os: RealEnv.os(),
            home: &home,
            cwd: &cwd,
            env: &env,
            choices,
            client: &client,
            attribution: attribution_on,
        };
        let attribution = shared.attribution_headers(meta.id, &detection);
        let cx = LaunchCx {
            shared,
            detection: &detection,
            args: &opts.args,
            trace: opts.trace,
        };
        let plan = harness.launch(&cx).map_err(|e| Error::msg(e.to_string()))?;
        Ok((plan, attribution))
    };
    let first = build(&choices);
    // A harness that cannot start without a model says so when no model is chosen. On a
    // terminal that is a question to ask, as for the routed harnesses, not a dead end;
    // the answer is saved so it is asked once.
    let (plan, attribution) = match first {
        Err(_)
            if routed.is_none()
                && choices.model.is_none()
                && routing::declares(harness, "model")
                && !opts.dry_run
                && !models.is_empty()
                && stdin_is_tty()
                && stdout_is_tty() =>
        {
            ctx.out.note(&format!(
                "{} needs a Kenari model. Choose one (saved to your kenari config):",
                meta.name
            ));
            configure_model_harness_and_save(ctx, harness, &models, &config)?;
            config = ctx.load_config()?;
            choices = resolve_choices(&config, harness, opts)?;
            build(&choices)?
        }
        other => other?,
    };

    if opts.dry_run {
        say!("{}", describe_launch(&plan).trim_end());
        return Ok(0);
    }
    let router = RouterInputs {
        catalog: &models,
        attribution: &attribution,
    };
    launch(&plan, key.as_ref(), &ctx.paths, &router)
}

/// `--model`, `--small-model` and `--effort` choose one default model. These harnesses
/// have several slots, and a default would silently send the main one to Kenari, so
/// the flags are refused instead of ignored.
fn reject_model_flags(id: &str, opts: &Options) -> Result<()> {
    let given: Vec<&str> = [
        ("--model", opts.model.is_some()),
        ("--small-model", opts.small_model.is_some()),
        ("--effort", opts.effort.is_some()),
    ]
    .into_iter()
    .filter_map(|(flag, set)| set.then_some(flag))
    .collect();
    if given.is_empty() {
        return Ok(());
    }
    Err(Error::msg(format!(
        "{} does not apply to {id}, which has a model per slot. Set the slots with: kenari configure {id}",
        given.join(" and ")
    )))
}

/// The variables that are valid Unicode, as the harness modules see the environment.
fn text_env(vars: impl Iterator<Item = (OsString, OsString)>) -> BTreeMap<String, String> {
    vars.filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// `--small-model` and `--effort` for a harness that declares no such option would be
/// dropped without a word, and the run would look as if they had been honoured (R43).
fn reject_undeclared_flags(harness: &dyn Harness, opts: &Options) -> Result<()> {
    let id = harness.meta().id;
    let refused: Vec<&str> = [
        ("--model", "model", opts.model.is_some()),
        ("--small-model", "small_model", opts.small_model.is_some()),
        ("--effort", "effort", opts.effort.is_some()),
    ]
    .into_iter()
    .filter(|(_, key, given)| *given && !routing::declares(harness, key))
    .map(|(flag, _, _)| flag)
    .collect();
    if refused.is_empty() {
        return Ok(());
    }
    let takes: Vec<&str> = [
        ("--model", "model"),
        ("--small-model", "small_model"),
        ("--effort", "effort"),
    ]
    .into_iter()
    .filter(|(_, key)| routing::declares(harness, key))
    .map(|(flag, _)| flag)
    .collect();
    Err(Error::msg(format!(
        "{} does not apply to {id}, which {}",
        refused.join(" and "),
        if takes.is_empty() {
            "takes none of --model, --small-model or --effort".to_string()
        } else {
            format!("takes only {}", takes.join(", "))
        }
    )))
}

/// A Kenari model id as the person may write it: `glm-5-2` or `kenari/glm-5-2`.
fn bare_id(id: String) -> String {
    match id.strip_prefix("kenari/") {
        Some(rest) => rest.to_string(),
        None => id,
    }
}

/// Flags win over `[harness.<id>]`, which wins over `[defaults]`. Only what the harness
/// declares is read: `[defaults] small_model` for a harness that has no small model is
/// not an error and not a model the catalog has to contain (R47).
fn resolve_choices(config: &Config, harness: &dyn Harness, opts: &Options) -> Result<Choices> {
    let id = harness.meta().id;
    let table = config.harness.get(id);
    let string = |key: &str| -> Option<String> {
        table
            .and_then(|t| t.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let declared = |key: &str| routing::declares(harness, key);
    let preset = routing::resolve_preset(config, id)?;
    let options = routing::harness_options(config, id);
    Ok(Choices {
        model: declared("model")
            .then(|| {
                opts.model
                    .clone()
                    .or_else(|| string("model"))
                    .or_else(|| config.defaults.model.clone())
            })
            .flatten()
            .map(bare_id),
        small_model: declared("small_model")
            .then(|| {
                opts.small_model
                    .clone()
                    .or_else(|| string("small_model"))
                    .or_else(|| config.defaults.small_model.clone())
            })
            .flatten()
            .map(bare_id),
        preset,
        effort: declared("effort")
            .then(|| opts.effort.clone().or_else(|| string("effort")))
            .flatten()
            .map(Effort),
        options,
    })
}

/// The closest of `names` to `word`, when it is plausibly a typo (edit distance 2 or
/// less, and less than the word's length).
fn nearest<'a>(word: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    names
        .map(|name| (edit_distance(word, name), name))
        .filter(|(d, _)| *d <= 2 && *d < word.chars().count())
        .min_by_key(|(d, _)| *d)
        .map(|(_, name)| name)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(above + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    // `std::env::vars()` panics on these, and a launch must not die for a variable it
    // does not even use.
    #[cfg(unix)]
    #[test]
    fn a_variable_that_is_not_unicode_is_left_out_of_the_text_view_without_a_panic() {
        use std::os::unix::ffi::OsStringExt;
        let vars = vec![
            (OsString::from("A"), OsString::from("1")),
            (OsString::from("ODD"), OsString::from_vec(vec![b'x', 0xff])),
            (OsString::from_vec(vec![b'K', 0xfe]), OsString::from("v")),
        ];
        let env = text_env(vars.into_iter());
        assert_eq!(env.len(), 1);
        assert_eq!(env["A"], "1");
    }

    #[test]
    fn typos_of_a_command_get_a_suggestion() {
        let names = ["models", "status", "login"];
        assert_eq!(nearest("modles", names.into_iter()), Some("models"));
        assert_eq!(nearest("xyzzy", names.into_iter()), None);
    }

    #[test]
    fn unknown_ids_point_at_the_harness_list() {
        let message = unknown_harness("nope").to_string();
        assert!(message.contains("kenari harnesses"), "{message}");
    }

    #[test]
    fn flags_beat_the_harness_table_which_beats_defaults() {
        let config = Config::parse(
            "version = 3\n[defaults]\nmodel = \"d\"\nsmall_model = \"ds\"\n[harness.opencode]\nmodel = \"h\"\n",
        )
        .unwrap()
        .config;
        let h = kenari_harnesses::find("opencode").unwrap();
        let mut opts = Options {
            harness: "opencode".into(),
            model: None,
            small_model: None,
            effort: None,
            trace: false,
            dry_run: false,
            args: vec![],
        };
        let c = resolve_choices(&config, h, &opts).unwrap();
        assert_eq!(c.model.as_deref(), Some("h"));
        assert_eq!(c.small_model.as_deref(), Some("ds"));
        opts.model = Some("flag".into());
        assert_eq!(
            resolve_choices(&config, h, &opts).unwrap().model.as_deref(),
            Some("flag")
        );
    }
}
