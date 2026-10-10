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
    describe_child, display_paths, placement_from, placement_name, print_report, say_revoked,
    why_new_child, Keys, Render, Why, DRY_RUN_KEY, HELD_KEYS,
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

/// What a sync found about plain-text copies the setup's consent did not list (M4-25).
struct NewCopies {
    /// New files in a directory a recorded copy is in: the consent named it. Written, and
    /// said.
    allowed: Vec<std::path::PathBuf>,
    /// New files anywhere else (a new install of the app): not written.
    refused: Vec<std::path::PathBuf>,
}

impl NewCopies {
    fn say(&self, ctx: &Ctx, home: &std::path::Path, name: &str, id: &str, plan: bool) {
        let show = |paths: &[std::path::PathBuf]| {
            display_paths(paths.iter().cloned(), true, Some(home)).join(", ")
        };
        if !self.allowed.is_empty() {
            let verb = if plan { "would write" } else { "wrote" };
            ctx.out.note(&format!(
                "{name}: {verb} {} new plain-text cop{} of the key in a directory your consent at setup named: {}",
                self.allowed.len(),
                if self.allowed.len() == 1 { "y" } else { "ies" },
                show(&self.allowed)
            ));
        }
        if !self.refused.is_empty() {
            ctx.out.warn(&format!(
                "{name}: did not write the key into {}, because your consent at setup did not name that place (a new install of the app, for example). Run `kenari setup {id}` to see it and agree to it",
                show(&self.refused)
            ));
        }
    }
}

/// Take out of `plan` every plain-text copy that is new since the setup and not in a
/// directory the setup's copies are in: the consent named those places and no other. A
/// setup whose every recorded place is gone from the plan has moved as a whole; that is
/// refused, with nothing changed, instead of undoing the old files and writing none.
fn split_new_copies(
    plan: &mut kenari_plan::InstallPlan,
    record: &kenari_exec::manifest::HarnessRecord,
    id: &str,
    name: &str,
) -> Result<NewCopies> {
    use kenari_exec::manifest::{OpRecord, SecretKind};
    let recorded: Vec<&std::path::Path> = record
        .secret_copies
        .iter()
        .filter(|c| c.kind == SecretKind::File)
        .map(|c| c.path.as_path())
        .collect();
    let owned = |path: &std::path::Path| {
        record.ops.iter().any(|op| match op {
            OpRecord::OwnedFile { path: p, .. } | OpRecord::Patch { path: p, .. } => p == path,
            _ => false,
        })
    };
    let named: Vec<&std::path::Path> = recorded.iter().filter_map(|p| p.parent()).collect();
    let mut found = NewCopies {
        allowed: Vec::new(),
        refused: Vec::new(),
    };
    for copy in &plan.secret_copies {
        let path = copy.path.as_path();
        if recorded.contains(&path) || owned(path) {
            continue;
        }
        if path.parent().is_some_and(|dir| named.contains(&dir)) {
            found.allowed.push(copy.path.clone());
        } else {
            found.refused.push(copy.path.clone());
        }
    }
    if found.refused.is_empty() {
        return Ok(found);
    }
    let still_there = plan
        .secret_copies
        .iter()
        .any(|c| c.path.parent().is_some_and(|dir| named.contains(&dir)));
    if !recorded.is_empty() && !still_there {
        let places = found
            .refused
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error::msg(format!(
            "{name} now keeps its files in {places}, which your consent at setup did not name, and sync would leave the old ones behind. Nothing was changed. Run `kenari setup {id}` to agree to the new place, or `kenari remove {id}`"
        )));
    }
    let refused = found.refused.clone();
    plan.secret_copies.retain(|c| !refused.contains(&c.path));
    plan.ops.retain(|op| match op {
        kenari_plan::Op::WriteOwnedFile { path, .. } | kenari_plan::Op::Patch { path, .. } => {
            !refused.contains(path)
        }
        _ => true,
    });
    Ok(found)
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
    let (placement, mut plan) = match record.placement.as_deref() {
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
    // M4-25: a plain-text copy in a place the setup's consent did not name is not written.
    let spread = split_new_copies(&mut plan, record, id, name)?;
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
        held: HELD_KEYS,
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
    spread.say(ctx, render.home(), name, id, args.plan);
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kenari_exec::manifest::{HarnessRecord, OpRecord, SecretCopyRecord, SecretKind};
    use kenari_plan::{InstallPlan, Op, SecretCopy};

    use super::*;

    fn record(copies: &[&str]) -> HarnessRecord {
        HarnessRecord {
            installed_at: 1,
            updated_at: 1,
            ops: copies
                .iter()
                .map(|p| OpRecord::OwnedFile {
                    path: PathBuf::from(p),
                    sha256: "x".into(),
                    mode: None,
                    dirs: vec![],
                })
                .collect(),
            secret_copies: copies
                .iter()
                .map(|p| SecretCopyRecord {
                    path: PathBuf::from(p),
                    description: "key".into(),
                    kind: SecretKind::File,
                })
                .collect(),
            removing: false,
            undo_started: false,
            key_kind: None,
            placement: None,
            key_fp: None,
            held: vec![],
        }
    }

    fn plan(paths: &[&str]) -> InstallPlan {
        InstallPlan {
            ops: paths
                .iter()
                .map(|p| Op::WriteOwnedFile {
                    path: PathBuf::from(p),
                    contents: "{{kenari:api-key}}".into(),
                    mode: None,
                })
                .collect(),
            secret_copies: paths
                .iter()
                .map(|p| SecretCopy {
                    path: PathBuf::from(p),
                    description: "key".into(),
                })
                .collect(),
            ..InstallPlan::default()
        }
    }

    fn paths(plan: &InstallPlan) -> Vec<String> {
        plan.secret_copies
            .iter()
            .map(|c| c.path.display().to_string())
            .collect()
    }

    // A new VS Code build is a new place; a new model of the same app is not.
    #[test]
    fn a_new_file_beside_a_recorded_copy_is_allowed_and_one_elsewhere_is_taken_out_of_the_plan() {
        let recorded = record(&["/h/Code/User/a.json"]);
        let mut p = plan(&[
            "/h/Code/User/a.json",
            "/h/Code/User/b.json",
            "/h/Code - Insiders/User/a.json",
        ]);
        let found = split_new_copies(&mut p, &recorded, "copilot-vscode", "Copilot").unwrap();
        assert_eq!(found.allowed, [PathBuf::from("/h/Code/User/b.json")]);
        assert_eq!(
            found.refused,
            [PathBuf::from("/h/Code - Insiders/User/a.json")]
        );
        assert_eq!(
            paths(&p),
            ["/h/Code/User/a.json", "/h/Code/User/b.json"],
            "the refused copy is not in the plan any more"
        );
        assert_eq!(p.ops.len(), 2, "nor is the op that would have written it");
    }

    #[test]
    fn nothing_new_changes_nothing() {
        let recorded = record(&["/h/a.json", "/h/b.json"]);
        let mut p = plan(&["/h/a.json", "/h/b.json"]);
        let found = split_new_copies(&mut p, &recorded, "x", "X").unwrap();
        assert!(found.allowed.is_empty() && found.refused.is_empty());
        assert_eq!(p.ops.len(), 2);
    }

    #[test]
    fn a_setup_with_no_recorded_copy_names_no_directory_so_every_new_copy_needs_setup() {
        // The consent was asked while the plan wrote nothing (an empty catalog): it named no file.
        let recorded = record(&[]);
        let mut p = plan(&["/h/a.json"]);
        let found = split_new_copies(&mut p, &recorded, "x", "X").unwrap();
        assert_eq!(found.refused, [PathBuf::from("/h/a.json")]);
        assert!(p.ops.is_empty() && p.secret_copies.is_empty());
    }
}
