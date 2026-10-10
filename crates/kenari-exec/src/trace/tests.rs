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
