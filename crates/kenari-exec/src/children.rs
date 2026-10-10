//! The registry of per-tool child keys in the manifest (docs/m4-spec.md D1).
//!
//! Every function takes the manifest lock for its read-modify-write, so two kenari
//! processes cannot lose each other's records, and none of them creates kenari's state
//! directory on a machine that never set anything up: a registry with nothing to change is
//! not written.

use std::time::Duration;

use kenari_core::childkeys::{ChildRecord, PendingRevoke};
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
    let name = paths.state.join("targets").join(harness);
    crate::store::lock(paths, &name, TARGET_LOCK_TIMEOUT)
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
