//! `kenari env`: exports that are safe to eval. The key is never printed.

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
        // R100. A tool started by `kenari <harness>` is never given the key: it holds a
        // stand-in for that run, and kenari's own router adds the key when it forwards.
        "# Tools started with `kenari <harness>` are never given your key: each holds a \
         stand-in credential for that run only and talks to a router that kenari runs on \
         this machine, which adds the key when it forwards."
            .to_string(),
        "# A tool you start by hand needs a key of its own, one per tool; per-harness \
         exports come with the harness modules."
            .to_string(),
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

    // R100 (Astra F7): after R90 a tool started by kenari is never given the key. The text
    // says what it holds instead, and does not promise a variable that no longer exists.
    #[test]
    fn the_comment_describes_the_stand_in_and_the_router_not_a_key_variable() {
        let text = render(EnvShell::Sh, &[]);
        assert!(text.contains("stand-in"), "{text}");
        assert!(text.contains("router"), "{text}");
        assert!(!text.contains("KENARI_API_KEY"), "{text}");
        assert!(!text.contains("get KENARI"), "{text}");
        assert!(text.lines().all(|l| l.starts_with('#')), "{text}");
        assert!(!text.contains("kn-"), "{text}");
    }

    #[test]
    fn the_shell_is_detected_from_the_shell_variable() {
        assert_eq!(detect_shell(Some("/usr/bin/fish")), EnvShell::Fish);
        assert_eq!(detect_shell(Some("/bin/bash")), EnvShell::Sh);
        assert_eq!(detect_shell(Some("/usr/bin/pwsh")), EnvShell::Pwsh);
    }
}
