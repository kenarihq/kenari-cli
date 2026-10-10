//! `kenari run <harness>` and the `kenari <harness>` shorthand.
//!
//! Resolves the harness from the registry, builds the typed context (flags over
//! `[harness.<id>]` over `[defaults]`), asks the harness for a plan and hands it to the
//! executor. The harness module never touches the machine; this file is the glue.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use kenari_core::config::{check_effort, Config, Role};
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Effort, Error, ModelSpec, Result};
use kenari_exec::describe::describe_launch;
use kenari_exec::launch::{launch, RouterInputs};
use kenari_plan::{Choices, Depth, Harness, LaunchCx, PlanError, SharedCx};

use crate::cli::RunArgs;
use crate::cmd::configure::{configure_interactively_and_save, configure_model_harness_and_save};
use crate::cmd::harnesses::real_probe;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::routing::{self, ModelFlags, NO_SMALL_MODEL};
use crate::ctx::{now, say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::i18n::t;

pub fn run(ctx: &Ctx, args: &RunArgs) -> Result<i32> {
    run_harness(ctx, &Options::from(args))
}

/// `kenari trace <harness> [args...]`: `kenari run <harness> --trace -- args...`.
pub fn traced(ctx: &Ctx, harness: &str, args: &[String]) -> Result<i32> {
    run_harness(
        ctx,
        &Options {
            harness: harness.to_string(),
            model: None,
            small_model: None,
            effort: None,
            trace: true,
            dry_run: false,
            args: args.to_vec(),
        },
    )
}

/// `kenari <harness> [args...]`: every word after the harness id belongs to the harness.
pub fn shorthand(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let (id, rest) = words
        .split_first()
        .ok_or_else(|| Error::msg(t!("run.no_harness")))?;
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
        .map(|name| format!(" {}", t!("run.did_you_mean", name = name)))
        .unwrap_or_default();
    Error::msg(t!("run.unknown", id = id, suggestion = suggestion))
}

/// The line for a tool kenari knows by name and cannot route (docs/m5-spec.md D1): what it
/// is, why, and what to use instead. `None` for every supported tool.
pub(crate) fn unsupported_line(meta: &kenari_plan::Meta) -> Option<String> {
    let reason = meta.unsupported_reason?;
    let instead = meta
        .alternative
        .map(|alternative| format!(" {}", t!("run.use_instead", alternative = alternative)))
        .unwrap_or_default();
    // The reason and the alternative are the module's own words, in English for 1.0.
    Some(format!(
        "{}{instead}",
        t!("run.unsupported", name = meta.name, reason = reason)
    ))
}

/// Refuse a tool kenari cannot route, before anything is detected, asked, made or written:
/// no program is started for it, nothing is installed, and no key is ever made for it.
pub(crate) fn refuse_unsupported(harness: &dyn Harness) -> Result<()> {
    match unsupported_line(harness.meta()) {
        Some(line) => Err(Error::msg(line)),
        None => Ok(()),
    }
}

/// Refuse `kenari <tool>` for a tool kenari cannot start: an app or editor whose settings no
/// launch can set (Cursor, JetBrains AI Assistant, Warp, Amp, and the IDE targets of M4).
fn refuse_unlaunchable(harness: &dyn Harness) -> Result<()> {
    if harness.can_launch() {
        return Ok(());
    }
    let meta = harness.meta();
    Err(Error::msg(if harness.can_persist() {
        t!(
            "run.not_launchable.in_place",
            name = meta.name,
            id = meta.id
        )
    } else {
        t!("run.not_launchable.manual", name = meta.name, id = meta.id)
    }))
}

fn run_harness(ctx: &Ctx, opts: &Options) -> Result<i32> {
    let harness: &'static dyn Harness =
        kenari_harnesses::find(&opts.harness).ok_or_else(|| unknown_harness(&opts.harness))?;
    let meta = harness.meta();
    refuse_unsupported(harness)?;
    refuse_unlaunchable(harness)?;

    // Resolved first only so the probe commands can be kept from inheriting it (R35); a
    // malformed key is reported where it always was, after detection.
    let key = ctx.key();
    let probe = real_probe(
        ctx,
        key.as_ref().ok().and_then(Option::as_ref).map(|(k, _)| k),
    );
    let detection = harness.detect(&probe, Depth::Full);
    if !detection.installed {
        return Err(Error::msg(t!(
            "run.not_installed",
            name = meta.name,
            id = meta.id
        )));
    }
    if let Some(version) = &detection.version {
        match harness.tested() {
            Some(range) if !range.matches(version) => ctx.out.warn(&t!(
                "run.outside_range",
                name = meta.name,
                version = version,
                range = range
            )),
            Some(_) => {}
            None => ctx
                .out
                .warn(&t!("run.not_verified", name = meta.name, version = version)),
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
            None => return Err(Error::msg(t!("run.missing_config", id = meta.id))),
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
                return Err(Error::msg(t!(
                    "run.model_unavailable",
                    id = id,
                    harness = meta.id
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
                return Err(Error::msg(t!("run.model_not_in_catalog", id = id)));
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
    // R81: new for every launch, so no file written before it can name the variable.
    let key_env = kenari_core::endpoint::new_key_env()?;
    let build = |choices: &Choices| -> std::result::Result<
        (kenari_plan::LaunchPlan, Vec<(String, String)>),
        PlanError,
    > {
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
            key_env: &key_env,
        };
        let attribution = shared.attribution_headers(meta.id, &detection);
        let cx = LaunchCx {
            shared,
            detection: &detection,
            args: &opts.args,
            trace: opts.trace,
        };
        let plan = harness.launch(&cx)?;
        Ok((plan, attribution))
    };
    let first = build(&choices);
    // A harness that cannot start without a model says so, with its own error, when no
    // model is chosen. On a terminal that is a question to ask, as for the routed
    // harnesses, not a dead end; the answer is saved so it is asked once. No other error
    // is turned into a question (R67).
    let (plan, attribution) = match first {
        Err(error)
            if asks_for_a_model(
                &error,
                opts.dry_run,
                !models.is_empty(),
                stdin_is_tty() && stdout_is_tty(),
            ) =>
        {
            ctx.out.note(&t!("run.needs_model", name = meta.name));
            configure_model_harness_and_save(ctx, harness, &models, &config)?;
            config = ctx.load_config()?;
            choices = resolve_choices(&config, harness, opts)?;
            build(&choices).map_err(plan_error)?
        }
        other => other.map_err(plan_error)?,
    };

    if opts.dry_run {
        say!("{}", describe_launch(&plan).trim_end());
        return Ok(0);
    }
    // One line before the harness takes the terminal. Only a launch that spends on Kenari has
    // a quota to warn about, and the cache keeps this from adding a request per launch.
    if let Some(key) = key.as_ref().filter(|_| needs_kenari) {
        crate::cmd::statusline::warn_before_launch(ctx, key);
    }
    let words = launch_words();
    let router = RouterInputs {
        words: Some(&words),
        catalog: &models,
        attribution: &attribution,
        harness: meta.id,
        // What the person typed: a kenari placeholder in it is their mistake (R99).
        user_args: &opts.args,
    };
    launch(&plan, key.as_ref(), &ctx.paths, &router)
}

/// Whether a failed plan is the one that means "ask which model" (R67): the typed
/// [`PlanError::NeedsModel`], on a terminal, with models to choose from, and not in a
/// preview that must not ask questions or write a file.
fn asks_for_a_model(
    error: &PlanError,
    dry_run: bool,
    have_models: bool,
    interactive: bool,
) -> bool {
    matches!(error, PlanError::NeedsModel { .. }) && !dry_run && have_models && interactive
}

/// A harness module's refusal as the person reads it. The sentence around the module's own
/// words is the catalog's; the reason, the hint and a plain `Invalid` are the module's, in
/// English for 1.0.
pub(crate) fn plan_error(error: PlanError) -> Error {
    Error::msg(match &error {
        PlanError::NeedsModel { id, name } => t!("run.plan.needs_model", name = name, id = id),
        PlanError::LaunchUnsupported { harness, reason } => {
            t!(
                "run.plan.launch_unsupported",
                harness = harness,
                reason = reason
            )
        }
        PlanError::InstallUnsupported { harness, reason } => {
            t!(
                "run.plan.install_unsupported",
                harness = harness,
                reason = reason
            )
        }
        PlanError::Version {
            harness,
            found,
            required,
            hint,
        } => t!(
            "run.plan.version",
            harness = harness,
            found = found,
            required = required,
            hint = hint
        ),
        PlanError::Invalid(text) => text.clone(),
    })
}

impl Options {
    fn model_flags(&self) -> ModelFlags {
        ModelFlags {
            model: self.model.clone(),
            small_model: self.small_model.clone(),
            effort: self.effort.clone(),
        }
    }
}

/// `--model`, `--small-model` and `--effort` choose one default model. These harnesses
/// have several slots, and a default would silently send the main one to Kenari, so
/// the flags are refused instead of ignored.
fn reject_model_flags(id: &str, opts: &Options) -> Result<()> {
    let given: Vec<&str> = opts
        .model_flags()
        .given()
        .into_iter()
        .map(|(flag, _)| flag)
        .collect();
    if given.is_empty() {
        return Ok(());
    }
    Err(Error::msg(t!(
        "run.flags_for_routed",
        flags = crate::i18n::join_and(&given),
        id = id
    )))
}

/// The variables that are valid Unicode, as the harness modules see the environment.
pub(crate) fn text_env(
    vars: impl Iterator<Item = (OsString, OsString)>,
) -> BTreeMap<String, String> {
    vars.filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// `--small-model` and `--effort` for a harness that declares no such option would be
/// dropped without a word, and the run would look as if they had been honoured (R43).
fn reject_undeclared_flags(harness: &dyn Harness, opts: &Options) -> Result<()> {
    let id = harness.meta().id;
    let refused: Vec<&str> = opts
        .model_flags()
        .undeclared(harness)
        .into_iter()
        .map(|(flag, _)| flag)
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    let takes = routing::declared_flags(harness);
    let flags = crate::i18n::join_and(&refused);
    Err(Error::msg(if takes.is_empty() {
        t!("run.flags_undeclared.none", flags = flags, id = id)
    } else {
        t!(
            "run.flags_undeclared.some",
            flags = flags,
            id = id,
            takes = takes.join(", ")
        )
    }))
}

/// The choices a persistent install renders with: what `kenari configure` saved, and no
/// flags.
pub fn saved_choices(config: &Config, harness: &dyn Harness) -> Result<Choices> {
    resolve_choices(
        config,
        harness,
        &Options {
            harness: harness.meta().id.to_string(),
            model: None,
            small_model: None,
            effort: None,
            trace: false,
            dry_run: false,
            args: Vec::new(),
        },
    )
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
    // `none` for the small model is an answer of its own: no small model, and the
    // `[defaults]` one is not consulted (R67).
    let small_model = if !declared("small_model") {
        None
    } else {
        match opts.small_model.clone().or_else(|| string("small_model")) {
            Some(own) if own == NO_SMALL_MODEL => None,
            Some(own) => Some(routing::bare_id(&own).to_string()),
            None => config
                .defaults
                .small_model
                .as_deref()
                .filter(|m| *m != NO_SMALL_MODEL)
                .map(|m| routing::bare_id(m).to_string()),
        }
    };
    // R52: a level shaped like a key is refused wherever it came from.
    let effort = if declared("effort") {
        match (&opts.effort, string("effort")) {
            (Some(flag), _) => Some(check_effort(flag, "--effort")?),
            (None, Some(saved)) => Some(check_effort(&saved, &format!("harness.{id}.effort"))?),
            (None, None) => None,
        }
    } else {
        None
    };
    Ok(Choices {
        model: declared("model")
            .then(|| {
                opts.model
                    .clone()
                    .or_else(|| string("model"))
                    .or_else(|| config.defaults.model.clone())
            })
            .flatten()
            .map(|m| routing::bare_id(&m).to_string()),
        small_model,
        preset,
        effort: effort.map(Effort),
        effort_explicit: declared("effort") && opts.effort.is_some(),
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

/// The notes a launch prints, in the language of the process.
fn launch_words() -> kenari_exec::launch::LaunchWords {
    kenari_exec::launch::LaunchWords {
        note: t!("plan.note"),
        warning: t!("plan.warning"),
        dropped_env: t!("launch.dropped_env", name = "{name}", who = "{who}"),
        trace_at: t!("launch.trace_at", path = "{path}"),
    }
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

    fn options(harness: &str) -> Options {
        Options {
            harness: harness.into(),
            model: None,
            small_model: None,
            effort: None,
            trace: false,
            dry_run: false,
            args: vec![],
        }
    }

    fn config(text: &str) -> Config {
        Config::parse(text).unwrap().config
    }

    // R67: only the typed "needs a model" error is a question, and only where a question
    // can be asked.
    #[test]
    fn only_a_missing_model_on_a_terminal_with_models_is_turned_into_a_question() {
        let needs = PlanError::NeedsModel {
            id: "aider",
            name: "Aider",
        };
        assert!(asks_for_a_model(&needs, false, true, true));
        assert!(
            !asks_for_a_model(&needs, true, true, true),
            "a preview never asks"
        );
        assert!(
            !asks_for_a_model(&needs, false, false, true),
            "nothing to choose from"
        );
        assert!(!asks_for_a_model(&needs, false, true, false), "no terminal");
        for other in [
            PlanError::Invalid("model `x` is not in Kenari's catalog. Run: kenari models".into()),
            PlanError::LaunchUnsupported {
                harness: "aider",
                reason: "x".into(),
            },
        ] {
            assert!(!asks_for_a_model(&other, false, true, true), "{other}");
        }
    }

    #[test]
    fn none_for_the_small_model_does_not_fall_back_to_the_default() {
        let c = config(
            "version = 3\n[defaults]\nmodel = \"d\"\nsmall_model = \"ds\"\n[harness.opencode]\nsmall_model = \"none\"\n",
        );
        let h = kenari_harnesses::find("opencode").unwrap();
        let mut opts = options("opencode");
        assert_eq!(resolve_choices(&c, h, &opts).unwrap().small_model, None);
        // The default alone still applies, and a flag beats either.
        let unset = config("version = 3\n[defaults]\nsmall_model = \"ds\"\n");
        assert_eq!(
            resolve_choices(&unset, h, &opts)
                .unwrap()
                .small_model
                .as_deref(),
            Some("ds")
        );
        opts.small_model = Some("none".into());
        assert_eq!(resolve_choices(&unset, h, &opts).unwrap().small_model, None);
        opts.small_model = Some("kenari/own".into());
        assert_eq!(
            resolve_choices(&c, h, &opts)
                .unwrap()
                .small_model
                .as_deref(),
            Some("own")
        );
    }

    #[test]
    fn a_key_shaped_level_is_refused_from_the_flag_and_from_the_saved_table() {
        let h = kenari_harnesses::find("droid").unwrap();
        let mut opts = options("droid");
        opts.effort = Some("kn-testkey1234abcdWXYZ".into());
        let message = resolve_choices(&config("version = 3\n"), h, &opts)
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("--effort looks like a Kenari key"),
            "{message}"
        );
        assert!(!message.contains("kn-testkey"), "{message}");
        let saved = config("version = 3\n[harness.droid]\neffort = \"kn-testkey1234abcdWXYZ\"\n");
        let message = resolve_choices(&saved, h, &options("droid"))
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("harness.droid.effort looks like a Kenari key"),
            "{message}"
        );
        assert!(!message.contains("kn-testkey"), "{message}");
        let fine = config("version = 3\n[harness.droid]\neffort = \"high\"\n");
        assert_eq!(
            resolve_choices(&fine, h, &options("droid")).unwrap().effort,
            Some(Effort("high".into()))
        );
    }

    #[test]
    fn only_the_flag_makes_an_effort_explicit_a_saved_level_stays_a_default() {
        // R80: a level the person typed this run is refused when the harness cannot
        // express it; one saved long ago only warns and is withheld.
        let h = kenari_harnesses::find("droid").unwrap();
        let saved = config("version = 3\n[harness.droid]\neffort = \"high\"\n");
        let from_table = resolve_choices(&saved, h, &options("droid")).unwrap();
        assert_eq!(from_table.effort, Some(Effort("high".into())));
        assert!(!from_table.effort_explicit);
        let mut opts = options("droid");
        opts.effort = Some("low".into());
        let from_flag = resolve_choices(&saved, h, &opts).unwrap();
        assert_eq!(from_flag.effort, Some(Effort("low".into())));
        assert!(from_flag.effort_explicit);
        let none = resolve_choices(&config("version = 3\n"), h, &options("droid")).unwrap();
        assert_eq!(none.effort, None);
        assert!(!none.effort_explicit);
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
