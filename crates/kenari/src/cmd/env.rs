//! `kenari env`: exports that are safe to eval. The key is never printed.

use kenari_core::endpoint::KEY_ENV;
use kenari_core::Result;

use crate::cli::EnvShell;
use crate::ctx::{say, Ctx};

/// Variables we pass on when they are set: where the gateway is. Never a credential.
const PASS_THROUGH: [&str; 2] = ["KENARI_BASE_URL", "KENARI_ALLOW_HTTP"];

pub fn env(ctx: &Ctx, shell: Option<EnvShell>) -> Result<i32> {
    let shell = shell.unwrap_or_else(|| detect_shell(ctx.var("SHELL").as_deref()));
    let vars: Vec<(&str, String)> = PASS_THROUGH
        .iter()
        .filter_map(|name| ctx.var(name).map(|value| (*name, value)))
        .collect();
    say!("{}", render(shell, &vars));
    Ok(0)
}

fn detect_shell(shell_var: Option<&str>) -> EnvShell {
    if cfg!(windows) && shell_var.is_none() {
        return EnvShell::Pwsh;
    }
    match shell_var.and_then(|s| s.rsplit('/').next()) {
        Some("fish") => EnvShell::Fish,
        Some("pwsh") | Some("powershell") => EnvShell::Pwsh,
        _ => EnvShell::Sh,
    }
}

fn render(shell: EnvShell, vars: &[(&str, String)]) -> String {
    let mut lines = vec![
        "# kenari env prints no secrets, and never your key. Log in with: kenari login".to_string(),
        format!(
            "# Harnesses started with `kenari <harness>` get {KEY_ENV} for that run only; \
             per-harness exports come with the harness modules."
        ),
    ];
    for (name, value) in vars {
        lines.push(match shell {
            EnvShell::Sh => format!("export {name}={}", quote_sh(value)),
            EnvShell::Fish => format!("set -gx {name} {}", quote_fish(value)),
            EnvShell::Pwsh => format!("$env:{name} = {}", quote_pwsh(value)),
        });
    }
    lines.join("\n")
}

fn quote_sh(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn quote_fish(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn quote_pwsh(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_are_quoted_per_shell_and_never_mention_a_key_value() {
        let vars = vec![("KENARI_BASE_URL", "http://x'y".to_string())];
        assert!(render(EnvShell::Sh, &vars).contains("export KENARI_BASE_URL='http://x'\\''y'"));
        assert!(render(EnvShell::Fish, &vars).contains("set -gx KENARI_BASE_URL 'http://x\\'y'"));
        assert!(render(EnvShell::Pwsh, &vars).contains("$env:KENARI_BASE_URL = 'http://x''y'"));
        assert!(render(EnvShell::Sh, &[])
            .lines()
            .all(|l| l.starts_with('#')));
    }

    #[test]
    fn the_shell_is_detected_from_the_shell_variable() {
        assert_eq!(detect_shell(Some("/usr/bin/fish")), EnvShell::Fish);
        assert_eq!(detect_shell(Some("/bin/bash")), EnvShell::Sh);
        assert_eq!(detect_shell(Some("/usr/bin/pwsh")), EnvShell::Pwsh);
    }
}
