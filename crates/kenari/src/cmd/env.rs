//! `kenari env`: exports that are safe to eval. Without `--harness` the key is never
//! printed. With one, for a target that reads its key from a variable (docs/m4-spec.md D4),
//! the export of that target's own child key, and nothing else.

use std::io::Write;

use kenari_core::{Error, Result};
use kenari_exec::manifest::Manifest;
use kenari_plan::KeyPlacement;

use crate::cli::EnvShell;
use crate::cmd::persist::{placement_name, Keys};
use crate::cmd::run::{refuse_unsupported, unknown_harness};
use crate::ctx::{say, Ctx};

/// Variables we pass on when they are set: where the gateway is. Never a credential.
const PASS_THROUGH: [&str; 2] = ["KENARI_BASE_URL", "KENARI_ALLOW_HTTP"];

pub fn env(ctx: &Ctx, shell: Option<EnvShell>, harness: Option<&str>) -> Result<i32> {
    let shell = shell.unwrap_or_else(|| detect_shell(ctx.var("SHELL").as_deref()));
    if let Some(name) = harness {
        return harness_env(ctx, shell, name);
    }
    let vars: Vec<(&str, String)> = PASS_THROUGH
        .iter()
        .filter_map(|name| ctx.var(name).map(|value| (*name, value)))
        .collect();
    say!("{}", render(shell, &vars));
    Ok(0)
}

/// `kenari env --harness h`. A harness kenari can launch is refused: a shell export would
/// hand the tool a real key, which a launch never does (R90). A target that reads a variable
/// gets the export of its own key, which `kenari setup` made and the person agreed to then.
fn harness_env(ctx: &Ctx, shell: EnvShell, name: &str) -> Result<i32> {
    let harness = kenari_harnesses::find(name).ok_or_else(|| unknown_harness(name))?;
    refuse_unsupported(harness)?;
    let meta = harness.meta();
    if harness.can_launch() {
        return Err(Error::msg(format!(
            "{name} runs through kenari, and a shell export would hand it a real Kenari key, which kenari never does for a tool it starts: `kenari {id}` gives it a stand-in for that run only. To make a plain `{id}` go through kenari, run: kenari shim install {id}",
            name = meta.name,
            id = meta.id
        )));
    }
    let Some(variable) = harness.key_placements().iter().find_map(|p| match p {
        KeyPlacement::Env(variable) => Some(*variable),
        _ => None,
    }) else {
        return Err(Error::msg(format!(
            "{} does not read its key from a variable, so there is nothing to export. `kenari setup {}` puts it where {} looks",
            meta.name, meta.id, meta.name
        )));
    };
    let manifest = Manifest::read(&ctx.paths)?;
    let recorded = manifest
        .harnesses
        .get(meta.id)
        .and_then(|r| r.placement.as_deref())
        .is_some_and(|p| p == placement_name(KeyPlacement::Env(variable)));
    if !recorded {
        return Err(Error::msg(format!(
            "{} is not set up to read its key from {variable}. Run: kenari setup {}",
            meta.name, meta.id
        )));
    }
    let keys = Keys::new(ctx);
    let store = manifest.children.get(meta.id).and_then(|r| r.store);
    let Some((key, _)) = keys.secrets.get(meta.id, store)? else {
        return Err(Error::msg(format!(
            "kenari no longer has the key of {}. Run: kenari sync {}",
            meta.name, meta.id
        )));
    };
    // Raw on purpose: this is the one command whose output is a key. `say!` would mask it.
    let line = render_export(shell, variable, key.expose());
    let mut out = std::io::stdout();
    let _ = writeln!(
        out,
        "# The key of {}, made for it alone: `kenari remove {}` revokes it.",
        meta.name, meta.id
    );
    let _ = writeln!(out, "{line}");
    Ok(0)
}

fn render_export(shell: EnvShell, name: &str, value: &str) -> String {
    match shell {
        EnvShell::Sh => format!("export {name}={}", quote_sh(value)),
        EnvShell::Fish => format!("set -gx {name} {}", quote_fish(value)),
        EnvShell::Pwsh => format!("$env:{name} = {}", quote_pwsh(value)),
    }
}

pub(crate) fn detect_shell(shell_var: Option<&str>) -> EnvShell {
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
