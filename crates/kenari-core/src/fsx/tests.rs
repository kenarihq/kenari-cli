use std::ffi::OsString;
use std::sync::{Arc, Barrier};

use super::*;

fn names(dir: &Path) -> Vec<OsString> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn creates_parents_and_replaces_without_leftovers() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a").join("b").join("config.toml");
    write_atomic(&file, b"one", Mode::Private).unwrap();
    write_atomic(&file, b"two", Mode::Private).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"two");
    assert_eq!(
        names(file.parent().unwrap()),
        vec![OsString::from("config.toml")]
    );
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn private_files_are_0600_in_a_0700_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub").join("secret");
        write_atomic(&file, b"kn-secret", Mode::Private).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
    }

    #[test]
    fn an_existing_open_directory_is_tightened_but_its_ancestors_are_not() {
        // Astra core I2: DirBuilder::mode only applies to directories it creates.
        let dir = tempfile::tempdir().unwrap();
        let ancestor = dir.path().join("shared");
        let owned = ancestor.join("kenari");
        fs::create_dir_all(&owned).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&owned, fs::Permissions::from_mode(0o777)).unwrap();
        write_atomic(&owned.join("config.toml"), b"x", Mode::Private).unwrap();
        assert_eq!(mode(&owned), 0o700);
        assert_eq!(
            mode(&ancestor),
            0o755,
            "arbitrary ancestors stay as they were"
        );
    }

    #[test]
    fn a_symlinked_private_dir_is_never_chmodded_through_the_link() {
        // Astra core N1, R18: the config directory is a symlink to a shared directory.
        // Saving config used to chmod that directory to 0700.
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.path().join("config");
        std::os::unix::fs::symlink(&shared, &link).unwrap();

        write_atomic(&link.join("config.toml"), b"x", Mode::Private).unwrap();
        ensure_private_dir(&link).unwrap();

        assert_eq!(mode(&shared), 0o755, "the link target keeps its mode");
        assert_eq!(fs::read(shared.join("config.toml")).unwrap(), b"x");
        assert_eq!(mode(&shared.join("config.toml")), 0o600);
    }

    #[test]
    fn a_symlinked_private_dir_with_a_loose_target_warns_and_a_private_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        fs::create_dir(&shared).unwrap();
        let link = dir.path().join("config");
        std::os::unix::fs::symlink(&shared, &link).unwrap();

        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        let warning = ensure_private_dir_reporting(&link).unwrap().unwrap();
        assert!(
            warning.contains("symlink") && warning.contains("755") && warning.contains("chmod 700"),
            "{warning}"
        );
        assert_eq!(mode(&shared), 0o755);

        fs::set_permissions(&shared, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(ensure_private_dir_reporting(&link).unwrap(), None);
    }

    #[test]
    fn a_directory_warning_never_carries_a_key_in_the_link_or_its_target() {
        // Astra core G5 (round 3): the symlink warning names both the link and the
        // canonical target. A key-shaped directory name (a user who named a folder after
        // their key, or a path that embeds one) went to stderr verbatim, bypassing the
        // CLI's redacting error printer. Both the returned text and the line printed
        // must be free of it.
        let key = "kn-g5leak0123456789abcdef";
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join(format!("shared-{key}"));
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.path().join(format!("link-{key}"));
        std::os::unix::fs::symlink(&shared, &link).unwrap();

        let warning = ensure_private_dir_reporting(&link).unwrap().unwrap();
        assert!(
            warning.contains("symlink") && warning.contains("chmod 700"),
            "the advice stays useful: {warning}"
        );
        assert!(!warning.contains(key), "reported warning leaks: {warning}");

        let line = warning_line_once(&link, &warning).expect("first sight of this path prints");
        assert!(line.starts_with("kenari: warning: "), "{line}");
        assert!(!line.contains(key), "stderr line leaks: {line}");
        assert!(
            warning_line_once(&link, &warning).is_none(),
            "still only once per path"
        );
    }

    #[test]
    fn a_real_loose_dir_is_tightened_and_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let owned = dir.path().join("kenari");
        fs::create_dir(&owned).unwrap();
        fs::set_permissions(&owned, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(ensure_private_dir_reporting(&owned).unwrap(), None);
        assert_eq!(mode(&owned), 0o700);
    }

    #[test]
    fn a_loosened_private_file_is_reset_to_0600() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials");
        write_atomic(&file, b"a", Mode::Private).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&file, b"b", Mode::Private).unwrap();
        assert_eq!(mode(&file), 0o600);
    }

    #[test]
    fn keep_preserves_an_existing_mode_and_gives_new_files_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let keep = Mode::Keep { new: 0o640 };
        write_atomic(&file, b"a", keep).unwrap();
        assert_eq!(mode(&file), 0o640);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).unwrap();
        write_atomic(&file, b"b", keep).unwrap();
        assert_eq!(mode(&file), 0o664);
        assert_eq!(fs::read(&file).unwrap(), b"b");
    }

    #[test]
    fn keep_does_not_touch_the_permissions_of_the_parent() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("harness");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        write_atomic(&parent.join("c.json"), b"x", Mode::Keep { new: 0o644 }).unwrap();
        assert_eq!(mode(&parent), 0o755);
    }

    #[test]
    fn exact_forces_the_mode_even_into_an_existing_0644_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&file, b"kn-key", Mode::Exact(0o600)).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(fs::read(&file).unwrap(), b"kn-key");
    }

    #[test]
    fn a_symlinked_destination_is_refused_and_both_link_and_target_are_untouched() {
        // The old config/cache writer wrote through links (Astra core I1, DESIGN §5.6).
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles").join("config.toml");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "old").unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for mode in [Mode::Private, Mode::Keep { new: 0o600 }, Mode::Exact(0o600)] {
            let err = write_atomic(&link, b"new", mode).unwrap_err().to_string();
            assert!(err.contains("symlink"), "{err}");
        }
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert_eq!(fs::read(&real).unwrap(), b"old");
        assert_eq!(names(dir.path()).len(), 2, "no temp file left behind");
    }

    #[test]
    fn a_dangling_symlink_is_refused_too() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("config.toml");
        let target = dir.path().join("nowhere");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(write_atomic(&link, b"new", Mode::Private).is_err());
        assert!(!target.exists(), "the link was not written through");
    }

    #[test]
    fn a_planted_symlink_at_a_guessable_temp_name_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "keep").unwrap();
        // The pre-R4 writers used `.<name>.kenari-<pid>.tmp`, which an attacker can guess.
        let guess = dir
            .path()
            .join(format!(".credentials.kenari-{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, &guess).unwrap();
        write_atomic(&dir.path().join("credentials"), b"kn-secret", Mode::Private).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    }

    #[test]
    fn failure_names_the_path_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        // root ignores directory permissions, so only assert when the dir is really locked.
        let result = write_atomic(&locked.join("f"), b"x", Mode::Keep { new: 0o600 });
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        match result {
            Err(e) => {
                assert!(e.to_string().contains("locked"), "{e}");
                assert_eq!(fs::read_dir(&locked).unwrap().count(), 0);
            }
            Ok(()) => assert!(fs::read(locked.join("f")).is_ok()),
        }
    }
}

#[test]
fn a_directory_at_the_destination_is_an_error_with_a_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("config.toml");
    fs::create_dir(&target).unwrap();
    let err = write_atomic(&target, b"x", Mode::Private)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("is a directory") && err.contains("retry"),
        "{err}"
    );
}

#[test]
fn concurrent_writers_never_share_a_temp_file_or_publish_a_mix() {
    // Astra core R2: the old temp name was `.<name>.kenari-<pid>.tmp`, so two threads
    // unlinked and renamed each other's file.
    const WRITERS: usize = 16;
    const ROUNDS: usize = 25;
    let dir = tempfile::tempdir().unwrap();
    let file = Arc::new(dir.path().join("credentials"));
    let barrier = Arc::new(Barrier::new(WRITERS));
    let handles: Vec<_> = (0..WRITERS)
        .map(|i| {
            let (file, barrier) = (Arc::clone(&file), Arc::clone(&barrier));
            std::thread::spawn(move || {
                let body = format!("{{\"writer\":{i},\"pad\":\"{}\"}}", "x".repeat(4096));
                barrier.wait();
                for _ in 0..ROUNDS {
                    write_atomic(&file, body.as_bytes(), Mode::Private).unwrap();
                    // A reader at any moment sees one writer's whole file.
                    let seen = fs::read_to_string(&*file).unwrap();
                    let json: serde_json::Value = serde_json::from_str(&seen).unwrap();
                    assert_eq!(json["pad"].as_str().unwrap().len(), 4096);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(names(dir.path()), vec![OsString::from("credentials")]);
}

#[test]
fn temp_names_are_random_per_call() {
    let dir = tempfile::tempdir().unwrap();
    let (a, _fa) = create_temp(dir.path(), "f", 0o600).unwrap();
    let (b, _fb) = create_temp(dir.path(), "f", 0o600).unwrap();
    assert_ne!(a, b);
    for t in [&a, &b] {
        let n = t.file_name().unwrap().to_string_lossy().into_owned();
        assert!(n.starts_with(".f.kenari-") && n.ends_with(".tmp"), "{n}");
    }
}

#[test]
fn windows_style_transient_errors_are_retriable_and_others_are_not() {
    assert!(retriable(&io::Error::from(io::ErrorKind::PermissionDenied)));
    assert!(retriable(&io::Error::from_raw_os_error(32)));
    assert!(retriable(&io::Error::from_raw_os_error(33)));
    assert!(!retriable(&io::Error::from(io::ErrorKind::NotFound)));
    assert!(!retriable(&io::Error::from_raw_os_error(2)));
}

#[test]
fn a_non_retriable_rename_failure_fails_at_once_whatever_the_attempt_budget() {
    let dir = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let err =
        rename_with_retry(&dir.path().join("missing"), &dir.path().join("to"), 5).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(
        started.elapsed() < Duration::from_millis(40),
        "no sleeping on NotFound"
    );
}

#[test]
fn ensure_private_dir_on_a_file_says_what_is_wrong() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    fs::write(&file, "x").unwrap();
    let err = ensure_private_dir(&file).unwrap_err().to_string();
    assert!(err.contains("cannot create the directory"), "{err}");
}

#[test]
fn a_refused_check_before_the_rename_leaves_the_file_and_no_temporary() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("auth.json");
    fs::write(&file, "theirs").unwrap();
    let asked = std::cell::Cell::new(0);
    let err = write_atomic_checked(&file, b"ours", Mode::Private, &|| {
        asked.set(asked.get() + 1);
        // The new bytes are already beside the file when this is asked.
        assert_eq!(names(dir.path()).len(), 2, "{:?}", names(dir.path()));
        Err(Error::msg("the lock was lost"))
    })
    .unwrap_err();
    assert!(err.to_string().contains("the lock was lost"), "{err}");
    assert_eq!(asked.get(), 1);
    assert_eq!(fs::read_to_string(&file).unwrap(), "theirs");
    assert_eq!(names(dir.path()), vec![OsString::from("auth.json")]);
    // Accepted: the same call replaces it.
    write_atomic_checked(&file, b"ours", Mode::Private, &|| Ok(())).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "ours");
}
