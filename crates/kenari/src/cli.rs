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
    Logout,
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
    /// Print shell exports that are safe to eval (never the key).
    Env {
        /// Output syntax (default: detected from your shell).
        #[arg(long, value_enum)]
        shell: Option<EnvShell>,
    },
    /// List the supported harnesses and whether each is installed.
    Harnesses {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Launch a harness through Kenari (same as `kenari <harness>`).
    Run(RunArgs),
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
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The harness to launch, e.g. one listed by `kenari harnesses`.
    pub harness: String,
    /// Kenari model to use (default: your config).
    #[arg(long)]
    pub model: Option<String>,
    /// Kenari model for background tasks.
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
