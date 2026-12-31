//! Official one-line install commands for supported CLI harnesses, keyed by harness id and
//! OS family. Pure data, no I/O (as everywhere in `kenari-harnesses`).
//!
//! Only harnesses with an official one-line install command are listed. Editor extensions,
//! desktop apps, and harnesses without a single official one-liner are left out so callers
//! fall back to the harness's homepage URL.

use kenari_core::paths::Os;

/// One official command a user runs to install a harness CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallCommand {
    /// Run `program` directly with `args` (no shell).
    Exec {
        program: &'static str,
        args: &'static [&'static str],
    },
    /// Run a POSIX shell one-liner (`sh -c`).
    Shell(&'static str),
    /// Run a PowerShell one-liner (`powershell -NoProfile -Command`).
    PowerShell(&'static str),
}

impl InstallCommand {
    /// The command as shown to the user and executed on approval.
    pub fn display(&self) -> String {
        match self {
            InstallCommand::Exec { program, args } => {
                if args.is_empty() {
                    (*program).to_string()
                } else {
                    format!("{program} {}", args.join(" "))
                }
            }
            InstallCommand::Shell(script) | InstallCommand::PowerShell(script) => {
                (*script).to_string()
            }
        }
    }
}

struct Entry {
    id: &'static str,
    unix: Option<InstallCommand>,
    windows: Option<InstallCommand>,
}

macro_rules! npm {
    ($pkg:literal) => {
        InstallCommand::Exec {
            program: "npm",
            args: &["install", "-g", $pkg],
        }
    };
}

const fn all_os(id: &'static str, cmd: InstallCommand) -> Entry {
    Entry {
        id,
        unix: Some(cmd),
        windows: Some(cmd),
    }
}

const fn unix_only(id: &'static str, script: &'static str) -> Entry {
    Entry {
        id,
        unix: Some(InstallCommand::Shell(script)),
        windows: None,
    }
}

const fn per_os(id: &'static str, unix_script: &'static str, win_script: &'static str) -> Entry {
    Entry {
        id,
        unix: Some(InstallCommand::Shell(unix_script)),
        windows: Some(InstallCommand::PowerShell(win_script)),
    }
}

/// Official one-line install commands per harness and OS family.
/// Package names and installer URLs follow each project's own docs and `xtask/src/canary/recipe.rs`.
const TABLE: &[Entry] = &[
    all_os("claude", npm!("@anthropic-ai/claude-code")),
    all_os("codex", npm!("@openai/codex")),
    unix_only(
        "grok",
        "curl --proto '=https' --tlsv1.2 -fsSL https://x.ai/cli/install.sh | bash",
    ),
    all_os("opencode", npm!("opencode-ai")),
    all_os("kilo", npm!("@kilocode/cli")),
    all_os("crush", npm!("@charmland/crush")),
    all_os("kimi", npm!("@moonshot-ai/kimi-code")),
    all_os("pi", npm!("@earendil-works/pi-coding-agent")),
    all_os(
        "vibe",
        InstallCommand::Exec {
            program: "uv",
            args: &["tool", "install", "mistral-vibe"],
        },
    ),
    per_os(
        "droid",
        "curl --proto '=https' --tlsv1.2 -fsSL https://app.factory.ai/cli | sh",
        "irm https://app.factory.ai/cli/windows | iex",
    ),
    all_os("qwen", npm!("@qwen-code/qwen-code")),
    per_os(
        "goose",
        "curl --proto '=https' --tlsv1.2 -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
        "irm https://github.com/aaif-goose/goose/releases/download/stable/download_cli.ps1 | iex",
    ),
    all_os(
        "aider",
        InstallCommand::Exec {
            program: "uv",
            args: &["tool", "install", "--python", "3.12", "aider-chat"],
        },
    ),
    all_os("cline", npm!("cline")),
    all_os("copilot-cli", npm!("@github/copilot")),
    all_os("dsh", npm!("@deepseek-ai/dsh")),
];

/// The official one-line install command for `id` on `os`, or `None` when none exists.
pub fn install_command(id: &str, os: Os) -> Option<InstallCommand> {
    let entry = TABLE.iter().find(|e| e.id == id)?;
    match os {
        Os::Linux | Os::MacOs => entry.unix,
        Os::Windows => entry.windows,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kenari_plan::{Kind, Tier};

    use super::*;

    #[test]
    fn every_entry_names_a_unique_supported_cli_or_daemon_harness() {
        let mut seen = BTreeSet::new();
        for entry in TABLE {
            assert!(
                seen.insert(entry.id),
                "duplicate install entry {}",
                entry.id
            );
            let h = crate::find(entry.id)
                .unwrap_or_else(|| panic!("unknown harness in install table: {}", entry.id));
            let meta = h.meta();
            assert_eq!(meta.id, entry.id, "table must use canonical id");
            assert_ne!(
                meta.tier,
                Tier::Unsupported,
                "unsupported harness in install table: {}",
                entry.id
            );
            assert!(
                matches!(meta.kind, Kind::Cli | Kind::Daemon),
                "non-CLI harness in install table: {} ({:?})",
                entry.id,
                meta.kind
            );
            assert!(
                entry.unix.is_some() || entry.windows.is_some(),
                "{} has no install command on any OS",
                entry.id
            );
            for os in [Os::Linux, Os::MacOs, Os::Windows] {
                if let Some(cmd) = install_command(entry.id, os) {
                    assert!(!cmd.display().trim().is_empty(), "{} on {os:?}", entry.id);
                }
            }
        }
    }

    #[test]
    fn editor_extensions_and_desktop_apps_have_no_install_command() {
        for h in crate::all() {
            let meta = h.meta();
            if matches!(meta.kind, Kind::Extension | Kind::App) {
                for os in [Os::Linux, Os::MacOs, Os::Windows] {
                    assert_eq!(
                        install_command(meta.id, os),
                        None,
                        "{} ({:?}) should not have an install command",
                        meta.id,
                        meta.kind
                    );
                }
            }
        }
    }

    #[test]
    fn unix_downloads_use_https() {
        for id in ["grok", "droid", "goose"] {
            let command = install_command(id, Os::Linux).unwrap().display();
            assert!(command.starts_with("curl --proto '=https' --tlsv1.2 "));
        }
    }

    #[test]
    fn codex_and_os_specific_commands_render_cleanly() {
        assert_eq!(
            install_command("codex", Os::Linux).unwrap().display(),
            "npm install -g @openai/codex"
        );
        assert_eq!(
            install_command("droid", Os::MacOs).unwrap().display(),
            "curl --proto '=https' --tlsv1.2 -fsSL https://app.factory.ai/cli | sh"
        );
        assert_eq!(
            install_command("droid", Os::Windows).unwrap().display(),
            "irm https://app.factory.ai/cli/windows | iex"
        );
        assert_eq!(install_command("grok", Os::Windows), None);
        assert_eq!(install_command("omp", Os::Linux), None);
    }
}
