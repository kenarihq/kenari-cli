//! `kenari sync [h...|--all] [--plan] [--force]` (docs/m4-spec.md D4): render every
//! persistent setup again from the live catalog, with three-way drift detection (DESIGN.md
//! §5.6). A target the person edited inside kenari's keys stops with a diff and is never
//! overwritten; a key that was revoked, or that belongs to an earlier login, is replaced
//! and every copy of it rewritten.

use std::io::Write;

use kenari_core::childkeys::{self, ChildInfo, KeyKind};
use kenari_core::credentials::ApiKey;
use kenari_core::gateway::Client;
use kenari_core::{Error, Result};
use kenari_exec::install::{self, InstallOpts};
use kenari_exec::manifest::{HarnessRecord, Manifest};
use kenari_exec::shim;
use kenari_plan::{Depth, KeyDelivery, KeyPlacement};

use crate::cli::SyncArgs;
use crate::cmd::harnesses::real_probe;
use crate::cmd::models::{load_catalog, warn_on_fallback};
use crate::cmd::persist::{
    describe_child, placement_from, placement_name, print_report, say_revoked, show_paste_key,
    why_new_child, Keys, Render, Why, DRY_RUN_KEY,
};
use crate::cmd::remove::resolve_targets;
use crate::ctx::{say, stdout_is_tty, Ctx};

pub fn sync(ctx: &Ctx, args: &SyncArgs) -> Result<i32> {
    let manifest = Manifest::read(&ctx.paths)?;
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
        let record = &manifest.harnesses[id];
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
            record,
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

#[allow(clippy::too_many_arguments)]
fn sync_one(
    ctx: &Ctx,
    keys: &Keys<'_>,
    render: &Render,
    harness: &'static dyn kenari_plan::Harness,
    detection: &kenari_plan::Detection,
    record: &HarnessRecord,
    login: Option<&ApiKey>,
    client: Option<&Client>,
    listed: Option<&[ChildInfo]>,
    args: &SyncArgs,
    label: &str,
) -> Result<()> {
    let id = harness.meta().id;
    let name = harness.meta().name;
    let placement = match record.placement.as_deref() {
        Some(p) => placement_from(harness, p).ok_or_else(|| {
            Error::msg(format!(
                "it was set up to hold its key as `{p}`, which this build of kenari no longer offers for it. Run: kenari remove {id}, then kenari setup {id}"
            ))
        })?,
        None => harness
            .key_placements()
            .first()
            .copied()
            .unwrap_or(KeyPlacement::Paste),
    };
    let plan = render.plan(ctx, harness, detection, placement)?;
    let needs_key = plan.delivery() != KeyDelivery::None;
    let kind = record.key_kind.unwrap_or(KeyKind::Child);
    let literal = placement == KeyPlacement::Literal;
    let base = InstallOpts {
        dry_run: args.plan,
        force: args.force,
        allow_literal_key: literal,
        key_kind: needs_key.then_some(kind),
        placement: needs_key.then(|| placement_name(placement)),
        ..InstallOpts::default()
    };

    // Which key the target holds after this sync.
    let mut obtained = None;
    let mut would_mint: Option<Why> = None;
    let key: String = if !needs_key {
        String::new()
    } else if kind == KeyKind::Login {
        login.ok_or(Error::LoginRequired)?.expose().to_string()
    } else {
        let login = login.ok_or(Error::LoginRequired)?;
        let manifest = keys.manifest()?;
        let fp = childkeys::fingerprint(login);
        let why = why_new_child(&manifest, &keys.secrets, id, &fp, listed)?;
        // A key you paste cannot be replaced behind your back: it has to be shown again.
        if why.is_some_and(|w| w != Why::NoChild)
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
                    keys.secrets
                        .get(id)?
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
                    let o = keys
                        .child(id, login, client, listed)
                        .map_err(|e| Error::msg(e.to_string()))?;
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
            if let KeyDelivery::Paste { into } = plan.delivery() {
                let mut out = std::io::stdout();
                let _ = show_paste_key(&mut out, name, &into, &o.key);
                let _ = out.flush();
            }
        }
    }
    Ok(())
}
