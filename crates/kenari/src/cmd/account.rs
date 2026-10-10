//! `login`, `logout` and `whoami`.

use kenari_core::childkeys::{self, KeyKind};
use kenari_core::credentials::{
    self, is_keychain_unavailable, ApiKey, Cleared, CredentialStore, FileStore, KeySource,
};
use kenari_core::gateway::{micro_idr_to_rp, Client, Whoami};
use kenari_core::login::{login_loopback, read_api_key};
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

const ARGV_KEY_REJECTED: &str = "--api-key takes no value: a key passed on the command line is \
recorded in your shell history and visible in `ps`. Run `kenari login --api-key` and paste at the \
prompt, or pipe it: echo \"$KENARI_KEY\" | kenari login --api-key";

pub fn login(ctx: &Ctx, args: &LoginArgs) -> Result<i32> {
    if let Some(flag) = args.removed_flag() {
        return Err(Error::msg(format!(
            "--{flag} was removed. On a machine with no browser, run `kenari login --api-key` \
and paste a key from https://kenari.id/keys.\nusage: kenari login [--api-key]"
        )));
    }
    let key = match args.api_key.as_deref() {
        Some(value) if !value.is_empty() => return Err(Error::msg(ARGV_KEY_REJECTED)),
        Some(_) => read_api_key(stdin_is_tty())?,
        None => browser_login(ctx)?,
    };
    let store = ctx.credential_store();
    let stored = store_key_in(store.as_ref(), &ctx.paths, &key)?;

    ctx.out.ok(&format!("logged in ({})", key.masked()));
    ctx.out
        .note(&format!("stored in {}", ctx.describe_source(stored.kind)));
    if stored.kind == KeySource::File && (stored.keychain_failed || !ctx.file_store_forced()) {
        ctx.out.note(
            "note: no OS keychain is available here, so the key is in a private file instead",
        );
    }
    if ctx.var(kenari_core::endpoint::KEY_ENV).is_some() {
        ctx.out.warn(
            "KENARI_API_KEY is set in your environment and takes precedence over the stored key",
        );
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
        ctx.out.warn(&format!(
            "the per-tool keys of {} were made under a different login. Run `kenari sync` to give each a new key under this one (the old ones can only be revoked in the dashboard: {})",
            orphaned.join(", "),
            credentials::KEYS_URL
        ));
    }
    if let Some(copies) = secret_copy_paths(ctx, true) {
        ctx.out.warn(&format!(
            "plain-text copies of your login key recorded in the manifest still hold the previous \
             key: {copies}. Run `kenari sync` to give each target a key of its own (kenari never \
             writes the new login key into a target)"
        ));
    }
}

fn browser_login(ctx: &Ctx) -> Result<ApiKey> {
    // Ctrl-C handling lives in `login_loopback`: it only sets a cancel flag.
    let host = hostname();
    let mut stdout = std::io::stdout();
    login_loopback(&ctx.gateway, &host, true, &mut stdout)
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
        removed.push("the OS keychain".to_string());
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
        let done = if removed.is_empty() {
            String::new()
        } else {
            format!(" (the key was removed from {})", removed.join(" and "))
        };
        return Err(Error::msg(format!(
            "could not remove every stored key{done}: {}. Fix that, then run: kenari logout",
            failed.join("; ")
        )));
    }

    if removed.is_empty() {
        ctx.out.ok("logged out (no stored key was found)");
    } else {
        ctx.out.ok(&format!(
            "logged out (removed the key from {})",
            removed.join(" and ")
        ));
    }
    if ctx.var(kenari_core::endpoint::KEY_ENV).is_some() {
        ctx.out.warn(
            "KENARI_API_KEY is still set in your environment, so kenari still has a key. Unset it \
             to finish logging out",
        );
    }
    purge_backups(ctx);
    // Copies of the login key itself are not revoked by anything logout does: they are
    // still keys to the whole account (M4-34).
    if let Some(copies) = secret_copy_paths(ctx, true) {
        ctx.out.warn(&format!(
            "these files still hold your login key, which is still valid after logout and opens your whole account: {copies}. Run `kenari remove --all` before the next logout to take it out, or revoke it in the dashboard ({}), where revoking it also revokes the per-tool keys it made",
            credentials::KEYS_URL
        ));
    }
    if let Some(copies) = secret_copy_paths(ctx, false) {
        let hint = if revoked.is_empty() {
            String::new()
        } else {
            format!(
                " The keys in them for {} are revoked or no longer kept by kenari.",
                revoked.join(", ")
            )
        };
        ctx.out.warn(&format!(
            "plain-text copies of your key recorded in the manifest were left in place: {copies}.{hint} \
             `kenari remove --all` puts those files back as they were; or delete the copies by hand"
        ));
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
        ctx.out.warn(&format!(
            "kenari keeps a key you already had in {} (it is yours, and `kenari remove {id}` puts it back there), in {} next to kenari's other private files. Logging out does not delete it",
            files.join(", "),
            if ctx.file_store_forced() {
                ctx.paths.child_keys_file().display().to_string()
            } else {
                "the OS keychain, or the private child-keys file".to_string()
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
        ctx.out.warn(&format!(
            "dropped your login key without revoking {} per-tool key{} it made: {}. Revoke them in the dashboard ({}); revoking the login key there revokes them too",
            labels.len(),
            if labels.len() == 1 { "" } else { "s" },
            labels.join("; "),
            credentials::KEYS_URL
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
        Ok(()) => ctx.out.warn(&format!(
            "kenari keeps your login key in a separate slot of its own, only to finish revoking {} key{} it could not reach Kenari to revoke: {}. Nothing else uses it. The next kenari command that can reach Kenari revokes them and deletes it; `kenari logout --forget-now` deletes it at once",
            waiting.len(),
            if waiting.len() == 1 { "" } else { "s" },
            waiting.join("; ")
        )),
        Err(e) => ctx.out.warn(&format!(
            "could not keep your login key to finish revoking {} key{} ({e}): {}. Revoke them in the dashboard ({}); revoking the login key there revokes them too",
            waiting.len(),
            if waiting.len() == 1 { "" } else { "s" },
            waiting.join("; "),
            credentials::KEYS_URL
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
                (None, _) => keys.remember(harness, record, "you are not logged in".to_string()),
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
                    ctx.out.warn(&format!(
                        "could not forget the key of {harness} in the credential store: {e}"
                    ));
                }
                done.push(harness.clone());
            }
            Ok(None) => ctx.out.warn(&format!(
                "the key of {harness} changed while you were logging out, so logout left the new one alone: it was made under the login you are logging out of, so revoke it in the dashboard ({}) if you do not use it",
                credentials::KEYS_URL
            )),
            Err(e) => ctx.out.warn(&format!(
                "could not take the key of {harness} to revoke it ({e}). Run: kenari logout"
            )),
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
                ctx.out.note(&format!(
                    "removed {} backup{} of config files that held your key",
                    purged.removed.len(),
                    if purged.removed.len() == 1 { "" } else { "s" }
                ));
            }
            for (path, why) in &purged.failed {
                ctx.out.warn(&format!(
                    "could not delete a backup that holds your key ({why}). Delete it by hand: {}",
                    path.display()
                ));
            }
        }
        Err(e) => ctx.out.warn(&format!(
            "could not look for backups that hold your key ({e}). Run: kenari logout"
        )),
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
    let row = |label: &str, value: String| say!("{label:<9} {value}");
    row("gateway", who.gateway.clone());
    row(
        "key",
        format!("{} ({})", who.key, ctx.describe_source(source)),
    );
    let b = &who.balance;
    row(
        "balance",
        format!(
            "{} available ({} balance, {} reserved)",
            fmt::rp(micro_idr_to_rp(b.available_micro_idr)),
            fmt::rp(micro_idr_to_rp(b.balance_micro_idr)),
            fmt::rp(micro_idr_to_rp(b.reserved_micro_idr)),
        ),
    );
    match &who.quota.plan {
        Some(plan) => {
            row("plan", plan.name.clone());
            for (name, w) in plan.windows.present() {
                let label = match name {
                    "five_hour" => "5 hours",
                    "week" => "week",
                    "month" => "month",
                    other => other,
                };
                say!(
                    "  {label:<8} {} left, {} used, resets {}",
                    fmt::rp(w.remaining_rp),
                    fmt::rp(w.used_rp),
                    w.resets_at
                );
            }
        }
        None => row("plan", "none (pay as you go)".to_string()),
    }
    if let Some(coupon) = &who.quota.coupon {
        let left = coupon
            .remaining_rp
            .map_or("no spending limit".to_string(), |r| {
                format!("{} left", fmt::rp(r))
            });
        row(
            "coupon",
            format!("{} ({left}, expires {})", coupon.name, coupon.expires_at),
        );
    }
}
