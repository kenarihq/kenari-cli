//! `kenari`. Command surface: DESIGN.md §7.
//!
//! Exit codes: 0 ok, 1 error (`error: <message>` on stderr), 2 usage error (clap). `kenari
//! tool` adds 3 (no key, or a rejected one) and 4 (out of balance, or over a spend cap).

mod cli;
mod cmd;
mod ctx;
mod fmt;
mod i18n;
mod migrate;
mod prompt;

use kenari_core::redact::redact;
use kenari_core::Result;

use crate::cli::{Cli, Command};
use crate::ctx::{sayerr, Ctx, Out};

fn main() {
    let cli = match cli::parse() {
        Ok(cli) => cli,
        // Help and version exit 0, a usage error exits 2.
        Err(e) => e.exit(),
    };
    if cli.wants_json() {
        i18n::force_english();
    }
    let out = Out::new(cli.quiet, cli.no_color);
    let code = match run(cli, out) {
        Ok(code) => code,
        Err(e) => {
            // `Error`'s Display already redacts; this is the last line of defence for any
            // text that reached it some other way.
            sayerr!("{} {}", out.error_label(), redact(&i18n::error_text(&e)));
            1
        }
    };
    std::process::exit(code);
}

fn run(cli: Cli, out: Out) -> Result<i32> {
    // Completions need nothing from the machine, so they work with no HOME and never
    // trigger a migration.
    if let Some(Command::Completions { shell }) = &cli.command {
        let mut command = cli::command();
        clap_complete::generate(*shell, &mut command, "kenari", &mut std::io::stdout());
        return Ok(0);
    }

    // A prompt or status bar runs this on every redraw, so it comes before everything that can
    // fail or wait: no migration, no pending revoke, and an unreadable home or a bad
    // KENARI_BASE_URL is an empty line like any other trouble.
    if let Some(Command::Status { line: true, .. }) = &cli.command {
        let text = Ctx::load(out)
            .ok()
            .and_then(|ctx| cmd::statusline::line(&ctx))
            .unwrap_or_default();
        ctx::say!("{text}");
        return Ok(0);
    }

    let ctx = Ctx::load(out)?;
    migrate::run(&ctx);
    // What an earlier command could not finish (a revoke it could not make, a key it could
    // not delete) is tried again by the commands that may use the network, and by no launch
    // and no shim: those must not wait on a connection (M4-30). `login` and `logout` do it
    // themselves, at the point where the right key is in hand.
    if matches!(
        cli.command,
        None | Some(Command::Setup(_))
            | Some(Command::Sync(_))
            | Some(Command::Remove(_))
            | Some(Command::Doctor(_))
            | Some(Command::Status { .. })
    ) {
        cmd::persist::retry_pending_revokes(&ctx);
    }

    match cli.command {
        None => cmd::status::bare(&ctx),
        Some(Command::Login(args)) => cmd::account::login(&ctx, &args),
        Some(Command::Logout(args)) => cmd::account::logout(&ctx, &args),
        Some(Command::Whoami { json }) => cmd::account::whoami(&ctx, json),
        Some(Command::Topup(args)) => cmd::pay::topup(&ctx, &args),
        Some(Command::Plan(args)) => cmd::pay::plan(&ctx, &args),
        Some(Command::Pack(args)) => cmd::pay::pack(&ctx, &args),
        Some(Command::Payment(args)) => cmd::pay::payment(&ctx, &args),
        Some(Command::Status { check, json, .. }) => cmd::status::status(&ctx, check, json),
        Some(Command::Models {
            json,
            preset,
            refresh,
        }) => cmd::models::models(&ctx, json, preset, refresh),
        Some(Command::Env { shell, harness }) => cmd::env::env(&ctx, shell, harness.as_deref()),
        Some(Command::Setup(args)) => cmd::setup::setup(&ctx, &args),
        Some(Command::Sync(args)) => cmd::sync::sync(&ctx, &args),
        Some(Command::Remove(args)) => cmd::remove::remove(&ctx, &args),
        Some(Command::Doctor(args)) => cmd::doctor::doctor(&ctx, &args),
        Some(Command::Shim(command)) => cmd::shim::shim(&ctx, &command),
        Some(Command::Harnesses { json }) => cmd::harnesses::harnesses(&ctx, json),
        Some(Command::Run(args)) => cmd::run::run(&ctx, &args),
        Some(Command::Trace(args)) => cmd::trace::trace(&ctx, &args),
        Some(Command::Configure(args)) => cmd::configure::configure(&ctx, &args),
        Some(Command::Reset { harness }) => cmd::configure::reset(&ctx, harness.as_deref()),
        Some(Command::Update { check }) => cmd::update::update(&ctx, check),
        Some(Command::Tools {
            query,
            json,
            refresh,
        }) => cmd::tool::tools(&ctx, query.as_deref(), json, refresh),
        Some(Command::Tool(args)) => cmd::tool::tool(&ctx, &args.words),
        Some(Command::External(words)) => cmd::run::shorthand(&ctx, &words),
        Some(Command::Completions { .. }) => unreachable!("handled above"),
    }
}
