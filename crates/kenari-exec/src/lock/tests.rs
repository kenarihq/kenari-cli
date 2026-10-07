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
