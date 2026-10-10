//! `kenari setup [h...] [--persist] [--yes] [--plan] [--use-login-key]` (docs/m4-spec.md D4):
//! log in if needed, detect, choose, show the grouped plan, then apply it.
//!
//! The plan has three groups (DESIGN.md §7). A harness kenari can launch **will run through
//! kenari**: nothing is written for it, `setup` saves the choices of `kenari configure` and
//! offers a shim. A target that has a persistent setup (an IDE extension, an editor, or a CLI
//! with `--persist`) **will be configured in place**: a plan of file edits, a per-tool key,
//! consent for a plain-text copy. Anything else **needs a manual step**, printed.
//!
//! Every write is shown before it happens, and `--plan` stops there: it mints nothing, asks
//! nothing and writes nothing.

use kenari_core::childkeys::{self, fingerprint, ChildInfo, KeyKind};
use kenari_core::credentials::ApiKey;
use kenari_core::gateway::Client;
use kenari_core::{Error, Result};
use kenari_exec::describe::{describe_install_opts, DescribeOpts};
use kenari_exec::install::{self, InstallOpts};
use kenari_exec::shim;
use kenari_plan::{
    Detection, Harness, InstallPlan, KeyDelivery, KeyPlacement, Lifecycle, Strategy, Tier,
};

use crate::cli::{LoginArgs, SetupArgs};
use crate::cmd::account;
use crate::cmd::configure::{configure_interactively_and_save, configure_model_harness_and_save};
use crate::cmd::harnesses::{detect_all, Row};
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::persist::{
    ask_copy_consent, copy_consent_text, describe_child, display_paths, placement_name,
    print_report, say_revoked, show_paste_key, Consent, Keys, Render, DRY_RUN_KEY, HELD_KEYS,
};
use crate::cmd::routing;
use crate::cmd::run::{refuse_unsupported, unknown_harness};
use crate::ctx::{say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::prompt::{ask_yes_no, Prompt, Stdio};

pub fn setup(ctx: &Ctx, args: &SetupArgs) -> Result<i32> {
    let interactive = !args.yes && stdin_is_tty() && stdout_is_tty();
    run(ctx, args, interactive, &mut Stdio)
}

/// Where a harness lands in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    RunThrough,
    InPlace,
    Manual,
    /// An unnamed setup left it out (M4-2): said on its own line, and in no group.
    Skipped,
}

pub(crate) struct Candidate {
    pub(crate) harness: &'static dyn Harness,
    pub(crate) detection: Detection,
    group: Group,
    /// Why it is in this group when that is not obvious.
    note: Option<String>,
}

impl Candidate {
    /// A target `sync` has to ask about again: the setup recorded no answer (M4-9).
    pub(crate) fn for_sync(harness: &'static dyn Harness, detection: Detection) -> Candidate {
        Candidate {
            harness,
            detection,
            group: Group::InPlace,
            note: None,
        }
    }

    /// A manual target that holds a key (Cursor, JetBrains AI Assistant, Warp, Amp): kenari
    /// writes nothing for it, but makes it a key of its own and shows it once (docs/m5-spec.md
    /// D1). A manual target that needs no key (a fake) has nothing to make.
    fn keyed_manual(&self) -> bool {
        self.group == Group::Manual
            && !self.harness.key_placements().is_empty()
            && self.harness.strategies(None).contains(&Strategy::Manual)
    }

    fn id(&self) -> &'static str {
        self.harness.meta().id
    }
    fn name(&self) -> &'static str {
        self.harness.meta().name
    }
    fn label(&self) -> String {
        match &self.detection.version {
            Some(v) => format!("{} {v}", self.name()),
            None => self.name().to_string(),
        }
    }
}

/// Where a harness lands (M4-4, one rule for every case): a harness found without its
/// program (an editor extension that shares a CLI's files, Goose's desktop app) has nothing to
/// run through kenari. Of what is left, a persistent target is configured in place when asked
/// for or when there is nothing to launch, a program runs through kenari, and a harness with
/// neither a program to start nor a target to configure needs a manual step.
fn group_of(
    harness: &dyn Harness,
    detection: &Detection,
    persist: bool,
) -> (Group, Option<String>) {
    let found_without_program = detection.installed && detection.binary.is_none();
    let can_run = harness.can_launch() && !found_without_program;
    if harness.can_persist() && (persist || !can_run) {
        (Group::InPlace, None)
    } else if can_run {
        let note = (persist && !harness.can_persist()).then(|| {
            format!(
                "{} has no persistent setup yet, so it runs through kenari (kenari {})",
                harness.meta().name,
                harness.meta().id
            )
        });
        (Group::RunThrough, note)
    } else {
        let note = (harness.can_launch() && found_without_program).then(|| {
            format!(
                "{} was found without a program to start (no `{}` on the PATH) and has no persistent setup, so there is nothing to run through kenari",
                harness.meta().name,
                harness.meta().id
            )
        });
        (Group::Manual, note)
    }
}

/// The harnesses `setup` works on: the ones named, which must be installed, or every one
/// that is installed and not dead.
fn candidates(rows: Vec<Row>, names: &[String], persist: bool) -> Result<Vec<Candidate>> {
    let mut chosen: Vec<Candidate> = Vec::new();
    let mut add = |row: Row| {
        let harness = kenari_harnesses::find(row.meta.id).expect("a registered harness");
        if chosen.iter().any(|c| c.id() == row.meta.id) {
            return;
        }
        let (group, mut note) = group_of(harness, &row.detection, persist);
        if group == Group::Manual && !row.detection.installed && note.is_none() {
            note = Some(format!(
                "{} was not found on this machine; these steps are for when it is installed",
                harness.meta().name
            ));
        }
        chosen.push(Candidate {
            harness,
            detection: row.detection,
            group,
            note,
        });
    };
    if names.is_empty() {
        for row in rows {
            let meta = row.meta;
            if row.detection.installed
                && !matches!(meta.lifecycle, Lifecycle::Dead)
                && meta.tier != Tier::Unsupported
            {
                add(row);
            }
        }
    } else {
        for name in names {
            let harness = kenari_harnesses::find(name).ok_or_else(|| unknown_harness(name))?;
            refuse_unsupported(harness)?;
            let id = harness.meta().id;
            let at = rows
                .iter()
                .position(|r| r.meta.id == id)
                .expect("every harness has a row");
            let manual_only = !harness.can_launch() && !harness.can_persist();
            if !rows[at].detection.installed && !manual_only {
                return Err(Error::msg(format!(
                    "{} is not installed (kenari did not find it), so there is nothing to set up. Install it, then run: kenari setup {id}",
                    harness.meta().name
                )));
            }
            let row = Row {
                meta: rows[at].meta,
                detection: rows[at].detection.clone(),
                tested: rows[at].tested,
            };
            add(row);
        }
    }
    Ok(chosen)
}

/// With nothing named, on a terminal: show what was found and ask which. Enter takes all.
fn pick(candidates: Vec<Candidate>, prompt: &mut dyn Prompt) -> Result<Vec<Candidate>> {
    if candidates.len() < 2 {
        return Ok(candidates);
    }
    prompt.say(&format!("Found {} harnesses:", candidates.len()));
    for (i, c) in candidates.iter().enumerate() {
        let what = match c.group {
            Group::RunThrough => "will run through kenari",
            Group::InPlace => "will be configured in place",
            Group::Manual => "needs a manual step",
            Group::Skipped => "skipped",
        };
        prompt.say(&format!("  {:>2}) {} ({what})", i + 1, c.label()));
    }
    loop {
        let answer = prompt.ask("Set up which? [Enter = all, or numbers like 1,3]: ")?;
        if answer.is_empty() {
            return Ok(candidates);
        }
        let numbers: Option<Vec<usize>> = answer
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse::<usize>()
                    .ok()
                    .filter(|n| (1..=candidates.len()).contains(n))
            })
            .collect();
        match numbers {
            Some(numbers) if !numbers.is_empty() => {
                return Ok(candidates
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| numbers.contains(&(i + 1)))
                    .map(|(_, c)| c)
                    .collect());
            }
            _ => prompt.say(&format!("enter numbers from 1 to {}", candidates.len())),
        }
    }
}

/// The placement `setup` shows the plan for first: the module's most preferred, or a dummy
/// for a target that needs no key at all.
pub(crate) fn first_placement(harness: &dyn Harness) -> KeyPlacement {
    harness
        .key_placements()
        .first()
        .copied()
        .unwrap_or(KeyPlacement::Paste)
}

/// What the plan says about the key, in words, for the person to read before agreeing.
fn key_lines(
    name: &str,
    id: &str,
    plan: &InstallPlan,
    login_key: bool,
    view: &DescribeOpts<'_>,
) -> Vec<String> {
    match plan.delivery() {
        KeyDelivery::None => Vec::new(),
        KeyDelivery::Literal => {
            let files = display_paths(
                plan.secret_copies.iter().map(|c| c.path.clone()),
                view.collapse,
                view.home,
            );
            vec![copy_consent_text(name, &files, login_key)]
        }
        KeyDelivery::Paste { into } => vec![format!(
            "kenari will show a new Kenari key for {name} once on this terminal, for you to paste into: {into}. It writes no key into any file of {name}."
        )],
        KeyDelivery::Env { variable } => vec![format!(
            "{name} reads its key from the variable {variable}. `kenari env --harness {id}` prints the export of a key made for it alone."
        )],
    }
}

pub(crate) fn run(
    ctx: &Ctx,
    args: &SetupArgs,
    interactive: bool,
    prompt: &mut dyn Prompt,
) -> Result<i32> {
    // 1. Log in, when there is something to do with a login.
    let mut login = ctx.key()?.map(|(key, _)| key);
    if login.is_none() && !args.plan {
        if !interactive {
            return Err(kenari_core::Error::LoginRequired);
        }
        say!("You are not logged in to Kenari yet.");
        account::login(
            ctx,
            &LoginArgs {
                api_key: None,
                no_browser: false,
                paste: false,
                stdin: false,
            },
        )?;
        login = ctx.key()?.map(|(key, _)| key);
    }

    // 2. What Kenari serves and what is installed.
    let catalog = load_catalog(ctx, false)?;
    warn_on_fallback(ctx, &catalog);
    let render = Render::new(ctx, catalog)?;
    let mut found = candidates(detect_all(ctx), &args.harnesses, args.persist)?;
    if found.is_empty() {
        ctx.out.ok("no harness found: install one, then run `kenari setup` again (`kenari harnesses` lists what is supported)");
        return Ok(0);
    }
    if interactive && args.harnesses.is_empty() {
        found = pick(found, prompt)?;
    }

    // 3. The plan, group by group. With harnesses named, a plan that fails fails the command;
    // with none named, that target is skipped and said so on its own line (M4-2).
    let named = !args.harnesses.is_empty();
    let mut skips = Skips::default();
    let mut previews: Vec<(usize, KeyPlacement, InstallPlan)> = Vec::new();
    for (i, c) in found.iter_mut().enumerate() {
        // A manual target with a key is planned when it was asked for by name, or on a
        // terminal where the person can say no: a plain setup never makes a key for a tool the
        // person did not ask about (docs/m5-spec.md D1).
        let keyed_manual = c.keyed_manual() && (named || interactive);
        if c.group != Group::InPlace && !keyed_manual {
            continue;
        }
        let placement = first_placement(c.harness);
        match render.plan(ctx, c.harness, &c.detection, placement) {
            Ok(plan) => previews.push((i, placement, plan)),
            // Only a tool the person did not name: its steps are printed and no key is made.
            Err(e) if !named && keyed_manual => ctx.out.note(&format!(
                "no key was made for {}: {}",
                c.name(),
                e.to_string().trim()
            )),
            Err(e) if !named => skips.error(ctx, c, &e.to_string()),
            Err(e) => return Err(e),
        }
    }
    let view = DescribeOpts {
        collapse: !args.plan,
        home: Some(render.home()),
    };
    print_plan(ctx, &render, &found, &previews, args, &view)?;
    if args.plan {
        ctx.out.note("nothing was changed (--plan)");
        return Ok(skips.exit_code(ctx));
    }

    // 4. Agree. A persistent write needs a person or `--yes`.
    let persistent = !previews.is_empty();
    let mut chosen = Vec::new();
    for (i, placement, plan) in previews {
        let placed = resolve_placement(
            ctx,
            &render,
            &found[i],
            placement,
            plan,
            args,
            &view,
            interactive,
            prompt,
        )?;
        match placed {
            Placed::Picked(picked) => {
                // What the executor would refuse is refused now, before anything is asked
                // or made; for a named target that stays where it was, in `apply`.
                match (named, dry_run(ctx, &found[i], &picked)) {
                    (false, Err(e)) => skips.error(ctx, &mut found[i], &e.to_string()),
                    _ => chosen.push((i, picked)),
                }
            }
            Placed::Unplaced { reasons, declined } => {
                let c = &found[i];
                if named {
                    return Err(Error::msg(format!(
                        "{} cannot be set up: {reasons}. Nothing was changed",
                        c.name()
                    )));
                }
                if declined {
                    skips.declined(ctx, &mut found[i], &reasons);
                } else {
                    skips.error(ctx, &mut found[i], &reasons);
                }
            }
        }
    }
    if persistent && !interactive && !args.yes {
        return Err(Error::msg(
            "setup would change files or make keys for the targets above. Nothing was changed. Run it on a terminal to be asked, or pass --yes to agree, or --plan to only look".to_string(),
        ));
    }
    if persistent && interactive && !ask_yes_no(prompt, "Apply this?", true)? {
        ctx.out.ok("nothing was changed");
        return Ok(0);
    }

    // 5. Run-through harnesses: choices and shims.
    let mut failed = false;
    for c in found.iter().filter(|c| c.group == Group::RunThrough) {
        if let Err(e) = finish_run_through(ctx, &render, c, interactive, prompt) {
            ctx.out.warn(&format!("{}: {e}", c.name()));
            failed = true;
        }
    }
    for c in found.iter().filter(|c| c.group == Group::Manual) {
        // Printed with the plan; nothing to do here.
        let _ = c;
    }

    // 6. Persistent targets.
    if !chosen.is_empty() {
        let keys = Keys::new(ctx);
        let login = login.ok_or(Error::LoginRequired)?;
        let client = ctx.client(Some(login.clone()));
        let listed: Option<Vec<ChildInfo>> = childkeys::list(&client).ok();
        for (i, picked) in chosen {
            let c = &found[i];
            let outcome = apply(
                ctx,
                &keys,
                c,
                picked,
                &login,
                &client,
                listed.as_deref(),
                args,
                &view,
            );
            if let Err(e) = outcome {
                ctx.out.warn(&format!("{} was not set up: {e}", c.name()));
                failed = true;
            }
        }
    }
    if failed {
        skips.summarize(ctx);
        return Ok(1);
    }
    let code = skips.exit_code(ctx);
    if code == 0 {
        ctx.out.ok("setup finished");
    }
    Ok(code)
}

/// The targets an unnamed setup left out (M4-2). One that failed its plan or could not hold
/// the key is an error for the exit code; one the person declined is not.
#[derive(Default)]
struct Skips {
    errors: usize,
}

impl Skips {
    fn error(&mut self, ctx: &Ctx, c: &mut Candidate, why: &str) {
        self.errors += 1;
        c.group = Group::Skipped;
        ctx.out
            .warn(&format!("skipped {}: {}", c.name(), why.trim()));
    }

    fn declined(&mut self, ctx: &Ctx, c: &mut Candidate, why: &str) {
        c.group = Group::Skipped;
        ctx.out
            .note(&format!("skipped {}: {}", c.name(), why.trim()));
    }

    fn summarize(&self, ctx: &Ctx) {
        if self.errors > 0 {
            ctx.out.warn(&format!(
                "{} target(s) were skipped; the rest were set up",
                self.errors
            ));
        }
    }

    /// 0 only when nothing was skipped for an error.
    fn exit_code(&self, ctx: &Ctx) -> i32 {
        self.summarize(ctx);
        i32::from(self.errors > 0)
    }
}

fn print_plan(
    ctx: &Ctx,
    render: &Render,
    found: &[Candidate],
    previews: &[(usize, KeyPlacement, InstallPlan)],
    args: &SetupArgs,
    view: &DescribeOpts<'_>,
) -> Result<()> {
    let names = |g: Group| -> Vec<String> {
        found
            .iter()
            .filter(|c| c.group == g)
            .map(Candidate::label)
            .collect()
    };
    let run_through = names(Group::RunThrough);
    if !run_through.is_empty() {
        say!(
            "{}",
            ctx.out.label(&format!(
                "will run through kenari: {}",
                run_through.join(", ")
            ))
        );
        for c in found.iter().filter(|c| c.group == Group::RunThrough) {
            say!(
                "  {}: nothing is written; start it with `kenari {}`",
                c.name(),
                c.id()
            );
            if let Some(note) = &c.note {
                say!("  {note}");
            }
        }
        say!();
    }
    let in_place = names(Group::InPlace);
    if !in_place.is_empty() {
        say!(
            "{}",
            ctx.out.label(&format!(
                "will be configured in place: {}",
                in_place.join(", ")
            ))
        );
        for (i, _, plan) in previews {
            let c = &found[*i];
            if c.group != Group::InPlace {
                continue;
            }
            say!("  {}", c.label());
            for line in describe_install_opts(plan, view).lines() {
                say!("    {line}");
            }
            for line in key_lines(c.name(), c.id(), plan, args.use_login_key, view) {
                say!("    {line}");
            }
        }
        say!();
    }
    let manual = names(Group::Manual);
    if !manual.is_empty() {
        say!(
            "{}",
            ctx.out
                .label(&format!("needs a manual step: {}", manual.join(", ")))
        );
        for (i, c) in found
            .iter()
            .enumerate()
            .filter(|(_, c)| c.group == Group::Manual)
        {
            say!("  {}", c.name());
            if let Some(note) = &c.note {
                say!("    {note}");
            }
            // A tool that will get a key of its own shows the plan (its steps name that key
            // and where it goes) and the key line; otherwise the guide, which says how to
            // make a key by hand and how to have kenari make one.
            match previews.iter().find(|(at, _, _)| *at == i) {
                Some((_, _, plan)) => {
                    for line in describe_install_opts(plan, view).lines() {
                        say!("    {line}");
                    }
                    for line in key_lines(c.name(), c.id(), plan, args.use_login_key, view) {
                        say!("    {line}");
                    }
                }
                None => {
                    for step in render.guide(ctx, c.harness)?.steps {
                        say!("    - {step}");
                    }
                    if c.keyed_manual() {
                        say!(
                            "    To have kenari make a key for {} alone and show it once, run on a terminal: kenari setup {}",
                            c.name(),
                            c.id()
                        );
                    }
                }
            }
        }
        say!();
    }
    Ok(())
}

/// What came of walking a target's placements.
pub(crate) enum Placed {
    Picked(Picked),
    /// None could be used. `declined`: every reason is the person saying no to a
    /// plain-text copy, which is not an error for an unnamed setup.
    Unplaced {
        reasons: String,
        declined: bool,
    },
}

/// A placement and the plan that goes with it, once the person has agreed to it.
pub(crate) struct Picked {
    pub(crate) placement: KeyPlacement,
    pub(crate) plan: InstallPlan,
    /// A plain-text copy was agreed to.
    pub(crate) literal: bool,
}

/// Walk the module's placements in its own order and take the first one that may be used:
/// a literal copy needs the person's consent (or `--yes`), a paste needs a terminal to show
/// the key on, a variable needs nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_placement(
    ctx: &Ctx,
    render: &Render,
    c: &Candidate,
    first: KeyPlacement,
    first_plan: InstallPlan,
    args: &SetupArgs,
    view: &DescribeOpts<'_>,
    interactive: bool,
    prompt: &mut dyn Prompt,
) -> Result<Placed> {
    let placements = c.harness.key_placements();
    if placements.is_empty() {
        return Ok(Placed::Picked(Picked {
            placement: first,
            plan: first_plan,
            literal: false,
        }));
    }
    if args.use_login_key && !placements.contains(&KeyPlacement::Literal) {
        return Ok(Placed::Unplaced {
            reasons: format!(
                "--use-login-key stores your login key in a file, and {} does not keep its key in one. Use the per-tool key instead (run `kenari login` with the browser if this one is a dashboard key)",
                c.name()
            ),
            declined: false,
        });
    }
    let mut reasons: Vec<String> = Vec::new();
    let mut declined = 0usize;
    for (n, placement) in placements.iter().enumerate() {
        let plan = if n == 0 {
            first_plan.clone()
        } else {
            let plan = match render.plan(ctx, c.harness, &c.detection, *placement) {
                Ok(plan) => plan,
                Err(e) => {
                    return Ok(Placed::Unplaced {
                        reasons: e.to_string(),
                        declined: false,
                    })
                }
            };
            say!("  {} with another way to hold the key:", c.label());
            for line in describe_install_opts(&plan, view).lines() {
                say!("    {line}");
            }
            for line in key_lines(c.name(), c.id(), &plan, args.use_login_key, view) {
                say!("    {line}");
            }
            plan
        };
        match placement {
            KeyPlacement::Literal => {
                let files = display_paths(
                    plan.secret_copies.iter().map(|s| s.path.clone()),
                    view.collapse,
                    view.home,
                );
                let text = copy_consent_text(c.name(), &files, args.use_login_key);
                match ask_copy_consent(prompt, args.yes, interactive, &text)? {
                    Consent::Granted => {
                        return Ok(Placed::Picked(Picked {
                            placement: *placement,
                            plan,
                            literal: true,
                        }))
                    }
                    Consent::Declined => {
                        declined += 1;
                        reasons.push(format!(
                            "you declined a plain-text copy of the key at {}",
                            files.join(", ")
                        ))
                    }
                    Consent::NotAsked => reasons.push(format!(
                        "it stores a key in plain text at {} (pass --yes to agree, or run it on a terminal to be asked)",
                        files.join(", ")
                    )),
                }
            }
            KeyPlacement::Paste if args.use_login_key => {
                reasons.push("--use-login-key cannot be used with a key you paste".to_string())
            }
            KeyPlacement::Paste if !stdout_is_tty() => reasons.push(
                "it takes a key you paste, which kenari only shows on a terminal".to_string(),
            ),
            KeyPlacement::Env(_) if args.use_login_key => reasons
                .push("--use-login-key cannot be used with a key read from a variable".to_string()),
            KeyPlacement::Paste | KeyPlacement::Env(_) => {
                return Ok(Placed::Picked(Picked {
                    placement: *placement,
                    plan,
                    literal: false,
                }))
            }
        }
    }
    Ok(Placed::Unplaced {
        declined: declined == reasons.len(),
        reasons: reasons.join("; "),
    })
}

fn needs_choices(ctx: &Ctx, harness: &dyn Harness) -> Result<bool> {
    let config = ctx.load_config()?;
    let id = harness.meta().id;
    if routing::is_routed(harness) {
        return Ok(routing::configured(&config, id)?.is_none());
    }
    if !routing::declares(harness, "model") {
        return Ok(false);
    }
    let saved = routing::ModelChoice::from_config(&config, id);
    Ok(saved.is_empty() && config.defaults.model.is_none())
}

/// A harness that runs through kenari: save its `configure` choices (asked on a terminal,
/// otherwise a hint) and offer a shim.
fn finish_run_through(
    ctx: &Ctx,
    render: &Render,
    c: &Candidate,
    interactive: bool,
    prompt: &mut dyn Prompt,
) -> Result<()> {
    let harness = c.harness;
    if needs_choices(ctx, harness)? {
        if interactive {
            if routing::is_routed(harness) {
                configure_interactively_and_save(ctx, harness)?;
            } else {
                configure_model_harness_and_save(
                    ctx,
                    harness,
                    &render.models,
                    &ctx.load_config()?,
                )?;
            }
        } else {
            ctx.out.note(&format!(
                "{} has no models chosen yet. Run: kenari configure {}",
                c.name(),
                c.id()
            ));
        }
    }
    let program = c
        .detection
        .binary
        .as_ref()
        .and_then(|b| b.file_stem())
        .map(|s| s.to_string_lossy().into_owned());
    let installed = kenari_exec::manifest::Manifest::read(&ctx.paths)?
        .harnesses
        .contains_key(&shim::record_id(c.id()));
    if installed || program.is_none() {
        return Ok(());
    }
    let program = program.unwrap_or_default();
    if interactive {
        let question = format!(
            "Make a plain `{program}` go through kenari too (a shim in {})?",
            ctx.paths.shim_dir().display()
        );
        if ask_yes_no(prompt, &question, false)? {
            crate::cmd::shim::shim(
                ctx,
                &crate::cli::ShimCommand::Install {
                    harnesses: vec![c.id().to_string()],
                },
            )?;
        }
    } else {
        ctx.out.note(&format!(
            "to make a plain `{program}` go through kenari too, run: kenari shim install {}",
            c.id()
        ));
    }
    Ok(())
}

/// What the executor would refuse for this plan, found without writing or making anything.
fn dry_run(ctx: &Ctx, c: &Candidate, picked: &Picked) -> Result<()> {
    install::install(
        c.id(),
        &picked.plan,
        DRY_RUN_KEY,
        &ctx.paths,
        &InstallOpts {
            dry_run: true,
            allow_literal_key: picked.literal,
            open_browser: false,
            held: HELD_KEYS,
            ..InstallOpts::default()
        },
    )
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
fn apply(
    ctx: &Ctx,
    keys: &Keys<'_>,
    c: &Candidate,
    picked: Picked,
    login: &ApiKey,
    client: &Client,
    listed: Option<&[ChildInfo]>,
    args: &SetupArgs,
    view: &DescribeOpts<'_>,
) -> Result<()> {
    let id = c.id();
    let name = c.name();
    let plan = &picked.plan;
    // A manifest from a newer kenari is read-only: stop before a key is made for it (M4-28).
    kenari_exec::manifest::Manifest::read(&ctx.paths)?.ensure_writable(&ctx.paths)?;
    // One kenari at a time per target (M4-32): the look at the manifest, the mint, the
    // install and the record are one step. What the server listed before the wait may be
    // stale by now (the other kenari made the key), so it is asked again.
    let _target = kenari_exec::children::lock_target(&ctx.paths, id)?;
    let fresh;
    let listed = if keys.manifest()?.children.contains_key(id) {
        fresh = childkeys::list(client).ok();
        fresh.as_deref().or(listed)
    } else {
        listed
    };
    // Everything that can be refused is refused before a key is made.
    dry_run(ctx, c, &picked)?;

    let needs_key = plan.delivery() != KeyDelivery::None;
    let has_placements = !c.harness.key_placements().is_empty();
    let mut obtained = None;
    let (key, kind): (ApiKey, Option<KeyKind>) = if !needs_key {
        (login.clone(), None)
    } else if args.use_login_key {
        (login.clone(), Some(KeyKind::Login))
    } else {
        match keys.child(id, login, client, listed) {
            Ok(o) => {
                let key = o.key.clone();
                obtained = Some(o);
                (key, Some(KeyKind::Child))
            }
            Err(e) => return Err(Error::msg(e.to_string())),
        }
    };
    let opts = InstallOpts {
        allow_literal_key: picked.literal,
        key_kind: kind,
        // The answer is kept even when this render wrote no key (an empty catalog): a later
        // `sync` must not choose again, and never in favour of a plain-text copy (M4-9).
        placement: has_placements.then(|| placement_name(picked.placement)),
        held: HELD_KEYS,
        ..InstallOpts::default()
    };
    let key_text = if needs_key { key.expose() } else { "" };
    let report = match install::install(id, plan, key_text, &ctx.paths, &opts) {
        Ok(report) => report,
        Err(e) => {
            if let Some(o) = &obtained {
                keys.undo(id, o, login, client);
            }
            return Err(e);
        }
    };
    say!("{}", ctx.out.label(name));
    print_report(ctx, &report, false);

    if let Some(o) = &obtained {
        if o.minted {
            ctx.out.ok(&format!(
                "made a key for {name}: {}",
                describe_child(&o.record)
            ));
            if let Some(old) = &o.replaced {
                let outcome = keys.revoke_or_remember(id, old, Some(login), Some(client));
                say_revoked(ctx, id, old, &outcome);
            }
        } else {
            ctx.out.note(&format!(
                "{name} keeps the key it has: {}",
                describe_child(&o.record)
            ));
        }
    }
    if args.use_login_key && needs_key {
        ctx.out.warn(&format!(
            "{name} now holds your login key itself. `kenari doctor` keeps flagging it; log in with the browser (`kenari login`) and run `kenari sync {id}`: sync gives it a key of its own and takes your login key out of it"
        ));
        // A key of its own from an earlier setup is not needed any more.
        if let Some(old) = keys.manifest()?.children.get(id).cloned() {
            let outcome = keys.revoke_or_remember(id, &old, Some(login), Some(client));
            say_revoked(ctx, id, &old, &outcome);
            keys.forget(id, &old.id)?;
        }
    }
    match plan.delivery() {
        KeyDelivery::Paste { into } => match &obtained {
            Some(o) => keys.show_or_take_back(id, name, &into, o, Some(login), Some(client))?,
            None => show_paste_key(name, &into, &key)?,
        },
        KeyDelivery::Env { variable } => {
            ctx.out.ok(&format!(
                "{name} reads its key from {variable}. To export it: eval \"$(kenari env --harness {id})\""
            ));
        }
        KeyDelivery::Literal => {
            let files = display_paths(
                plan.secret_copies.iter().map(|s| s.path.clone()),
                view.collapse,
                view.home,
            );
            ctx.out.note(&format!(
                "the key is stored in plain text at {}",
                files.join(", ")
            ));
        }
        KeyDelivery::None => {}
    }
    let _ = fingerprint(login);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn found(binary: Option<&str>) -> Detection {
        Detection {
            installed: true,
            binary: binary.map(PathBuf::from),
            ..Detection::default()
        }
    }

    fn group(id: &str, detection: &Detection, persist: bool) -> (Group, Option<String>) {
        let harness = kenari_harnesses::find(id).expect("a registered harness");
        group_of(harness, detection, persist)
    }

    // M4-4: one rule. A harness found without its program is configured in place when it
    // has a persistent target, and needs a manual step when it has neither a program to run
    // nor a target. It is never "run through kenari": there is no program to start.
    #[test]
    fn a_harness_found_without_its_program_is_configured_in_place_when_it_has_a_target() {
        for id in ["kilo", "goose"] {
            let harness = kenari_harnesses::find(id).unwrap();
            assert!(harness.can_launch() && harness.can_persist(), "{id}");
            for persist in [false, true] {
                let (g, note) = group(id, &found(None), persist);
                assert_eq!(g, Group::InPlace, "{id} persist={persist}");
                assert!(note.is_none(), "{id}: {note:?}");
            }
        }
    }

    #[test]
    fn a_harness_found_without_its_program_and_without_a_target_needs_a_manual_step() {
        // Aider launches only: no persistent target to configure.
        let aider = kenari_harnesses::find("aider").unwrap();
        assert!(aider.can_launch() && !aider.can_persist());
        for persist in [false, true] {
            let (g, note) = group("aider", &found(None), persist);
            assert_eq!(g, Group::Manual, "persist={persist}");
            assert!(
                note.as_deref()
                    .is_some_and(|n| n.contains("without a program")),
                "{note:?}"
            );
        }
    }

    #[test]
    fn a_harness_with_its_program_still_runs_through_kenari_and_says_when_it_has_no_target() {
        let (g, note) = group("aider", &found(Some("/usr/bin/aider")), false);
        assert_eq!(g, Group::RunThrough);
        assert!(note.is_none());
        let (g, note) = group("aider", &found(Some("/usr/bin/aider")), true);
        assert_eq!(g, Group::RunThrough);
        assert!(
            note.is_some_and(|n| n.contains("no persistent setup yet")),
            "persistent was asked for"
        );
        // And a CLI with a target is in place only when asked.
        assert_eq!(
            group("kilo", &found(Some("/usr/bin/kilo")), false).0,
            Group::RunThrough
        );
        assert_eq!(
            group("kilo", &found(Some("/usr/bin/kilo")), true).0,
            Group::InPlace
        );
    }

    #[test]
    fn a_target_with_no_program_to_launch_is_in_place_or_manual_by_the_same_rule() {
        // Zed: persistent only, found as an editor with no CLI.
        assert_eq!(group("zed", &found(None), false).0, Group::InPlace);
        // Aider is the other case, above. Nothing launchable and nothing persistent
        // (Cursor and friends) is manual whether or not a program was found.
        let guide_only = kenari_harnesses::all()
            .iter()
            .find(|h| !h.can_launch() && !h.can_persist());
        if let Some(h) = guide_only {
            assert_eq!(
                group_of(*h, &found(None), false).0,
                Group::Manual,
                "{}",
                h.meta().id
            );
        }
    }
}
