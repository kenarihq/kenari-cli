//! `kenari shim install|remove`: scripts in `~/.kenari/bin` that run `kenari run <harness>`
//! so a plain `opencode` goes through the router (docs/m4-spec.md D5). kenari never edits a
//! shell profile: `install` prints the one line to add.

use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Error, Result};
use kenari_exec::install::{self, InstallOpts};
use kenari_exec::manifest::Manifest;
use kenari_exec::shim::{self, PathStatus, ShimShell};
use kenari_plan::{Depth, Harness};

use crate::cli::{EnvShell, ShimCommand};
use crate::cmd::env::detect_shell;
use crate::cmd::harnesses::real_probe;
use crate::cmd::persist::print_report;
use crate::cmd::run::{refuse_unsupported, unknown_harness};
use crate::ctx::{say, Ctx};

pub fn shim(ctx: &Ctx, command: &ShimCommand) -> Result<i32> {
    match command {
        ShimCommand::Install { harnesses } => install_shims(ctx, harnesses),
        ShimCommand::Remove { harnesses, all } => remove_shims(ctx, harnesses, *all),
    }
}

fn find(name: &str) -> Result<&'static dyn Harness> {
    let harness = kenari_harnesses::find(name).ok_or_else(|| unknown_harness(name))?;
    refuse_unsupported(harness)?;
    Ok(harness)
}

fn install_shims(ctx: &Ctx, names: &[String]) -> Result<i32> {
    let mut harnesses: Vec<&'static dyn Harness> = Vec::new();
    for name in names {
        let harness = find(name)?;
        if !harness.can_launch() {
            return Err(Error::msg(format!(
                "{} has no launch route, so there is nothing for a shim to run. It is set up with: kenari setup {}",
                harness.meta().name,
                harness.meta().id
            )));
        }
        if !harnesses.iter().any(|h| h.meta().id == harness.meta().id) {
            harnesses.push(harness);
        }
    }
    let probe = real_probe(ctx, None);
    let exe = std::env::current_exe().map_err(|e| {
        Error::msg(format!(
            "cannot find the kenari program to point the shim at: {e}"
        ))
    })?;
    let dir = ctx.paths.shim_dir();
    let os = RealEnv.os();
    let opts = InstallOpts {
        open_browser: false,
        ..InstallOpts::default()
    };
    let mut written: Vec<(String, String)> = Vec::new();
    for harness in harnesses {
        let meta = harness.meta();
        let detection = harness.detect(&probe, Depth::Quick);
        let Some(binary) = detection.binary.filter(|_| detection.installed) else {
            return Err(Error::msg(format!(
                "{} is not installed (no `{}` found on PATH), so there is nothing to put a shim in front of. Install it, then run: kenari shim install {}",
                meta.name, meta.id, meta.id
            )));
        };
        let program = binary
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| Error::msg(format!("cannot tell the name of {}", binary.display())))?;
        let files = shim::shim_files(&dir, &program, meta.id, &exe, os)?;
        let plan = shim::shim_plan(&files);
        let report = install::install(&shim::record_id(meta.id), &plan, "", &ctx.paths, &opts)?;
        say!("{}", ctx.out.label(&format!("shim for {}", meta.name)));
        print_report(ctx, &report, false);
        written.push((meta.id.to_string(), program));
    }
    let shell = match detect_shell(ctx.var("SHELL").as_deref()) {
        EnvShell::Sh => ShimShell::Sh,
        EnvShell::Fish => ShimShell::Fish,
        EnvShell::Pwsh => ShimShell::Pwsh,
    };
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let all_ahead = written
        .iter()
        .all(|(_, program)| shim::path_status(&dir, program, &path_var, os) == PathStatus::Ahead);
    if all_ahead {
        ctx.out.ok(&format!(
            "{} shim{} installed, and {} already ahead of the real program on PATH",
            written.len(),
            if written.len() == 1 { "" } else { "s" },
            if written.len() == 1 {
                "it is"
            } else {
                "they are"
            }
        ));
    } else {
        ctx.out.ok(&format!(
            "{} shim{} installed in {}",
            written.len(),
            if written.len() == 1 { "" } else { "s" },
            dir.display()
        ));
        say!();
        say!("Add this line to your shell profile, so the shim is found before the real program:");
        say!();
        say!(
            "    {}",
            shim::path_line(shell, &dir, RealEnv.home_dir().as_deref())
        );
        say!();
        say!("kenari does not edit your profile. `kenari doctor` checks the order.");
    }
    Ok(0)
}

fn remove_shims(ctx: &Ctx, names: &[String], all: bool) -> Result<i32> {
    let manifest = Manifest::read(&ctx.paths)?;
    let ids: Vec<String> = if all {
        manifest
            .harnesses
            .keys()
            .filter_map(|k| shim::harness_of_record(k).map(str::to_string))
            .collect()
    } else {
        let mut ids = Vec::new();
        for name in names {
            let id = find(name)?.meta().id.to_string();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    };
    if ids.is_empty() {
        ctx.out.ok("no shims to remove");
        return Ok(0);
    }
    let opts = InstallOpts {
        open_browser: false,
        ..InstallOpts::default()
    };
    let mut failed = false;
    for id in ids {
        let record = shim::record_id(&id);
        if !manifest.harnesses.contains_key(&record) {
            ctx.out.warn(&format!(
                "kenari wrote no shim for {id}, so there is nothing to remove"
            ));
            continue;
        }
        match install::remove(&record, &ctx.paths, &opts) {
            Ok(report) => {
                print_report(ctx, &report, false);
                ctx.out.ok(&format!("removed the shim of {id}"));
            }
            Err(e) => {
                ctx.out
                    .warn(&format!("the shim of {id} was not removed: {e}"));
                failed = true;
            }
        }
    }
    Ok(i32::from(failed))
}
