//! `kenari sync [h...|--all] [--plan] [--force]` (docs/m4-spec.md D4): render every
//! persistent setup again from the live catalog, with three-way drift detection (DESIGN.md
//! §5.6). A target the person edited inside kenari's keys stops with a diff and is never
//! overwritten; a key that was revoked, or that belongs to an earlier login, is replaced
//! and every copy of it rewritten.

use kenari_core::childkeys::{self, ChildInfo, KeyKind};
use kenari_core::credentials::ApiKey;
use kenari_core::gateway::Client;
use kenari_core::{Error, Result};
use kenari_exec::install::{self, InstallOpts};
use kenari_exec::manifest::Manifest;
use kenari_exec::shim;
use kenari_plan::{Depth, KeyDelivery, KeyPlacement};

use crate::cli::{SetupArgs, SyncArgs};
use crate::cmd::harnesses::real_probe;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::persist::{
    describe_child, placement_from, placement_name, print_report, say_revoked, why_new_child, Keys,
    Render, Why, DRY_RUN_KEY,
};
use crate::cmd::remove::resolve_targets;
use crate::cmd::setup::{first_placement, resolve_placement, Candidate, Placed};
use crate::ctx::{say, stdin_is_tty, stdout_is_tty, Ctx};
use crate::prompt::Stdio;
use kenari_exec::describe::DescribeOpts;

pub fn sync(ctx: &Ctx, args: &SyncArgs) -> Result<i32> {
    let manifest = Manifest::read(&ctx.paths)?;
    if !args.plan {
        manifest.ensure_writable(&ctx.paths)?;
    }
    let recorded: Vec<String> = manifest
        .harnesses
        .keys()
        .filter(|k| shim::harness_of_record(k).is_none())
        .cloned()
        .collect();
    let ids: Vec<String> = if args.harnesses.is_empty() || args.all {
        recorded
    } else {
        let mut ids = Vec::new();
        for id in resolve_targets(&manifest, &args.harnesses)? {
            if recorded.contains(&id) {
                ids.push(id);
            } else {
                ctx.out.warn(&format!(
                    "{id} has no persistent setup recorded, so there is nothing to sync. Run: kenari setup --persist {id}"
                ));
            }
        }
        ids
    };
    if ids.is_empty() {
        ctx.out
            .ok("nothing to sync: kenari has no persistent setup recorded");
        return Ok(0);
    }

    let catalog = load_catalog(ctx, true)?;
    warn_on_fallback(ctx, &catalog);
    let render = Render::new(ctx, catalog)?;
    let keys = Keys::new(ctx);
    let login = ctx.key().ok().flatten().map(|(key, _)| key);
    let client = login.as_ref().map(|key| ctx.client(Some(key.clone())));
    let listed: Option<Vec<ChildInfo>> = client.as_ref().and_then(|c| childkeys::list(c).ok());
    let probe = real_probe(ctx, login.as_ref());

    let mut failed = false;
    for id in &ids {
        let Some(harness) = kenari_harnesses::find(id) else {
            ctx.out.warn(&format!(
                "this build of kenari has no module for {id}, so it was not synced"
            ));
            continue;
        };
        let detection = harness.detect(&probe, Depth::Quick);
        let label = format!("{} ({id})", harness.meta().name);
        let result = sync_one(
            ctx,
            &keys,
            &render,
            harness,
            &detection,
            login.as_ref(),
            client.as_ref(),
            listed.as_deref(),
            args,
            &label,
        );
        if let Err(e) = result {
            ctx.out.warn(&format!("{label} was not synced: {e}"));
            failed = true;
        }
    }
    if args.plan {
        ctx.out.note("nothing was changed (--plan)");
    }
    Ok(i32::from(failed))
}

/// The setup recorded no placement (it predates M4-9, or it was made for a target that
/// holds no key). Nothing defaults to a plain-text copy: when the plan needs a key, a
/// terminal is asked the same question `setup` asks, and anything else stops with the flag
/// that answers it. A plan that needs no key has nothing to decide.
fn unrecorded_placement(
    ctx: &Ctx,
    render: &Render,
    harness: &'static dyn kenari_plan::Harness,
    detection: &kenari_plan::Detection,
    args: &SyncArgs,
) -> Result<(KeyPlacement, kenari_plan::InstallPlan)> {
    let first = first_placement(harness);
    let plan = render.plan(ctx, harness, detection, first)?;
    if harness.key_placements().is_empty() || plan.delivery() == KeyDelivery::None || args.plan {
        return Ok((first, plan));
    }
    let interactive = !args.yes && stdin_is_tty() && stdout_is_tty();
    let candidate = Candidate::for_sync(harness, detection.clone());
    let setup_args = SetupArgs {
        harnesses: Vec::new(),
        persist: true,
        yes: args.yes,
        plan: false,
        use_login_key: false,
    };
    let view = DescribeOpts {
        collapse: true,
        home: Some(render.home()),
    };
    match resolve_placement(
        ctx,
        render,
        &candidate,
        first,
        plan,
        &setup_args,
        &view,
        interactive,
        &mut Stdio,
    )? {
        Placed::Picked(picked) => Ok((picked.placement, picked.plan)),
        Placed::Unplaced { reasons, .. } => Err(Error::msg(format!(
            "its setup recorded no answer about how it holds its key, and {reasons}. Run `kenari sync {} --yes` to agree to what is described above, or `kenari remove {}` and `kenari setup {}`",
            harness.meta().id,
            harness.meta().id,
            harness.meta().id
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_one(
    ctx: &Ctx,
    keys: &Keys<'_>,
    render: &Render,
    harness: &'static dyn kenari_plan::Harness,
    detection: &kenari_plan::Detection,
    login: Option<&ApiKey>,
    client: Option<&Client>,
    listed: Option<&[ChildInfo]>,
    args: &SyncArgs,
    label: &str,
) -> Result<()> {
    let id = harness.meta().id;
    let name = harness.meta().name;
    // One kenari at a time per target (M4-32). What was read before the wait (the record,
    // the server's list) may be stale by now, so it is read again.
    let _target = kenari_exec::children::lock_target(&ctx.paths, id)?;
    let manifest = Manifest::read(&ctx.paths)?;
    let Some(record) = manifest.harnesses.get(id) else {
        return Err(Error::msg(format!(
            "{id} has no setup recorded any more, so there is nothing to sync"
        )));
    };
    let fresh;
    let listed = match (client, manifest.children.contains_key(id)) {
        (Some(client), true) => {
            fresh = childkeys::list(client).ok();
            fresh.as_deref().or(listed)
        }
        _ => listed,
    };
    let (placement, plan) = match record.placement.as_deref() {
        Some(p) => {
            let placement = placement_from(harness, p).ok_or_else(|| {
                Error::msg(format!(
                    "it was set up to hold its key as `{p}`, which this build of kenari no longer offers for it. Run: kenari remove {id}, then kenari setup {id}"
                ))
            })?;
            (placement, render.plan(ctx, harness, detection, placement)?)
        }
        None => unrecorded_placement(ctx, render, harness, detection, args)?,
    };
    let needs_key = plan.delivery() != KeyDelivery::None;
    // M4-10: the login key is written by `setup --use-login-key` and by nothing else. A
    // target that holds it is given a key of its own here; what it ends up holding is a child.
    let held_login_key = record.key_kind == Some(KeyKind::Login);
    let kind = KeyKind::Child;
    let literal = placement == KeyPlacement::Literal;
    let base = InstallOpts {
        dry_run: args.plan,
        force: args.force,
        allow_literal_key: literal,
        key_kind: needs_key.then_some(kind),
        // Kept even when this render needs no key, so the answer is never asked again.
        placement: (!harness.key_placements().is_empty()
            && (record.placement.is_some() || needs_key))
            .then(|| placement_name(placement)),
        ..InstallOpts::default()
    };

    // Which key the target holds after this sync.
    let mut obtained = None;
    let mut would_mint: Option<Why> = None;
    let key: String = if !needs_key {
        String::new()
    } else {
        let login = login.ok_or(Error::LoginRequired)?;
        let manifest = keys.manifest()?;
        let fp = childkeys::fingerprint(login);
        let why = why_new_child(&manifest, &keys.secrets, id, &fp, listed)?;
        // A key you paste cannot be replaced behind your back: it has to be shown again.
        if why.is_some()
            && matches!(placement, KeyPlacement::Paste)
            && !stdout_is_tty()
            && !args.plan
        {
            return Err(Error::msg(
                "its key has to be replaced and it takes a key you paste, which kenari only shows on a terminal. Run `kenari sync` there",
            ));
        }
        match (why, args.plan) {
            (Some(why), true) => {
                would_mint = Some(why);
                DRY_RUN_KEY.to_string()
            }
            (Some(_), false) | (None, _) => {
                let client = client.ok_or(Error::LoginRequired)?;
                if args.plan {
                    // Nothing to make, and the key it has shows the true diff.
                    let store = manifest.children.get(id).and_then(|r| r.store);
                    keys.secrets
                        .get(id, store)?
                        .map(|(k, _)| k.expose().to_string())
                        .unwrap_or_else(|| DRY_RUN_KEY.to_string())
                } else {
                    // Everything that can be refused is refused before a key is made.
                    install::sync(
                        id,
                        &plan,
                        DRY_RUN_KEY,
                        &ctx.paths,
                        &InstallOpts {
                            dry_run: true,
                            ..base.clone()
                        },
                    )?;
                    let o = keys.child(id, login, client, listed).map_err(|e| {
                        if held_login_key {
                            Error::msg(format!(
                                "it holds your login key itself, and sync gives it a key of its own, which could not be made: {e}. Log in with the browser (kenari login), then run: kenari remove {id} && kenari setup {id}"
                            ))
                        } else {
                            Error::msg(e.to_string())
                        }
                    })?;
                    let text = o.key.expose().to_string();
                    obtained = Some(o);
                    text
                }
            }
        }
    };

    let result = install::sync(id, &plan, &key, &ctx.paths, &base);
    let report = match result {
        Ok(report) => report,
        Err(e) => {
            if let (Some(o), Some(login), Some(client)) = (&obtained, login, client) {
                keys.undo(id, o, login, client);
            }
            return Err(e);
        }
    };
    if let Some(why) = would_mint {
        say!("{label}: would make a new key ({})", why.sentence());
    }
    if report.changed() || would_mint.is_some() {
        if !args.plan {
            say!("{label}: synced");
        } else if report.changed() {
            say!("{label}: would change");
        }
        print_report(ctx, &report, args.plan);
    } else {
        say!("{label}: up to date");
        print_report(ctx, &report, false);
    }
    if let Some(o) = &obtained {
        if o.minted {
            let why = o
                .why
                .map(|w| format!(" ({})", w.sentence()))
                .unwrap_or_default();
            ctx.out.ok(&format!(
                "made a new key for {name}{why}: {}",
                describe_child(&o.record)
            ));
            if let (Some(old), Some(login), Some(client)) = (&o.replaced, login, client) {
                let outcome = keys.revoke_or_remember(id, old, Some(login), Some(client));
                say_revoked(ctx, id, old, &outcome);
            }
            match plan.delivery() {
                KeyDelivery::Paste { into } => {
                    keys.show_or_take_back(id, name, &into, o, login, client)?
                }
                // The export in the person's shell, or in a file of theirs, holds the old
                // key (M4-34).
                KeyDelivery::Env { variable } => ctx.out.warn(&format!(
                    "{name} reads its key from {variable}, which still holds the old one wherever you exported it. Export the new one: eval \"$(kenari env --harness {id})\""
                )),
                _ => {}
            }
        }
    }
    Ok(())
}
