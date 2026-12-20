//! The command line, as clap sees it. DESIGN.md §7.

use clap::{Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use kenari_core::model::PresetName;

#[derive(Debug, Parser)]
#[command(
    name = "kenari",
    version,
    about = "Run and configure every coding agent on Kenari.",
    after_help = "Run `kenari <harness> [args...]` to launch a harness through Kenari. \
                  See `kenari harnesses` for what is supported."
)]
pub struct Cli {
    /// Print only what was asked for: no progress or informational lines.
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Never use color (also: NO_COLOR in the environment).
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Log in with the browser, or with an API key from a prompt or stdin.
    Login(LoginArgs),
    /// Remove the stored key from the keychain and the credentials file.
    Logout(LogoutArgs),
    /// Show the account behind the key: plan, balance and quota.
    Whoami {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Top up your Kenari balance with QRIS or crypto.
    Topup(TopupArgs),
    /// List Kenari plans, or buy one with QRIS or your balance.
    Plan(PlanArgs),
    /// List token packs, or buy one from your balance.
    Pack(PackArgs),
    /// Show the status of a payment, or wait until it finishes.
    Payment(PaymentArgs),
    /// Login state, gateway, catalog, config and detected harnesses.
    Status {
        /// Also probe the gateway (3 second limit).
        #[arg(long)]
        check: bool,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
        /// Print one line of quota and balance for a prompt or status bar. Empty on any error.
        #[arg(long, conflicts_with_all = ["check", "json"])]
        line: bool,
    },
    /// List the models Kenari serves, with context, capabilities and prices.
    Models {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
        /// Which models to list (default: the preset in your config, else agentic).
        #[arg(long, value_enum)]
        preset: Option<PresetArg>,
        /// Fetch the list from the gateway even when the cache is fresh.
        #[arg(long)]
        refresh: bool,
    },
    /// Print shell exports. Without --harness: never a key. With one: the export of that
    /// target's own key, for a target that reads it from a variable.
    Env {
        /// Output syntax (default: detected from your shell).
        #[arg(long, value_enum)]
        shell: Option<EnvShell>,
        /// A persistent target that reads its key from a variable (see `kenari setup`).
        #[arg(long)]
        harness: Option<String>,
    },
    /// Log in if needed, find what is installed, show what will change, then apply it.
    Setup(SetupArgs),
    /// Render the persistent setups again from the live catalog, and replace keys that were
    /// revoked or belong to an earlier login.
    Sync(SyncArgs),
    /// Undo persistent setups and revoke their keys.
    Remove(RemoveArgs),
    /// Check the login, the gateway, the setups, the shims and this machine.
    Doctor(DoctorArgs),
    /// Make a plain `opencode` go through kenari.
    #[command(subcommand)]
    Shim(ShimCommand),
    /// List the supported harnesses and whether each is installed.
    Harnesses {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Launch a harness through Kenari (same as `kenari <harness>`).
    Run(RunArgs),
    /// Run a harness with request logging (redacted) for support, or write a support bundle.
    Trace(TraceArgs),
    /// Choose which models a harness uses: slots for Claude Code, Codex and Grok Build, a default model for the rest.
    Configure(Box<ConfigureArgs>),
    /// Clear what `kenari configure` saved for a harness.
    Reset {
        /// A harness id. Without one, every configured harness is reset.
        harness: Option<String>,
    },
    /// Update kenari to the latest release.
    Update {
        /// Report the current and latest versions without changing anything.
        #[arg(long)]
        check: bool,
    },
    /// List the tools of kenari Connect, the MCP server: web search, documents, images,
    /// audio, video and the account.
    Tools {
        /// Only the tools whose name, title or description holds this text.
        query: Option<String>,
        /// Print the matching tool records, input schemas included, as JSON.
        #[arg(long)]
        json: bool,
        /// Fetch the list from the gateway even when the cache is fresh.
        #[arg(long)]
        refresh: bool,
    },
    /// Run one of kenari Connect's tools: `kenari tool <name> --help` shows its flags.
    #[command(
        disable_help_flag = true,
        after_help = "Exit codes: 0 ok, 1 error, 2 bad arguments or an unknown tool, 3 no key or a rejected one, 4 out of balance or over a spend cap."
    )]
    Tool(ToolArgs),
    /// Print a shell completion script.
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// `kenari <harness> [args...]`: launch a harness.
    #[command(external_subcommand)]
    External(Vec<String>),
}

/// `kenari topup <amount>` (QRIS), `kenari topup --crypto [--network <name>]` (the deposit
/// address) and `kenari topup <amount> --crypto --other-coin` (a crypto invoice). An amount
/// with `--crypto` alone is refused in [`parse`], since clap cannot say "conflicts unless".
#[derive(Debug, Args)]
pub struct TopupArgs {
    /// Amount in whole Rupiah, dots or commas allowed: 1,000 to 9,900,000, or up to 100,000,000 with --other-coin.
    #[arg(required_unless_present = "crypto")]
    pub amount: Option<String>,
    /// Pay with crypto: show your deposit address, or with --other-coin and an amount, make an invoice.
    #[arg(long)]
    pub crypto: bool,
    /// The deposit network, by name or chain, for example Base (default: the first one offered).
    #[arg(
        long,
        value_name = "NAME",
        requires = "crypto",
        conflicts_with = "other_coin"
    )]
    pub network: Option<String>,
    /// With --crypto and an amount: an invoice for coins the deposit address does not take.
    #[arg(long = "other-coin", requires_all = ["crypto", "amount"])]
    pub other_coin: bool,
    /// Print the invoice JSON and do not wait (with --crypto alone, the deposit panel).
    #[arg(long)]
    pub json: bool,
}

impl TopupArgs {
    /// The usage error of an amount given with `--crypto` but without `--other-coin`.
    fn usage_error(&self) -> Option<String> {
        (self.crypto && !self.other_coin && self.amount.is_some())
            .then(|| crate::i18n::t!("pay.crypto.amount_needs_other_coin"))
    }
}

#[derive(Debug, Args)]
pub struct PlanArgs {
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Option<PlanCommand>,
}

#[derive(Debug, Subcommand)]
pub enum PlanCommand {
    /// Buy or upgrade to a plan.
    Buy(PlanBuyArgs),
}

#[derive(Debug, Args)]
pub struct PlanBuyArgs {
    /// Plan id or name (case-insensitive).
    pub plan: String,
    /// Pay from your Kenari balance instead of QRIS.
    #[arg(long)]
    pub from_balance: bool,
    /// Print the invoice JSON and do not wait (QRIS only).
    #[arg(long, conflicts_with = "from_balance")]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct PackArgs {
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Option<PackCommand>,
}

#[derive(Debug, Subcommand)]
pub enum PackCommand {
    /// Buy a token pack from your Kenari balance.
    Buy(PackBuyArgs),
}

#[derive(Debug, Args)]
pub struct PackBuyArgs {
    /// Pack id or name (case-insensitive).
    pub pack: String,
    /// How many packs to buy at once (1 to 5).
    #[arg(
        long,
        default_value_t = 1,
        value_name = "N",
        value_parser = clap::value_parser!(u8).range(1..=5)
    )]
    pub count: u8,
}

#[derive(Debug, Args)]
pub struct PaymentArgs {
    /// Payment id from a top-up or plan purchase.
    pub id: String,
    /// Keep polling until the payment is paid, expired or failed.
    #[arg(long, conflicts_with = "json")]
    pub wait: bool,
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args, Default)]
pub struct SetupArgs {
    /// The harnesses to set up (default: every one that is installed).
    pub harnesses: Vec<String>,
    /// Install the persistent setup where one exists, instead of running through kenari.
    #[arg(long)]
    pub persist: bool,
    /// Never ask: agree to what the plan shows, plain-text key copies included.
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Show the plan and stop. Nothing is changed, minted or asked.
    #[arg(long = "plan")]
    pub plan: bool,
    /// Store your login key itself in the target instead of a per-tool key. Only for when
    /// no per-tool key can be made (a dashboard key, no connection).
    #[arg(long = "use-login-key")]
    pub use_login_key: bool,
}

/// `kenari tool <name> [flags...]`. The flags come from the tool's input schema, so clap
/// takes the words as they are and `cmd::tool` parses them against the tool.
#[derive(Debug, Args)]
pub struct ToolArgs {
    /// The tool, as `kenari tools` lists it (`web-search`, or `kenari_web_search`), then its flags.
    #[arg(
        required = true,
        value_name = "NAME",
        allow_hyphen_values = true,
        trailing_var_arg = true
    )]
    pub words: Vec<String>,
}

#[derive(Debug, Args)]
pub struct LogoutArgs {
    /// Drop the login key at once, even when per-tool keys are still waiting to be revoked
    /// with it. They are listed by label, to revoke from the dashboard (revoking the login
    /// key there revokes them too).
    #[arg(long = "forget-now")]
    pub forget_now: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// The setups to sync (default: all of them).
    pub harnesses: Vec<String>,
    /// Every setup kenari recorded.
    #[arg(long, conflicts_with = "harnesses")]
    pub all: bool,
    /// Show what would change and stop.
    #[arg(long = "plan")]
    pub plan: bool,
    /// Overwrite values you changed inside kenari's keys (a backup is kept).
    #[arg(long)]
    pub force: bool,
    /// Agree to a plain-text copy of the key for a setup that recorded no answer to that
    /// question. Never needed for a setup that did.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// The setups to undo.
    #[arg(required_unless_present = "all")]
    pub harnesses: Vec<String>,
    /// Every setup kenari recorded, shims included.
    #[arg(long, conflicts_with = "harnesses")]
    pub all: bool,
    /// Show what would change and stop.
    #[arg(long = "plan")]
    pub plan: bool,
    /// Delete or overwrite things you changed after kenari wrote them (a backup is kept).
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Limit the per-harness checks to this one.
    pub harness: Option<String>,
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
    /// Also send one tiny request per protocol, to a free model.
    #[arg(long)]
    pub probe: bool,
    /// Revoke the per-tool keys the server lists for this machine that kenari has no record
    /// of, after a confirmation that lists their labels. Needs a terminal.
    #[arg(long = "revoke-unrecorded", conflicts_with = "json")]
    pub revoke_unrecorded: bool,
}

#[derive(Debug, Subcommand)]
pub enum ShimCommand {
    /// Write `~/.kenari/bin/<program>` for each harness and show the line that puts it on PATH.
    Install {
        #[arg(required = true)]
        harnesses: Vec<String>,
    },
    /// Delete the shims.
    Remove {
        #[arg(required_unless_present = "all")]
        harnesses: Vec<String>,
        #[arg(long, conflicts_with = "harnesses")]
        all: bool,
    },
}

#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Read an API key from a hidden prompt, or from stdin when piped. A key given
    /// as a value here is rejected: it would land in shell history and `ps`.
    #[arg(
        long = "api-key",
        num_args = 0..=1,
        default_missing_value = "",
        value_name = "REJECTED"
    )]
    pub api_key: Option<String>,

    // Flags the Node CLI had and then removed. They stay parseable, hidden, so that
    // someone with an old script or an old doc is told what replaced them instead of
    // getting a bare "unexpected argument" on a machine with no browser.
    #[arg(long = "no-browser", hide = true)]
    pub no_browser: bool,
    #[arg(long, hide = true)]
    pub paste: bool,
    #[arg(long, hide = true)]
    pub stdin: bool,
}

impl Cli {
    /// Whether the command prints a JSON document. Those are for programs: every word in them,
    /// and in the error of a command that fails, is English whatever the language (D3).
    pub fn wants_json(&self) -> bool {
        match &self.command {
            Some(Command::Whoami { json })
            | Some(Command::Status { json, .. })
            | Some(Command::Models { json, .. })
            | Some(Command::Harnesses { json })
            | Some(Command::Tools { json, .. }) => *json,
            Some(Command::Doctor(args)) => args.json,
            Some(Command::Topup(args)) => args.json,
            Some(Command::Plan(args)) => {
                args.json || matches!(&args.command, Some(PlanCommand::Buy(buy)) if buy.json)
            }
            Some(Command::Pack(args)) => args.json,
            Some(Command::Payment(args)) => args.json,
            _ => false,
        }
    }
}

impl LoginArgs {
    /// The removed flag that was given, if any.
    pub fn removed_flag(&self) -> Option<&'static str> {
        [
            ("no-browser", self.no_browser),
            ("paste", self.paste),
            ("stdin", self.stdin),
        ]
        .into_iter()
        .find_map(|(name, given)| given.then_some(name))
    }
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The harness to launch, e.g. one listed by `kenari harnesses`.
    pub harness: String,
    /// Kenari model to use (default: your config).
    #[arg(long)]
    pub model: Option<String>,
    /// Kenari model for background tasks, or `none` for no small model.
    #[arg(long = "small-model")]
    pub small_model: Option<String>,
    /// Reasoning level to pin.
    #[arg(long)]
    pub effort: Option<String>,
    /// Log requests locally (redacted) for support.
    #[arg(long)]
    pub trace: bool,
    /// Show what would run, without running anything.
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// Arguments passed to the harness untouched (after `--`).
    #[arg(last = true)]
    pub args: Vec<String>,
}

/// `kenari trace <harness> [args...]` is `kenari run <harness> --trace -- args...`; with
/// `--bundle`, nothing is run and the newest trace goes into a support bundle (docs/m5-spec.md
/// D2).
#[derive(Debug, Args)]
pub struct TraceArgs {
    /// Write a support bundle instead of running a harness: the newest trace, `kenari doctor
    /// --json`, `kenari harnesses --json`, kenari's version and this OS, redacted again, as one
    /// private tar.gz. Name the file with `--out`. Nothing is uploaded.
    #[arg(long)]
    pub bundle: bool,
    /// The file of the bundle. Defaults to kenari-support-<UTC time>.tar.gz here. It is never
    /// replaced.
    #[arg(long, value_name = "FILE", requires = "bundle")]
    pub out: Option<String>,
    /// The harness to run, e.g. one listed by `kenari harnesses`.
    #[arg(required_unless_present = "bundle")]
    pub harness: Option<String>,
    /// Arguments passed to the harness untouched.
    #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
    pub args: Vec<String>,
}

/// `kenari configure [<harness>] [--yes --main V --opus V ...]` for the harnesses with
/// slots, `kenari configure <harness> [--model M --small-model M --effort L]` for the
/// others.
///
/// A slot's value is `native`, `inherit` or `picker` (where the harness has them) or
/// `kenari/<model-id>`. With `--yes` every slot of the tool is required; a slot pinned to
/// a Kenari model can take `--<slot>-effort <level>`.
#[derive(Debug, Args)]
pub struct ConfigureArgs {
    /// A harness id from `kenari harnesses`. Without one, ask which.
    pub harness: Option<String>,
    /// Never prompt: take every slot from its flag.
    #[arg(long)]
    pub yes: bool,
    /// The session's main model.
    #[arg(long, value_name = "VALUE")]
    pub main: Option<String>,
    /// The Kenari model of a harness that takes one (see `kenari harnesses`).
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// The Kenari model for background tasks, where the harness has one, or `none` for no small model even when [defaults] sets one.
    #[arg(long = "small-model", value_name = "MODEL")]
    pub small_model: Option<String>,
    /// Reasoning level to pin, where the harness takes one.
    #[arg(long, value_name = "LEVEL")]
    pub effort: Option<String>,
    /// Claude Code's opus slot.
    #[arg(long, value_name = "VALUE")]
    pub opus: Option<String>,
    /// Claude Code's sonnet slot.
    #[arg(long, value_name = "VALUE")]
    pub sonnet: Option<String>,
    /// Claude Code's haiku slot.
    #[arg(long, value_name = "VALUE")]
    pub haiku: Option<String>,
    /// Claude Code's fable slot.
    #[arg(long, value_name = "VALUE")]
    pub fable: Option<String>,
    /// Codex's /review model.
    #[arg(long, value_name = "VALUE")]
    pub review: Option<String>,
    /// The model for subagents.
    #[arg(long, value_name = "VALUE")]
    pub subagents: Option<String>,
    /// Reasoning level to pin on the main slot's Kenari model.
    #[arg(long = "main-effort", value_name = "LEVEL")]
    pub main_effort: Option<String>,
    #[arg(long = "opus-effort", value_name = "LEVEL")]
    pub opus_effort: Option<String>,
    #[arg(long = "sonnet-effort", value_name = "LEVEL")]
    pub sonnet_effort: Option<String>,
    #[arg(long = "haiku-effort", value_name = "LEVEL")]
    pub haiku_effort: Option<String>,
    #[arg(long = "fable-effort", value_name = "LEVEL")]
    pub fable_effort: Option<String>,
    #[arg(long = "review-effort", value_name = "LEVEL")]
    pub review_effort: Option<String>,
    #[arg(long = "subagents-effort", value_name = "LEVEL")]
    pub subagents_effort: Option<String>,
}

impl ConfigureArgs {
    /// Each slot name with the value and effort flags given for it.
    pub fn slot_flags(&self) -> Vec<(&'static str, Option<String>, Option<String>)> {
        vec![
            ("main", self.main.clone(), self.main_effort.clone()),
            ("opus", self.opus.clone(), self.opus_effort.clone()),
            ("sonnet", self.sonnet.clone(), self.sonnet_effort.clone()),
            ("haiku", self.haiku.clone(), self.haiku_effort.clone()),
            ("fable", self.fable.clone(), self.fable_effort.clone()),
            ("review", self.review.clone(), self.review_effort.clone()),
            (
                "subagents",
                self.subagents.clone(),
                self.subagents_effort.clone(),
            ),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PresetArg {
    Agentic,
    All,
    Free,
}

impl PresetArg {
    pub fn name(self) -> PresetName {
        match self {
            PresetArg::Agentic => PresetName::Agentic,
            PresetArg::All => PresetName::All,
            PresetArg::Free => PresetName::Free,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EnvShell {
    Sh,
    Fish,
    Pwsh,
}

/// Every subcommand name and alias, including clap's own `help`. Harness ids must
/// never collide with these: that is what makes `kenari <harness>` safe.
pub fn reserved_names() -> std::collections::BTreeSet<String> {
    use clap::CommandFactory;
    let mut cmd = Cli::command();
    cmd.build();
    cmd.get_subcommands()
        .flat_map(|sub| std::iter::once(sub.get_name()).chain(sub.get_all_aliases()))
        .map(str::to_string)
        .collect()
}

/// The command line as clap sees it, with its help in the language of the process.
pub fn command() -> clap::Command {
    use clap::CommandFactory;
    let command = Cli::command();
    if crate::i18n::lang() == crate::i18n::Lang::Id {
        localize(command, "kenari")
    } else {
        command
    }
}

/// `command` with the help of each command and flag taken from the catalog (the `help.*`
/// keys, named by [`help_items`]). The names, the shapes and the English `Usage:`, `Options:`
/// and `Print help` that clap prints itself are left alone.
fn localize(mut command: clap::Command, path: &str) -> clap::Command {
    let say = |key: String| crate::i18n::tr(&key, &[]);
    if command.get_about().is_some() {
        command = command.about(say(format!("help.cmd.{path}")));
    }
    if command.get_after_help().is_some() {
        command = command.after_help(say(format!("help.after.{path}")));
    }
    let flags: Vec<String> = command
        .get_arguments()
        .filter(|a| !a.is_hide_set() && a.get_help().is_some())
        .map(|a| a.get_id().to_string())
        .collect();
    for id in flags {
        let text = say(format!("help.arg.{path}.{id}"));
        command = command.mut_arg(id, |arg| arg.help(text));
    }
    let subcommands: Vec<String> = command
        .get_subcommands()
        .filter(|s| !s.is_hide_set())
        .map(|s| s.get_name().to_string())
        .collect();
    for name in subcommands {
        let below = format!("{path}_{name}");
        command = command.mut_subcommand(name, |sub| localize(sub, &below));
    }
    command
}

/// Parse `argv` as `Parser::try_parse` does, over [`command`].
pub fn parse() -> Result<Cli, clap::Error> {
    parse_from(std::env::args_os())
}

/// [`parse`] over the given words, the first being the program name.
pub fn parse_from<I, T>(words: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    use clap::FromArgMatches;
    let mut matches = command().try_get_matches_from(words)?;
    let cli = Cli::from_arg_matches_mut(&mut matches).map_err(|e| e.format(&mut command()))?;
    if let Some(Command::Topup(args)) = &cli.command {
        if let Some(why) = args.usage_error() {
            // Built, so the usage line is `kenari topup ...`.
            let mut command = command();
            command.build();
            let kind = clap::error::ErrorKind::ArgumentConflict;
            return Err(match command.find_subcommand_mut("topup") {
                Some(topup) => topup.error(kind, why),
                None => command.error(kind, why),
            });
        }
    }
    Ok(cli)
}

/// Every command and flag a person can read the help of, with the key its help has in the
/// catalog and the English text clap has for it: `(key, english)`. Hidden flags and the `help`
/// and `version` clap adds itself are not in it.
#[cfg(test)]
pub fn help_items() -> Vec<(String, String)> {
    use clap::CommandFactory;
    fn walk(cmd: &clap::Command, path: &str, items: &mut Vec<(String, String)>) {
        if let Some(about) = cmd.get_about() {
            items.push((format!("help.cmd.{path}"), about.to_string()));
        }
        if let Some(after) = cmd.get_after_help() {
            items.push((format!("help.after.{path}"), after.to_string()));
        }
        for arg in cmd.get_arguments().filter(|a| !a.is_hide_set()) {
            if let Some(help) = arg.get_help() {
                items.push((
                    format!("help.arg.{path}.{}", arg.get_id()),
                    help.to_string(),
                ));
            }
        }
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            walk(sub, &format!("{path}_{}", sub.get_name()), items);
        }
    }
    let mut items = Vec::new();
    walk(&Cli::command(), "kenari", &mut items);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    // The English help the catalog holds is the help clap prints, word for word: a doc comment
    // that changes is a catalog entry that has to change with it.
    #[test]
    fn the_help_catalog_says_what_clap_says_in_english_and_has_a_translation() {
        let items = help_items();
        assert!(items.len() > 60, "{} items", items.len());
        let (en, id) = (
            crate::i18n::catalog_for_tests(crate::i18n::Lang::En),
            crate::i18n::catalog_for_tests(crate::i18n::Lang::Id),
        );
        let mut wrong = Vec::new();
        for (key, english) in &items {
            match en.get(key) {
                Some(text) if text == english => {}
                Some(text) => wrong.push(format!("{key}: catalog `{text}`, clap `{english}`")),
                None => wrong.push(format!("{key}: not in the English catalog")),
            }
            if !id.contains_key(key) {
                wrong.push(format!("{key}: not in the Indonesian catalog"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    #[test]
    fn every_help_key_of_the_catalog_is_a_command_or_flag_that_exists() {
        let keys: std::collections::BTreeSet<String> =
            help_items().into_iter().map(|(key, _)| key).collect();
        let en = crate::i18n::catalog_for_tests(crate::i18n::Lang::En);
        let left_over: Vec<&String> = en
            .keys()
            .filter(|k| k.starts_with("help.") && !keys.contains(*k))
            .collect();
        assert!(left_over.is_empty(), "help keys of nothing: {left_over:?}");
    }

    #[test]
    fn the_indonesian_command_is_the_same_command_with_other_words() {
        use clap::CommandFactory;
        let english = Cli::command();
        let indonesian = crate::i18n::with_lang(crate::i18n::Lang::Id, command);
        indonesian.clone().debug_assert();
        let names = |c: &clap::Command| -> Vec<String> {
            c.get_subcommands()
                .map(|s| s.get_name().to_string())
                .collect()
        };
        assert_eq!(names(&english), names(&indonesian));
        let setup = |c: &clap::Command| {
            c.find_subcommand("setup")
                .unwrap()
                .get_about()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            setup(&english),
            "Log in if needed, find what is installed, show what will change, then apply it"
        );
        assert_eq!(
            setup(&indonesian),
            "Login jika perlu, cari yang terpasang, tampilkan yang akan berubah, lalu terapkan"
        );
        // Flags keep their names and their shape.
        let flags = |c: &clap::Command| -> Vec<String> {
            c.find_subcommand("setup")
                .unwrap()
                .get_arguments()
                .map(|a| {
                    format!(
                        "{:?}{:?}{}",
                        a.get_long(),
                        a.get_short(),
                        a.is_required_set()
                    )
                })
                .collect()
        };
        assert_eq!(flags(&english), flags(&indonesian));
    }

    #[test]
    fn topup_flags_take_an_amount_only_where_it_means_something() {
        use clap::error::ErrorKind;
        let parse = |words: &[&str]| {
            crate::i18n::with_lang(crate::i18n::Lang::En, || {
                parse_from(std::iter::once("kenari").chain(words.iter().copied()))
            })
        };
        let topup = |words: &[&str]| match parse(words).unwrap().command {
            Some(Command::Topup(args)) => args,
            other => panic!("{other:?}"),
        };
        let plain = topup(&["topup", "50000"]);
        assert_eq!(plain.amount.as_deref(), Some("50000"));
        assert!(!plain.crypto);
        let deposit = topup(&["topup", "--crypto", "--network", "polygon"]);
        assert!(deposit.crypto && deposit.amount.is_none());
        assert_eq!(deposit.network.as_deref(), Some("polygon"));
        let invoice = topup(&["topup", "50000", "--crypto", "--other-coin"]);
        assert!(invoice.crypto && invoice.other_coin);

        for (words, kind) in [
            (&["topup"][..], ErrorKind::MissingRequiredArgument),
            (
                &["topup", "50000", "--crypto"][..],
                ErrorKind::ArgumentConflict,
            ),
            (
                &["topup", "50000", "--other-coin"][..],
                ErrorKind::MissingRequiredArgument,
            ),
            (
                &["topup", "--crypto", "--other-coin"][..],
                ErrorKind::MissingRequiredArgument,
            ),
            (
                &["topup", "--network", "base"][..],
                ErrorKind::MissingRequiredArgument,
            ),
            (
                &[
                    "topup",
                    "50000",
                    "--crypto",
                    "--other-coin",
                    "--network",
                    "base",
                ][..],
                ErrorKind::ArgumentConflict,
            ),
        ] {
            let err = parse(words).unwrap_err();
            assert_eq!(err.kind(), kind, "{words:?}: {err}");
            assert_eq!(err.exit_code(), 2, "{words:?}");
        }
        let err = parse(&["topup", "50000", "--crypto"])
            .unwrap_err()
            .to_string();
        assert!(err.contains("--other-coin"), "{err}");
        assert!(err.contains("Usage: kenari topup"), "{err}");
    }

    #[test]
    fn pack_buy_count_defaults_to_one_and_accepts_one_to_five() {
        let parse = |words: &[&str]| {
            crate::i18n::with_lang(crate::i18n::Lang::En, || {
                parse_from(std::iter::once("kenari").chain(words.iter().copied()))
            })
        };
        let count = |words: &[&str]| match parse(words).unwrap().command {
            Some(Command::Pack(PackArgs {
                command: Some(PackCommand::Buy(buy)),
                ..
            })) => buy.count,
            other => panic!("{other:?}"),
        };
        assert_eq!(count(&["pack", "buy", "pack-1"]), 1);
        assert_eq!(count(&["pack", "buy", "pack-1", "--count", "1"]), 1);
        assert_eq!(count(&["pack", "buy", "pack-1", "--count", "3"]), 3);
        assert_eq!(count(&["pack", "buy", "pack-1", "--count", "5"]), 5);
        for bad in ["0", "6", "-1", "abc"] {
            let err = parse(&["pack", "buy", "pack-1", "--count", bad]).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{bad}: {err}");
        }
    }

    #[test]
    fn the_clap_definition_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn no_harness_id_or_alias_is_a_subcommand_name_or_alias() {
        let reserved = reserved_names();
        // The names we know must be there, so an empty set cannot pass this vacuously.
        for name in ["login", "run", "status", "help", "harnesses"] {
            assert!(reserved.contains(name), "{name} missing from {reserved:?}");
        }
        for harness in kenari_harnesses::all() {
            let meta = harness.meta();
            for name in std::iter::once(&meta.id).chain(meta.aliases.iter()) {
                assert!(
                    !reserved.contains(*name),
                    "harness id or alias `{name}` collides with a subcommand"
                );
            }
        }
    }
}
