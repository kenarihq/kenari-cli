//! The keys the person already had where kenari put its own (M4-13).
//!
//! R20 keeps the user's own values in the manifest, verbatim, so that a revert is exact. A
//! Kenari key the person already had in the slot kenari replaces (a Cline `apiKey`, a Kilo
//! `auth.json` entry) is a secret, and `manifest.json` is not the place for one. Such a key
//! is kept in the credential store under `held-<id>`, where `<id>` is the first 12 hex
//! characters of its SHA-256, and the record refers to it by a placeholder,
//! `{{kenari:held:<id>}}`, in the user's previous values. A revert puts the key back from the
//! store; `remove` then lets go of it, once no other record refers to it. `logout` keeps it.

use std::cell::RefCell;
use std::path::Path;

use kenari_core::childkeys::{ChildSecrets, ChildStore};
use kenari_core::credentials::ApiKey;
use kenari_core::paths::{Paths, RealEnv};
use kenari_core::Result;
use kenari_edit::{Applied, Change};
use serde_json::Value;

use super::secret::{key_fingerprint, map_strings, KEY_MASK};
use crate::manifest::HeldKey;

/// Where the held keys are kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HeldStore {
    /// The private file `Paths::child_keys_file()`, whatever the machine has. The default,
    /// so a test never touches an OS keychain.
    #[default]
    File,
    /// The credential store of the person's machine: the keychain, else the private file.
    /// What the CLI uses.
    Credentials,
}

pub(super) const OPEN: &str = "{{kenari:held:";
const CLOSE: &str = "}}";
const KEY_PREFIX: &str = "kn-";
const MIN_KEY_BODY: usize = 8;

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// The credential-store name of a held key.
pub fn store_name(id: &str) -> String {
    format!("held-{id}")
}

fn token(id: &str) -> String {
    format!("{OPEN}{id}{CLOSE}")
}

/// A held key, found in the user's values and about to be put in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub id: String,
    pub key: String,
}

/// `text` with every key-shaped run replaced by the token of its held key. The shape is the
/// one `kenari_core::redact` hides.
fn hide(text: &str, found: &RefCell<Vec<Found>>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(KEY_PREFIX) {
        let (head, tail) = rest.split_at(at);
        out.push_str(head);
        let body = &tail[KEY_PREFIX.len()..];
        let run = body.bytes().take_while(|b| is_key_byte(*b)).count();
        if run >= MIN_KEY_BODY {
            let key = &tail[..KEY_PREFIX.len() + run];
            let id = key_fingerprint(key);
            out.push_str(&token(&id));
            let mut list = found.borrow_mut();
            if !list.iter().any(|f| f.id == id) {
                list.push(Found {
                    id,
                    key: key.to_string(),
                });
            }
            rest = &body[run..];
        } else {
            out.push_str(KEY_PREFIX);
            rest = body;
        }
    }
    out.push_str(rest);
    out
}

/// `applied` as it goes into the manifest: every key-shaped run in the user's previous
/// values becomes a held token. The current key was replaced before this (R2), so what is
/// left is somebody's own.
pub(super) fn hold(applied: &Applied) -> (Applied, Vec<Found>) {
    let found = RefCell::new(Vec::new());
    let hidden = |s: &str| hide(s, &found);
    let out = Applied {
        changes: applied
            .changes
            .iter()
            .map(|c| Change {
                previous: c.previous.as_ref().map(|v| map_strings(v, &hidden)),
                previous_raw: c.previous_raw.as_deref().map(hidden),
                ..c.clone()
            })
            .collect(),
    };
    (out, found.into_inner())
}

/// Every id the tokens in `text` name.
fn ids_in_text(text: &str, ids: &mut Vec<String>) {
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        let after = &rest[at + OPEN.len()..];
        let Some(end) = after.find(CLOSE) else { break };
        let id = &after[..end];
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_string());
        }
        rest = &after[end + CLOSE.len()..];
    }
}

fn ids_in_value(value: &Value, ids: &mut Vec<String>) {
    match value {
        Value::String(s) => ids_in_text(s, ids),
        Value::Array(items) => items.iter().for_each(|v| ids_in_value(v, ids)),
        Value::Object(map) => {
            for (name, v) in map {
                ids_in_text(name, ids);
                ids_in_value(v, ids);
            }
        }
        _ => {}
    }
}

/// The held keys a record refers to, in order.
pub(super) fn ids_in(applied: &Applied) -> Vec<String> {
    let mut ids = Vec::new();
    for change in &applied.changes {
        if let Some(v) = &change.previous {
            ids_in_value(v, &mut ids);
        }
        if let Some(raw) = &change.previous_raw {
            ids_in_text(raw, &mut ids);
        }
    }
    ids
}

fn put_back(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    missing: &RefCell<bool>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        out.push_str(&rest[..at]);
        let after = &rest[at + OPEN.len()..];
        let Some(end) = after.find(CLOSE) else {
            out.push_str(&rest[at..]);
            return out;
        };
        match lookup(&after[..end]) {
            Some(key) => out.push_str(&key),
            None => {
                *missing.borrow_mut() = true;
                out.push_str(&rest[at..at + OPEN.len() + end + CLOSE.len()]);
            }
        }
        rest = &after[end + CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

/// `applied` as a revert needs it: the held tokens are the keys again. `Err(())` when one is
/// not in the store, so a placeholder is never written into the user's file.
#[allow(clippy::result_unit_err)]
pub(super) fn hydrate(
    applied: &Applied,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> std::result::Result<Applied, ()> {
    if ids_in(applied).is_empty() {
        return Ok(applied.clone());
    }
    let missing = RefCell::new(false);
    let back = |s: &str| put_back(s, lookup, &missing);
    let out = Applied {
        changes: applied
            .changes
            .iter()
            .map(|c| Change {
                previous: c.previous.as_ref().map(|v| map_strings(v, &back)),
                previous_raw: c.previous_raw.as_deref().map(back),
                ..c.clone()
            })
            .collect(),
    };
    if *missing.borrow() {
        Err(())
    } else {
        Ok(out)
    }
}

/// `text` with every held token shown as the mask, for a diff or an error.
pub(super) fn masked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        out.push_str(&rest[..at]);
        let after = &rest[at + OPEN.len()..];
        match after.find(CLOSE) {
            Some(end) => {
                out.push_str(KEY_MASK);
                rest = &after[end + CLOSE.len()..];
            }
            None => {
                rest = &rest[at..];
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The store of the keys held for restore. Opened on first use: most setups hold none, and
/// opening the OS keychain is not free.
pub struct Held {
    paths: Option<Paths>,
    store: HeldStore,
    secrets: std::cell::OnceCell<ChildSecrets>,
}

impl Held {
    pub fn open(paths: &Paths, store: HeldStore) -> Held {
        Held {
            paths: Some(paths.clone()),
            store,
            secrets: std::cell::OnceCell::new(),
        }
    }

    /// A store that holds nothing, for a look that never restores.
    pub fn none() -> Held {
        Held {
            paths: None,
            store: HeldStore::File,
            secrets: std::cell::OnceCell::new(),
        }
    }

    fn secrets(&self) -> Option<&ChildSecrets> {
        let paths = self.paths.as_ref()?;
        Some(self.secrets.get_or_init(|| match self.store {
            HeldStore::File => ChildSecrets::file_only(paths),
            HeldStore::Credentials => ChildSecrets::open(&RealEnv, paths),
        }))
    }

    pub fn get(&self, id: &str) -> Option<String> {
        self.find(id).map(|(key, _)| key)
    }

    /// The held key `id` and the store it is in.
    pub fn find(&self, id: &str) -> Option<(String, ChildStore)> {
        let (key, store) = self.secrets()?.get(&store_name(id), None).ok().flatten()?;
        Some((key.expose().to_string(), store))
    }

    /// Put `found` in the store. Says which one took it.
    pub(super) fn hold(&self, found: &Found) -> Result<Option<ChildStore>> {
        let Some(secrets) = self.secrets() else {
            return Ok(None);
        };
        let key = ApiKey::parse(&found.key).map_err(|_| {
            kenari_core::Error::msg(
                "a value you had before kenari looks like a Kenari key but is not one kenari can keep for you",
            )
        })?;
        secrets.set(&store_name(&found.id), &key).map(Some)
    }

    /// Delete the held key `id` from the store the record says it is in (`None`: not known).
    pub fn release(&self, id: &str, store: Option<ChildStore>) -> Result<()> {
        #[cfg(test)]
        if fault::releases_fail() {
            return Err(kenari_core::Error::msg(
                "injected failure: the credential store would not delete it",
            ));
        }
        match self.secrets() {
            Some(secrets) => secrets.delete_from(&store_name(id), store).map(|_| ()),
            None => Ok(()),
        }
    }
}

/// Keys newly put in the store by a run that has not finished: let go of them if it fails.
pub(super) struct Guard<'a> {
    held: &'a Held,
    new: Vec<HeldKey>,
    armed: bool,
}

impl<'a> Guard<'a> {
    pub fn new(held: &'a Held) -> Guard<'a> {
        Guard {
            held,
            new: Vec::new(),
            armed: true,
        }
    }

    /// Put `found` (the previous value of something in `path`) in the store unless it is
    /// there already.
    pub fn hold(&mut self, found: &Found, path: &Path) -> Result<()> {
        if self.held.get(&found.id).as_deref() == Some(found.key.as_str()) {
            return Ok(());
        }
        let store = self.held.hold(found)?;
        self.new.push(HeldKey {
            id: found.id.clone(),
            path: path.to_path_buf(),
            prefix: kenari_core::childkeys::short_prefix(&found.key),
            store,
        });
        Ok(())
    }

    /// The run succeeded: what it put in the store stays.
    pub fn keep(&mut self) {
        self.armed = false;
    }

    /// The run failed: let go of what it put in the store. The ones that cannot be deleted
    /// are returned with the reason, for the caller to record (M4-36): nothing is dropped.
    pub fn roll_back(&mut self) -> Vec<(HeldKey, kenari_core::Error)> {
        self.armed = false;
        let mut stuck = Vec::new();
        for key in std::mem::take(&mut self.new) {
            if let Err(e) = self.held.release(&key.id, key.store) {
                stuck.push((key, e));
            }
        }
        stuck
    }
}

impl Drop for Guard<'_> {
    /// A run that unwinds: the callers that fail on purpose use [`Guard::roll_back`], which
    /// reports; this is only the net under a panic.
    fn drop(&mut self) {
        if self.armed {
            for key in &self.new {
                let _ = self.held.release(&key.id, key.store);
            }
        }
    }
}

/// A test-only way to make the store refuse to delete a held key: the failure a locked
/// keychain or a read-only file gives only at the moment of the delete (M4-36).
#[cfg(test)]
pub(crate) mod fault {
    use std::cell::Cell;

    thread_local! {
        static FAIL: Cell<bool> = const { Cell::new(false) };
    }

    /// Make every `Held::release` on this thread fail (`true`) or work again (`false`).
    pub(crate) fn fail_releases(on: bool) {
        FAIL.with(|f| f.set(on));
    }

    pub(super) fn releases_fail() -> bool {
        FAIL.with(Cell::get)
    }
}
