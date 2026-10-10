//! The registry of per-tool child keys in the manifest (docs/m4-spec.md D1).
//!
//! Every function takes the manifest lock for its read-modify-write, so two kenari
//! processes cannot lose each other's records, and none of them creates kenari's state
//! directory on a machine that never set anything up: a registry with nothing to change is
//! not written.

use std::time::Duration;

use kenari_core::childkeys::{ChildRecord, ChildSecrets, PendingRevoke};
use kenari_core::paths::Paths;
use kenari_core::Result;

use crate::manifest::{LockedManifest, Manifest};

const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a command waits for another kenari working on the same target.
const TARGET_LOCK_TIMEOUT: Duration = Duration::from_secs(60);

/// One kenari at a time per target (M4-32): mint, install and record for `harness` run under
/// this, so two processes cannot each make a key and leave the file holding the one the other
/// revoked. Taken before the manifest lock and the file locks, never after them. Held until
/// dropped. Takes the R75 advisory lock machinery of `store`, so a process that dies lets go.
pub fn lock_target(paths: &Paths, harness: &str) -> Result<crate::store::FileLock> {
    lock_target_within(paths, harness, TARGET_LOCK_TIMEOUT)
}

/// [`lock_target`] with a wait of the caller's choosing.
pub fn lock_target_within(
    paths: &Paths,
    harness: &str,
    timeout: Duration,
) -> Result<crate::store::FileLock> {
    let name = paths.state.join("targets").join(harness);
    crate::store::lock(paths, &name, timeout)
}

/// Run `change` on the manifest under its lock and save it when `change` says it changed
/// something (`Some`). `read_first`: look without the lock for a reason to do nothing.
fn update<T>(
    paths: &Paths,
    nothing_to_do: impl FnOnce(&Manifest) -> bool,
    change: impl FnOnce(&mut Manifest) -> (T, bool),
) -> Result<Option<T>> {
    if nothing_to_do(&Manifest::read(paths)?) {
        return Ok(None);
    }
    let mut locked = LockedManifest::open(paths, LOCK_TIMEOUT)?;
    let (value, changed) = change(locked.manifest_mut());
    if changed {
        locked.save(paths)?;
    }
    Ok(Some(value))
}

/// Record `child` as the key of `harness`. Returns the record it replaced, if any.
pub fn record(paths: &Paths, harness: &str, child: ChildRecord) -> Result<Option<ChildRecord>> {
    let id = harness.to_string();
    Ok(update(paths, |_| false, |m| (m.children.insert(id, child), true))?.flatten())
}

/// Forget the child of `harness`. Returns it, if there was one.
pub fn forget(paths: &Paths, harness: &str) -> Result<Option<ChildRecord>> {
    Ok(update(
        paths,
        |m| !m.children.contains_key(harness),
        |m| {
            let gone = m.children.remove(harness);
            (gone, true)
        },
    )?
    .flatten())
}

/// The secret of `harness`'s child could not be deleted: keep the record, marked, so a later
/// command deletes the secret and then the record, and `doctor` lists it (M4-11 c).
pub fn mark_forget_pending(paths: &Paths, harness: &str) -> Result<()> {
    update(
        paths,
        |m| m.children.get(harness).is_none_or(|c| c.forget_pending),
        |m| {
            if let Some(child) = m.children.get_mut(harness) {
                child.forget_pending = true;
            }
            ((), true)
        },
    )?;
    Ok(())
}

/// The secret of the child `id` of `harness` is in `store` now (it was put back somewhere
/// else than the record said). Only that child's record is changed.
pub fn set_store_if(
    paths: &Paths,
    harness: &str,
    id: &str,
    store: kenari_core::childkeys::ChildStore,
) -> Result<()> {
    update(
        paths,
        |m| {
            m.children
                .get(harness)
                .is_none_or(|c| c.id != id || c.store == Some(store))
        },
        |m| match m.children.get_mut(harness).filter(|c| c.id == id) {
            Some(child) => {
                child.store = Some(store);
                ((), true)
            }
            None => ((), false),
        },
    )?;
    Ok(())
}

/// A login with the key whose fingerprint is `current_parent` was stored: every child
/// minted under another login key is orphaned, and a child minted under this one is current
/// again (the person went back to the login that made it). Returns the harnesses newly
/// orphaned, sorted.
pub fn mark_orphans(paths: &Paths, current_parent: &str) -> Result<Vec<String>> {
    Ok(update(
        paths,
        |m| {
            !m.children
                .values()
                .any(|c| (c.parent != current_parent) != c.orphaned)
        },
        |m| {
            let mut named = Vec::new();
            for (harness, child) in &mut m.children {
                let foreign = child.parent != current_parent;
                if foreign && !child.orphaned {
                    named.push(harness.clone());
                }
                child.orphaned = foreign;
            }
            (named, true)
        },
    )?
    .unwrap_or_default())
}

/// Remember a revoke that could not be made. A child already listed is not listed twice.
pub fn push_pending(paths: &Paths, pending: PendingRevoke) -> Result<()> {
    update(
        paths,
        |_| false,
        |m| {
            let new = !m.pending_revoke.iter().any(|p| p.id == pending.id);
            if new {
                m.pending_revoke.push(pending);
            }
            ((), new)
        },
    )?;
    Ok(())
}

/// The revoke of `id` was made (or the server no longer knows the key).
pub fn clear_pending(paths: &Paths, id: &str) -> Result<()> {
    update(
        paths,
        |m| !m.pending_revoke.iter().any(|p| p.id == id),
        |m| {
            m.pending_revoke.retain(|p| p.id != id);
            ((), true)
        },
    )?;
    Ok(())
}

/// How long a quiet retry waits for another kenari working on the same target: it is not
/// worth a wait, and it runs again with the next command.
const RETRY_LOCK_TIMEOUT: Duration = Duration::from_secs(3);

/// Forget the child of `harness` only if it is still the child `id`: the record is dropped
/// when it is that one, and left alone when the target has a different child now (M4-37).
/// Returns the record it dropped.
pub fn forget_if(paths: &Paths, harness: &str, id: &str) -> Result<Option<ChildRecord>> {
    Ok(update(
        paths,
        |m| m.children.get(harness).is_none_or(|c| c.id != id),
        |m| {
            // Read again under the manifest lock: the id decides, not the earlier look.
            if m.children.get(harness).is_some_and(|c| c.id == id) {
                (m.children.remove(harness), true)
            } else {
                (None, false)
            }
        },
    )?
    .flatten())
}

/// [`mark_forget_pending`] for the child `id` only.
pub fn mark_forget_pending_if(paths: &Paths, harness: &str, id: &str) -> Result<()> {
    update(
        paths,
        |m| {
            m.children
                .get(harness)
                .is_none_or(|c| c.id != id || c.forget_pending)
        },
        |m| match m.children.get_mut(harness).filter(|c| c.id == id) {
            Some(child) => {
                child.forget_pending = true;
                ((), true)
            }
            None => ((), false),
        },
    )?;
    Ok(())
}

/// What became of a child a command meant to forget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Forgotten {
    /// Its secret is deleted and its record dropped.
    Done(ChildRecord),
    /// The target has no child any more.
    Absent,
    /// The target has another child than the one meant: it is not touched.
    Changed,
}

/// Forget the child `id` of `harness`: its secret first and its record last (M4-11 c), and
/// only if the record still names `id`, read now. The caller holds the target lock
/// ([`lock_target`]), which is what makes "still" mean something. A secret that cannot be
/// deleted marks the record `forget_pending` and is returned as the error.
pub fn forget_child(
    paths: &Paths,
    secrets: &ChildSecrets,
    harness: &str,
    id: &str,
) -> Result<Forgotten> {
    let manifest = Manifest::read(paths)?;
    match manifest.children.get(harness) {
        None => Ok(Forgotten::Absent),
        Some(record) if record.id != id => Ok(Forgotten::Changed),
        Some(record) => {
            if let Err(e) = secrets.delete_from(harness, record.store) {
                let _ = mark_forget_pending_if(paths, harness, id);
                return Err(e);
            }
            Ok(match forget_if(paths, harness, id)? {
                Some(gone) => Forgotten::Done(gone),
                None => Forgotten::Done(record.clone()),
            })
        }
    }
}

/// Run `act` on the child of `harness` while holding the target lock, and only if the
/// record read under the lock still names the child `id` the caller meant (M4-37). `None`
/// when the target has no child or another one by then.
pub fn with_current<T>(
    paths: &Paths,
    harness: &str,
    id: &str,
    act: impl FnOnce(&ChildRecord) -> T,
) -> Result<Option<T>> {
    #[cfg(test)]
    hooks::before_lock();
    let _target = lock_target(paths, harness)?;
    let manifest = Manifest::read(paths)?;
    Ok(manifest
        .children
        .get(harness)
        .filter(|c| c.id == id)
        .map(act))
}

/// Finish forgetting the children whose secret could not be deleted (M4-11 c). Each is
/// taken under its target lock and only if it is still the child that was waiting. Returns
/// the harnesses it finished.
pub fn retry_forgets(paths: &Paths, secrets: &ChildSecrets) -> Vec<String> {
    let Ok(manifest) = Manifest::read(paths) else {
        return Vec::new();
    };
    let waiting: Vec<(String, String)> = manifest
        .children
        .iter()
        .filter(|(_, c)| c.forget_pending)
        .map(|(h, c)| (h.clone(), c.id.clone()))
        .collect();
    #[cfg(test)]
    hooks::after_snapshot();
    let mut done = Vec::new();
    for (harness, id) in waiting {
        let Ok(_target) = lock_target_within(paths, &harness, RETRY_LOCK_TIMEOUT) else {
            continue;
        };
        if let Ok(Forgotten::Done(_)) = forget_child(paths, secrets, &harness, &id) {
            done.push(harness);
        }
    }
    done
}

/// Test hooks: a closure run at a named moment of a function, to put another process's work
/// at exactly that point.
#[cfg(test)]
pub(crate) mod hooks {
    use std::cell::RefCell;

    type Hook = Box<dyn FnOnce()>;

    thread_local! {
        static AFTER_SNAPSHOT: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static BEFORE_LOCK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Run `hook` once, in `with_current` before it takes the target lock: the moment a
    /// caller's snapshot can go stale.
    pub(crate) fn on_before_lock(hook: impl FnOnce() + 'static) {
        BEFORE_LOCK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn before_lock() {
        if let Some(hook) = BEFORE_LOCK.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }

    /// Run `hook` once, between a retry's look at the manifest and its first change.
    pub(crate) fn on_after_snapshot(hook: impl FnOnce() + 'static) {
        AFTER_SNAPSHOT.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn after_snapshot() {
        if let Some(hook) = AFTER_SNAPSHOT.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_paths;
    use kenari_core::childkeys::ChildStore;
    use kenari_core::credentials::ApiKey;

    fn key(n: u8) -> ApiKey {
        ApiKey::parse(&format!("kn-{}", format!("{n:02x}").repeat(24))).unwrap()
    }

    fn child(id: &str, forget_pending: bool) -> ChildRecord {
        ChildRecord {
            id: id.to_string(),
            prefix: "kn-abcd".to_string(),
            label: format!("kenari-cli \u{b7} zed \u{b7} h {id}"),
            host: "h".to_string(),
            created_at: 1,
            parent: "p".to_string(),
            orphaned: false,
            store: Some(ChildStore::File),
            forget_pending,
        }
    }

    // M4-37: a forget retry that looked at the manifest, then a setup that finished a new
    // child for the same target. The retry must leave the new child alone.
    #[test]
    fn a_forget_retry_interleaved_with_a_setup_that_installs_a_new_child_keeps_the_new_child() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let secrets = ChildSecrets::file_only(&paths);
        secrets.set("zed", &key(0xa1)).unwrap();
        record(&paths, "zed", child("child-a", true)).unwrap();

        let (p, s) = (paths.clone(), ChildSecrets::file_only(&paths));
        hooks::on_after_snapshot(move || {
            // What a `setup zed` does, under the target lock it takes.
            let _lock = lock_target(&p, "zed").unwrap();
            s.set("zed", &key(0xb2)).unwrap();
            record(&p, "zed", child("child-b", false)).unwrap();
        });
        retry_forgets(&paths, &secrets);

        let manifest = Manifest::read(&paths).unwrap();
        assert_eq!(
            manifest.children.get("zed").map(|c| c.id.as_str()),
            Some("child-b"),
            "the new child is no longer recorded: {:?}",
            manifest.children
        );
        let held = secrets.get("zed", Some(ChildStore::File)).unwrap();
        assert_eq!(
            held.map(|(k, _)| k.expose().to_string()),
            Some(key(0xb2).expose().to_string()),
            "the new child's secret was deleted"
        );
    }

    // M4-37: logout and remove act on the child they meant. A target whose child changed
    // between their look and their lock is left alone.
    #[test]
    fn a_step_on_a_child_that_was_replaced_before_the_lock_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let secrets = ChildSecrets::file_only(&paths);
        secrets.set("zed", &key(0xa1)).unwrap();
        record(&paths, "zed", child("child-a", false)).unwrap();

        let (p, s) = (paths.clone(), ChildSecrets::file_only(&paths));
        hooks::on_before_lock(move || {
            let _lock = lock_target(&p, "zed").unwrap();
            s.set("zed", &key(0xb2)).unwrap();
            record(&p, "zed", child("child-b", false)).unwrap();
        });
        let ran = with_current(&paths, "zed", "child-a", |_| ()).unwrap();
        assert_eq!(ran, None, "the step ran on a child it did not mean");

        // Forgetting by id does not touch the other child either.
        let outcome = forget_child(&paths, &secrets, "zed", "child-a").unwrap();
        assert_eq!(outcome, Forgotten::Changed);
        let manifest = Manifest::read(&paths).unwrap();
        assert_eq!(manifest.children["zed"].id, "child-b");
        assert!(secrets
            .get("zed", Some(ChildStore::File))
            .unwrap()
            .is_some());

        // The child that is current is taken.
        assert_eq!(
            with_current(&paths, "zed", "child-b", |c| c.id.clone()).unwrap(),
            Some("child-b".to_string())
        );
        assert!(matches!(
            forget_child(&paths, &secrets, "zed", "child-b").unwrap(),
            Forgotten::Done(_)
        ));
        assert!(Manifest::read(&paths).unwrap().children.is_empty());
        assert!(secrets
            .get("zed", Some(ChildStore::File))
            .unwrap()
            .is_none());
    }

    /// A keychain that cannot be reached (locked, no session bus), or one that works and
    /// holds what was stored.
    struct Keychain {
        down: bool,
        items: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>,
    }

    impl kenari_core::childkeys::ChildVault for Keychain {
        fn get(&self, harness: &str) -> kenari_core::Result<Option<ApiKey>> {
            self.check()?;
            Ok(self
                .items
                .lock()
                .unwrap()
                .get(harness)
                .map(|k| ApiKey::parse(k).unwrap()))
        }
        fn set(&self, harness: &str, key: &ApiKey) -> kenari_core::Result<()> {
            self.check()?;
            self.items
                .lock()
                .unwrap()
                .insert(harness.to_string(), key.expose().to_string());
            Ok(())
        }
        fn delete(&self, harness: &str) -> kenari_core::Result<bool> {
            self.check()?;
            Ok(self.items.lock().unwrap().remove(harness).is_some())
        }
    }

    impl Keychain {
        fn check(&self) -> kenari_core::Result<()> {
            if self.down {
                Err(kenari_core::Error::msg(
                    "no OS keychain is available on this machine (the session is locked)",
                ))
            } else {
                Ok(())
            }
        }
    }

    // M4-40: a record that says the secret is in the keychain does not let an unavailable
    // keychain count as a deleted secret. The record stays, marked, and the retry that
    // finds the keychain again deletes the secret and then the record.
    #[test]
    fn an_unavailable_keychain_is_not_a_successful_delete_of_a_secret_the_record_puts_there() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let items = std::sync::Arc::new(std::sync::Mutex::new(Default::default()));
        let up = ChildSecrets::with_keychain(
            Box::new(Keychain {
                down: false,
                items: items.clone(),
            }),
            &paths,
        );
        assert_eq!(up.set("zed", &key(0xa1)).unwrap(), ChildStore::Keychain);
        let mut record_a = child("child-a", false);
        record_a.store = Some(ChildStore::Keychain);
        record(&paths, "zed", record_a).unwrap();

        let down = ChildSecrets::with_keychain(
            Box::new(Keychain {
                down: true,
                items: items.clone(),
            }),
            &paths,
        );
        let result = forget_child(&paths, &down, "zed", "child-a");
        assert!(
            result.is_err(),
            "an unreachable keychain counted as a delete: {result:?}"
        );
        let manifest = Manifest::read(&paths).unwrap();
        assert!(
            manifest.children["zed"].forget_pending,
            "the record is not marked: {:?}",
            manifest.children
        );
        assert_eq!(items.lock().unwrap().len(), 1, "the secret is still there");

        // The keychain is back: the retry finishes the job.
        assert_eq!(retry_forgets(&paths, &up), vec!["zed".to_string()]);
        assert!(Manifest::read(&paths).unwrap().children.is_empty());
        assert!(items.lock().unwrap().is_empty());
    }
}
