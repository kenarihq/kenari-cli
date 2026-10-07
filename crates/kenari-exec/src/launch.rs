//! Launching a harness from a [`LaunchPlan`] (strategies Env, Flags, Overlay,
//! ShadowHome; DESIGN.md §5). Ported from `supervisor.js` of the v2 Node CLI, minus
//! the router, which arrives in M2.
//!
//! Everything a launch creates lives in one per-process directory,
//! `<runtime>/<pid>-<random>` (mode 0700, see `rundir`), and is removed again on every
//! path out: normal exit, spawn failure, error, panic. The one exception is a session
//! file that could not be written back to the user's home: that is copied to
//! `<state>/recovery/<id>/` first, which no sweep ever touches (R10). A process killed
//! outright cannot clean up after itself, so the next launch sweeps directories whose
//! owner is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use kenari_core::credentials::ApiKey;
use kenari_core::fsx::{self, Mode};
use kenari_core::paths::{Os, Paths};
use kenari_core::{Error, Result};
use kenari_plan::{Arg, EnvValue, LaunchPlan, NoticeLevel, Part, TempId, KEY_PLACEHOLDER};

use crate::probe::{host_os, own_exclusions, process_env, resolve_program, Env};
use crate::shadow::Shadow;
use crate::store::file_err;

mod forward;
mod rundir;

use forward::{exit_code, Forwarding};
pub use forward::{forwarded_signals, ForwardedSignal};
pub use rundir::sweep_stale;
use rundir::RunDir;

const SHADOW_DIR: &str = "home";

/// Run the plan's harness to completion and return its exit code. `key` is required
/// when the plan uses the Kenari key (`EnvValue::Key` or the key placeholder in a
/// file). Notices and warnings go to stderr, before the harness takes the terminal.
pub fn launch(plan: &LaunchPlan, key: Option<&ApiKey>, paths: &Paths) -> Result<i32> {
    let env = process_env();
    let exclude = own_exclusions(&[paths.legacy_home.join("bin")]);
    let recovery = paths.state.join("recovery");
    let host = Host {
        env: &env,
        os: host_os(),
        runtime: &paths.runtime,
        recovery: &recovery,
        exclude: &exclude,
    };
    launch_with(plan, key.map(ApiKey::expose), &host, &mut io::stderr())
}

/// Everything a launch reads from the machine, injected so tests do not touch the
/// real environment.
pub(crate) struct Host<'a> {
    pub env: &'a Env,
    pub os: Os,
    pub runtime: &'a Path,
    /// Where session files that could not be written back are kept.
    pub recovery: &'a Path,
    pub exclude: &'a [PathBuf],
}

pub(crate) fn launch_with(
    plan: &LaunchPlan,
    key: Option<&str>,
    host: &Host<'_>,
    diag: &mut dyn Write,
) -> Result<i32> {
    reject_router(plan)?;
    if key.is_none() && plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key) {
        return Err(Error::LoginRequired);
    }
    let temp_names = temp_names(plan)?;
    let program = resolve_program(&plan.program, host.env, host.os, host.exclude)?;

    let _ = sweep_stale(host.runtime);
    let run = RunDir::create(host.runtime)?;

    let mut temp_paths: BTreeMap<&'static str, PathBuf> = BTreeMap::new();
    for file in &plan.temp_files {
        let path = run.path().join(&temp_names[file.id.0]);
        let text = substitute_key(&file.contents, key)?;
        fsx::write_atomic(&path, text.as_bytes(), Mode::Private)?;
        temp_paths.insert(file.id.0, path);
    }
    let shadow = match &plan.shadow_home {
        Some(spec) => Some(Shadow::build_with_key(
            spec,
            &run.path().join(SHADOW_DIR),
            key,
        )?),
        None => None,
    };
    let resolver = Resolver {
        temp_paths: &temp_paths,
        shadow: shadow.as_ref().map(Shadow::path),
    };

    let mut args: Vec<OsString> = Vec::with_capacity(plan.args.len());
    for arg in &plan.args {
        args.push(match arg {
            Arg::Lit(s) => OsString::from(s),
            Arg::TempPath(id) => resolver.temp(*id)?.into(),
            Arg::ShadowHome => resolver.shadow()?.into(),
            Arg::Concat(parts) => resolver.concat(parts)?.into(),
        });
    }
    // One stand-in per launch, so two variables that must agree do.
    let mut stand_in: Option<String> = None;
    let mut env_set: Vec<(String, String)> = Vec::with_capacity(plan.env_set.len());
    for (name, value) in &plan.env_set {
        let text = match value {
            EnvValue::Lit(s) => s.clone(),
            EnvValue::Key => key.ok_or(Error::LoginRequired)?.to_string(),
            EnvValue::TempPath(id) => resolver.temp(*id)?,
            EnvValue::ShadowHome => resolver.shadow()?,
            EnvValue::StandIn => match &stand_in {
                Some(s) => s.clone(),
                None => stand_in.insert(new_stand_in()?).clone(),
            },
            EnvValue::Concat(parts) => resolver.concat(parts)?,
            EnvValue::RouterUrl { .. } | EnvValue::RouterToken => {
                unreachable!("rejected by reject_router")
            }
        };
        env_set.push((name.clone(), text));
    }

    // The inherited environment as it is, non-Unicode values included, then the plan's
    // removals, then its assignments.
    let mut command = std::process::Command::new(&program);
    command.args(&args).env_clear().envs(host.env);
    for name in &plan.env_remove {
        command.env_remove(name);
    }
    for (name, value) in &env_set {
        command.env(name, value);
    }

    for notice in &plan.notices {
        let label = match notice.level {
            NoticeLevel::Info => "note",
            NoticeLevel::Warning => "warning",
        };
        let _ = writeln!(diag, "{label}: {}", notice.text);
    }
    let _ = diag.flush();

    // Handlers go in before the spawn: a signal in the gap would otherwise kill kenari
    // and leave the harness running without its parent.
    let forwarding = Forwarding::register()?;
    let mut child = command.spawn().map_err(|e| spawn_error(&program, &e))?;
    let status = forwarding.run(&mut child).map_err(|e| {
        Error::msg(format!(
            "waiting for {} failed: {e}. Check whether it is still running (ps), then run the command again",
            program.display()
        ))
    })?;

    let mut keep_home = false;
    if let Some(shadow) = &shadow {
        let recovery = host.recovery.join(run.id());
        for outcome in shadow.write_back(&recovery) {
            if let Some(warning) = outcome.warning() {
                let _ = writeln!(diag, "warning: {warning}");
            }
            keep_home |= outcome.needs_the_home_kept();
        }
    }
    if keep_home {
        // The only copy of something is in there: it must survive this launch and every
        // later sweep.
        match run.keep() {
            Ok(kept) => {
                let _ = writeln!(
                    diag,
                    "warning: the session's temporary home is kept at {}",
                    kept.display()
                );
            }
            // Nothing was deleted: the directory is still at its own path.
            Err(failed) => {
                let _ = writeln!(
                    diag,
                    "warning: could not rename the session's temporary home ({}), so it stays where it is: {}",
                    failed.error,
                    failed.path.display()
                );
                if !failed.marked {
                    let _ = writeln!(
                        diag,
                        "warning: nothing could be written to mark it as one to keep either, so a later kenari may delete it. Copy what you need out of it now"
                    );
                }
            }
        }
    } else {
        drop(run);
    }
    Ok(exit_code(status))
}

fn spawn_error(program: &Path, e: &io::Error) -> Error {
    let shown = program.display();
    match e.kind() {
        io::ErrorKind::NotFound => Error::msg(format!(
            "could not start {shown}: it does not exist. Install it, then run: kenari doctor"
        )),
        io::ErrorKind::PermissionDenied => Error::msg(format!(
            "could not start {shown}: it is not allowed to run ({e}). Run: chmod +x {shown}, or reinstall it, then run: kenari doctor"
        )),
        _ => Error::msg(format!(
            "could not start {shown}: {e}. Run it by hand to see why, then run: kenari doctor"
        )),
    }
}

fn reject_router(plan: &LaunchPlan) -> Result<()> {
    let uses_url = plan.env_set.iter().any(|(_, v)| match v {
        EnvValue::RouterUrl { .. } | EnvValue::RouterToken => true,
        EnvValue::Concat(parts) => parts.iter().any(is_router_part),
        _ => false,
    }) || plan.args.iter().any(|a| match a {
        Arg::Concat(parts) => parts.iter().any(is_router_part),
        _ => false,
    });
    if plan.router.is_some() || uses_url {
        return Err(Error::msg(
            "the router arrives in M2: this launch needs it (mixed routing, catalog rewriting or --trace), so it cannot run yet",
        ));
    }
    Ok(())
}

fn is_router_part(part: &Part) -> bool {
    matches!(part, Part::RouterUrl { .. } | Part::RouterToken)
}

/// Temp file names are files directly inside the run dir; ids are unique.
fn temp_names(plan: &LaunchPlan) -> Result<BTreeMap<&'static str, String>> {
    let mut ids: BTreeMap<&'static str, String> = BTreeMap::new();
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for file in &plan.temp_files {
        let simple = !file.name.is_empty()
            && file.name != "."
            && file.name != ".."
            && !file
                .name
                .chars()
                .any(|c| std::path::is_separator(c) || c == '\0');
        if !simple || file.name == SHADOW_DIR {
            return Err(Error::msg(format!(
                "the plan names a temp file `{}`, which is not a plain file name",
                file.name
            )));
        }
        if ids.insert(file.id.0, file.name.clone()).is_some() || !names.insert(&file.name) {
            return Err(Error::msg(format!(
                "the plan defines the temp file `{}` twice",
                file.id.0
            )));
        }
    }
    Ok(ids)
}

struct Resolver<'a> {
    temp_paths: &'a BTreeMap<&'static str, PathBuf>,
    shadow: Option<&'a Path>,
}

impl Resolver<'_> {
    fn temp(&self, id: TempId) -> Result<String> {
        let path = self.temp_paths.get(id.0).ok_or_else(|| {
            Error::msg(format!(
                "the plan refers to the temp file `{}` but does not define it",
                id.0
            ))
        })?;
        utf8(path)
    }

    /// Join the pieces of a composite value. Router pieces never get here: a plan that
    /// has any is refused up front by `reject_router`.
    fn concat(&self, parts: &[Part]) -> Result<String> {
        let mut text = String::new();
        for part in parts {
            match part {
                Part::Lit(s) => text.push_str(s),
                Part::TempPath(id) => text.push_str(&self.temp(*id)?),
                Part::TempPathToml(id) => {
                    text.push_str(&self.temp(*id)?.replace('\\', "\\\\").replace('"', "\\\""))
                }
                Part::RouterUrl { .. } | Part::RouterToken => {
                    unreachable!("rejected by reject_router")
                }
            }
        }
        Ok(text)
    }

    fn shadow(&self) -> Result<String> {
        match self.shadow {
            Some(path) => utf8(path),
            None => Err(Error::msg(
                "the plan refers to the shadow home but does not define one",
            )),
        }
    }
}

fn utf8(path: &Path) -> Result<String> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        file_err(
            path,
            "is not valid UTF-8, so a harness cannot be given it. Set a runtime directory with a plain name (XDG_RUNTIME_DIR), then run the command again",
        )
    })
}

fn new_stand_in() -> Result<String> {
    Ok(format!("kenari-router-{}", random_hex(24)?))
}

/// `bytes` random bytes as `2 * bytes` hex characters.
fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| {
        Error::msg(format!(
            "the system random source failed ({e}). Check that /dev/urandom is readable, then run the command again"
        ))
    })?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Replace [`KEY_PLACEHOLDER`] with the key. A file that wants the key when there is
/// none is a login problem, not a silently broken config.
pub(crate) fn substitute_key(text: &str, key: Option<&str>) -> Result<String> {
    if !text.contains(KEY_PLACEHOLDER) {
        return Ok(text.to_string());
    }
    let key = key.ok_or(Error::LoginRequired)?;
    Ok(text.replace(KEY_PLACEHOLDER, key))
}

#[cfg(test)]
mod tests;
