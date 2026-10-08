use super::*;
use std::sync::mpsc;

fn pi(stale_ms: u64, wait_ms: u64) -> LockConvention {
    LockConvention::ProperLockfile { stale_ms, wait_ms }
}

struct Dirs {
    _dir: tempfile::TempDir,
    locks: PathBuf,
    real: PathBuf,
}

fn dirs() -> Dirs {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("agent");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("auth.json"), "{}").unwrap();
    Dirs {
        locks: dir.path().join("state").join("locks"),
        real,
        _dir: dir,
    }
}

#[cfg(unix)]
fn age(dir: &Path, by: Duration) {
    let file = fs::File::open(dir).unwrap();
    file.set_modified(SystemTime::now() - by).unwrap();
}

#[test]
fn a_lock_file_is_named_by_the_canonical_path() {
    let d = dirs();
    let auth = d.real.join("auth.json");
    let other = d.real.join("models.json");
    fs::write(&other, "{}").unwrap();
    assert_eq!(key_of(&auth), key_of(&d.real.join(".").join("auth.json")));
    assert_ne!(key_of(&auth), key_of(&other));
    assert_eq!(key_of(&auth).len(), 32);
    #[cfg(unix)]
    {
        let link = d.real.join("link.json");
        std::os::unix::fs::symlink(&auth, &link).unwrap();
        assert_eq!(
            key_of(&auth),
            key_of(&link),
            "a link and its target share a lock"
        );
    }
    // A file that is not there yet is named through its directory.
    let missing = d.real.join("new.json");
    assert_eq!(
        key_of(&missing),
        key_of(&d.real.join("..").join("agent").join("new.json"))
    );
}

#[test]
fn kenari_locks_are_exclusive_per_file_and_released_on_drop() {
    let d = dirs();
    let locks = Locks::new(&d.locks).waiting(Duration::from_millis(120));
    let rel = Path::new("auth.json");
    let auth = d.real.join("auth.json");
    let first = locks.hold(&auth, rel).unwrap();
    assert!(d.locks.join(format!("{}.lock", key_of(&auth))).exists());
    let err = locks.hold(&auth, rel).unwrap_err();
    assert!(
        err.contains("another kenari") && err.contains("auth.json"),
        "{err}"
    );
    // Another file is not held up by it.
    fs::write(d.real.join("other.json"), "{}").unwrap();
    drop(
        locks
            .hold(&d.real.join("other.json"), Path::new("other.json"))
            .unwrap(),
    );
    drop(first);
    drop(locks.hold(&auth, rel).unwrap());
}

#[test]
fn a_second_transaction_waits_for_the_first_and_then_goes() {
    let d = dirs();
    let locks = Locks::new(&d.locks);
    let rel = Path::new("auth.json");
    let auth = d.real.join("auth.json");
    let first = locks.hold(&auth, rel).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let held = locks.hold(&auth, rel);
            tx.send(held.is_ok()).unwrap();
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "it went early"
        );
        drop(first);
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    });
}

#[test]
fn the_native_lock_is_the_lock_directory_beside_the_file() {
    let d = dirs();
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 500));
    let auth = d.real.join("auth.json");
    let held = locks.hold(&auth, Path::new("auth.json")).unwrap();
    // `auth.json.lock`, a directory: what proper-lockfile makes with realpath off.
    assert!(d.real.join("auth.json.lock").is_dir());
    drop(held);
    assert!(
        !d.real.join("auth.json.lock").exists(),
        "released with the transaction"
    );
}

#[test]
fn a_file_without_a_declared_native_lock_gets_none() {
    let d = dirs();
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 500));
    fs::write(d.real.join("models.json"), "{}").unwrap();
    let _held = locks
        .hold(&d.real.join("models.json"), Path::new("models.json"))
        .unwrap();
    assert!(!d.real.join("models.json.lock").exists());
}

#[test]
fn a_native_lock_somebody_holds_is_waited_for_a_bounded_time_and_never_broken() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    fs::create_dir(&lock).unwrap();
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 200));
    let start = Instant::now();
    let err = locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .unwrap_err();
    let waited = start.elapsed();
    assert!(
        err.contains("auth.json") && err.contains("locked by another process"),
        "{err}"
    );
    assert!(waited >= Duration::from_millis(190), "{waited:?}");
    assert!(waited < Duration::from_secs(3), "{waited:?}");
    assert!(lock.is_dir(), "somebody else's lock is left alone");
    // The failed attempt gave kenari's own lock back.
    fs::remove_dir(&lock).unwrap();
    drop(
        locks
            .hold(&d.real.join("auth.json"), Path::new("auth.json"))
            .unwrap(),
    );
}

#[test]
fn a_native_lock_released_during_the_wait_is_taken() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    fs::create_dir(&lock).unwrap();
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 5_000));
    std::thread::scope(|scope| {
        let lock = &lock;
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            fs::remove_dir(lock).unwrap();
        });
        let held = locks.hold(&d.real.join("auth.json"), Path::new("auth.json"));
        assert!(held.is_ok(), "{:?}", held.err());
    });
}

#[cfg(unix)]
#[test]
fn a_native_lock_nobody_has_touched_for_the_stale_time_is_taken_over() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    fs::create_dir(&lock).unwrap();
    age(&lock, Duration::from_secs(60));
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 200));
    let held = locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .unwrap();
    assert!(lock.is_dir(), "ours now");
    drop(held);
    assert!(!lock.exists());
}

#[cfg(unix)]
#[test]
fn a_native_lock_younger_than_the_stale_time_is_a_live_holder() {
    // Pi's async writers hold for up to 30 s between touches; one touched 10 s ago is alive.
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    fs::create_dir(&lock).unwrap();
    age(&lock, Duration::from_secs(10));
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 150));
    assert!(locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .is_err());
    assert!(lock.is_dir());
}

#[test]
fn a_home_that_does_not_exist_has_no_native_writer_to_wait_for() {
    let d = dirs();
    let gone = d.real.join("sub");
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 100));
    let held = locks.hold(&gone.join("auth.json"), Path::new("auth.json"));
    assert!(held.is_ok(), "{:?}", held.err());
    assert!(!gone.exists());
}

// ---- R84: native locks are held like their owners hold them ----

fn mtime_of(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

#[test]
fn the_holder_refreshes_at_proper_lockfiles_update_interval() {
    // proper-lockfile: stale = max(stale, 2000); update = clamp(stale / 2, 1000, stale / 2).
    // The strictest writer of Pi's auth.json is the sync one with the library default of
    // 10 s, so that is what a holder keeps up with, whatever stale time the plan names.
    assert_eq!(proper_lockfile_update(30_000), Duration::from_millis(5_000));
    assert_eq!(proper_lockfile_update(10_000), Duration::from_millis(5_000));
    assert_eq!(proper_lockfile_update(4_000), Duration::from_millis(2_000));
    assert_eq!(proper_lockfile_update(2_000), Duration::from_millis(1_000));
    assert_eq!(proper_lockfile_update(10), Duration::from_millis(1_000));
}

#[cfg(unix)]
#[test]
fn a_held_native_lock_is_refreshed_so_a_waiting_taker_does_not_see_it_stale() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    let locks = Locks::new(&d.locks)
        .with_native("auth.json", pi(30_000, 500))
        .updating_every(Duration::from_millis(40));
    let auth = d.real.join("auth.json");
    let held = locks.hold(&auth, Path::new("auth.json")).unwrap();
    let first = mtime_of(&lock);
    std::thread::sleep(Duration::from_millis(500));
    let later = mtime_of(&lock);
    assert!(
        later > first + Duration::from_millis(200),
        "the lock was not touched while held: {first:?} then {later:?}"
    );
    // Pi's sync writer, which calls a lock dead when it is 300 ms old (a stale time of a
    // few hundred ms stands in for its 10 s), finds it alive.
    let rival = Locks::new(d.locks.join("rival")).with_native("auth.json", pi(300, 100));
    let err = rival.hold(&auth, Path::new("auth.json")).unwrap_err();
    assert!(err.contains("locked by another process"), "{err}");
    assert!(lock.is_dir(), "not taken over");
    held.check_owned().unwrap();
}

#[cfg(unix)]
#[test]
fn a_lock_that_was_taken_over_is_no_longer_owned_and_its_successor_is_never_removed() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    let locks = Locks::new(&d.locks)
        .with_native("auth.json", pi(30_000, 500))
        .updating_every(Duration::from_millis(40));
    let held = locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .unwrap();
    held.check_owned().unwrap();
    // The lock went stale (a stall, a suspended machine) and another process took it over.
    fs::remove_dir(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    let successor = mtime_of(&lock);
    let err = held.check_owned().unwrap_err();
    assert!(
        err.contains("auth.json") && err.contains("taken over"),
        "{err}"
    );
    // Still lost a while later: the heartbeat does not take it back or touch it.
    std::thread::sleep(Duration::from_millis(200));
    assert!(held.check_owned().is_err());
    assert_eq!(mtime_of(&lock), successor, "their lock was left alone");
    drop(held);
    assert!(lock.is_dir(), "the successor's lock survives our release");
    assert_eq!(mtime_of(&lock), successor);
}

/// R88 (F4): the successor replaces the directory after the heartbeat checked its identity
/// and before it touches it. The touch must not adopt the successor: the directory kenari
/// holds is the one it acquired, so the successor stays a successor, the main thread's
/// check says the lock is lost, and the successor is neither touched nor removed.
#[cfg(unix)]
#[test]
fn a_successor_that_replaces_the_directory_between_the_heartbeats_check_and_touch_is_not_adopted() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    let locks = Locks::new(&d.locks)
        .with_native("auth.json", pi(30_000, 500))
        .updating_every(Duration::from_millis(40));
    let (done_tx, done_rx) = mpsc::channel();
    let successor_mtime = Arc::new(Mutex::new(None));
    {
        let lock = lock.clone();
        let successor_mtime = successor_mtime.clone();
        hooks::on_before_touch(&lock.clone(), move || {
            fs::remove_dir(&lock).unwrap();
            fs::create_dir(&lock).unwrap();
            age(&lock, Duration::from_secs(5));
            *successor_mtime.lock().unwrap() = Some(mtime_of(&lock));
            done_tx.send(()).unwrap();
        });
    }
    let held = locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .unwrap();
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the heartbeat never reached the touch");
    // Let the heartbeat finish the sequence the hook interrupted, and a few more rounds.
    std::thread::sleep(Duration::from_millis(250));
    let err = held.check_owned().unwrap_err();
    assert!(
        err.contains("auth.json") && err.contains("taken over"),
        "the successor was adopted: {err}"
    );
    let theirs = successor_mtime.lock().unwrap().unwrap();
    assert_eq!(mtime_of(&lock), theirs, "their lock was touched by kenari");
    drop(held);
    assert!(lock.is_dir(), "the successor's lock survives our release");
    assert_eq!(mtime_of(&lock), theirs);
}

#[cfg(unix)]
#[test]
fn a_lock_that_vanished_or_was_aged_by_somebody_else_is_lost() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    let locks = Locks::new(&d.locks)
        .with_native("auth.json", pi(30_000, 500))
        .updating_every(Duration::from_millis(40));
    let auth = d.real.join("auth.json");
    let held = locks.hold(&auth, Path::new("auth.json")).unwrap();
    fs::remove_dir(&lock).unwrap();
    let err = held.check_owned().unwrap_err();
    assert!(err.contains("removed"), "{err}");
    drop(held);
    assert!(!lock.exists(), "nothing of ours to remove, nothing created");

    // Not the mtime kenari last set: somebody touched it, as a taker does.
    let held = locks.hold(&auth, Path::new("auth.json")).unwrap();
    age(&lock, Duration::from_secs(120));
    assert!(held.check_owned().is_err());
}

#[cfg(unix)]
#[test]
fn a_lock_released_normally_is_removed() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    let locks = Locks::new(&d.locks)
        .with_native("auth.json", pi(30_000, 500))
        .updating_every(Duration::from_millis(40));
    let held = locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    held.check_owned().unwrap();
    drop(held);
    assert!(!lock.exists());
}

fn hermes(wait_ms: u64) -> LockConvention {
    LockConvention::SiblingFlock { wait_ms }
}

#[cfg(unix)]
#[test]
fn the_sibling_flock_is_taken_on_dot_lock_beside_the_file_and_never_removed() {
    use fs4::FileExt;
    let d = dirs();
    fs::write(d.real.join(".env"), "A=1\n").unwrap();
    let locks = Locks::new(&d.locks).with_native(".env", hermes(5_000));
    let env = d.real.join(".env");
    let lock = d.real.join(".env.lock");
    let held = locks.hold(&env, Path::new(".env")).unwrap();
    assert!(lock.is_file(), "Hermes's lock file is `.env.lock`");
    // Hermes (python `fcntl.flock(LOCK_EX | LOCK_NB)`) is refused while we hold it.
    let theirs = fs::OpenOptions::new()
        .append(true)
        .read(true)
        .open(&lock)
        .unwrap();
    assert!(
        FileExt::try_lock(&theirs).is_err(),
        "a writer other than kenari got the lock"
    );
    held.check_owned().unwrap();
    drop(held);
    assert!(
        lock.is_file(),
        "the lock file stays: its owner is the open file"
    );
    FileExt::try_lock(&theirs).expect("released with the transaction");
}

#[cfg(unix)]
#[test]
fn the_sibling_flock_is_waited_for_a_bounded_time() {
    use fs4::FileExt;
    let d = dirs();
    fs::write(d.real.join(".env"), "A=1\n").unwrap();
    let lock = d.real.join(".env.lock");
    let theirs = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(&lock)
        .unwrap();
    FileExt::try_lock(&theirs).unwrap();
    let locks = Locks::new(&d.locks).with_native(".env", hermes(200));
    let start = Instant::now();
    let err = locks
        .hold(&d.real.join(".env"), Path::new(".env"))
        .unwrap_err();
    assert!(
        err.contains(".env") && err.contains("locked by another process"),
        "{err}"
    );
    assert!(
        start.elapsed() >= Duration::from_millis(190),
        "{:?}",
        start.elapsed()
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    // Hermes is done: the same call now goes through.
    FileExt::unlock(&theirs).unwrap();
    drop(locks.hold(&d.real.join(".env"), Path::new(".env")).unwrap());
}

#[cfg(unix)]
#[test]
fn a_sibling_flock_whose_file_was_replaced_is_no_longer_exclusive() {
    let d = dirs();
    fs::write(d.real.join(".env"), "A=1\n").unwrap();
    let locks = Locks::new(&d.locks).with_native(".env", hermes(500));
    let held = locks.hold(&d.real.join(".env"), Path::new(".env")).unwrap();
    let lock = d.real.join(".env.lock");
    fs::remove_file(&lock).unwrap();
    let err = held.check_owned().unwrap_err();
    assert!(err.contains(".env"), "{err}");
    fs::write(&lock, "").unwrap();
    assert!(
        held.check_owned().is_err(),
        "a new file is not the one we locked"
    );
}

#[test]
fn a_home_without_the_directory_has_no_hermes_writer_either() {
    let d = dirs();
    let gone = d.real.join("sub");
    let locks = Locks::new(&d.locks).with_native(".env", hermes(100));
    let held = locks.hold(&gone.join(".env"), Path::new(".env"));
    assert!(held.is_ok(), "{:?}", held.err());
    assert!(!gone.exists());
}

#[cfg(unix)]
#[test]
fn releasing_a_lock_somebody_else_now_holds_leaves_it_alone() {
    let d = dirs();
    let lock = d.real.join("auth.json.lock");
    let locks = Locks::new(&d.locks).with_native("auth.json", pi(30_000, 500));
    let held = locks
        .hold(&d.real.join("auth.json"), Path::new("auth.json"))
        .unwrap();
    fs::remove_dir(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    drop(held);
    assert!(
        lock.is_dir(),
        "kenari removed a lock that was no longer its own"
    );
}

// ---- smoke (docs/smoke/platform.md): kenari holds the lock while the real Pi library tries
// to take it. Run by hand with `--ignored`; the environment says where. ----

/// KENARI_SMOKE_AUTH: the file to lock (`auth.json`, or `.env` with KENARI_SMOKE_KIND=hermes). KENARI_SMOKE_HOLD_MS: how long to hold.
/// KENARI_SMOKE_UPDATE_MS: the heartbeat interval; unset is the library's own (5 s), a very
/// large one is the control that never touches the lock. KENARI_SMOKE_READY: a file to
/// create once the lock is held.
#[cfg(unix)]
#[test]
#[ignore = "a manual smoke against the installed Pi; see docs/smoke/platform.md"]
fn smoke_hold_a_pi_lock() {
    let auth = PathBuf::from(std::env::var("KENARI_SMOKE_AUTH").expect("KENARI_SMOKE_AUTH"));
    let hold: u64 = std::env::var("KENARI_SMOKE_HOLD_MS")
        .expect("KENARI_SMOKE_HOLD_MS")
        .parse()
        .unwrap();
    let name = auth.file_name().unwrap().to_owned();
    let convention = match std::env::var("KENARI_SMOKE_KIND").as_deref() {
        Ok("hermes") => hermes(15_000),
        _ => pi(30_000, 1_000),
    };
    let mut locks =
        Locks::new(auth.parent().unwrap().join("kenari-locks")).with_native(&name, convention);
    if let Ok(ms) = std::env::var("KENARI_SMOKE_UPDATE_MS") {
        locks = locks.updating_every(Duration::from_millis(ms.parse().unwrap()));
    }
    let held = locks.hold(&auth, Path::new(&name)).unwrap();
    if let Ok(ready) = std::env::var("KENARI_SMOKE_READY") {
        fs::write(ready, "").unwrap();
    }
    std::thread::sleep(Duration::from_millis(hold));
    println!("owned at the end: {:?}", held.check_owned());
}
