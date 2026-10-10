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
use crate::i18n::t;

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
        return Err(Error::msg(t!(
            "env.runs_through_kenari",
            name = meta.name,
            id = meta.id
        )));
    }
    let Some(variable) = harness.key_placements().iter().find_map(|p| match p {
        KeyPlacement::Env(variable) => Some(*variable),
        _ => None,
    }) else {
        return Err(Error::msg(t!(
            "env.no_variable",
            name = meta.name,
            id = meta.id
        )));
    };
    let manifest = Manifest::read(&ctx.paths)?;
    let recorded = manifest
        .harnesses
        .get(meta.id)
        .and_then(|r| r.placement.as_deref())
        .is_some_and(|p| p == placement_name(KeyPlacement::Env(variable)));
    if !recorded {
        return Err(Error::msg(t!(
            "env.not_set_up",
            name = meta.name,
            variable = variable,
            id = meta.id
        )));
    }
    let keys = Keys::new(ctx);
    let store = manifest.children.get(meta.id).and_then(|r| r.store);
    let Some((key, _)) = keys.secrets.get(meta.id, store)? else {
        return Err(Error::msg(t!(
            "env.key_gone",
            name = meta.name,
            id = meta.id
        )));
    };
    // Raw on purpose: this is the one command whose output is a key. `say!` would mask it.
    let line = render_export(shell, variable, key.expose());
    let mut out = std::io::stdout();
    let _ = writeln!(
        out,
        "{}",
        t!("env.key_comment", name = meta.name, id = meta.id)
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
        t!("env.comment.no_secrets"),
        // R100. A tool started by `kenari <harness>` is never given the key: it holds a
        // stand-in for that run, and kenari's own router adds the key when it forwards.
        t!("env.comment.stand_in"),
        t!("env.comment.by_hand"),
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
