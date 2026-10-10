//! `login`, `logout` and `whoami`.

use kenari_core::childkeys::{self, KeyKind};
use kenari_core::credentials::{
    self, is_keychain_unavailable, ApiKey, Cleared, CredentialStore, FileStore, KeySource,
};
use kenari_core::gateway::{micro_idr_to_rp, Client, Whoami};
use kenari_core::login::{login_loopback_with, read_api_key_with, LoginText};
use kenari_core::paths::{Paths, RealEnv};
use kenari_core::{Error, Result};
use kenari_exec::install::{purge_key_backups, InstallOpts};
use kenari_exec::manifest::{Manifest, SecretKind};
use serde_json::json;

use crate::cli::{LoginArgs, LogoutArgs};
use crate::cmd::persist::{
    drop_retiring, keep_retiring, retry_pending_revokes, say_revoked, Keys, Revoked, QUIET_CONNECT,
    QUIET_TOTAL,
};
use crate::ctx::{say, stdin_is_tty, Ctx};
use crate::fmt;
use crate::i18n::{t, tn};

pub fn login(ctx: &Ctx, args: &LoginArgs) -> Result<i32> {
    if let Some(flag) = args.removed_flag() {
        return Err(Error::msg(t!("login.flag_removed", flag = flag)));
    }
    let key = match args.api_key.as_deref() {
        Some(value) if !value.is_empty() => return Err(Error::msg(t!("login.argv_key_rejected"))),
        Some(_) => read_api_key_with(stdin_is_tty(), &login_text())?,
        None => browser_login(ctx)?,
    };
    let store = ctx.credential_store();
    let stored = store_key_in(store.as_ref(), &ctx.paths, &key)?;

    ctx.out.ok(&t!("login.done", key = key.masked()));
    ctx.out.note(&t!(
        "login.stored_in",
        place = ctx.describe_source(stored.kind)
    ));
    if stored.kind == KeySource::File && (stored.keychain_failed || !ctx.file_store_forced()) {
        ctx.out.note(&t!("login.no_keychain"));
    }
    if ctx.var(kenari_core::endpoint::KEY_ENV).is_some() {
        ctx.out.warn(&t!("login.env_wins"));
    }
    note_login_rotation(ctx, &key);
    // Revokes an earlier logout could not make, now that a login is here to reach Kenari.
    retry_pending_revokes(ctx);
    Ok(0)
}

/// A login with another key than the one that made the per-tool keys: they belong to a
/// login this machine no longer holds, and `kenari sync` replaces them (docs/m4-spec.md D1).
/// A copy of the login key itself (`--use-login-key`) still holds the previous one.
fn note_login_rotation(ctx: &Ctx, key: &ApiKey) {
    let orphaned = kenari_exec::children::mark_orphans(&ctx.paths, &childkeys::fingerprint(key))
        .unwrap_or_default();
    if !orphaned.is_empty() {
        ctx.out.warn(&t!(
            "login.orphaned",
            list = orphaned.join(", "),
            url = credentials::KEYS_URL
        ));
    }
    if let Some(copies) = secret_copy_paths(ctx, true) {
        ctx.out.warn(&t!("login.stale_copies", copies = copies));
    }
}

fn browser_login(ctx: &Ctx) -> Result<ApiKey> {
    // Ctrl-C handling lives in `login_loopback`: it only sets a cancel flag.
    let host = hostname();
    let mut stdout = std::io::stdout();
    login_loopback_with(&ctx.gateway, &host, true, &mut stdout, &login_text())
}

/// A label for the approval page ("which machine is this?"). Never fails.
fn hostname() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    if let Ok(v) = std::fs::read_to_string("/etc/hostname") {
        if !v.trim().is_empty() {
            return v.trim().to_string();
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "this machine".to_string())
}

/// Where a key was written.
pub struct Stored {
    pub kind: KeySource,
    /// The keychain looked usable but refused the write, so the file store took it.
    pub keychain_failed: bool,
}

/// Write to `store`; when a keychain that looked usable fails at write time, use the
/// file store rather than lose the login.
pub fn store_key_in(store: &dyn CredentialStore, paths: &Paths, key: &ApiKey) -> Result<Stored> {
    let kind = store.kind();
    match store.set(key) {
        Ok(()) => Ok(Stored {
            kind,
            keychain_failed: false,
        }),
        Err(e) if kind == KeySource::Keychain && is_keychain_unavailable(&e) => {
            FileStore::new(paths).set(key)?;
            Ok(Stored {
                kind: KeySource::File,
                keychain_failed: true,
            })
        }
        Err(e) => Err(e),
    }
}

/// Paths of plain-text key copies the manifest knows about, comma separated: those of
/// setups that hold the login key itself, or the rest (a per-tool key is not the login's).
fn secret_copy_paths(ctx: &Ctx, login_key: bool) -> Option<String> {
    let manifest = Manifest::read(&ctx.paths).ok()?;
    let paths: Vec<String> = manifest
        .harnesses
        .values()
        .filter(|record| (record.key_kind == Some(KeyKind::Login)) == login_key)
        .flat_map(|record| record.secret_copies.iter())
        // Backups are kenari's own copies, deleted by logout and remove, not places a
        // harness reads the key from.
        .filter(|copy| copy.kind == SecretKind::File)
        .map(|copy| copy.path.display().to_string())
        .collect();
    (!paths.is_empty()).then(|| paths.join(", "))
}

pub fn logout(ctx: &Ctx, args: &LogoutArgs) -> Result<i32> {
    // Logout revokes the per-tool keys and forgets their records before it deletes the login
    // key. A manifest from a newer kenari cannot be changed by this build, so none of that
    // could be done and the login key would be gone: stop first (M4-39).
    Manifest::read(&ctx.paths)?.ensure_writable(&ctx.paths)?;
    // Revokes an earlier logout left pending are finished first, with the keys that made them.
    retry_pending_revokes(ctx);
    // While the login key is still here: the per-tool keys it made are revoked with it
    // (docs/m4-spec.md D1). Best effort; what cannot be revoked is remembered and named.
    let stored = credentials::stored_key(&RealEnv, &ctx.paths)
        .ok()
        .flatten()
        .map(|(key, _)| key);
    let revoked = revoke_children(ctx, stored.as_ref());
    settle_unfinished_revokes(ctx, stored.as_ref(), args.forget_now);
    // Every store, not just the one login writes to: resolution reads the keychain and
    // then the file, so clearing one could let the other's key become the active one.
    // That includes the keychain when the file store is forced (R16): the variable picks
    // where login writes, and unsetting it must not revive an old keychain key. Tests
    // isolate the keychain with KENARI_KEYCHAIN_SERVICE instead.
    let report = credentials::clear_all(&RealEnv, &ctx.paths);
    let mut removed: Vec<String> = Vec::new();
    if report.keychain == Cleared::Removed {
        removed.push(t!("persist.store.keychain"));
    }
    if report.file == Cleared::Removed {
        removed.push(ctx.paths.credentials_file().display().to_string());
    }
    let failures = report.failures();
    if !failures.is_empty() {
        let failed: Vec<String> = failures
            .iter()
            .map(|(store, why)| format!("{store}: {why}"))
            .collect();
        let failed = crate::i18n::join_items(&failed);
        return Err(Error::msg(if removed.is_empty() {
            t!("logout.remove_failed", failed = failed)
        } else {
            t!(
                "logout.remove_failed_partly",
                places = crate::i18n::join_and(&removed),
                failed = failed
            )
        }));
    }

    if removed.is_empty() {
        ctx.out.ok(&t!("logout.done_nothing"));
    } else {
        ctx.out
            .ok(&t!("logout.done", places = crate::i18n::join_and(&removed)));
    }
    if ctx.var(kenari_core::endpoint::KEY_ENV).is_some() {
        ctx.out.warn(&t!("logout.env_still_set"));
    }
    purge_backups(ctx);
    // Copies of the login key itself are not revoked by anything logout does: they are
    // still keys to the whole account (M4-34).
    if let Some(copies) = secret_copy_paths(ctx, true) {
        ctx.out.warn(&t!(
            "logout.login_key_copies",
            copies = copies,
            url = credentials::KEYS_URL
        ));
    }
    if let Some(copies) = secret_copy_paths(ctx, false) {
        ctx.out.warn(&if revoked.is_empty() {
            t!("logout.copies_left", copies = copies)
        } else {
            t!(
                "logout.copies_left_revoked",
                copies = copies,
                revoked = revoked.join(", ")
            )
        });
    }
    note_held_keys(ctx);
    Ok(0)
}

/// Keys the person already had where kenari wrote its own are kept by logout: `remove` needs
/// them to put the files back (M4-13). Said, with where they are.
fn note_held_keys(ctx: &Ctx) {
    let Ok(manifest) = Manifest::read(&ctx.paths) else {
        return;
    };
    for (id, record) in &manifest.harnesses {
        if record.held.is_empty() {
            continue;
        }
        let files: Vec<String> = record
            .held
            .iter()
            .map(|h| format!("{} ({})", h.path.display(), h.prefix))
            .collect();
        ctx.out.warn(&t!(
            "logout.held_key",
            files = files.join(", "),
            id = id,
            place = if ctx.file_store_forced() {
                ctx.paths.child_keys_file().display().to_string()
            } else {
                t!("logout.held_place")
            }
        ));
    }
}

/// What a logout does about the revokes it could not make (M4-11 b). A pending revoke needs
/// the login key that made the child, and the logout is about to delete it. Unless asked to
/// forget now, the login key is kept in a separate slot used only to finish those revokes,
/// and deleted by the command that does the last one. `--forget-now` drops it at once and
/// lists the children by label, to revoke from the dashboard: revoking the login key there
/// revokes them too.
fn settle_unfinished_revokes(ctx: &Ctx, stored: Option<&ApiKey>, forget_now: bool) {
    let Ok(manifest) = Manifest::read(&ctx.paths) else {
        return;
    };
    if manifest.pending_revoke.is_empty() {
        return;
    }
    let describe = |p: &childkeys::PendingRevoke| format!("{} ({})", p.harness, p.label);
    if forget_now {
        let mut parents: Vec<&str> = Vec::new();
        for pending in &manifest.pending_revoke {
            if !parents.contains(&pending.parent.as_str()) {
                parents.push(&pending.parent);
            }
        }
        for fp in parents {
            let _ = drop_retiring(ctx, fp);
        }
        let labels: Vec<String> = manifest.pending_revoke.iter().map(describe).collect();
        for pending in &manifest.pending_revoke {
            let _ = kenari_exec::children::clear_pending(&ctx.paths, &pending.id);
        }
        ctx.out.warn(&tn!(
            "logout.forget_now",
            labels.len(),
            labels = crate::i18n::join_items(&labels),
            url = credentials::KEYS_URL
        ));
        return;
    }
    let Some(stored) = stored else {
        return;
    };
    let fp = childkeys::fingerprint(stored);
    let waiting: Vec<String> = manifest
        .pending_revoke
        .iter()
        .filter(|p| p.parent == fp)
        .map(describe)
        .collect();
    if waiting.is_empty() {
        return;
    }
    match keep_retiring(ctx, stored) {
        Ok(()) => ctx.out.warn(&tn!(
            "logout.keeping",
            waiting.len(),
            list = crate::i18n::join_items(&waiting)
        )),
        Err(e) => ctx.out.warn(&tn!(
            "logout.keep_failed",
            waiting.len(),
            why = e,
            list = crate::i18n::join_items(&waiting),
            url = credentials::KEYS_URL
        )),
    }
}

/// Revoke every per-tool key kenari recorded, then forget them locally. Returns the
/// harnesses whose key was dealt with. A revoke that cannot be made (offline, an earlier
/// login) is said so and remembered (`pending_revoke`); the key is forgotten either way.
/// Each child is revoked with the login that made it: the stored one, or the one in the
/// environment when that is the parent (M4-26), never the environment's by default.
fn revoke_children(ctx: &Ctx, stored: Option<&ApiKey>) -> Vec<String> {
    let Ok(manifest) = Manifest::read(&ctx.paths) else {
        return Vec::new();
    };
    if manifest.children.is_empty() {
        return Vec::new();
    }
    let keys = Keys::new(ctx);
    let mut parents: Vec<ApiKey> = stored.cloned().into_iter().collect();
    if let Some((env_key, _)) = ctx.key().ok().flatten() {
        if !parents
            .iter()
            .any(|k| childkeys::fingerprint(k) == childkeys::fingerprint(&env_key))
        {
            parents.push(env_key);
        }
    }
    let client_for = |key: &ApiKey| {
        Client::with_timeouts(
            ctx.gateway.clone(),
            Some(key.clone()),
            QUIET_CONNECT,
            QUIET_TOTAL,
        )
    };
    let mut unreachable: Option<String> = None;
    let mut done = Vec::new();
    for (harness, record) in &manifest.children {
        // Under the target lock, and only if the target still has the child this logout
        // looked at: one a setup made meanwhile is not this logout's to revoke or forget
        // (M4-37).
        let step = kenari_exec::children::with_current(&ctx.paths, harness, &record.id, |record| {
            let parent = parents
                .iter()
                .find(|k| childkeys::fingerprint(k) == record.parent);
            let outcome = match (parent, &unreachable) {
                // Made under a login this machine does not hold: only the dashboard can.
                (None, _) if !parents.is_empty() => Revoked::Dashboard,
                (None, _) => keys.remember(harness, record, t!("persist.not_logged_in")),
                // One connection failure is enough: the rest would fail the same way, and
                // each costs a timeout.
                (Some(_), Some(why)) => keys.remember(harness, record, why.clone()),
                (Some(parent), None) => {
                    let client = client_for(parent);
                    keys.revoke_or_remember(harness, record, Some(parent), Some(&client))
                }
            };
            say_revoked(ctx, harness, record, &outcome);
            let forgotten = keys.forget(harness, &record.id);
            (outcome, forgotten)
        });
        match step {
            Ok(Some((outcome, forgotten))) => {
                if let Revoked::Pending(why) | Revoked::Unnoted(why) = &outcome {
                    unreachable.get_or_insert_with(|| why.clone());
                }
                if let Err(e) = forgotten {
                    ctx.out
                        .warn(&t!("remove.forget_failed", id = harness, why = e));
                }
                done.push(harness.clone());
            }
            Ok(None) => ctx.out.warn(&t!(
                "logout.key_changed",
                harness = harness,
                url = credentials::KEYS_URL
            )),
            Err(e) => ctx
                .out
                .warn(&t!("logout.cannot_take", harness = harness, why = e)),
        }
    }
    done
}

/// Delete the backups kenari took of files that held the key (R2). The files a harness
/// reads the key from are the user's, so they are only listed; these are kenari's own.
/// A failure here is a warning: the key itself is already gone from every store.
fn purge_backups(ctx: &Ctx) {
    match purge_key_backups(&ctx.paths, &InstallOpts::default()) {
        Ok(purged) => {
            if !purged.removed.is_empty() {
                ctx.out
                    .note(&tn!("logout.backups_removed", purged.removed.len()));
            }
            for (path, why) in &purged.failed {
                ctx.out.warn(&t!(
                    "logout.backup_failed",
                    why = why,
                    path = path.display()
                ));
            }
        }
        Err(e) => ctx.out.warn(&t!("logout.backups_unknown", why = e)),
    }
}

pub fn whoami(ctx: &Ctx, json: bool) -> Result<i32> {
    let (key, source) = ctx.key()?.ok_or(Error::LoginRequired)?;
    let who = ctx.client(Some(key)).whoami()?;
    if json {
        say!("{}", fmt::json(&whoami_json(&who, source)));
    } else {
        print_whoami(ctx, &who, source);
    }
    Ok(0)
}

fn whoami_json(who: &Whoami, source: KeySource) -> serde_json::Value {
    let window = |w: &kenari_core::gateway::QuotaWindow| json!({"used_rp": w.used_rp, "remaining_rp": w.remaining_rp, "resets_at": w.resets_at});
    let plan = who.quota.plan.as_ref().map(|plan| {
        let windows: serde_json::Map<String, serde_json::Value> = plan
            .windows
            .present()
            .into_iter()
            .map(|(name, w)| (name.to_string(), window(w)))
            .collect();
        json!({"name": plan.name, "windows": windows})
    });
    let coupon = who.quota.coupon.as_ref().map(|c| {
        json!({
            "name": c.name, "used_rp": c.used_rp, "remaining_rp": c.remaining_rp,
            "expires_at": c.expires_at, "scope_models": c.scope_models,
        })
    });
    json!({
        "gateway": who.gateway,
        "key": who.key,
        "key_source": match source {
            KeySource::Env => "env",
            KeySource::Keychain => "keychain",
            KeySource::File => "file",
        },
        "balance": {
            "balance_micro_idr": who.balance.balance_micro_idr,
            "reserved_micro_idr": who.balance.reserved_micro_idr,
            "available_micro_idr": who.balance.available_micro_idr,
            "currency": who.balance.currency,
        },
        "plan": plan,
        "coupon": coupon,
    })
}

fn print_whoami(ctx: &Ctx, who: &Whoami, source: KeySource) {
    let row = |label: String, value: String| say!("{label:<9} {value}");
    row(t!("whoami.label.gateway"), who.gateway.clone());
    row(
        t!("whoami.label.key"),
        format!("{} ({})", who.key, ctx.describe_source(source)),
    );
    let b = &who.balance;
    row(
        t!("whoami.label.balance"),
        t!(
            "whoami.balance",
            available = fmt::rp(micro_idr_to_rp(b.available_micro_idr)),
            balance = fmt::rp(micro_idr_to_rp(b.balance_micro_idr)),
            reserved = fmt::rp(micro_idr_to_rp(b.reserved_micro_idr))
        ),
    );
    match &who.quota.plan {
        Some(plan) => {
            row(t!("whoami.label.plan"), plan.name.clone());
            for (name, w) in plan.windows.present() {
                let label = match name {
                    "five_hour" => t!("whoami.window.five_hour"),
                    "week" => t!("whoami.window.week"),
                    "month" => t!("whoami.window.month"),
                    other => other.to_string(),
                };
                say!(
                    "  {label:<8} {}",
                    t!(
                        "whoami.window",
                        left = fmt::rp(w.remaining_rp),
                        used = fmt::rp(w.used_rp),
                        resets = w.resets_at
                    )
                );
            }
        }
        None => row(t!("whoami.label.plan"), t!("whoami.plan_none")),
    }
    if let Some(coupon) = &who.quota.coupon {
        let left = coupon.remaining_rp.map_or_else(
            || t!("whoami.coupon.unlimited"),
            |r| t!("whoami.coupon.left", amount = fmt::rp(r)),
        );
        row(
            t!("whoami.label.coupon"),
            t!(
                "whoami.coupon",
                name = coupon.name,
                left = left,
                expires = coupon.expires_at
            ),
        );
    }
}

/// The sentences the login flow of `kenari-core` prints, in the language of the process.
fn login_text() -> LoginText {
    LoginText {
        open_url: t!("login.text.open_url"),
        // The library fills in the address of the page where keys are made.
        create_key: t!("login.text.create_key", url = "{url}"),
        paste_prompt: format!("{} ", t!("login.text.paste_prompt")),
        no_key: t!("login.text.no_key", url = "{url}"),
        timed_out: t!("login.text.timed_out"),
        cancelled: t!("login.text.cancelled"),
        cancelled_key_made: t!("login.text.cancelled_key_made", url = "{url}"),
    }
}
