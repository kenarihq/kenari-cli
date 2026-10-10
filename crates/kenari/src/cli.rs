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
    /// Login state, gateway, catalog, config and detected harnesses.
    Status {
        /// Also probe the gateway (3 second limit).
        #[arg(long)]
        check: bool,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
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
    /// Print a shell completion script.
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// `kenari <harness> [args...]`: launch a harness.
    #[command(external_subcommand)]
    External(Vec<String>),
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
            | Some(Command::Harnesses { json }) => *json,
            Some(Command::Doctor(args)) => args.json,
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
    /// private tar.gz. FILE defaults to kenari-support-<UTC time>.tar.gz here. Nothing is
    /// uploaded.
    #[arg(
        long,
        value_name = "FILE",
        num_args = 0..=1,
        default_missing_value = "",
        conflicts_with_all = ["harness", "args"]
    )]
    pub bundle: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::*;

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
