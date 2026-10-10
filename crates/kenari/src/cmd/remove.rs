//! `kenari remove <h...|--all>`: the manifest-driven write-ahead undo, then the child key is
//! revoked and forgotten (docs/m4-spec.md D4). Byte-identical restoration is the exit
//! criterion of M4.

use std::collections::BTreeSet;

use kenari_core::Result;
use kenari_exec::install::{self, InstallOpts};
use kenari_exec::manifest::Manifest;
use kenari_exec::shim;

use crate::cli::RemoveArgs;
use crate::cmd::persist::{describe_child, print_report, say_revoked, Keys, HELD_KEYS};
use crate::cmd::run::unknown_harness;
use crate::ctx::{say, Ctx};
use crate::i18n::t;

/// The manifest record ids `names` mean: a harness id or alias is the persistent setup of
/// that harness. An id kenari recorded for a module it no longer has is still removable.
pub fn resolve_targets(manifest: &Manifest, names: &[String]) -> Result<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    for name in names {
        let id = match kenari_harnesses::find(name) {
            Some(h) => h.meta().id.to_string(),
            None if manifest.harnesses.contains_key(name) => name.clone(),
            None => return Err(unknown_harness(name)),
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn name_of(id: &str) -> String {
    match shim::harness_of_record(id) {
        Some(h) => t!("remove.shim_of", harness = h),
        None => {
            kenari_harnesses::find(id).map_or_else(|| id.to_string(), |h| h.meta().name.to_string())
        }
    }
}

pub fn remove(ctx: &Ctx, args: &RemoveArgs) -> Result<i32> {
    let manifest = Manifest::read(&ctx.paths)?;
    if !args.plan {
        manifest.ensure_writable(&ctx.paths)?;
    }
    let ids: Vec<String> = if args.all {
        let mut all: BTreeSet<String> = manifest.harnesses.keys().cloned().collect();
        // A key whose setup is gone (an install that failed after the key was made).
        all.extend(manifest.children.keys().cloned());
        all.into_iter().collect()
    } else {
        resolve_targets(&manifest, &args.harnesses)?
    };
    if ids.is_empty() {
        ctx.out.ok(&t!("remove.nothing"));
        return Ok(0);
    }
    let keys = Keys::new(ctx);
    let login = ctx.key().ok().flatten().map(|(key, _)| key);
    let client = login.as_ref().map(|key| ctx.client(Some(key.clone())));
    let opts = InstallOpts {
        dry_run: args.plan,
        force: args.force,
        open_browser: false,
        held: HELD_KEYS,
        ..InstallOpts::default()
    };
    let mut failed = false;
    for id in &ids {
        // One kenari at a time per target (M4-32). The record and the child are read under
        // the lock: what was read before the wait may be another child by now (M4-37).
        let _target = kenari_exec::children::lock_target(&ctx.paths, id)?;
        let manifest = Manifest::read(&ctx.paths)?;
        let record = manifest.harnesses.get(id);
        let child = manifest.children.get(id);
        if record.is_none() && child.is_none() {
            ctx.out.warn(&t!("remove.not_recorded", id = id));
            continue;
        }
        say!("{}", ctx.out.label(&name_of(id)));
        if record.is_some() {
            match install::remove(id, &ctx.paths, &opts) {
                Ok(report) => print_report(ctx, &report, args.plan),
                Err(e) => {
                    // The copies of the key are still there, so the key must stay valid.
                    ctx.out.warn(&t!("remove.failed", id = id, why = e));
                    failed = true;
                    continue;
                }
            }
        }
        if let Some(child) = child {
            if args.plan {
                say!(
                    "  {}",
                    t!(
                        "remove.would_revoke",
                        id = id,
                        described = describe_child(child)
                    )
                );
            } else {
                let outcome = keys.revoke_or_remember(id, child, login.as_ref(), client.as_ref());
                say_revoked(ctx, id, child, &outcome);
                if let Err(e) = keys.forget(id, &child.id) {
                    ctx.out.warn(&t!("remove.forget_failed", id = id, why = e));
                }
            }
        }
        if !args.plan {
            ctx.out.ok(&t!("remove.removed", name = name_of(id)));
        }
    }
    if args.plan {
        ctx.out.note(&t!("common.nothing_changed_plan"));
    }
    Ok(i32::from(failed))
}
