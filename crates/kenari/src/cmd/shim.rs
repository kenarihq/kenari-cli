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
use crate::i18n::{t, tn};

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
            return Err(Error::msg(t!(
                "shim.no_launch_route",
                name = harness.meta().name,
                id = harness.meta().id
            )));
        }
        if !harnesses.iter().any(|h| h.meta().id == harness.meta().id) {
            harnesses.push(harness);
        }
    }
    let probe = real_probe(ctx, None);
    let exe = std::env::current_exe().map_err(|e| Error::msg(t!("shim.no_exe", why = e)))?;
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
            return Err(Error::msg(t!(
                "shim.not_installed",
                name = meta.name,
                id = meta.id
            )));
        };
        let program = binary
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| Error::msg(t!("shim.no_name", path = binary.display())))?;
        let files = shim::shim_files(&dir, &program, meta.id, &exe, os)?;
        let plan = shim::shim_plan(&files);
        let report = install::install(&shim::record_id(meta.id), &plan, "", &ctx.paths, &opts)?;
        say!("{}", ctx.out.label(&t!("shim.heading", name = meta.name)));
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
        ctx.out.ok(&tn!("shim.installed_ahead", written.len()));
    } else {
        ctx.out
            .ok(&tn!("shim.installed", written.len(), dir = dir.display()));
        say!();
        say!("{}", t!("shim.add_line"));
        say!();
        say!(
            "    {}",
            shim::path_line(shell, &dir, RealEnv.home_dir().as_deref())
        );
        say!();
        say!("{}", t!("shim.no_edit"));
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
        ctx.out.ok(&t!("shim.none_to_remove"));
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
            ctx.out.warn(&t!("shim.not_written", id = id));
            continue;
        }
        match install::remove(&record, &ctx.paths, &opts) {
            Ok(report) => {
                print_report(ctx, &report, false);
                ctx.out.ok(&t!("shim.removed", id = id));
            }
            Err(e) => {
                ctx.out.warn(&t!("shim.remove_failed", id = id, why = e));
                failed = true;
            }
        }
    }
    Ok(i32::from(failed))
}
