//! The trace files: their names, their mode, their rotation, and what is not touched.

use std::fs;
use std::path::Path;

use time::macros::datetime;

use super::*;

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|read| {
            read.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn touch(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(name), "{}\n").unwrap();
}

#[test]
fn a_trace_is_named_by_its_utc_start_and_the_harness_and_is_private() {
    let state = tempfile::tempdir().unwrap();
    let at = datetime!(2026-10-10 18:15:30 UTC);
    let path = create(state.path(), "claude", at).unwrap();
    assert_eq!(
        path,
        state
            .path()
            .join("traces/2026-10-10T18-15-30Z-claude.jsonl")
    );
    assert!(path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[test]
fn two_traces_in_one_second_are_two_files_and_neither_replaces_the_other() {
    let state = tempfile::tempdir().unwrap();
    let at = datetime!(2026-10-10 18:15:30 UTC);
    let first = create(state.path(), "pi", at).unwrap();
    fs::write(&first, "first\n").unwrap();
    let second = create(state.path(), "pi", at).unwrap();
    assert_ne!(first, second);
    assert_eq!(fs::read_to_string(&first).unwrap(), "first\n");
    assert_eq!(names(&dir(state.path())).len(), 2);
}

#[test]
fn a_name_that_is_not_a_trace_does_not_parse_and_a_harness_name_is_made_safe() {
    assert_eq!(
        parse_name("2026-10-10T18-15-30Z-claude.jsonl"),
        Some((
            datetime!(2026-10-10 18:15:30 UTC).unix_timestamp(),
            "claude".to_string()
        ))
    );
    for name in [
        "notes.txt",
        "2026-10-10T18-15-30Z-claude.json",
        "2026-13-10T18-15-30Z-claude.jsonl",
        "20261010-claude.jsonl",
        ".2026-10-10T18-15-30Z-claude.jsonl",
        "",
    ] {
        assert_eq!(parse_name(name), None, "{name}");
    }
    let state = tempfile::tempdir().unwrap();
    let path = create(
        state.path(),
        "../Evil Name",
        datetime!(2026-10-10 18:15:30 UTC),
    )
    .unwrap();
    assert_eq!(path.parent().unwrap(), dir(state.path()));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(parse_name(&name).is_some(), "{name}");
    assert!(
        !name[20..].contains(['/', '.', ' ']) || name.ends_with(".jsonl"),
        "{name}"
    );
}

#[test]
fn a_new_trace_removes_traces_older_than_fourteen_days() {
    let state = tempfile::tempdir().unwrap();
    let traces = dir(state.path());
    touch(&traces, "2026-09-25T00-00-00Z-claude.jsonl"); // 15 days before
    touch(&traces, "2026-09-26T12-00-00Z-claude.jsonl"); // 13.5 days before
    touch(&traces, "2026-10-09T08-00-00Z-pi.jsonl");
    create(state.path(), "claude", datetime!(2026-10-10 00:00:00 UTC)).unwrap();
    let left = names(&traces);
    assert!(
        !left.contains(&"2026-09-25T00-00-00Z-claude.jsonl".to_string()),
        "{left:?}"
    );
    assert!(
        left.contains(&"2026-09-26T12-00-00Z-claude.jsonl".to_string()),
        "{left:?}"
    );
    assert_eq!(left.len(), 3, "{left:?}");
}

#[test]
fn a_new_trace_keeps_the_twenty_newest_counting_itself() {
    let state = tempfile::tempdir().unwrap();
    let traces = dir(state.path());
    // Twenty-five traces from one morning, all recent: only the count removes any.
    for minute in 0..25 {
        touch(
            &traces,
            &format!("2026-10-25T00-{minute:02}-00Z-claude.jsonl"),
        );
    }
    let new = create(state.path(), "claude", datetime!(2026-10-25 01:00:00 UTC)).unwrap();
    let left = names(&traces);
    assert_eq!(left.len(), KEEP, "{left:?}");
    assert!(new.exists());
    // The 19 newest of the old ones stayed, the 6 oldest went.
    assert!(left.contains(&"2026-10-25T00-24-00Z-claude.jsonl".to_string()));
    assert!(left.contains(&"2026-10-25T00-06-00Z-claude.jsonl".to_string()));
    assert!(!left.contains(&"2026-10-25T00-05-00Z-claude.jsonl".to_string()));
    assert!(!left.contains(&"2026-10-25T00-00-00Z-claude.jsonl".to_string()));
}

#[test]
fn rotation_touches_only_trace_files_that_are_files() {
    let state = tempfile::tempdir().unwrap();
    let traces = dir(state.path());
    touch(&traces, "README.txt");
    touch(&traces, "2026-01-01T00-00-00Z-claude.json");
    fs::create_dir_all(traces.join("2026-01-01T00-00-00Z-old.jsonl")).unwrap();
    #[cfg(unix)]
    {
        let outside = state.path().join("outside.txt");
        fs::write(&outside, "keep me").unwrap();
        std::os::unix::fs::symlink(&outside, traces.join("2026-01-01T00-00-00Z-link.jsonl"))
            .unwrap();
    }
    touch(&traces, "2026-01-01T00-00-00Z-gone.jsonl");
    create(state.path(), "claude", datetime!(2026-10-10 00:00:00 UTC)).unwrap();
    let left = names(&traces);
    assert!(
        !left.contains(&"2026-01-01T00-00-00Z-gone.jsonl".to_string()),
        "{left:?}"
    );
    for kept in [
        "README.txt",
        "2026-01-01T00-00-00Z-claude.json",
        "2026-01-01T00-00-00Z-old.jsonl",
    ] {
        assert!(left.contains(&kept.to_string()), "{kept} in {left:?}");
    }
    #[cfg(unix)]
    {
        assert!(
            left.contains(&"2026-01-01T00-00-00Z-link.jsonl".to_string()),
            "{left:?}"
        );
        assert_eq!(
            fs::read_to_string(state.path().join("outside.txt")).unwrap(),
            "keep me"
        );
    }
}

#[test]
fn the_list_is_newest_first() {
    let state = tempfile::tempdir().unwrap();
    let traces = dir(state.path());
    touch(&traces, "2026-10-02T00-00-00Z-b.jsonl");
    touch(&traces, "2026-10-03T00-00-00Z-a.jsonl");
    touch(&traces, "2026-10-01T00-00-00Z-c.jsonl");
    touch(&traces, "stray.txt");
    let listed: Vec<String> = list(state.path())
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        listed,
        [
            "2026-10-03T00-00-00Z-a.jsonl",
            "2026-10-02T00-00-00Z-b.jsonl",
            "2026-10-01T00-00-00Z-c.jsonl"
        ]
    );
    assert!(list(Path::new("/nonexistent/state")).is_empty());
}

#[cfg(unix)]
mod directory_handle {
    //! M5-6: rotation deletes by directory handle and only in a directory kenari owns.

    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    use super::*;

    const OLD: &str = "2026-01-01T00-00-00Z-claude.jsonl";

    fn mode(dir: &Path, bits: u32) {
        fs::set_permissions(dir, fs::Permissions::from_mode(bits)).unwrap();
    }

    #[test]
    fn a_directory_that_is_not_private_is_not_rotated() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        mode(&traces, 0o755);
        // `create` would tighten the mode, so rotate it directly, as a second process would.
        let removed = rotate(&traces, datetime!(2026-10-10 00:00:00 UTC).unix_timestamp()).removed;
        assert!(removed.is_empty(), "{removed:?}");
        assert!(traces.join(OLD).exists());
    }

    #[test]
    fn a_traces_directory_that_is_a_link_is_not_rotated() {
        let state = tempfile::tempdir().unwrap();
        let real = state.path().join("shared");
        touch(&real, OLD);
        mode(&real, 0o700);
        let traces = dir(state.path());
        symlink(&real, &traces).unwrap();
        let removed = rotate(&traces, datetime!(2026-10-10 00:00:00 UTC).unix_timestamp()).removed;
        assert!(removed.is_empty(), "{removed:?}");
        assert!(real.join(OLD).exists());
    }

    #[test]
    fn a_directory_owned_by_somebody_else_is_not_rotated() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        mode(&traces, 0o700);
        let me = fs::metadata(&traces).unwrap().uid();
        if std::os::unix::fs::chown(&traces, Some(me.wrapping_add(4242)), None).is_err() {
            return; // not allowed to hand a directory away: nothing to test here
        }
        let removed = rotate(&traces, datetime!(2026-10-10 00:00:00 UTC).unix_timestamp()).removed;
        assert!(removed.is_empty(), "{removed:?}");
        assert!(traces.join(OLD).exists());
    }

    #[test]
    fn a_private_directory_of_ours_is_still_rotated() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        mode(&traces, 0o700);
        let removed = rotate(&traces, datetime!(2026-10-10 00:00:00 UTC).unix_timestamp()).removed;
        assert_eq!(removed.len(), 1, "{removed:?}");
        assert!(!traces.join(OLD).exists());
    }
}

#[cfg(unix)]
mod swapped_meanwhile {
    //! M5-6: what a local process can do between the check and the removal.

    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    const OLD: &str = "2026-01-01T00-00-00Z-claude.jsonl";
    const NOW: i64 = 1_791_590_400; // 2026-10-10

    fn private(dir: &Path) {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn the_directory_swapped_for_another_after_the_check_is_not_touched() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        private(&traces);
        let moved = state.path().join("traces.moved");
        let rotation = rotate_with(&traces, NOW, &mut || {
            fs::rename(&traces, &moved).unwrap();
            touch(&traces, OLD);
            fs::write(traces.join(OLD), "precious").unwrap();
        });
        assert_eq!(rotation.removed.len(), 1, "{rotation:?}");
        assert_eq!(
            fs::read_to_string(traces.join(OLD)).unwrap(),
            "precious",
            "the file at the path now was not the one checked"
        );
        assert!(!moved.join(OLD).exists(), "the checked file was removed");
    }

    #[test]
    fn an_entry_swapped_for_a_link_loses_the_link_and_not_the_target() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        private(&traces);
        let outside = state.path().join("outside.txt");
        fs::write(&outside, "keep me").unwrap();
        let rotation = rotate_with(&traces, NOW, &mut || {
            fs::remove_file(traces.join(OLD)).unwrap();
            symlink(&outside, traces.join(OLD)).unwrap();
        });
        assert_eq!(rotation.removed.len(), 1, "{rotation:?}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me");
        assert!(fs::symlink_metadata(traces.join(OLD)).is_err());
    }

    #[test]
    fn an_entry_swapped_for_a_directory_is_left_alone() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        private(&traces);
        let rotation = rotate_with(&traces, NOW, &mut || {
            fs::remove_file(traces.join(OLD)).unwrap();
            fs::create_dir(traces.join(OLD)).unwrap();
            fs::write(traces.join(OLD).join("inner"), "x").unwrap();
        });
        assert!(rotation.removed.is_empty(), "{rotation:?}");
        assert!(traces.join(OLD).join("inner").exists());
    }

    #[test]
    fn a_refusal_says_why_and_names_the_directory() {
        let state = tempfile::tempdir().unwrap();
        let traces = dir(state.path());
        touch(&traces, OLD);
        fs::set_permissions(&traces, fs::Permissions::from_mode(0o755)).unwrap();
        let why = rotate(&traces, NOW).refused.expect("refused");
        assert!(why.contains("755") && why.contains("traces"), "{why}");
    }
}
