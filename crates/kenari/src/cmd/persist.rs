//! What `setup`, `sync`, `remove`, `doctor`, `logout` and `env` share about persistent
//! targets (docs/m4-spec.md D1 and D2): the life of a per-tool child key, the consent a
//! plain-text copy needs, and how an executor report is shown.
//!
//! The rules, in one place:
//!
//! - One child per (harness id, host). It is minted the first time a setup needs a key,
//!   reused by every later `setup` and `sync`, and revoked by `remove`.
//! - The key is in the credential store (`ChildSecrets`); the manifest records the server's
//!   id and a short prefix, and the fingerprint of the login that minted it.
//! - A child is replaced, not reused, when it belongs to an earlier login (orphaned), when
//!   the server no longer lists it (revoked in the dashboard) or when its key is gone from
//!   the credential store. The old one is revoked after the new one is in place.
//! - A revoke that cannot be made is remembered (`pending_revoke`) and retried quietly by
//!   every later command that has a connection.

use std::io::Write;
use std::time::Duration;

use kenari_core::catalog::Catalog;
use kenari_core::childkeys::{
    self, fingerprint, short_prefix, ChildInfo, ChildKeyError, ChildRecord, ChildStore, Minted,
    PendingRevoke,
};
use kenari_core::config::Config;
use kenari_core::credentials::ApiKey;
use kenari_core::gateway::Client;
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Error, ModelSpec, Result};
use kenari_exec::children;
use kenari_exec::install::{Action, Report};
use kenari_exec::manifest::Manifest;
use kenari_plan::{Detection, Harness, InstallCx, InstallPlan, KeyPlacement, PlanError, SharedCx};

use crate::ctx::{now, say, stdout_is_tty, Ctx};
use crate::i18n::t;
use crate::prompt::{ask_yes_no, Prompt};

/// What a plan is rendered from: the live catalog, this machine, and what `kenari configure`
/// saved. Owned in one place so every plan of a command sees the same.
pub struct Render {
    pub models: Vec<ModelSpec>,
    pub config: Config,
    home: std::path::PathBuf,
    cwd: std::path::PathBuf,
    env: std::collections::BTreeMap<String, String>,
    client: String,
    key_env: String,
}

impl Render {
    pub fn new(ctx: &Ctx, catalog: Catalog) -> Result<Render> {
        let home = RealEnv
            .home_dir()
            .unwrap_or_else(|| ctx.paths.legacy_home.clone());
        Ok(Render {
            models: catalog.models,
            config: ctx.load_config()?,
            home,
            cwd: std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
            env: crate::cmd::run::text_env(std::env::vars_os()),
            client: format!("kenari/{}", env!("CARGO_PKG_VERSION")),
            key_env: kenari_core::endpoint::new_key_env()?,
        })
    }

    fn with_shared<T>(
        &self,
        ctx: &Ctx,
        harness: &dyn Harness,
        f: impl FnOnce(SharedCx<'_>) -> T,
    ) -> Result<T> {
        crate::cmd::routing::validate_harness_table(&self.config, harness)?;
        let choices = crate::cmd::run::saved_choices(&self.config, harness)?;
        Ok(f(SharedCx {
            gateway: &ctx.gateway,
            catalog: &self.models,
            now: now(),
            os: RealEnv.os(),
            home: &self.home,
            cwd: &self.cwd,
            env: &self.env,
            choices: &choices,
            client: &self.client,
            attribution: self.config.defaults.attribution.unwrap_or(true),
            key_env: &self.key_env,
        }))
    }

    /// The person's home, which a collapsed line shows as `~`.
    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    /// The install plan of `harness` holding the key the way `placement` says.
    pub fn plan(
        &self,
        ctx: &Ctx,
        harness: &dyn Harness,
        detection: &Detection,
        placement: KeyPlacement,
    ) -> Result<InstallPlan> {
        self.with_shared(ctx, harness, |shared| {
            harness.install(&InstallCx {
                shared,
                detection,
                placement,
            })
        })?
        .map_err(plan_error)
    }

    /// The manual steps of `harness`.
    pub fn guide(&self, ctx: &Ctx, harness: &dyn Harness) -> Result<kenari_plan::Guide> {
        self.with_shared(ctx, harness, |shared| harness.guide(&shared))
    }
}

fn plan_error(error: PlanError) -> Error {
    Error::msg(error.to_string())
}

/// A key-shaped string that goes to a dry run and is never written anywhere: a plan with a
/// copy of the key needs one to be checked.
pub const DRY_RUN_KEY: &str = "kn-dryrun0dryrun0dryrun0";

/// Where a key the person already had in a slot kenari replaces is kept for restore (M4-13):
/// the credential store, never the manifest.
pub const HELD_KEYS: kenari_exec::install::HeldStore = kenari_exec::install::HeldStore::Credentials;

/// How long a quiet retry of a pending revoke may take.
pub const QUIET_CONNECT: Duration = Duration::from_secs(2);
pub const QUIET_TOTAL: Duration = Duration::from_secs(4);

/// `literal`, `paste` or `env:<VARIABLE>`: how a record says a target holds its key.
pub fn placement_name(placement: KeyPlacement) -> String {
    match placement {
        KeyPlacement::Literal => "literal".to_string(),
        KeyPlacement::Paste => "paste".to_string(),
        KeyPlacement::Env(variable) => format!("env:{variable}"),
    }
}

/// The placement a record names, if the module still offers it.
pub fn placement_from(harness: &dyn Harness, name: &str) -> Option<KeyPlacement> {
    harness
        .key_placements()
        .iter()
        .copied()
        .find(|p| placement_name(*p) == name)
}

/// Why a target needs a new child instead of the one it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It has none yet.
    NoChild,
    /// It was minted under a login this machine no longer holds.
    Orphaned,
    /// The server does not list it: it was revoked.
    Revoked,
    /// Its key is gone from the credential store (a cleared keychain, a deleted file).
    KeyLost,
}

impl Why {
    pub fn sentence(self) -> String {
        match self {
            Why::NoChild => t!("persist.why.no_child"),
            Why::Orphaned => t!("persist.why.orphaned"),
            Why::Revoked => t!("persist.why.revoked"),
            Why::KeyLost => t!("persist.why.key_lost"),
        }
    }
}

/// Decide whether `harness` needs a new child. `listed` is the server's list of the login's
/// active children when it was asked; without it a revoked child cannot be noticed.
pub fn why_new_child(
    manifest: &Manifest,
    secrets: &childkeys::ChildSecrets,
    harness: &str,
    login_fp: &str,
    listed: Option<&[ChildInfo]>,
) -> Result<Option<Why>> {
    let Some(record) = manifest.children.get(harness).filter(|r| !r.forget_pending) else {
        return Ok(Some(Why::NoChild));
    };
    if record.orphaned || record.parent != login_fp {
        return Ok(Some(Why::Orphaned));
    }
    if let Some(listed) = listed {
        if !listed.iter().any(|c| c.id == record.id) {
            return Ok(Some(Why::Revoked));
        }
    }
    // The one store the record names, and a secret that is this child's: a stand-in left
    // by another run (a revoked key from a session without a keychain) is not it (M4-12).
    match secrets.get(harness, record.store)? {
        Some((key, _)) if short_prefix(key.expose()) == record.prefix => Ok(None),
        _ => Ok(Some(Why::KeyLost)),
    }
}

/// The child a target will hold, and what making it replaced.
pub struct Obtained {
    pub key: ApiKey,
    pub record: ChildRecord,
    /// A new key was minted for this call.
    pub minted: bool,
    /// Why it was minted, when it was.
    pub why: Option<Why>,
    /// The record this one replaced; to be revoked once the new key is in place.
    pub replaced: Option<ChildRecord>,
    previous_secret: Option<ApiKey>,
}

/// The state of the child keys on this machine for one command.
pub struct Keys<'a> {
    pub ctx: &'a Ctx,
    pub secrets: childkeys::ChildSecrets,
    pub host: String,
}

impl<'a> Keys<'a> {
    pub fn new(ctx: &'a Ctx) -> Keys<'a> {
        Keys {
            ctx,
            secrets: ctx.child_secrets(),
            host: childkeys::host_name(),
        }
    }

    pub fn manifest(&self) -> Result<Manifest> {
        Manifest::read(&self.ctx.paths)
    }

    /// The child of `harness`: the one it has, or a new one minted now. `Err` is the
    /// reason none could be made, in the words the person should read.
    pub fn child(
        &self,
        harness: &str,
        login: &ApiKey,
        client: &Client,
        listed: Option<&[ChildInfo]>,
    ) -> std::result::Result<Obtained, ChildKeyError> {
        let fp = fingerprint(login);
        let manifest = self
            .manifest()
            .map_err(|e| ChildKeyError::Invalid(e.to_string()))?;
        let why = why_new_child(&manifest, &self.secrets, harness, &fp, listed)
            .map_err(|e| ChildKeyError::Invalid(e.to_string()))?;
        let Some(why) = why else {
            let record = manifest.children[harness].clone();
            let key = self
                .secrets
                .get(harness, record.store)
                .map_err(|e| ChildKeyError::Invalid(e.to_string()))?
                .map(|(key, _)| key)
                .ok_or_else(|| ChildKeyError::Invalid(t!("persist.key_missing")))?;
            return Ok(Obtained {
                key,
                record,
                minted: false,
                why: None,
                replaced: None,
                previous_secret: None,
            });
        };
        let previous_record = manifest.children.get(harness).cloned();
        let previous_secret = previous_record
            .as_ref()
            .and_then(|r| self.secrets.get(harness, r.store).ok().flatten())
            .map(|(k, _)| k);
        let minted = childkeys::mint(client, harness, &self.host)?;
        // From here a failure takes the new key back: it was never put anywhere.
        let store = match self.secrets.set(harness, &minted.key) {
            Ok(store) => store,
            Err(e) => {
                let record = record_of(&minted, &self.host, fp, None);
                return Err(self.take_back(
                    client,
                    harness,
                    &record,
                    &t!("persist.what.not_stored", why = e),
                ));
            }
        };
        let record = record_of(&minted, &self.host, fp, Some(store));
        let replaced = match children::record(&self.ctx.paths, harness, record.clone()) {
            Ok(replaced) => replaced,
            Err(e) => {
                // The record that is still in the manifest is the old one: its key goes
                // back where that record says it is, and a failure to do so is said.
                let restored =
                    self.put_back(harness, previous_record.as_ref(), previous_secret.as_ref());
                let mut what = t!("persist.what.not_recorded", why = e);
                if let Err(problem) = restored {
                    what.push_str(&format!("; {problem}"));
                }
                return Err(self.take_back(client, harness, &record, &what));
            }
        };
        Ok(Obtained {
            key: minted.key,
            record,
            minted: true,
            why: Some(why),
            replaced,
            previous_secret,
        })
    }

    /// A key was made and could not be put anywhere (M4-11 a): revoke it. A revoke that fails
    /// goes to `pending_revoke` with the child's id, so it is retried, listed by `doctor` and
    /// counted; the error says which of the two happened, and never claims a revoke that was
    /// not made.
    fn take_back(
        &self,
        client: &Client,
        harness: &str,
        record: &ChildRecord,
        what: &str,
    ) -> ChildKeyError {
        match childkeys::revoke(client, &record.id) {
            Ok(()) | Err(ChildKeyError::NotFound) => {
                ChildKeyError::Invalid(t!("persist.take_back.revoked", what = what))
            }
            Err(e) => {
                let advice = match self.remember(harness, record, e.to_string()) {
                    Revoked::Unnoted(_) => t!(
                        "persist.take_back.unnoted",
                        described = describe_child(record),
                        url = kenari_core::credentials::KEYS_URL
                    ),
                    _ => t!(
                        "persist.take_back.retry",
                        described = describe_child(record)
                    ),
                };
                ChildKeyError::Invalid(t!(
                    "persist.take_back.failed",
                    what = what,
                    why = e,
                    advice = advice
                ))
            }
        }
    }

    /// Put the secret `harness` had back (or none), after a key made for it was stored
    /// (M4-41). It goes to `named`, the store the old record names, so the record stays
    /// true; when that store cannot take it, it goes where it can. Returns the store it is
    /// in now (`None`: there is no secret), and `Err` says, in words for the person, what
    /// could not be put right.
    fn put_back_secret(
        &self,
        harness: &str,
        named: Option<ChildStore>,
        previous: Option<&ApiKey>,
    ) -> std::result::Result<Option<ChildStore>, String> {
        let Some(key) = previous else {
            return self
                .secrets
                .delete(harness)
                .map(|_| None)
                .map_err(|e| t!("persist.put_back.delete_failed", why = e));
        };
        let put = match named {
            Some(store) => self.secrets.set_in(harness, key, store).map(|()| store),
            None => self.secrets.set(harness, key),
        };
        match put {
            Ok(store) => Ok(Some(store)),
            Err(first) => self
                .secrets
                .set(harness, key)
                .map(Some)
                .map_err(|e| t!("persist.put_back.set_failed", first = first, why = e)),
        }
    }

    /// The recording of a new key failed, so the manifest still holds the old record: the
    /// old secret goes back to the store that record names, and the record is changed when
    /// it had to go elsewhere. Errors are said, never dropped.
    fn put_back(
        &self,
        harness: &str,
        record: Option<&ChildRecord>,
        previous: Option<&ApiKey>,
    ) -> std::result::Result<(), String> {
        let named = record.and_then(|r| r.store);
        let store = self.put_back_secret(harness, named, previous)?;
        match (record, store) {
            (Some(record), Some(store)) if named != Some(store) => {
                children::set_store_if(&self.ctx.paths, harness, &record.id, store).map_err(|e| {
                    t!(
                        "persist.put_back.record_differs",
                        store = store_name(store),
                        why = e
                    )
                })
            }
            _ => Ok(()),
        }
    }

    /// The setup did not happen: take a key made for it back. The key it had before, if
    /// any, is the one the target still holds.
    pub fn undo(&self, harness: &str, obtained: &Obtained, login: &ApiKey, client: &Client) {
        if !obtained.minted {
            return;
        }
        let _ = self.revoke_or_remember(harness, &obtained.record, Some(login), Some(client));
        match &obtained.replaced {
            Some(old) => {
                // The record is the new one's until this restores the old: the old secret
                // goes back to the store the old record names, and what cannot be put right
                // is said, not dropped.
                if let Err(problem) =
                    self.put_back(harness, Some(old), obtained.previous_secret.as_ref())
                {
                    self.ctx.out.warn(&problem);
                }
                if let Err(e) = children::record(&self.ctx.paths, harness, old.clone()) {
                    self.ctx.out.warn(&t!(
                        "persist.undo.record_failed",
                        described = describe_child(old),
                        why = e,
                        harness = harness
                    ));
                }
            }
            None => {
                if let Err(e) = self.forget(harness, &obtained.record.id) {
                    self.ctx.out.warn(&t!(
                        "persist.undo.forget_failed",
                        harness = harness,
                        why = e
                    ));
                }
            }
        }
    }

    /// Remember that the revoke of `record` is still to be made.
    pub fn remember(&self, harness: &str, record: &ChildRecord, why: String) -> Revoked {
        let pending = PendingRevoke {
            harness: harness.to_string(),
            id: record.id.clone(),
            prefix: record.prefix.clone(),
            label: record.label.clone(),
            parent: record.parent.clone(),
            since: now(),
        };
        match children::push_pending(&self.ctx.paths, pending) {
            Ok(()) => Revoked::Pending(why),
            Err(_) => Revoked::Unnoted(why),
        }
    }

    /// Revoke `record` with `login`, or remember to. Returns what happened.
    pub fn revoke_or_remember(
        &self,
        harness: &str,
        record: &ChildRecord,
        login: Option<&ApiKey>,
        client: Option<&Client>,
    ) -> Revoked {
        let (Some(login), Some(client)) = (login, client) else {
            return self.remember(harness, record, t!("persist.not_logged_in"));
        };
        if fingerprint(login) != record.parent {
            // Only the login that made a key can revoke it, and that login is not this one.
            return Revoked::Dashboard;
        }
        match childkeys::revoke(client, &record.id) {
            Ok(()) => Revoked::Done,
            // The login that made it was revoked, which revoked every key it made.
            Err(ChildKeyError::NotFound | ChildKeyError::Unauthorized { status: 401 }) => {
                Revoked::AlreadyGone
            }
            Err(e) => self.remember(harness, record, e.to_string()),
        }
    }

    /// Show a paste key once. The only place that fails is the terminal check inside
    /// [`show_paste_key`]; when it does, the key just made was never seen by anyone, so it
    /// is revoked again and forgotten rather than left live and unread (M4-8).
    pub fn show_or_take_back(
        &self,
        harness: &str,
        name: &str,
        into: &str,
        obtained: &Obtained,
        login: Option<&ApiKey>,
        client: Option<&Client>,
    ) -> Result<()> {
        let Err(e) = show_paste_key(name, into, &obtained.key) else {
            return Ok(());
        };
        let outcome = self.revoke_or_remember(harness, &obtained.record, login, client);
        say_revoked(self.ctx, harness, &obtained.record, &outcome);
        let _ = self.forget(harness, &obtained.record.id);
        Err(e)
    }

    /// Forget the child `id` of `harness`: its key first and its record last (M4-11 c), and
    /// only if the record still names `id` (M4-37). The caller holds the target lock. A key
    /// that cannot be deleted leaves the record marked `forget_pending`, so it is not lost
    /// track of: the next command tries again and `doctor` lists it.
    pub fn forget(&self, harness: &str, id: &str) -> Result<()> {
        match children::forget_child(&self.ctx.paths, &self.secrets, harness, id) {
            Ok(_) => Ok(()),
            Err(e) => Err(Error::msg(t!("persist.forget_failed", why = e))),
        }
    }
}

fn record_of(
    minted: &Minted,
    host: &str,
    parent: String,
    store: Option<ChildStore>,
) -> ChildRecord {
    ChildRecord {
        id: minted.id.clone(),
        prefix: short_prefix(&minted.prefix),
        label: minted.label.clone(),
        host: host.to_string(),
        created_at: minted.created_at,
        parent,
        orphaned: false,
        store,
        forget_pending: false,
    }
}

/// The outcome of revoking a child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revoked {
    Done,
    /// The server did not know the key (revoked already, or the login was).
    AlreadyGone,
    /// It could not be done now; remembered, and retried by later commands.
    Pending(String),
    /// It could not be done now, and the note to try again could not be saved either.
    Unnoted(String),
    /// It belongs to another login than the one this machine holds. Only the dashboard can
    /// revoke it from here.
    Dashboard,
}

/// Say what became of a child, in a line.
pub fn say_revoked(ctx: &Ctx, harness: &str, record: &ChildRecord, outcome: &Revoked) {
    let name = format!("{} ({})", short_prefix(&record.prefix), record.label);
    let url = kenari_core::credentials::KEYS_URL;
    match outcome {
        Revoked::Done => ctx
            .out
            .ok(&t!("persist.revoked.done", harness = harness, name = name)),
        Revoked::AlreadyGone => ctx.out.note(&t!(
            "persist.revoked.already",
            harness = harness,
            name = name
        )),
        Revoked::Pending(why) => ctx.out.warn(&t!(
            "persist.revoked.pending",
            harness = harness,
            name = name,
            why = why,
            url = url
        )),
        Revoked::Unnoted(why) => ctx.out.warn(&t!(
            "persist.revoked.unnoted",
            harness = harness,
            name = name,
            why = why,
            url = url
        )),
        Revoked::Dashboard => ctx.out.warn(&t!(
            "persist.revoked.dashboard",
            harness = harness,
            name = name,
            url = url
        )),
    }
}

/// The credential-store name of the login key a logout keeps (M4-11 b), one per parent
/// (M4-38): `retiring-login-<fingerprint>`. Kept only to finish the revokes that login's
/// children are waiting for, used for nothing else, deleted when its own last revoke is
/// done.
pub fn retiring_name(parent_fp: &str) -> String {
    format!("retiring-login-{parent_fp}")
}

/// The login key kept apart for the parent with fingerprint `parent_fp`, if there is one.
pub fn retiring_key(ctx: &Ctx, parent_fp: &str) -> Option<ApiKey> {
    ctx.child_secrets()
        .get(&retiring_name(parent_fp), None)
        .ok()
        .flatten()
        .map(|(key, _)| key)
        .filter(|key| fingerprint(key) == parent_fp)
}

/// Keep `key` apart, to finish the pending revokes of its children with. Another parent's
/// key kept earlier is not touched.
pub fn keep_retiring(ctx: &Ctx, key: &ApiKey) -> Result<()> {
    ctx.child_secrets()
        .set(&retiring_name(&fingerprint(key)), key)
        .map(|_| ())
}

/// Delete the key kept for the parent with fingerprint `parent_fp`.
pub fn drop_retiring(ctx: &Ctx, parent_fp: &str) -> Result<()> {
    ctx.child_secrets()
        .delete(&retiring_name(parent_fp))
        .map(|_| ())
}

/// Retry, quietly, what an earlier command could not finish: the secrets of children it
/// could not delete (local), and the revokes it could not make (network). A command that
/// cannot reach Kenari leaves the revokes where they are. Each is made with the key that made
/// the child: the login this machine holds, the stored one, or the one a logout kept apart
/// for that parent.
/// Run by the commands that may use the network and by none of the launch path (M4-30).
pub fn retry_pending_revokes(ctx: &Ctx) {
    // A manifest from a newer kenari is read-only to this build, and so is everything that
    // would be done on its say-so: no secret is deleted, no key revoked, before the version
    // is known to be one this build may act on (M4-39).
    let Ok(manifest) = Manifest::read(&ctx.paths) else {
        return;
    };
    if manifest.ensure_writable(&ctx.paths).is_err() {
        return;
    }
    retry_pending_forgets(ctx);
    // The copies of a key the person had that a remove or a sync could not delete (M4-36).
    let _ = kenari_exec::install::retry_held_releases(&ctx.paths, HELD_KEYS, QUIET_CONNECT);
    let Ok(manifest) = Manifest::read(&ctx.paths) else {
        return;
    };
    if manifest.pending_revoke.is_empty() {
        return;
    }
    let mut keys: Vec<ApiKey> = Vec::new();
    let mut add = |key: Option<ApiKey>| {
        if let Some(key) = key {
            if !keys.iter().any(|k| fingerprint(k) == fingerprint(&key)) {
                keys.push(key);
            }
        }
    };
    add(ctx.key().ok().flatten().map(|(k, _)| k));
    add(kenari_core::credentials::stored_key(&RealEnv, &ctx.paths)
        .ok()
        .flatten()
        .map(|(k, _)| k));
    let parents: Vec<String> = {
        let mut fps: Vec<String> = Vec::new();
        for pending in &manifest.pending_revoke {
            if !fps.contains(&pending.parent) {
                fps.push(pending.parent.clone());
            }
        }
        fps
    };
    for fp in &parents {
        add(retiring_key(ctx, fp));
    }
    for pending in &manifest.pending_revoke {
        let Some(parent) = keys.iter().find(|k| fingerprint(k) == pending.parent) else {
            continue;
        };
        let client = Client::with_timeouts(
            ctx.gateway.clone(),
            Some(parent.clone()),
            QUIET_CONNECT,
            QUIET_TOTAL,
        );
        match childkeys::revoke(&client, &pending.id) {
            Ok(()) | Err(ChildKeyError::NotFound | ChildKeyError::Unauthorized { status: 401 }) => {
                let _ = children::clear_pending(&ctx.paths, &pending.id);
            }
            // No connection: the rest would fail the same way, and each costs a timeout.
            Err(ChildKeyError::Network(_)) => break,
            Err(_) => {}
        }
    }
    if let Ok(after) = Manifest::read(&ctx.paths) {
        drop_retiring_if_done(ctx, &parents, &after);
    }
}

/// The login key a logout kept for a parent goes when no pending revoke is waiting for that
/// parent any more; the keys kept for other parents stay (M4-38).
fn drop_retiring_if_done(ctx: &Ctx, parents: &[String], manifest: &Manifest) {
    for fp in parents {
        if !manifest.pending_revoke.iter().any(|p| &p.parent == fp) {
            let _ = drop_retiring(ctx, fp);
        }
    }
}

/// Finish forgetting the children whose secret could not be deleted (M4-11 c). Each is taken
/// under its target lock and only if it is still the child that was waiting (M4-37).
fn retry_pending_forgets(ctx: &Ctx) {
    let Ok(manifest) = Manifest::read(&ctx.paths) else {
        return;
    };
    if !manifest.children.values().any(|c| c.forget_pending) {
        return;
    }
    children::retry_forgets(&ctx.paths, &ctx.child_secrets());
}

/// Consent to a plain-text copy of a key, for one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    Granted,
    Declined,
    /// Not asked: no terminal and no `--yes`.
    NotAsked,
}

/// The sentence that asks, naming every file the key will be written to.
pub fn copy_consent_text(target: &str, files: &[String], login_key: bool) -> String {
    let places = files.join(", ");
    if login_key {
        t!(
            "persist.consent.login_key",
            target = target,
            places = places
        )
    } else {
        t!(
            "persist.consent.child_key",
            target = target,
            places = places
        )
    }
}

/// Ask, or take `--yes` for the answer. Without a terminal and without `--yes` nothing is
/// asked and nothing is assumed.
pub fn ask_copy_consent(
    prompt: &mut dyn Prompt,
    yes: bool,
    interactive: bool,
    text: &str,
) -> Result<Consent> {
    if yes {
        return Ok(Consent::Granted);
    }
    if !interactive {
        return Ok(Consent::NotAsked);
    }
    prompt.say(text);
    Ok(if ask_yes_no(prompt, &t!("persist.consent.ask"), false)? {
        Consent::Granted
    } else {
        Consent::Declined
    })
}

/// Print the key once, for a person to paste, to the terminal and to nothing else (M4-8).
/// Raw on purpose: every other line kenari prints has key-shaped text masked, and this is
/// the one place a key is meant to be read. It is also the one place that checks there is a
/// person to read it: whatever path reached here (setup, sync after a logout and a login,
/// any later caller), a stdout that is a pipe or a file gets no key and an error that says
/// to run the command on a terminal.
pub fn show_paste_key(target: &str, into: &str, key: &ApiKey) -> Result<()> {
    if !stdout_is_tty() {
        return Err(not_a_terminal(target));
    }
    let mut out = std::io::stdout();
    write_paste_key(&mut out, target, into, key)
        .and_then(|()| out.flush())
        .map_err(|e| Error::msg(t!("persist.show_failed", why = e)))
}

fn not_a_terminal(target: &str) -> Error {
    Error::msg(t!("persist.paste_not_terminal", target = target))
}

fn write_paste_key(
    out: &mut dyn Write,
    target: &str,
    into: &str,
    key: &ApiKey,
) -> std::io::Result<()> {
    writeln!(out)?;
    writeln!(
        out,
        "{}",
        t!("persist.paste.intro", target = target, into = into)
    )?;
    writeln!(out)?;
    writeln!(out, "    {}", key.expose())?;
    writeln!(out)?;
    writeln!(out, "{}", t!("persist.paste.outro", target = target))?;
    Ok(())
}

/// A report as lines: what changed, what to do by hand, what kenari warns about. With
/// `diff`, the unified diff of each file.
pub fn print_report(ctx: &Ctx, report: &Report, diff: bool) {
    let verb = |action: Action| -> String {
        match action {
            Action::Created => t!("persist.verb.created"),
            Action::Updated => t!("persist.verb.updated"),
            Action::Unchanged => t!("persist.verb.unchanged"),
            Action::Removed => t!("persist.verb.removed"),
            Action::Ran => t!("persist.verb.ran"),
            Action::Undone => t!("persist.verb.undone"),
            Action::Opened => t!("persist.verb.opened"),
            Action::Printed => t!("persist.verb.printed"),
        }
    };
    // What was done, not a plan to read: many files in one directory are one line (M4-3).
    // A report with diffs (`--plan` of sync and remove) lists every path.
    let files: Vec<(usize, String, &std::path::Path)> = if diff {
        Vec::new()
    } else {
        report
            .changes
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                matches!(
                    c.action,
                    Action::Created | Action::Updated | Action::Removed | Action::Unchanged
                )
            })
            .map(|(i, c)| (i, verb(c.action), std::path::Path::new(&c.target)))
            .collect()
    };
    let home = RealEnv.home_dir();
    let runs = kenari_exec::describe::paths::collapse_with(
        files.iter().map(|(_, v, p)| (v.as_str(), *p)),
        home.as_deref(),
        &plan_words().files_under,
    );
    for (i, change) in report.changes.iter().enumerate() {
        let run = files
            .iter()
            .position(|(at, _, _)| *at == i)
            .and_then(|f| runs.iter().find(|r| r.members.contains(&f)));
        if let Some(run) = run {
            // Said once, at the first of its files.
            if files[run.members[0]].0 == i {
                say!("  {} {}", verb(change.action), run.text);
            }
            continue;
        }
        say!("  {} {}", verb(change.action), change.target);
        if diff {
            for line in change.detail.iter().flat_map(|d| d.lines()) {
                say!("      {line}");
            }
        }
    }
    for step in &report.steps {
        say!("  {}", t!("persist.do_this_yourself", step = step));
    }
    for notice in &report.notices {
        match notice.level {
            kenari_plan::NoticeLevel::Info => ctx.out.note(&notice.text),
            kenari_plan::NoticeLevel::Warning => ctx.out.warn(&notice.text),
        }
    }
    for warning in &report.warnings {
        ctx.out.warn(warning);
    }
}

/// `kn-abcd…` for a record, or its label when it has none.
pub fn describe_child(record: &ChildRecord) -> String {
    format!("{} ({})", short_prefix(&record.prefix), record.label)
}

/// The paths of plain-text copies for people. With `collapse` (M4-3), a run of them in one
/// directory is one line (`72 files under ~/.junie/models/, kenari-*.json`); `setup --plan`
/// lists them all.
pub fn display_paths(
    paths: impl IntoIterator<Item = std::path::PathBuf>,
    collapse: bool,
    home: Option<&std::path::Path>,
) -> Vec<String> {
    let paths: Vec<std::path::PathBuf> = paths.into_iter().collect();
    if collapse {
        kenari_exec::describe::paths::summarize_with(&paths, home, &plan_words().files_under)
    } else {
        paths.iter().map(|p| p.display().to_string()).collect()
    }
}

/// The words around an install plan (`setup --plan`, `sync --plan`, `remove --plan`), in the
/// language of the process. The executor's view fills the `{...}` of each.
pub fn plan_words() -> kenari_exec::describe::Words {
    kenari_exec::describe::Words {
        create: t!("plan.create"),
        edit: t!("plan.edit"),
        unchanged: t!("plan.unchanged"),
        run: t!("plan.run"),
        open: t!("plan.open"),
        remove: t!("plan.remove"),
        undo: t!("plan.undo"),
        cannot_preview: t!("plan.cannot_preview", n = "{n}", why = "{why}"),
        do_this_yourself: t!("plan.do_this_yourself", n = "{n}"),
        key_in_files: t!("plan.key_in_files", text = "{text}", what = "{what}"),
        key_at: t!(
            "plan.key_at",
            path = "{path}",
            description = "{description}"
        ),
        note: t!("plan.note"),
        warning: t!("plan.warning"),
        nothing_to_do: t!("plan.nothing_to_do"),
        files_under: t!(
            "plan.files_under",
            n = "{n}",
            dir = "{dir}",
            pattern = "{pattern}"
        ),
    }
}

/// Where a child key's secret is kept, for people.
fn store_name(store: ChildStore) -> String {
    match store {
        ChildStore::Keychain => t!("persist.store.keychain"),
        ChildStore::File => t!("persist.store.file"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // M4-8: the choke point. Under `cargo test` stdout is a capture, not a terminal.
    #[test]
    fn show_paste_key_refuses_when_stdout_is_not_a_terminal() {
        let key = ApiKey::parse("kn-0123456789abcdef0123456789abcdef").unwrap();
        let err = show_paste_key("Zed", "Zed > Settings", &key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("only shows on a terminal"), "{text}");
        assert!(text.contains("Run the command on a terminal"), "{text}");
        assert!(!text.contains("0123456789abcdef"), "{text}");
    }

    #[test]
    fn the_text_a_terminal_gets_has_the_key_once_and_says_where_to_paste_it() {
        let key = ApiKey::parse("kn-0123456789abcdef0123456789abcdef").unwrap();
        let mut out = Vec::new();
        write_paste_key(&mut out, "Zed", "Zed > Settings", &key).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.matches(key.expose()).count(), 1);
        assert!(text.contains("Paste this key for Zed into: Zed > Settings"));
    }

    // ---- the key a failed recording puts back (M4-41) ----

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use kenari_core::childkeys::ChildVault;
    use kenari_core::endpoint::Gateway;
    use kenari_core::paths::Paths;
    use kenari_fakegw::{FakeGateway, Options, Script};

    use crate::ctx::Out;

    type Hook = Box<dyn FnOnce() + Send>;

    /// An OS keychain that works and holds what was put in it.
    #[derive(Clone, Default)]
    struct Memory {
        items: Arc<Mutex<BTreeMap<String, String>>>,
        /// Run once, the first time a key is put in: something that goes wrong meanwhile.
        on_first_set: Arc<Mutex<Option<Hook>>>,
    }

    impl ChildVault for Memory {
        fn get(&self, harness: &str) -> Result<Option<ApiKey>> {
            Ok(self
                .items
                .lock()
                .unwrap()
                .get(harness)
                .map(|k| ApiKey::parse(k).unwrap()))
        }
        fn set(&self, harness: &str, key: &ApiKey) -> Result<()> {
            if let Some(hook) = self.on_first_set.lock().unwrap().take() {
                hook();
            }
            self.items
                .lock()
                .unwrap()
                .insert(harness.to_string(), key.expose().to_string());
            Ok(())
        }
        fn delete(&self, harness: &str) -> Result<bool> {
            Ok(self.items.lock().unwrap().remove(harness).is_some())
        }
    }

    fn test_ctx(dir: &std::path::Path, gateway_url: &str) -> Ctx {
        Ctx {
            paths: Paths {
                config: dir.join("config"),
                state: dir.join("state"),
                cache: dir.join("cache"),
                runtime: dir.join("run"),
                legacy_home: dir.join("legacy"),
            },
            gateway: Gateway::parse(gateway_url, true).unwrap(),
            out: Out::new(true, true),
        }
    }

    fn gateway() -> kenari_fakegw::Handle {
        FakeGateway::start(Options {
            models_fixture: serde_json::json!({"data": []}),
            script: Script::Text("ok".into()),
        })
    }

    fn old_child(parent: &str) -> ChildRecord {
        ChildRecord {
            id: "key_old".into(),
            prefix: short_prefix("kn-0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0"),
            label: "kenari-cli \u{b7} zed \u{b7} h".into(),
            host: "h".into(),
            created_at: 1,
            parent: parent.to_string(),
            orphaned: false,
            store: Some(ChildStore::File),
            forget_pending: false,
        }
    }

    const OLD_KEY: &str = "kn-0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0ld0";

    /// A target whose old child is recorded with its key in the file, a session with a
    /// keychain, and a manifest that cannot be written. Returns what `Keys::child` said and
    /// the old key as the store the old record names gives it. With `block_file`, the file
    /// store becomes a directory when the new key is put in the keychain.
    #[cfg(unix)]
    fn failed_recording(block_file: bool) -> (String, Option<String>) {
        let dir = tempfile::tempdir().unwrap();
        let gw = gateway();
        let ctx = test_ctx(dir.path(), &gw.url());
        let old_key = ApiKey::parse(OLD_KEY).unwrap();
        let earlier_login =
            ApiKey::parse("kn-1111111111111111111111111111111111111111111111111").unwrap();
        let login = ApiKey::parse("kn-2222222222222222222222222222222222222222222222222").unwrap();

        // An earlier session without a keychain stored the old child's key in the file.
        kenari_core::childkeys::ChildSecrets::file_only(&ctx.paths)
            .set("zed", &old_key)
            .unwrap();
        let mut old = old_child(&fingerprint(&earlier_login));
        old.prefix = short_prefix(old_key.expose());
        children::record(&ctx.paths, "zed", old).unwrap();

        // This session has a keychain, and the manifest cannot be written.
        let manifest = ctx.paths.manifest_file();
        let real = manifest.with_extension("real");
        std::fs::rename(&manifest, &real).unwrap();
        std::os::unix::fs::symlink(&real, &manifest).unwrap();
        let keychain = Memory::default();
        if block_file {
            let file = ctx.paths.child_keys_file();
            *keychain.on_first_set.lock().unwrap() = Some(Box::new(move || {
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();
            }));
        }
        let keys = Keys {
            ctx: &ctx,
            secrets: childkeys::ChildSecrets::with_keychain(Box::new(keychain), &ctx.paths),
            host: "h".into(),
        };
        let client = ctx.client(Some(login.clone()));
        let Err(error) = keys.child("zed", &login, &client, None) else {
            panic!("a child was recorded in a manifest that cannot be written");
        };
        let named = keys
            .secrets
            .get("zed", Some(ChildStore::File))
            .ok()
            .flatten()
            .map(|(k, _)| k.expose().to_string());
        (error.to_string(), named)
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_put_back_after_a_failed_recording_goes_to_the_store_its_record_names() {
        let (error, named) = failed_recording(false);
        assert!(error.contains("could not record"), "{error}");
        assert_eq!(
            named.as_deref(),
            Some(OLD_KEY),
            "the key the record names is gone from the store the record names"
        );
    }

    // The file cannot take the old key back (it became a directory meanwhile): the key goes
    // to the keychain, the record cannot be changed to say so, and the error says all that.
    #[cfg(unix)]
    #[test]
    fn a_secret_that_cannot_go_back_where_its_record_says_is_reported_not_dropped() {
        let (error, _) = failed_recording(true);
        assert!(error.contains("its record still says otherwise"), "{error}");
        assert!(error.contains("run: kenari sync"), "{error}");
    }
}
