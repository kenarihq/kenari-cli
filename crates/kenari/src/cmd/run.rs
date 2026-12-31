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
use kenari_harnesses::InstallCommand;
use kenari_plan::{Choices, Depth, Harness, LaunchCx, PlanError, SharedCx};

use crate::cli::RunArgs;
use crate::cmd::configure::{configure_interactively_and_save, configure_model_harness_and_save};
use crate::cmd::harnesses::real_probe;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::routing::{self, ModelFlags, NO_SMALL_MODEL};
use crate::ctx::{now, say, stderr_is_tty, stdin_is_tty, stdout_is_tty, Ctx};
use crate::i18n::t;
use crate::prompt::{ask_yes_no, Prompt, StderrPrompt};

pub fn run(ctx: &Ctx, args: &RunArgs) -> Result<i32> {
    run_harness(ctx, Options::from(args))
}

/// `kenari trace <harness> [args...]`: `kenari run <harness> --trace -- args...`.
pub fn traced(ctx: &Ctx, harness: &str, args: &[String]) -> Result<i32> {
    run_harness(
        ctx,
        Options {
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
        Options {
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

fn run_harness(ctx: &Ctx, mut opts: Options) -> Result<i32> {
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
    let mut detection = harness.detect(&probe, Depth::Full);
    if !detection.installed {
        let install_cmd = kenari_harnesses::install_command(meta.id, RealEnv.os());
        let interactive = !ctx.out.quiet && !opts.dry_run && stdin_is_tty() && stderr_is_tty();
        offer_install(
            meta,
            install_cmd,
            interactive,
            &mut StderrPrompt,
            &mut |msg| ctx.out.note(msg),
            &mut |cmd| run_install_command(&probe, cmd),
        )?;
        detection = harness.detect(&probe, Depth::Full);
        if !detection.installed {
            return Err(Error::msg(t!(
                "run.install_not_on_path",
                name = meta.name,
                id = meta.id
            )));
        }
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
        reject_model_flags(meta.id, &opts)?;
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
        reject_undeclared_flags(harness, &opts)?;
    }

    // A native-only launch needs no login and no model list. Anything that sends a
    // request to Kenari needs both.
    let needs_kenari = routed.as_ref().is_none_or(routing::routes_to_kenari);

    // Correct a model id that differs from a catalog id only in case or separators, from
    // the cached catalog on disk (never fetches). Only for a launch through Kenari: a
    // native launch's ids are the harness's own.
    if needs_kenari {
        if let Some(cached) = kenari_core::catalog::read_cached(&ctx.paths, &ctx.gateway.origin()) {
            let ids: Vec<String> = cached.models.into_iter().map(|m| m.id).collect();
            for (typed, matched) in
                correct_launch_models(&mut opts.model, &mut opts.args, harness.model_flags(), &ids)
            {
                ctx.out
                    .note(&t!("run.model_corrected", model = matched, typed = typed));
            }
        }
    }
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

    let mut choices = resolve_choices(&config, harness, &opts)?;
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
            choices = resolve_choices(&config, harness, &opts)?;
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
    let launched_at = now();
    let code = launch(&plan, key.as_ref(), &ctx.paths, &router)?;
    // A launch goes through the local router on the login key, whose id the gateway names
    // (`GET /v1/account/keys`), so the session's usage is read by that id.
    if needs_kenari {
        crate::cmd::session_cost::maybe_print(ctx, key.as_ref(), None, launched_at);
    }
    Ok(code)
}

fn not_installed_error(meta: &kenari_plan::Meta, cmd: Option<InstallCommand>) -> Error {
    Error::msg(match cmd {
        Some(cmd) => t!(
            "run.not_installed",
            name = meta.name,
            id = meta.id,
            cmd = cmd.display()
        ),
        None => t!(
            "run.not_installed.docs",
            name = meta.name,
            id = meta.id,
            url = meta.homepage
        ),
    })
}

fn offer_install(
    meta: &kenari_plan::Meta,
    cmd: Option<InstallCommand>,
    interactive: bool,
    prompt: &mut dyn Prompt,
    note: &mut dyn FnMut(&str),
    run_cmd: &mut dyn FnMut(InstallCommand) -> std::io::Result<std::process::ExitStatus>,
) -> Result<()> {
    let Some(install) = cmd.filter(|_| interactive) else {
        return Err(not_installed_error(meta, cmd));
    };
    let cmd_text = install.display();
    let question = t!("run.install_offer", name = meta.name, cmd = cmd_text);
    let agreed = match ask_yes_no(prompt, &question, false) {
        Ok(yes) => yes,
        Err(_) => return Err(not_installed_error(meta, cmd)),
    };
    if !agreed {
        return Err(not_installed_error(meta, cmd));
    }
    note(&t!("run.installing", cmd = cmd_text));
    let status = run_cmd(install)
        .map_err(|e| Error::msg(t!("run.install_failed", name = meta.name, why = e)))?;
    if status.success() {
        return Ok(());
    }
    Err(Error::msg(match status.code() {
        Some(code) => t!("run.install_exited", name = meta.name, code = code),
        None => t!("run.install_signal", name = meta.name),
    }))
}

fn run_install_command(
    probe: &kenari_exec::probe::RealProbe,
    cmd: InstallCommand,
) -> std::io::Result<std::process::ExitStatus> {
    let mut command = match cmd {
        InstallCommand::Exec { program, args } => {
            #[cfg(windows)]
            let program = if program == "npm" { "npm.cmd" } else { program };
            let mut c = probe.command(program);
            c.args(args);
            c
        }
        InstallCommand::Shell(script) => {
            // bash with pipefail: a failed `curl` must fail the install, not hand bash
            // an empty script that exits 0.
            let mut c = probe.command("bash");
            c.arg("-c").arg(format!("set -o pipefail; {script}"));
            c
        }
        InstallCommand::PowerShell(script) => {
            let mut c = probe.command("powershell");
            c.args(["-NoProfile", "-Command", script]);
            c
        }
    };
    command.status()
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

/// The single closest of `names` to `word`, when it is plausibly a typo:
/// case-insensitive edit distance 2 or less (and less than `word`'s length), or differing
/// only in `-`, `_`, `.` separators. Returns `None` when `word` is an exact match, when
/// nothing is close enough, or when two names tie for closest.
fn nearest<'a>(word: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let word_len = word.chars().count();
    if word_len == 0 {
        return None;
    }
    let word_low = word.to_ascii_lowercase();
    let word_norm = strip_separators(&word_low);
    let mut best_score: Option<(u8, usize)> = None;
    let mut best: Option<&'a str> = None;
    let mut tied = false;
    for name in names {
        if name == word {
            return None;
        }
        let name_low = name.to_ascii_lowercase();
        let d = edit_distance(&word_low, &name_low);
        let score = if d == 0 {
            Some((0, 0))
        } else if !word_norm.is_empty() && word_norm == strip_separators(&name_low) {
            Some((1, d))
        } else if d <= 2 && d < word_len {
            Some((2, d))
        } else {
            None
        };
        let Some(score) = score else { continue };
        match best_score {
            None => {
                best_score = Some(score);
                best = Some(name);
                tied = false;
            }
            Some(prev) if score < prev => {
                best_score = Some(score);
                best = Some(name);
                tied = false;
            }
            Some(prev) if score == prev && best != Some(name) => {
                tied = true;
            }
            Some(_) => {}
        }
    }
    if tied {
        None
    } else {
        best
    }
}

fn strip_separators(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '-' | '_' | '.'))
        .collect()
}

/// The one catalog id that `word` equals once case and `-`, `_`, `.` are ignored. An edit
/// distance match is never applied: a cache older than a new release would turn a real new
/// id (`claude-opus-4-8`) into its sibling (`claude-opus-4-7`), and route and bill that.
fn same_but_case_or_separators<'a>(word: &str, catalog: &'a [String]) -> Option<&'a str> {
    let norm = strip_separators(&word.to_ascii_lowercase());
    if norm.is_empty() || catalog.iter().any(|id| id == word) {
        return None;
    }
    let mut hits = catalog
        .iter()
        .filter(|id| strip_separators(&id.to_ascii_lowercase()) == norm);
    let first = hits.next()?;
    hits.next().is_none().then_some(first.as_str())
}

/// Match `raw` (a bare id or `kenari/<id>`) against `catalog` using
/// [`same_but_case_or_separators`].
/// Returns `(replacement_value, typed_bare, matched_id)` when there is one clear close match.
fn correct_model_value(raw: &str, catalog: &[String]) -> Option<(String, String, String)> {
    if raw.is_empty() || raw.starts_with('-') {
        return None;
    }
    let (prefix, bare) = match raw.strip_prefix("kenari/") {
        Some(rest) => ("kenari/", rest),
        None if !raw.contains('/') => ("", raw),
        None => return None,
    };
    let matched = same_but_case_or_separators(bare, catalog)?;
    Some((
        format!("{prefix}{matched}"),
        bare.to_string(),
        matched.to_string(),
    ))
}

/// Correct near-miss model ids in `--model` (`opt_model`) and in any of `flags` within
/// `args` (before `--`), returning `(typed, matched)` for every replacement made.
fn correct_launch_models(
    opt_model: &mut Option<String>,
    args: &mut [String],
    flags: &[&str],
    catalog: &[String],
) -> Vec<(String, String)> {
    let mut corrections = Vec::new();
    if let Some(raw) = opt_model.as_mut() {
        if let Some((new_val, typed, matched)) = correct_model_value(raw, catalog) {
            *raw = new_val;
            corrections.push((typed, matched));
        }
    }
    if flags.is_empty() {
        return corrections;
    }
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if flags.contains(&arg) {
            if let Some(val) = args.get_mut(i + 1) {
                if !val.starts_with('-') {
                    if let Some((new_val, typed, matched)) = correct_model_value(val, catalog) {
                        *val = new_val;
                        corrections.push((typed, matched));
                    }
                    i += 2;
                    continue;
                }
            }
        } else if let Some(flag) = flags
            .iter()
            .find(|f| arg.starts_with(*f) && arg.as_bytes().get(f.len()) == Some(&b'='))
        {
            let raw = &arg[flag.len() + 1..];
            if let Some((new_val, typed, matched)) = correct_model_value(raw, catalog) {
                args[i] = format!("{flag}={new_val}");
                corrections.push((typed, matched));
            }
        }
        i += 1;
    }
    corrections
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

    #[cfg(unix)]
    fn stub_status(code: i32) -> std::io::Result<std::process::ExitStatus> {
        std::process::Command::new("sh")
            .args(["-c", &format!("exit {code}")])
            .status()
    }

    #[cfg(windows)]
    fn stub_status(code: i32) -> std::io::Result<std::process::ExitStatus> {
        std::process::Command::new("cmd")
            .args(["/C", &format!("exit /b {code}")])
            .status()
    }

    #[test]
    fn install_offer_runs_stub_on_yes_and_reports_failure() {
        let meta = kenari_harnesses::find("codex").unwrap().meta();
        let cmd = kenari_harnesses::install_command("codex", kenari_core::paths::Os::Linux);
        assert!(cmd.is_some());

        {
            let answer = "y";
            let mut prompt = crate::prompt::Scripted::new(&[answer]);
            let mut notes = Vec::new();
            let mut ran = Vec::new();
            let res = offer_install(
                meta,
                cmd,
                true,
                &mut prompt,
                &mut |m| notes.push(m.to_string()),
                &mut |c| {
                    ran.push(c.display());
                    stub_status(0)
                },
            );
            assert!(res.is_ok(), "{answer:?}: {res:?}");
            assert_eq!(ran, vec!["npm install -g @openai/codex"]);
            assert_eq!(notes, vec!["kenari: running npm install -g @openai/codex"]);
            assert_eq!(prompt.transcript.len(), 1);
            assert!(
                prompt.transcript[0].contains(
                    "Codex CLI is not installed. Install it now with: npm install -g @openai/codex"
                ),
                "{:?}",
                prompt.transcript
            );
        }

        let mut prompt = crate::prompt::Scripted::new(&["y"]);
        let mut notes = Vec::new();
        let err = offer_install(
            meta,
            cmd,
            true,
            &mut prompt,
            &mut |m| notes.push(m.to_string()),
            &mut |_| stub_status(2),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("exit status 2"), "{err}");
    }

    #[test]
    fn install_offer_never_runs_on_no_non_interactive_or_unknown_command() {
        let codex = kenari_harnesses::find("codex").unwrap().meta();
        let cmd = kenari_harnesses::install_command("codex", kenari_core::paths::Os::Linux);

        // User says no, or presses Enter alone (the default is no) -> stub never runs,
        // error includes install hint.
        for answer in ["n", ""] {
            let mut prompt = crate::prompt::Scripted::new(&[answer]);
            let mut ran = false;
            let err = offer_install(codex, cmd, true, &mut prompt, &mut |_| {}, &mut |_| {
                ran = true;
                stub_status(0)
            })
            .unwrap_err()
            .to_string();
            assert!(!ran, "{answer:?}");
            assert!(
                err.contains("Codex CLI is not installed")
                    && err.contains("npm install -g @openai/codex"),
                "{err}"
            );
        }

        // Non-interactive (or -q) -> never asks, never runs, error includes install hint.
        let mut prompt = crate::prompt::Scripted::new(&[]);
        let mut ran = false;
        let err = offer_install(codex, cmd, false, &mut prompt, &mut |_| {}, &mut |_| {
            ran = true;
            stub_status(0)
        })
        .unwrap_err()
        .to_string();
        assert!(!ran);
        assert!(prompt.transcript.is_empty());
        assert!(
            err.contains("Codex CLI is not installed")
                && err.contains("npm install -g @openai/codex"),
            "{err}"
        );

        // No known install command -> never asks, never runs, error includes docs URL.
        let omp = kenari_harnesses::find("omp").unwrap().meta();
        let mut prompt = crate::prompt::Scripted::new(&[]);
        let mut ran = false;
        let err = offer_install(omp, None, true, &mut prompt, &mut |_| {}, &mut |_| {
            ran = true;
            stub_status(0)
        })
        .unwrap_err()
        .to_string();
        assert!(!ran);
        assert!(prompt.transcript.is_empty());
        assert!(
            err.contains("oh-my-pi is not installed") && err.contains("https://omp.sh"),
            "{err}"
        );
    }

    #[test]
    fn model_correction_table_covers_exact_near_miss_ambiguous_unknown_and_no_cache() {
        let catalog: Vec<String> = [
            "glm-5.4",
            "glm-5.3",
            "claude-sonnet-4-5",
            "gpt-5.4",
            "gpt-5.5",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        // Exact match -> unchanged, silent.
        assert_eq!(correct_model_value("glm-5.4", &catalog), None);
        assert_eq!(correct_model_value("kenari/glm-5.4", &catalog), None);

        // Case and separator variants, and the kenari/ prefix.
        for (typed, want_val, want_typed, want_matched) in [
            ("glm5.4", "glm-5.4", "glm5.4", "glm-5.4"),
            ("glm--5.4", "glm-5.4", "glm--5.4", "glm-5.4"),
            ("GLM-5.4", "glm-5.4", "GLM-5.4", "glm-5.4"),
            ("GLM5.4", "glm-5.4", "GLM5.4", "glm-5.4"),
            (
                "claudesonnet45",
                "claude-sonnet-4-5",
                "claudesonnet45",
                "claude-sonnet-4-5",
            ),
            ("kenari/glm5.4", "kenari/glm-5.4", "glm5.4", "glm-5.4"),
        ] {
            assert_eq!(
                correct_model_value(typed, &catalog),
                Some((
                    want_val.to_string(),
                    want_typed.to_string(),
                    want_matched.to_string(),
                )),
                "typed={typed}"
            );
        }

        // An edit-distance near miss is never rewritten: it may be a model newer than the
        // cache (claude-opus-4-8 next to a cached claude-opus-4-7).
        for typed in ["claude-sonet-4-5", "claud-sonet-4-5", "glm-5.5"] {
            assert_eq!(correct_model_value(typed, &catalog), None, "typed={typed}");
        }

        // Ambiguous ties -> unchanged, silent.
        let pair: Vec<String> = ["glm-5.4", "glm-5.6"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(correct_model_value("glm-5.5", &pair), None);
        assert_eq!(correct_model_value("gpt-5.3", &catalog), None);

        // Unknown / other provider prefix -> unchanged, silent.
        assert_eq!(correct_model_value("totally-unknown", &catalog), None);
        assert_eq!(correct_model_value("openai/glm5.4", &catalog), None);

        // Flag parsing in harness args: -m, --model, --model=, -m=, and stop at --.
        let mut opt_model = Some("glm5.4".to_string());
        let mut args: Vec<String> = [
            "run",
            "-m",
            "kenari/glm5.4",
            "--model=Claude-Sonnet-4-5",
            "--",
            "-m",
            "glm5.4",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let changes =
            correct_launch_models(&mut opt_model, &mut args, &["--model", "-m"], &catalog);
        assert_eq!(opt_model.as_deref(), Some("glm-5.4"));
        assert_eq!(args[2], "kenari/glm-5.4");
        assert_eq!(args[3], "--model=claude-sonnet-4-5");
        assert_eq!(args[6], "glm5.4", "arguments after `--` stay untouched");
        assert_eq!(
            changes,
            vec![
                ("glm5.4".to_string(), "glm-5.4".to_string()),
                ("glm5.4".to_string(), "glm-5.4".to_string()),
                (
                    "Claude-Sonnet-4-5".to_string(),
                    "claude-sonnet-4-5".to_string()
                ),
            ]
        );

        // No cache -> read_cached returns None without touching the network.
        let dir = tempfile::tempdir().unwrap();
        let paths = kenari_core::paths::Paths {
            config: dir.path().join("config"),
            state: dir.path().join("state"),
            cache: dir.path().join("cache"),
            runtime: dir.path().join("run"),
            legacy_home: dir.path().join("legacy"),
        };
        assert!(kenari_core::catalog::read_cached(&paths, "https://kenari.id").is_none());
    }
}
