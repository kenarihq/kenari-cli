// Some of these tests run `/bin/sh`; on Windows only the pure ones apply.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use super::*;
use crate::shadow::hooks;
use kenari_plan::ShadowFile;
use serde_json::json;

fn owned(rel: &str, content: ShadowContent) -> ShadowFile {
    ShadowFile {
        rel: rel.into(),
        content,
    }
}

fn replace(rel: &str, text: &str) -> ShadowFile {
    owned(
        rel,
        ShadowContent::Replace {
            contents: text.into(),
            key_slots: kenari_plan::count_key_slots(text),
        },
    )
}

fn spec(real: &Path, files: Vec<ShadowFile>) -> ShadowSpec {
    ShadowSpec {
        id: kenari_plan::ShadowId("home"),
        real: real.to_path_buf(),
        files,
    }
}

impl Fixture {
    /// Kenari's lock files for this fixture, beside its recovery directory.
    fn locks(&self) -> Locks {
        Locks::new(
            self.recovery
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("locks"),
        )
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    real: PathBuf,
    root: PathBuf,
    recovery: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let root = dir.path().join("run").join("home");
    fs::create_dir(dir.path().join("run")).unwrap();
    let recovery = dir.path().join("state").join("recovery").join("run-1");
    Fixture {
        real,
        root,
        recovery,
        _dir: dir,
    }
}

fn write_back(f: &Fixture, shadow: &Shadow) -> Vec<Writeback> {
    shadow.write_back(&f.recovery, &f.locks())
}

/// The conflict copies of `name` that sit beside it in `dir`, sorted.
fn conflicts(dir: &Path, name: &str) -> Vec<PathBuf> {
    let prefix = format!("{name}{CONFLICT_SUFFIX}-");
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&prefix)
        })
        .collect();
    found.sort();
    found
}

/// The one conflict copy of `name` in `dir`.
fn the_conflict(dir: &Path, name: &str) -> PathBuf {
    let mut all = conflicts(dir, name);
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

fn build(f: &Fixture, files: Vec<ShadowFile>) -> Shadow {
    build_with(&spec(&f.real, files), &f.root, None, LinkMode::Auto).unwrap()
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap()
}

#[cfg(unix)]
#[test]
fn every_real_entry_is_linked_except_the_owned_file() {
    let f = fixture();
    fs::write(f.real.join("auth.json"), "secret").unwrap();
    fs::write(f.real.join("models.json"), "user models").unwrap();
    fs::create_dir(f.real.join("sessions")).unwrap();
    fs::write(f.real.join("sessions/one.jsonl"), "s1").unwrap();
    let shadow = build(&f, vec![replace("models.json", "{\"kenari\":true}")]);

    let auth = f.root.join("auth.json");
    assert!(fs::symlink_metadata(&auth)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_link(&auth).unwrap(), f.real.join("auth.json"));
    assert_eq!(read(&auth), "secret");
    let sessions = f.root.join("sessions");
    assert!(fs::symlink_metadata(&sessions)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read(&sessions.join("one.jsonl")), "s1");
    // The owned file is a regular file with the plan's content; the user's file is
    // not touched.
    let models = f.root.join("models.json");
    assert!(fs::symlink_metadata(&models).unwrap().file_type().is_file());
    assert_eq!(read(&models), "{\"kenari\":true}");
    assert_eq!(read(&f.real.join("models.json")), "user models");
    assert_eq!(shadow.path(), f.root);
}

#[cfg(unix)]
#[test]
fn owned_files_and_the_home_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    build(
        &f,
        vec![replace("a.json", "{}"), replace("deep/er/b.json", "{}")],
    );
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&f.root), 0o700);
    assert_eq!(mode(&f.root.join("a.json")), 0o600);
    assert_eq!(mode(&f.root.join("deep/er/b.json")), 0o600);
}

#[test]
fn a_missing_real_home_gives_a_shadow_with_only_the_owned_files() {
    let f = fixture();
    let real = f.real.join("not-yet");
    let shadow = build_with(
        &spec(&real, vec![replace("a/b.json", "x")]),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap();
    assert_eq!(read(&f.root.join("a/b.json")), "x");
    assert!(write_back(&f, &shadow).is_empty());
    assert!(!real.exists(), "nothing to save, so nothing is created");
}

#[cfg(unix)]
#[test]
fn a_nested_owned_file_keeps_the_rest_of_the_users_directory_visible() {
    let f = fixture();
    let providers = f.real.join("config/custom_providers");
    fs::create_dir_all(&providers).unwrap();
    fs::write(providers.join("mine.json"), "mine").unwrap();
    fs::write(providers.join("kenari.json"), "old kenari").unwrap();
    fs::write(f.real.join("config/other.yaml"), "o").unwrap();
    fs::write(f.real.join("top.txt"), "t").unwrap();
    build(
        &f,
        vec![replace("config/custom_providers/kenari.json", "new kenari")],
    );

    // `config` and `custom_providers` are real directories in the shadow ...
    for dir in ["config", "config/custom_providers"] {
        let meta = fs::symlink_metadata(f.root.join(dir)).unwrap();
        assert!(meta.is_dir() && !meta.file_type().is_symlink(), "{dir}");
    }
    // ... holding links to everything else the user has there.
    assert_eq!(read(&f.root.join("config/other.yaml")), "o");
    assert_eq!(
        read(&f.root.join("config/custom_providers/mine.json")),
        "mine"
    );
    assert!(
        fs::symlink_metadata(f.root.join("config/custom_providers/mine.json"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        read(&f.root.join("config/custom_providers/kenari.json")),
        "new kenari"
    );
    assert_eq!(read(&providers.join("kenari.json")), "old kenari");
    assert!(fs::symlink_metadata(f.root.join("top.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg(unix)]
#[test]
fn a_nested_owned_file_works_when_the_user_has_no_such_directory() {
    let f = fixture();
    fs::write(f.real.join("x"), "x").unwrap();
    build(&f, vec![replace("config/k.json", "k")]);
    assert_eq!(read(&f.root.join("config/k.json")), "k");
    assert_eq!(read(&f.root.join("x")), "x");
}

// A file sitting where the plan needs a directory would otherwise be linked in
// and make the owned file's parent a symlink to a file.
#[cfg(unix)]
#[test]
fn an_owned_file_wins_over_a_user_file_that_blocks_its_directory() {
    let f = fixture();
    fs::write(f.real.join("config"), "i am a file").unwrap();
    build(&f, vec![replace("config/k.json", "k")]);
    assert_eq!(read(&f.root.join("config/k.json")), "k");
    assert_eq!(read(&f.real.join("config")), "i am a file");
}

#[cfg(unix)]
#[test]
fn merge_applies_edits_to_the_users_file_and_leaves_that_file_alone() {
    let f = fixture();
    fs::write(
        f.real.join("models.json"),
        r#"{"providers":{"mine":{"u":1}},"theme":"dark"}"#,
    )
    .unwrap();
    build(
        &f,
        vec![owned(
            "models.json",
            ShadowContent::Merge {
                format: Format::Json,
                edits: vec![Edit::Set {
                    pointer: "/providers/kenari".into(),
                    value: json!({"u": 2}),
                }],
            },
        )],
    );
    let merged: Value = serde_json::from_str(&read(&f.root.join("models.json"))).unwrap();
    assert_eq!(
        merged,
        json!({"providers": {"mine": {"u": 1}, "kenari": {"u": 2}}, "theme": "dark"})
    );
    assert_eq!(
        read(&f.real.join("models.json")),
        r#"{"providers":{"mine":{"u":1}},"theme":"dark"}"#
    );
}

#[test]
fn merge_starts_from_an_empty_document_when_the_file_is_missing_or_blank() {
    let f = fixture();
    fs::write(f.real.join("blank.json"), "  \n").unwrap();
    let edit = |p: &str| ShadowContent::Merge {
        format: Format::Json,
        edits: vec![Edit::Set {
            pointer: p.into(),
            value: json!(1),
        }],
    };
    build(
        &f,
        vec![
            owned("missing.json", edit("/a")),
            owned("blank.json", edit("/b")),
        ],
    );
    assert_eq!(
        serde_json::from_str::<Value>(&read(&f.root.join("missing.json"))).unwrap(),
        json!({"a": 1})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&read(&f.root.join("blank.json"))).unwrap(),
        json!({"b": 1})
    );
}

#[test]
fn merge_refuses_a_file_it_cannot_parse_and_says_what_to_do() {
    let f = fixture();
    fs::write(f.real.join("models.json"), "{ not json").unwrap();
    let content = ShadowContent::Merge {
        format: Format::Json,
        edits: vec![],
    };
    let err = build_with(
        &spec(&f.real, vec![owned("models.json", content)]),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("models.json") && err.contains("Fix or move"),
        "{err}"
    );
    assert_eq!(read(&f.real.join("models.json")), "{ not json");
}

#[test]
fn shell_append_sources_the_real_file_when_it_exists() {
    let f = fixture();
    fs::write(f.real.join("crushrc"), "export A=1\n").unwrap();
    build(
        &f,
        vec![
            owned(
                "crushrc",
                ShadowContent::ShellAppend {
                    append: "export KENARI=1".into(),
                },
            ),
            owned(
                "fresh",
                ShadowContent::ShellAppend {
                    append: "export KENARI=2\n".into(),
                },
            ),
        ],
    );
    assert_eq!(
        read(&f.root.join("crushrc")),
        format!(
            "source '{}'\nexport KENARI=1\n",
            f.real.join("crushrc").display()
        )
    );
    assert_eq!(read(&f.root.join("fresh")), "export KENARI=2\n");
}

#[test]
fn shell_append_quotes_a_path_with_a_single_quote() {
    let dir = tempfile::tempdir().unwrap();
    let odd = dir.path().join("it's here");
    fs::create_dir(&odd).unwrap();
    fs::write(odd.join("rc"), "").unwrap();
    let text = shell_append(&odd.join("rc"), "x\n");
    let quoted = odd.join("rc").display().to_string().replace('\'', "'\\''");
    assert!(text.starts_with(&format!("source '{quoted}'\n")), "{text}");
}

#[test]
fn the_key_placeholder_is_filled_in_owned_files_and_needs_a_key() {
    let f = fixture();
    let files = || {
        vec![replace(
            "a.json",
            &format!("{{\"k\":\"{}\"}}", kenari_plan::KEY_PLACEHOLDER),
        )]
    };
    let err = build_with(&spec(&f.real, files()), &f.root, None, LinkMode::Auto).unwrap_err();
    assert!(matches!(err, Error::LoginRequired), "{err}");
    fs::remove_dir_all(&f.root).ok();
    build_with(
        &spec(&f.real, files()),
        &f.root,
        Some("kn-abcdefghijklmnop"),
        LinkMode::Auto,
    )
    .unwrap();
    assert_eq!(
        read(&f.root.join("a.json")),
        "{\"k\":\"kn-abcdefghijklmnop\"}"
    );
}

// R72: only text kenari owns is filled in. A placeholder that is already in the user's own
// file, or that reaches a Merge or a ShellAppend, stays exactly as written: the executor
// must never turn somebody's literal text into their key, nor demand a login for it.
#[test]
fn a_placeholder_in_the_users_own_file_stays_literal_through_a_merge() {
    let f = fixture();
    let placeholder = kenari_plan::KEY_PLACEHOLDER;
    fs::write(
        f.real.join("settings.json"),
        format!("{{\"note\":\"{placeholder}\",\"theme\":\"dark\"}}"),
    )
    .unwrap();
    let merge = || {
        vec![owned(
            "settings.json",
            ShadowContent::Merge {
                format: Format::Json,
                edits: vec![Edit::Set {
                    pointer: "/kenari".into(),
                    value: json!({"u": 2}),
                }],
            },
        )]
    };
    for key in [Some("kn-abcdefghijklmnop"), None] {
        fs::remove_dir_all(&f.root).ok();
        build_with(&spec(&f.real, merge()), &f.root, key, LinkMode::Auto)
            .unwrap_or_else(|e| panic!("key {key:?}: {e}"));
        let merged: Value = serde_json::from_str(&read(&f.root.join("settings.json"))).unwrap();
        assert_eq!(merged["note"], placeholder, "key {key:?}");
        assert_eq!(merged["kenari"], json!({"u": 2}));
        assert!(
            !read(&f.root.join("settings.json")).contains("kn-"),
            "key {key:?}"
        );
    }
}

#[test]
fn a_placeholder_in_a_merge_edit_or_a_shell_append_is_not_filled_in_either() {
    let f = fixture();
    let placeholder = kenari_plan::KEY_PLACEHOLDER;
    build_with(
        &spec(
            &f.real,
            vec![
                owned(
                    "settings.json",
                    ShadowContent::Merge {
                        format: Format::Json,
                        edits: vec![Edit::Set {
                            pointer: "/k".into(),
                            value: json!(placeholder),
                        }],
                    },
                ),
                owned(
                    "rc",
                    ShadowContent::ShellAppend {
                        append: format!("echo {placeholder}"),
                    },
                ),
            ],
        ),
        &f.root,
        Some("kn-abcdefghijklmnop"),
        LinkMode::Auto,
    )
    .unwrap();
    assert!(read(&f.root.join("settings.json")).contains(placeholder));
    assert!(read(&f.root.join("rc")).contains(placeholder));
    for name in ["settings.json", "rc"] {
        assert!(
            !read(&f.root.join(name)).contains("kn-abcdefghijklmnop"),
            "{name}"
        );
    }
}

// Unix only: the placeholder contains a colon, which no Windows file name can hold, so the
// directory this test needs cannot exist there. The substitution it guards (the key is only
// ever filled into file contents) is exercised on every system by
// `a_placeholder_in_a_merge_edit_or_a_shell_append_is_not_filled_in_either`.
#[cfg(unix)]
#[test]
fn a_placeholder_in_the_path_a_shell_append_sources_stays_literal() {
    let dir = tempfile::tempdir().unwrap();
    let placeholder = kenari_plan::KEY_PLACEHOLDER;
    let real = dir.path().join(format!("home-{placeholder}"));
    fs::create_dir(&real).unwrap();
    fs::write(real.join("rc"), "export A=1\n").unwrap();
    let root = dir.path().join("shadow");
    build_with(
        &spec(
            &real,
            vec![owned(
                "rc",
                ShadowContent::ShellAppend {
                    append: "export K=1".into(),
                },
            )],
        ),
        &root,
        Some("kn-abcdefghijklmnop"),
        LinkMode::Auto,
    )
    .unwrap();
    let text = read(&root.join("rc"));
    assert!(
        text.contains(placeholder) && !text.contains("kn-"),
        "{text}"
    );
}

#[test]
fn bad_owned_paths_are_rejected_before_anything_is_created() {
    let f = fixture();
    for rel in ["", "/etc/passwd", "../escape", "a/../../b", "./"] {
        let err = build_with(
            &spec(&f.real, vec![replace(rel, "x")]),
            &f.root,
            None,
            LinkMode::Auto,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("not a path inside"), "{rel:?}: {err}");
    }
    let dup = build_with(
        &spec(&f.real, vec![replace("a", "1"), replace("a", "2")]),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap_err()
    .to_string();
    assert!(dup.contains("twice"), "{dup}");
    let both = build_with(
        &spec(&f.real, vec![replace("a", "1"), replace("a/b", "2")]),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap_err()
    .to_string();
    assert!(both.contains("both as a file and as a directory"), "{both}");
    assert!(!f.root.exists());
}

// ---- write-back ----

/// What an atomic save does: write a temp file, rename it over the link.
#[cfg(unix)]
fn atomic_save(shadow_file: &Path, content: &str) {
    let tmp = shadow_file.with_extension("tmp");
    fs::write(&tmp, content).unwrap();
    fs::rename(&tmp, shadow_file).unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_replaced_by_a_file_is_copied_back_when_the_real_file_is_unchanged() {
    let f = fixture();
    fs::write(f.real.join("auth.json"), "old").unwrap();
    let shadow = build(&f, vec![]);
    atomic_save(&f.root.join("auth.json"), "refreshed token");
    let outcome = write_back(&f, &shadow);
    assert_eq!(
        outcome,
        vec![Writeback::Restored {
            rel: "auth.json".into()
        }]
    );
    assert_eq!(read(&f.real.join("auth.json")), "refreshed token");
    assert!(conflicts(&f.real, "auth.json").is_empty());
    // No temp file is left behind in the user's directory.
    let names: Vec<_> = fs::read_dir(&f.real)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![OsString::from("auth.json")]);
}

#[cfg(unix)]
#[test]
fn a_changed_real_file_is_kept_and_the_session_version_saved_beside_it() {
    let f = fixture();
    fs::write(f.real.join("auth.json"), "old").unwrap();
    let shadow = build(&f, vec![]);
    atomic_save(&f.root.join("auth.json"), "session");
    fs::write(f.real.join("auth.json"), "edited meanwhile").unwrap();
    let outcome = write_back(&f, &shadow);
    let saved = the_conflict(&f.real, "auth.json");
    assert_eq!(
        outcome,
        vec![Writeback::Conflict {
            rel: "auth.json".into(),
            real: f.real.join("auth.json"),
            saved: saved.clone(),
        }]
    );
    assert_eq!(read(&f.real.join("auth.json")), "edited meanwhile");
    assert_eq!(read(&saved), "session");
    let warning = outcome[0].warning().unwrap();
    assert!(warning.contains(&saved.display().to_string()), "{warning}");
    // `<name>.kenari-conflict-<utc time>`, so a second conflict has a name of its own.
    let name = saved.file_name().unwrap().to_string_lossy().into_owned();
    let stamp = name.strip_prefix("auth.json.kenari-conflict-").unwrap();
    assert!(
        stamp.len() == 16 && stamp.ends_with('Z') && stamp.as_bytes()[8] == b'T',
        "{stamp}"
    );
}

// The content hash is what catches an edit that keeps the length and lands inside
// the filesystem's timestamp granularity.
#[cfg(unix)]
#[test]
fn a_same_length_edit_in_the_same_tick_still_counts_as_changed() {
    let f = fixture();
    let real = f.real.join("a.json");
    fs::write(&real, "aaaa").unwrap();
    let shadow = build(&f, vec![]);
    let mtime = fs::metadata(&real).unwrap().modified().unwrap();
    atomic_save(&f.root.join("a.json"), "session");
    fs::write(&real, "bbbb").unwrap();
    fs::File::options()
        .write(true)
        .open(&real)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert_eq!(read(&real), "bbbb");
}

#[cfg(unix)]
#[test]
fn a_real_file_deleted_during_the_session_is_not_resurrected_over_the_users_choice() {
    let f = fixture();
    fs::write(f.real.join("a.json"), "old").unwrap();
    let shadow = build(&f, vec![]);
    atomic_save(&f.root.join("a.json"), "session");
    fs::remove_file(f.real.join("a.json")).unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert!(!f.real.join("a.json").exists());
    assert_eq!(read(&the_conflict(&f.real, "a.json")), "session");
}

#[cfg(unix)]
#[test]
fn writing_through_the_link_needs_no_write_back() {
    let f = fixture();
    fs::write(f.real.join("a.json"), "old").unwrap();
    let shadow = build(&f, vec![]);
    fs::write(f.root.join("a.json"), "in place").unwrap();
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("a.json")), "in place");
}

#[cfg(unix)]
#[test]
fn an_unchanged_session_writes_nothing_back() {
    let f = fixture();
    fs::write(f.real.join("a.json"), "old").unwrap();
    fs::create_dir(f.real.join("dir")).unwrap();
    let shadow = build(&f, vec![replace("owned.json", "x")]);
    assert!(write_back(&f, &shadow).is_empty());
}

#[cfg(unix)]
#[test]
fn owned_files_are_never_written_back_even_when_the_session_rewrites_them() {
    let f = fixture();
    fs::write(f.real.join("models.json"), "user").unwrap();
    let shadow = build(&f, vec![replace("models.json", "kenari block")]);
    fs::write(f.root.join("models.json"), "session rewrote it").unwrap();
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("models.json")), "user");
}

#[cfg(unix)]
#[test]
fn a_file_the_session_creates_is_saved_to_the_real_home() {
    let f = fixture();
    fs::write(f.real.join("x"), "x").unwrap();
    let shadow = build(&f, vec![]);
    fs::write(f.root.join("auth.json"), "first login").unwrap();
    fs::create_dir(f.root.join("sessions")).unwrap();
    fs::write(f.root.join("sessions/s1.jsonl"), "line").unwrap();
    let outcome = write_back(&f, &shadow);
    assert_eq!(
        outcome,
        vec![
            Writeback::Created {
                rel: "auth.json".into()
            },
            Writeback::Created {
                rel: "sessions".into()
            }
        ]
    );
    assert_eq!(read(&f.real.join("auth.json")), "first login");
    assert_eq!(read(&f.real.join("sessions/s1.jsonl")), "line");
}

#[cfg(unix)]
#[test]
fn a_new_file_is_a_conflict_when_the_real_home_grew_the_same_name_meanwhile() {
    let f = fixture();
    let shadow = build(&f, vec![]);
    fs::write(f.root.join("auth.json"), "session").unwrap();
    fs::write(f.real.join("auth.json"), "other process").unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert_eq!(read(&f.real.join("auth.json")), "other process");
    assert_eq!(read(&the_conflict(&f.real, "auth.json")), "session");
}

#[cfg(unix)]
#[test]
fn a_missing_real_home_is_created_when_the_session_made_something_to_keep() {
    let f = fixture();
    let real = f.real.join("later");
    let shadow = build_with(
        &spec(&real, vec![replace("models.json", "k")]),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap();
    fs::write(f.root.join("auth.json"), "login").unwrap();
    assert_eq!(
        write_back(&f, &shadow),
        vec![Writeback::Created {
            rel: "auth.json".into()
        }]
    );
    assert_eq!(read(&real.join("auth.json")), "login");
    assert!(
        !real.join("models.json").exists(),
        "owned files stay in the shadow"
    );
}

#[cfg(unix)]
#[test]
fn write_back_reaches_into_directories_made_for_nested_owned_files() {
    let f = fixture();
    fs::create_dir_all(f.real.join("config")).unwrap();
    fs::write(f.real.join("config/settings.toml"), "old").unwrap();
    let shadow = build(&f, vec![replace("config/providers/kenari.json", "k")]);
    atomic_save(&f.root.join("config/settings.toml"), "saved by harness");
    fs::write(f.root.join("config/new.txt"), "n").unwrap();
    let outcome = write_back(&f, &shadow);
    assert_eq!(
        outcome,
        vec![
            Writeback::Created {
                rel: "config/new.txt".into()
            },
            Writeback::Restored {
                rel: "config/settings.toml".into()
            },
        ]
    );
    assert_eq!(
        read(&f.real.join("config/settings.toml")),
        "saved by harness"
    );
    assert_eq!(read(&f.real.join("config/new.txt")), "n");
    assert!(
        !f.real.join("config/providers").exists(),
        "an empty directory made for an owned file is not saved"
    );
}

#[cfg(unix)]
#[test]
fn a_linked_directory_replaced_by_a_real_one_is_never_merged_silently() {
    let f = fixture();
    fs::create_dir(f.real.join("sessions")).unwrap();
    fs::write(f.real.join("sessions/old"), "old").unwrap();
    let shadow = build(&f, vec![]);
    fs::remove_file(f.root.join("sessions")).unwrap();
    fs::create_dir(f.root.join("sessions")).unwrap();
    fs::write(f.root.join("sessions/new"), "new").unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert_eq!(read(&f.real.join("sessions/old")), "old");
    assert!(!f.real.join("sessions/new").exists());
    assert_eq!(read(&the_conflict(&f.real, "sessions").join("new")), "new");
}

// R19 (A8), intended behaviour: a dotfiles setup keeps the real file as a link into a
// repository. Write-back follows the destination symlink on purpose, as a native save by
// the harness would. Replacing the link would quietly detach it. DESIGN.md §5.4.
#[cfg(unix)]
#[test]
fn write_back_deliberately_follows_a_destination_symlink_like_a_native_save_would() {
    let f = fixture();
    let repo = f.real.parent().unwrap().join("dotfiles");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("auth.json"), "old").unwrap();
    std::os::unix::fs::symlink(repo.join("auth.json"), f.real.join("auth.json")).unwrap();
    let shadow = build(&f, vec![]);
    atomic_save(&f.root.join("auth.json"), "new");
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Restored { .. }
    ));
    assert!(fs::symlink_metadata(f.real.join("auth.json"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read(&repo.join("auth.json")), "new");
}

#[cfg(unix)]
#[test]
fn a_failed_write_back_is_reported_not_swallowed() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    fs::write(f.real.join("a.json"), "old").unwrap();
    let shadow = build(&f, vec![]);
    atomic_save(&f.root.join("a.json"), "session");
    fs::set_permissions(&f.real, fs::Permissions::from_mode(0o500)).unwrap();
    let outcome = write_back(&f, &shadow);
    fs::set_permissions(&f.real, fs::Permissions::from_mode(0o700)).unwrap();
    if let Writeback::Failed { .. } = &outcome[0] {
        assert!(outcome[0].warning().unwrap().contains("could not save"));
    } else {
        // Running as root ignores directory permissions.
        assert!(
            matches!(outcome[0], Writeback::Restored { .. }),
            "{outcome:?}"
        );
    }
}

// What Windows does when symlinks are refused: files are copies, so "replaced by
// a file" is not the signal. A copy that differs from what was copied is.
#[cfg(unix)]
#[test]
fn copied_files_are_written_back_only_when_the_session_changed_them() {
    let f = fixture();
    fs::write(f.real.join("same.json"), "same").unwrap();
    fs::write(f.real.join("edited.json"), "old").unwrap();
    fs::write(f.real.join("raced.json"), "old").unwrap();
    fs::create_dir(f.real.join("dir")).unwrap();
    let shadow = build_with(&spec(&f.real, vec![]), &f.root, None, LinkMode::CopyFiles).unwrap();
    assert!(fs::symlink_metadata(f.root.join("same.json"))
        .unwrap()
        .file_type()
        .is_file());
    assert!(
        fs::symlink_metadata(f.root.join("dir"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "directories stay links"
    );
    fs::write(f.root.join("edited.json"), "new").unwrap();
    fs::write(f.root.join("raced.json"), "session").unwrap();
    fs::write(f.real.join("raced.json"), "meanwhile").unwrap();
    let outcome = write_back(&f, &shadow);
    assert_eq!(read(&f.real.join("same.json")), "same");
    assert_eq!(read(&f.real.join("edited.json")), "new");
    assert_eq!(read(&f.real.join("raced.json")), "meanwhile");
    assert_eq!(read(&the_conflict(&f.real, "raced.json")), "session");
    assert_eq!(outcome.len(), 2, "{outcome:?}");
}

#[cfg(unix)]
#[test]
fn a_linked_directory_replaced_by_a_file_is_a_conflict_not_a_failed_rename() {
    let f = fixture();
    fs::create_dir(f.real.join("sessions")).unwrap();
    let shadow = build(&f, vec![]);
    fs::remove_file(f.root.join("sessions")).unwrap();
    fs::write(f.root.join("sessions"), "now a file").unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert!(f.real.join("sessions").is_dir());
    assert_eq!(read(&the_conflict(&f.real, "sessions")), "now a file");
}

// Copying a fifo would block forever, and a socket is not state.
#[cfg(unix)]
#[test]
fn special_files_the_session_creates_are_ignored() {
    let f = fixture();
    let shadow = build(&f, vec![]);
    let made = std::process::Command::new("mkfifo")
        .arg(f.root.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    assert!(write_back(&f, &shadow).is_empty());
    assert!(!f.real.join("pipe").exists());
}

// R10 (Astra exec 7): a second conflict used to delete the first one, which could be
// unresolved work. Existing conflict files and directories are the user's data now.
#[cfg(unix)]
#[test]
fn an_existing_conflict_file_is_never_replaced_by_a_newer_one() {
    let f = fixture();
    fs::write(f.real.join("a"), "old").unwrap();
    let earlier = f.real.join("a.kenari-conflict");
    fs::write(&earlier, "from an earlier kenari").unwrap();
    // A conflict of this very second, as two sessions ending together would make.
    let stamp = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year][month][day]T[hour][minute][second]Z"
        ))
        .unwrap();
    let same_second = f.real.join(format!("a.kenari-conflict-{stamp}"));
    fs::write(&same_second, "an unresolved session").unwrap();
    let shadow = build(&f, vec![]);
    atomic_save(&f.root.join("a"), "this session");
    fs::write(f.real.join("a"), "edited").unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert_eq!(read(&earlier), "from an earlier kenari");
    assert_eq!(read(&same_second), "an unresolved session");
    let ours: Vec<PathBuf> = conflicts(&f.real, "a")
        .into_iter()
        .filter(|p| *p != same_second)
        .collect();
    assert_eq!(ours.len(), 1, "{ours:?}");
    assert_eq!(read(&ours[0]), "this session");
}

#[cfg(unix)]
#[test]
fn an_existing_conflict_directory_is_never_replaced_either() {
    let f = fixture();
    fs::create_dir(f.real.join("sessions")).unwrap();
    let earlier = f.real.join("sessions.kenari-conflict");
    fs::create_dir(&earlier).unwrap();
    fs::write(earlier.join("precious"), "kept").unwrap();
    let shadow = build(&f, vec![]);
    fs::remove_file(f.root.join("sessions")).unwrap();
    fs::create_dir(f.root.join("sessions")).unwrap();
    fs::write(f.root.join("sessions/new"), "new").unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Conflict { .. }
    ));
    assert_eq!(read(&earlier.join("precious")), "kept");
    assert_eq!(read(&the_conflict(&f.real, "sessions").join("new")), "new");
}

// R25 (A11): two sessions that end together choose the same conflict name. The name is
// reserved exclusively, so each keeps its own copy and neither replaces or merges into the
// other's.
#[cfg(unix)]
#[test]
fn two_writers_racing_for_the_same_conflict_name_each_keep_their_own_copy() {
    use std::sync::{Arc, Barrier};
    for round in 0..200 {
        let f = fixture();
        fs::write(f.real.join("a"), "real").unwrap();
        fs::create_dir(f.real.join("d")).unwrap();
        let (one, two) = (
            f.real.parent().unwrap().join("one"),
            f.real.parent().unwrap().join("two"),
        );
        fs::write(&one, "session one").unwrap();
        fs::write(&two, "session two").unwrap();
        let (dir_one, dir_two) = (
            f.real.parent().unwrap().join("dir-one"),
            f.real.parent().unwrap().join("dir-two"),
        );
        for (dir, text) in [(&dir_one, "one"), (&dir_two, "two")] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join(text), text).unwrap();
        }
        let barrier = Arc::new(Barrier::new(4));
        let spawn = |from: PathBuf, real: PathBuf| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                conflict(&from, &real, Path::new("x"))
            })
        };
        let handles = [
            spawn(one.clone(), f.real.join("a")),
            spawn(two.clone(), f.real.join("a")),
            spawn(dir_one.clone(), f.real.join("d")),
            spawn(dir_two.clone(), f.real.join("d")),
        ];
        let saved: Vec<PathBuf> = handles
            .into_iter()
            .map(|h| match h.join().unwrap() {
                Outcome::Done(Writeback::Conflict { saved, .. }) => saved,
                _ => panic!("round {round}: a conflict was not saved"),
            })
            .collect();
        assert_ne!(
            saved[0], saved[1],
            "round {round}: both chose {:?}",
            saved[0]
        );
        assert_ne!(
            saved[2], saved[3],
            "round {round}: both chose {:?}",
            saved[2]
        );
        assert_eq!(read(&saved[0]), "session one", "round {round}");
        assert_eq!(read(&saved[1]), "session two", "round {round}");
        assert_eq!(read(&saved[2].join("one")), "one", "round {round}");
        assert_eq!(read(&saved[3].join("two")), "two", "round {round}");
        assert!(
            !saved[2].join("two").exists() && !saved[3].join("one").exists(),
            "round {round}: the directory copies were merged"
        );
        assert_eq!(read(&f.real.join("a")), "real");
    }
}

// R25: a name somebody else holds, a dangling symlink included, is skipped and never
// written through.
#[cfg(unix)]
#[test]
fn a_conflict_name_held_by_a_dangling_symlink_is_skipped_not_written_through() {
    let f = fixture();
    fs::write(f.real.join("a"), "real").unwrap();
    let outside = f.real.parent().unwrap().join("outside");
    let from = f.real.parent().unwrap().join("from");
    fs::write(&from, "session").unwrap();
    // Every candidate of this second and the next is a link to a file that is not there.
    let now = time::OffsetDateTime::now_utc();
    for offset in 0..3 {
        let stamp = (now + time::Duration::seconds(offset))
            .format(time::macros::format_description!(
                "[year][month][day]T[hour][minute][second]Z"
            ))
            .unwrap();
        std::os::unix::fs::symlink(&outside, f.real.join(format!("a.kenari-conflict-{stamp}")))
            .unwrap();
    }
    let Outcome::Done(Writeback::Conflict { saved, .. }) =
        conflict(&from, &f.real.join("a"), Path::new("a"))
    else {
        panic!("not saved")
    };
    assert!(!outside.exists(), "wrote through a link");
    assert_eq!(read(&saved), "session");
    assert!(!fs::symlink_metadata(&saved)
        .unwrap()
        .file_type()
        .is_symlink());
}

// R24 (A10): a directory that cannot be listed is not "nothing to save". It is reported,
// and the temporary home is kept unless a copy was made.
#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_listed_is_reported_and_keeps_the_home() {
    let f = fixture();
    let shadow = build(&f, vec![]);
    // The session's home is gone and a file sits where it was: listing it fails.
    fs::remove_dir_all(&f.root).unwrap();
    fs::write(&f.root, "not a directory").unwrap();
    let outcome = write_back(&f, &shadow);
    assert_eq!(outcome.len(), 1, "{outcome:?}");
    assert!(
        matches!(outcome[0], Writeback::Failed { .. }),
        "{outcome:?}"
    );
    assert!(
        outcome[0].needs_the_home_kept()
            || matches!(
                &outcome[0],
                Writeback::Failed {
                    recovery: Recovery::Copied(_),
                    ..
                }
            ),
        "{outcome:?}"
    );
    assert!(
        outcome[0].warning().unwrap().contains("list"),
        "{:?}",
        outcome[0]
    );
}

#[cfg(unix)]
#[test]
fn a_home_that_vanished_has_nothing_to_save_and_is_not_a_failure() {
    let f = fixture();
    let shadow = build(&f, vec![]);
    fs::remove_dir_all(&f.root).unwrap();
    assert!(write_back(&f, &shadow).is_empty());
}

// ---- R10: what cannot be written back is recovered ----

/// A real home that cannot be created: below a regular file.
#[cfg(unix)]
fn home_below_a_file(f: &Fixture) -> PathBuf {
    let blocker = f.real.parent().unwrap().join("blocker");
    fs::write(&blocker, "x").unwrap();
    blocker.join("home")
}

#[cfg(unix)]
#[test]
fn a_failed_write_back_copies_the_session_file_to_the_recovery_directory() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let real = home_below_a_file(&f);
    let shadow = build_with(&spec(&real, vec![]), &f.root, None, LinkMode::Auto).unwrap();
    fs::write(f.root.join("auth.json"), "refreshed login").unwrap();
    fs::create_dir(f.root.join("sessions")).unwrap();
    fs::write(f.root.join("sessions/s1.jsonl"), "work").unwrap();
    let outcome = write_back(&f, &shadow);
    assert_eq!(outcome.len(), 2, "{outcome:?}");
    for one in &outcome {
        let Writeback::Failed {
            recovery: Recovery::Copied(copy),
            ..
        } = one
        else {
            panic!("{one:?}")
        };
        assert!(copy.starts_with(&f.recovery), "{copy:?}");
        assert!(!one.needs_the_home_kept());
        let warning = one.warning().unwrap();
        assert!(warning.contains(&copy.display().to_string()), "{warning}");
    }
    assert_eq!(read(&f.recovery.join("auth.json")), "refreshed login");
    assert_eq!(read(&f.recovery.join("sessions/s1.jsonl")), "work");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&f.recovery.join("auth.json")), 0o600);
    assert_eq!(mode(&f.recovery), 0o700);
}

#[cfg(unix)]
#[test]
fn when_the_recovery_copy_fails_too_the_outcome_says_the_home_must_be_kept() {
    let f = fixture();
    let real = home_below_a_file(&f);
    let shadow = build_with(&spec(&real, vec![]), &f.root, None, LinkMode::Auto).unwrap();
    fs::write(f.root.join("auth.json"), "login").unwrap();
    let blocked = f.real.parent().unwrap().join("blocker").join("recovery");
    let outcome = shadow.write_back(&blocked, &f.locks());
    assert!(outcome[0].needs_the_home_kept(), "{outcome:?}");
    let warning = outcome[0].warning().unwrap();
    assert!(warning.contains("temporary home is kept"), "{warning}");
    assert!(
        warning.contains(&f.root.join("auth.json").display().to_string()),
        "{warning}"
    );
}

#[test]
fn warnings_exist_only_for_outcomes_that_need_attention() {
    assert_eq!(Writeback::Restored { rel: "a".into() }.warning(), None);
    assert_eq!(Writeback::Created { rel: "a".into() }.warning(), None);
    let failed = Writeback::Failed {
        rel: "a".into(),
        real: "/r/a".into(),
        shadow: "/run/home/a".into(),
        message: "disk full".into(),
        recovery: Recovery::Copied("/state/recovery/x/a".into()),
    };
    let text = failed.warning().unwrap();
    assert!(
        text.contains("/r/a") && text.contains("disk full") && text.contains("/state/recovery/x/a"),
        "{text}"
    );
    assert!(text.contains("copy it over"), "it says what to do: {text}");
}

// ---- merges through the real editors ----

#[test]
fn a_json_merge_keeps_the_users_keys_and_adds_ours() {
    let f = fixture();
    fs::write(
        f.real.join("models.json"),
        r#"{"providers": {"mine": {"url": "u"}}, "theme": "dark"}"#,
    )
    .unwrap();
    build(
        &f,
        vec![owned(
            "models.json",
            ShadowContent::Merge {
                format: Format::Json,
                edits: vec![Edit::Merge {
                    pointer: "/providers".into(),
                    value: json!({"kenari": {"baseUrl": "https://kenari.id/v1"}}),
                }],
            },
        )],
    );
    let doc: Value = serde_json::from_str(&read(&f.root.join("models.json"))).unwrap();
    assert_eq!(
        doc,
        json!({"providers": {"mine": {"url": "u"}, "kenari": {"baseUrl": "https://kenari.id/v1"}}, "theme": "dark"})
    );
    assert_eq!(
        read(&f.real.join("models.json")),
        r#"{"providers": {"mine": {"url": "u"}}, "theme": "dark"}"#,
        "the user's file is not touched"
    );
}

#[test]
fn a_jsonc_merge_reads_comments_and_trailing_commas() {
    let f = fixture();
    fs::write(
        f.real.join("opencode.jsonc"),
        "{\n  // my editor settings\n  \"theme\": \"dark\",\n}\n",
    )
    .unwrap();
    build(
        &f,
        vec![owned(
            "opencode.jsonc",
            ShadowContent::Merge {
                format: Format::Jsonc,
                edits: vec![Edit::Set {
                    pointer: "/provider/kenari".into(),
                    value: json!({"name": "Kenari"}),
                }],
            },
        )],
    );
    let doc = kenari_edit::parse(Format::Jsonc, &read(&f.root.join("opencode.jsonc"))).unwrap();
    assert_eq!(
        doc,
        json!({"theme": "dark", "provider": {"kenari": {"name": "Kenari"}}})
    );
}

#[test]
fn a_toml_merge_goes_through_the_toml_codec() {
    let f = fixture();
    fs::write(
        f.real.join("config.toml"),
        "model = \"gpt\"\n[projects.\"/x\"]\ntrust_level = \"trusted\"\n",
    )
    .unwrap();
    build(
        &f,
        vec![owned(
            "config.toml",
            ShadowContent::Merge {
                format: Format::Toml,
                edits: vec![
                    Edit::Set {
                        pointer: "/model".into(),
                        value: json!("glm-5"),
                    },
                    Edit::Merge {
                        pointer: "/model_providers/kenari".into(),
                        value: json!({"name": "Kenari", "base_url": "https://kenari.id/v1"}),
                    },
                ],
            },
        )],
    );
    let text = read(&f.root.join("config.toml"));
    let doc = kenari_edit::parse(Format::Toml, &text).unwrap();
    assert_eq!(doc["model"], "glm-5");
    assert_eq!(
        doc["model_providers"]["kenari"]["base_url"],
        "https://kenari.id/v1"
    );
    assert_eq!(doc["projects"]["/x"]["trust_level"], "trusted", "{text}");
    assert!(
        text.contains("[model_providers.kenari]") || text.contains("model_providers"),
        "{text}"
    );
}

#[test]
fn a_merge_edit_that_cannot_apply_names_the_file_and_the_pointer() {
    let f = fixture();
    fs::write(f.real.join("c.json"), r#"{"a": 5}"#).unwrap();
    let err = build_with(
        &spec(
            &f.real,
            vec![owned(
                "c.json",
                ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Merge {
                        pointer: "/a".into(),
                        value: json!(5),
                    }],
                },
            )],
        ),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("c.json") && err.contains("/a"), "{err}");
    assert!(err.contains("run the command again"), "{err}");
}

#[test]
fn a_parse_error_in_a_merged_file_never_echoes_a_key() {
    let f = fixture();
    let key = "kn-abcdef1234567890abcd";
    fs::write(f.real.join("c.toml"), format!("token = {key}\n")).unwrap();
    let err = build_with(
        &spec(
            &f.real,
            vec![owned(
                "c.toml",
                ShadowContent::Merge {
                    format: Format::Toml,
                    edits: vec![],
                },
            )],
        ),
        &f.root,
        None,
        LinkMode::Auto,
    )
    .unwrap_err()
    .to_string();
    assert!(!err.contains(key), "{err}");
}

// ---- Windows: directories are junctions, which need no privilege (Fable exec, minor) ----
//
// These run on the Windows runner once CI is live; nothing here can be exercised on
// Linux or macOS.

#[cfg(windows)]
#[test]
fn a_directory_is_mirrored_as_a_junction_and_the_write_back_leaves_it_alone() {
    let f = fixture();
    fs::create_dir(f.real.join("sessions")).unwrap();
    fs::write(f.real.join("sessions").join("one.jsonl"), "1").unwrap();
    let shadow = build(&f, vec![replace("models.json", "k")]);
    let linked = f.root.join("sessions");
    assert!(
        junction::exists(&linked).unwrap(),
        "a directory is a junction"
    );
    // Writing through the junction lands in the real directory, so there is nothing to
    // write back, and the junction itself is not mistaken for a new directory.
    fs::write(linked.join("two.jsonl"), "2").unwrap();
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("sessions").join("two.jsonl")), "2");
}

#[cfg(windows)]
#[test]
fn files_are_symlinks_or_copies_and_a_changed_copy_is_written_back() {
    let f = fixture();
    fs::write(f.real.join("auth.json"), "old").unwrap();
    let shadow = build_with(&spec(&f.real, vec![]), &f.root, None, LinkMode::CopyFiles).unwrap();
    fs::write(f.root.join("auth.json"), "new").unwrap();
    assert!(matches!(
        write_back(&f, &shadow)[0],
        Writeback::Restored { .. }
    ));
    assert_eq!(read(&f.real.join("auth.json")), "new");
}

// --- MergeBack: what the session saves in a file kenari edits is kept ------------------

/// A Crush data file as a person has it: a provider key typed into a dialog, a model they
/// once picked, and a setting.
const DATA: &str = r#"{"providers":{"mine":{"api_key":"sk-typed"}},"models":{"large":{"model":"old"},"small":{"model":"old-small"}},"options":{"theme":"dark"}}"#;

fn merge_back_file(rel: &str) -> ShadowFile {
    owned(
        rel,
        ShadowContent::MergeBack {
            format: Format::Json,
            edits: vec![
                Edit::Remove {
                    pointer: "/models/large".into(),
                },
                Edit::Remove {
                    pointer: "/models/small".into(),
                },
            ],
        },
    )
}

fn json_of(path: &Path) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

/// The harness saving its own file: write a new file and rename it over ours.
fn save_as_the_harness_does(path: &Path, value: &Value) {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_string(value).unwrap()).unwrap();
    fs::rename(&tmp, path).unwrap();
}

#[test]
fn merge_back_hides_what_kenari_removed_and_keeps_the_rest_visible() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    build(&f, vec![merge_back_file("crush.json")]);
    assert_eq!(
        json_of(&f.root.join("crush.json")),
        json!({"providers": {"mine": {"api_key": "sk-typed"}}, "options": {"theme": "dark"}, "models": {}})
    );
}

#[test]
fn merge_back_leaves_a_file_the_session_did_not_touch_exactly_as_it_was() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("crush.json")), DATA);
}

#[test]
fn merge_back_applies_what_the_session_saved_and_keeps_what_kenari_removed() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    // The session saves a refreshed login and a theme.
    let path = f.root.join("crush.json");
    let mut saved = json_of(&path);
    saved["providers"]["hyper"] = json!({"oauth": {"refresh_token": "new"}});
    saved["options"]["theme"] = json!("light");
    save_as_the_harness_does(&path, &saved);

    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Restored { rel }] if rel == Path::new("crush.json")),
        "{outcome:?}"
    );
    assert_eq!(
        json_of(&f.real.join("crush.json")),
        json!({
            "providers": {"mine": {"api_key": "sk-typed"}, "hyper": {"oauth": {"refresh_token": "new"}}},
            // The model the person once picked is still there: the session never touched it.
            "models": {"large": {"model": "old"}, "small": {"model": "old-small"}},
            "options": {"theme": "light"},
        })
    );
}

#[test]
fn merge_back_keeps_a_removal_and_a_pick_the_session_makes() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    let path = f.root.join("crush.json");
    let mut saved = json_of(&path);
    saved["providers"].as_object_mut().unwrap().remove("mine");
    // A model the person chooses in the session is their choice, as it is in plain Crush.
    saved["models"]["large"] = json!({"model": "chosen-now"});
    save_as_the_harness_does(&path, &saved);

    write_back(&f, &shadow);
    let real = json_of(&f.real.join("crush.json"));
    assert!(real["providers"].get("mine").is_none(), "{real}");
    assert_eq!(real["models"]["large"], json!({"model": "chosen-now"}));
    assert_eq!(real["models"]["small"], json!({"model": "old-small"}));
}

#[test]
fn merge_back_never_overwrites_a_real_file_that_changed_during_the_session() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    let path = f.root.join("crush.json");
    let mut saved = json_of(&path);
    saved["options"]["theme"] = json!("light");
    save_as_the_harness_does(&path, &saved);
    // Another crush instance saved in the meantime.
    fs::write(
        f.real.join("crush.json"),
        r#"{"options":{"theme":"other"}}"#,
    )
    .unwrap();

    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Conflict { .. }]),
        "{outcome:?}"
    );
    assert_eq!(
        read(&f.real.join("crush.json")),
        r#"{"options":{"theme":"other"}}"#
    );
    let kept = json_of(&the_conflict(&f.real, "crush.json"));
    assert_eq!(kept["options"]["theme"], "light");
}

#[test]
fn merge_back_recovers_a_session_file_it_cannot_read_and_leaves_the_real_one() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    fs::write(f.root.join("crush.json"), "{ half a save").unwrap();

    let outcome = write_back(&f, &shadow);
    match outcome.as_slice() {
        [Writeback::Failed {
            recovery: Recovery::Copied(copy),
            ..
        }] => assert_eq!(read(copy), "{ half a save"),
        other => panic!("{other:?}"),
    }
    assert_eq!(read(&f.real.join("crush.json")), DATA);
}

#[test]
fn merge_back_creates_the_real_file_when_there_was_none() {
    let f = fixture();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    let path = f.root.join("crush.json");
    save_as_the_harness_does(&path, &json!({"providers": {"new": {"api_key": "k"}}}));
    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Created { .. }]),
        "{outcome:?}"
    );
    assert_eq!(
        json_of(&f.real.join("crush.json")),
        json!({"providers": {"new": {"api_key": "k"}}})
    );
    // A file the harness made where there was none is its own, byte for byte.
    assert_eq!(
        read(&f.real.join("crush.json")),
        r#"{"providers":{"new":{"api_key":"k"}}}"#
    );
}

#[test]
fn a_plain_merge_file_is_still_never_written_back() {
    let f = fixture();
    fs::write(f.real.join("crush.json"), DATA).unwrap();
    let plain = owned(
        "crush.json",
        ShadowContent::Merge {
            format: Format::Json,
            edits: vec![],
        },
    );
    let shadow = build(&f, vec![plain]);
    save_as_the_harness_does(&f.root.join("crush.json"), &json!({"changed": true}));
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("crush.json")), DATA);
}

#[cfg(unix)]
#[test]
fn merge_back_writes_through_a_symlinked_real_file_and_keeps_the_link() {
    let f = fixture();
    let dotfiles = f.real.parent().unwrap().join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    fs::write(dotfiles.join("crush.json"), DATA).unwrap();
    std::os::unix::fs::symlink(dotfiles.join("crush.json"), f.real.join("crush.json")).unwrap();
    let shadow = build(&f, vec![merge_back_file("crush.json")]);
    let path = f.root.join("crush.json");
    let mut saved = json_of(&path);
    saved["options"]["theme"] = json!("light");
    save_as_the_harness_does(&path, &saved);
    write_back(&f, &shadow);
    assert!(fs::symlink_metadata(f.real.join("crush.json"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        json_of(&dotfiles.join("crush.json"))["options"]["theme"],
        "light"
    );
}

// ---- an owned file that only had values removed (R10, R64, R71) ----
//
// Pi's `auth.json` and Vibe's and Hermes's `.env` are owned so that one stale entry
// cannot beat the plan, but they are the harness's own state (a login, a refreshed token,
// a saved key), not a Kenari block, so what the session writes to them is the person's.

fn without(rel: &str, format: Format, pointers: &[&str]) -> ShadowFile {
    owned(
        rel,
        ShadowContent::Merge {
            format,
            edits: pointers
                .iter()
                .map(|p| Edit::Remove {
                    pointer: (*p).to_string(),
                })
                .collect(),
        },
    )
}

#[cfg(unix)]
#[test]
fn a_login_saved_in_a_file_that_only_had_values_removed_reaches_the_real_home_with_them_restored() {
    let f = fixture();
    fs::write(
        f.real.join("auth.json"),
        r#"{"openrouter": {"key": "sk-or-1"}, "kenari": {"key": "stale"}}"#,
    )
    .unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    // What the harness sees: the stale entry is gone.
    assert_eq!(
        json_of(&f.root.join("auth.json")),
        json!({"openrouter": {"key": "sk-or-1"}})
    );
    // It saves a new login the way programs do, over the file.
    atomic_save(
        &f.root.join("auth.json"),
        r#"{"openrouter": {"key": "sk-or-1"}, "anthropic": {"refresh": "r-new"}}"#,
    );
    assert_eq!(
        write_back(&f, &shadow),
        vec![Writeback::Restored {
            rel: "auth.json".into()
        }]
    );
    // The new login is kept, and so is the entry that was hidden for the session.
    assert_eq!(
        json_of(&f.real.join("auth.json")),
        json!({
            "openrouter": {"key": "sk-or-1"},
            "anthropic": {"refresh": "r-new"},
            "kenari": {"key": "stale"}
        })
    );
    assert!(conflicts(&f.real, "auth.json").is_empty());
}

#[cfg(unix)]
#[test]
fn a_removed_value_the_session_wrote_again_is_the_sessions() {
    let f = fixture();
    fs::write(f.real.join("auth.json"), r#"{"kenari": {"key": "stale"}}"#).unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    atomic_save(
        &f.root.join("auth.json"),
        r#"{"kenari": {"key": "logged-in-this-session"}}"#,
    );
    write_back(&f, &shadow);
    assert_eq!(
        json_of(&f.real.join("auth.json")),
        json!({"kenari": {"key": "logged-in-this-session"}})
    );
}

#[cfg(unix)]
#[test]
fn an_untouched_or_identically_rewritten_file_leaves_the_real_one_byte_for_byte_alone() {
    let f = fixture();
    let original =
        "{\n  \"openrouter\": {\"key\": \"sk-or-1\"},\n  \"kenari\": {\"key\": \"stale\"}\n}\n";
    fs::write(f.real.join("auth.json"), original).unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    assert!(write_back(&f, &shadow).is_empty());
    // The harness saves the same content again, in its own formatting.
    atomic_save(
        &f.root.join("auth.json"),
        r#"{"openrouter":{"key":"sk-or-1"}}"#,
    );
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("auth.json")), original);
}

#[cfg(unix)]
#[test]
fn a_real_file_that_changed_meanwhile_keeps_its_content_and_the_session_version_is_saved_beside_it()
{
    let f = fixture();
    fs::write(f.real.join("auth.json"), r#"{"kenari": {"key": "stale"}}"#).unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    atomic_save(
        &f.root.join("auth.json"),
        r#"{"anthropic": {"refresh": "r"}}"#,
    );
    fs::write(f.real.join("auth.json"), r#"{"edited": "elsewhere"}"#).unwrap();
    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Conflict { .. }]),
        "{outcome:?}"
    );
    assert_eq!(
        read(&f.real.join("auth.json")),
        r#"{"edited": "elsewhere"}"#
    );
    let saved = json_of(&the_conflict(&f.real, "auth.json"));
    assert_eq!(saved["anthropic"]["refresh"], "r");
}

#[cfg(unix)]
#[test]
fn a_dotenv_file_keeps_what_the_session_added_and_gets_its_removed_lines_back() {
    let f = fixture();
    fs::write(
        f.real.join(".env"),
        "MISTRAL_API_KEY=m\nVIBE_ACTIVE_MODEL=devstral-2\nKENARI_API_KEY=kn-old\n",
    )
    .unwrap();
    let shadow = build(
        &f,
        vec![without(
            ".env",
            Format::DotEnv,
            &["/VIBE_ACTIVE_MODEL", "/KENARI_API_KEY"],
        )],
    );
    assert_eq!(read(&f.root.join(".env")), "MISTRAL_API_KEY=m\n");
    fs::write(
        f.root.join(".env"),
        "MISTRAL_API_KEY=m\nOPENAI_API_KEY=sk-new\n",
    )
    .unwrap();
    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Restored { .. }]),
        "{outcome:?}"
    );
    let doc = kenari_edit::parse(Format::DotEnv, &read(&f.real.join(".env"))).unwrap();
    assert_eq!(
        doc,
        json!({
            "MISTRAL_API_KEY": "m",
            "OPENAI_API_KEY": "sk-new",
            "VIBE_ACTIVE_MODEL": "devstral-2",
            "KENARI_API_KEY": "kn-old"
        })
    );
}

/// A `.env` as a person keeps it: comments, an `export`, a quoted key, odd spacing, a
/// value python-dotenv reads with a backslash the old parser dropped, a line python-dotenv
/// cannot read, CRLF endings, a multi-line value, no final newline.
const LIVED_IN_ENV: &str = "# work\r\n\r\n  export  WORK_KEY = \"ab\\qcd\"   # keep\r\nKENARI_API_KEY=kn-old\r\nthis line is not an assignment\r\n'Q K'=5\r\nMULTI=\"one\r\ntwo\"\r\nVIBE_ACTIVE_MODEL=devstral-2\r\nTAIL=last";

#[cfg(unix)]
#[test]
fn a_dotenv_copy_keeps_every_untouched_line_byte_for_byte() {
    let f = fixture();
    fs::write(f.real.join(".env"), LIVED_IN_ENV).unwrap();
    let _shadow = build(
        &f,
        vec![without(
            ".env",
            Format::DotEnv,
            &["/VIBE_ACTIVE_MODEL", "/KENARI_API_KEY"],
        )],
    );
    assert_eq!(
        read(&f.root.join(".env")),
        LIVED_IN_ENV
            .replace("KENARI_API_KEY=kn-old\r\n", "")
            .replace("VIBE_ACTIVE_MODEL=devstral-2\r\n", "")
    );
}

#[cfg(unix)]
#[test]
fn a_dotenv_write_back_changes_only_the_lines_the_session_changed() {
    let f = fixture();
    fs::write(f.real.join(".env"), LIVED_IN_ENV).unwrap();
    let shadow = build(
        &f,
        vec![without(
            ".env",
            Format::DotEnv,
            &["/VIBE_ACTIVE_MODEL", "/KENARI_API_KEY"],
        )],
    );
    // The session adds one variable and touches nothing else.
    let copy = f.root.join(".env");
    let mut text = read(&copy);
    text.push_str("\r\nOPENAI_API_KEY=sk-new\r\n");
    fs::write(&copy, text).unwrap();
    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Restored { .. }]),
        "{outcome:?}"
    );
    assert_eq!(
        read(&f.real.join(".env")),
        format!("{LIVED_IN_ENV}\r\nOPENAI_API_KEY=sk-new\r\n")
    );
}

// ---- R83: a malformed session dotenv never authorises a deletion ----

/// The V4 scenario of the second verification round: a valid saved credential that the
/// session turns into a statement python-dotenv cannot read is not a deletion of it.
#[cfg(unix)]
#[test]
fn a_valid_assignment_the_session_breaks_is_not_deleted_from_the_real_file() {
    let f = fixture();
    let real_text = "WORK_KEY=old\nMISTRAL_API_KEY=m\nVIBE_ACTIVE_MODEL=devstral-2\n";
    fs::write(f.real.join(".env"), real_text).unwrap();
    let shadow = build(
        &f,
        vec![without(".env", Format::DotEnv, &["/VIBE_ACTIVE_MODEL"])],
    );
    let session = "WORK_KEY=\"unterminated\nMISTRAL_API_KEY=m\n";
    fs::write(f.root.join(".env"), session).unwrap();
    let outcome = write_back(&f, &shadow);
    let [Writeback::Failed {
        recovery: Recovery::Copied(saved),
        message,
        ..
    }] = outcome.as_slice()
    else {
        panic!("expected one failure with a recovery copy: {outcome:?}");
    };
    assert!(message.contains("cannot be read"), "{message}");
    assert!(
        !message.contains("unterminated"),
        "no content in the message: {message}"
    );
    assert_eq!(
        read(&f.real.join(".env")),
        real_text,
        "the real file is untouched"
    );
    assert_eq!(
        read(saved),
        session,
        "the session's version is kept as it is"
    );
}

/// R87 (F3): the broken statement is the winning one of a duplicate, so the older binding
/// still parses and no key is missing. The write-back would still have replaced the real
/// file's current value with the older one, so any new unreadable statement is recovery.
#[cfg(unix)]
#[test]
fn a_broken_duplicate_assignment_never_writes_back_even_though_every_key_still_parses() {
    let f = fixture();
    let real_text =
        "WORK_KEY=older\nWORK_KEY=current\nMISTRAL_API_KEY=m\nVIBE_ACTIVE_MODEL=devstral-2\n";
    fs::write(f.real.join(".env"), real_text).unwrap();
    let shadow = build(
        &f,
        vec![without(".env", Format::DotEnv, &["/VIBE_ACTIVE_MODEL"])],
    );
    let session = "WORK_KEY=older\nWORK_KEY=\"unterminated\nMISTRAL_API_KEY=m\n";
    fs::write(f.root.join(".env"), session).unwrap();
    let outcome = write_back(&f, &shadow);
    let [Writeback::Failed {
        recovery: Recovery::Copied(saved),
        message,
        ..
    }] = outcome.as_slice()
    else {
        panic!("expected one failure with a recovery copy: {outcome:?}");
    };
    assert!(message.contains("cannot be read"), "{message}");
    assert!(!message.contains("unterminated"), "{message}");
    assert!(!message.contains("current"), "{message}");
    assert_eq!(
        read(&f.real.join(".env")),
        real_text,
        "the real file is untouched"
    );
    assert_eq!(read(saved), session);
}

/// R87: an addition next to a new broken line is not saved either (R83 saved it, as long
/// as no key went missing).
#[cfg(unix)]
#[test]
fn a_new_unreadable_statement_sends_the_whole_session_file_to_recovery_even_with_an_addition() {
    let f = fixture();
    let real_text = "MISTRAL_API_KEY=m\nKENARI_API_KEY=kn-old\n";
    fs::write(f.real.join(".env"), real_text).unwrap();
    let shadow = build(
        &f,
        vec![without(".env", Format::DotEnv, &["/KENARI_API_KEY"])],
    );
    let session = "MISTRAL_API_KEY=m\nOPENAI_API_KEY=sk-new\nBROKEN=\"open\n";
    fs::write(f.root.join(".env"), session).unwrap();
    let outcome = write_back(&f, &shadow);
    let [Writeback::Failed {
        recovery: Recovery::Copied(saved),
        message,
        ..
    }] = outcome.as_slice()
    else {
        panic!("expected one failure with a recovery copy: {outcome:?}");
    };
    assert!(message.contains("cannot be read"), "{message}");
    assert_eq!(read(&f.real.join(".env")), real_text);
    assert_eq!(read(saved), session);
}

#[cfg(unix)]
#[test]
fn an_unreadable_line_the_file_already_had_does_not_block_a_real_removal() {
    let f = fixture();
    fs::write(f.real.join(".env"), LIVED_IN_ENV).unwrap();
    let shadow = build(
        &f,
        vec![without(
            ".env",
            Format::DotEnv,
            &["/VIBE_ACTIVE_MODEL", "/KENARI_API_KEY"],
        )],
    );
    // The session deletes `'Q K'=5` on purpose; the unreadable line that was there
    // byte for byte before is no new unreadable statement.
    let copy = f.root.join(".env");
    let text = read(&copy).replace("'Q K'=5\r\n", "");
    assert_ne!(text, read(&copy));
    fs::write(&copy, text).unwrap();
    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Restored { .. }]),
        "{outcome:?}"
    );
    let saved = read(&f.real.join(".env"));
    assert!(!saved.contains("'Q K'"), "{saved}");
    assert!(saved.contains("this line is not an assignment"), "{saved}");
    assert!(saved.contains("KENARI_API_KEY=kn-old"), "{saved}");
}

#[cfg(unix)]
#[test]
fn a_file_the_session_creates_where_there_was_none_is_saved_with_the_mode_it_was_given() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    assert_eq!(read(&f.root.join("auth.json")).trim(), "{}");
    assert!(write_back(&f, &shadow).is_empty(), "nothing happened");
    assert!(!f.real.join("auth.json").exists());
    // A login file is private, and the harness saves it so (Pi writes 0600): the copy keeps
    // the mode of the session's version.
    let tmp = f.root.join("auth.json.tmp");
    fs::write(&tmp, r#"{"anthropic": {"refresh": "r"}}"#).unwrap();
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&tmp, f.root.join("auth.json")).unwrap();
    let outcome = write_back(&f, &shadow);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Created { .. }]),
        "{outcome:?}"
    );
    assert_eq!(
        json_of(&f.real.join("auth.json"))["anthropic"]["refresh"],
        "r"
    );
    let mode = fs::metadata(f.real.join("auth.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
}

#[cfg(unix)]
#[test]
fn a_merge_that_sets_something_is_a_kenari_block_and_is_still_never_written_back() {
    let f = fixture();
    fs::write(f.real.join("models.json"), r#"{"mine": 1}"#).unwrap();
    let shadow = build(
        &f,
        vec![owned(
            "models.json",
            ShadowContent::Merge {
                format: Format::Json,
                edits: vec![
                    Edit::Set {
                        pointer: "/kenari".into(),
                        value: json!({"baseUrl": "u"}),
                    },
                    Edit::Remove {
                        pointer: "/mine".into(),
                    },
                ],
            },
        )],
    );
    atomic_save(
        &f.root.join("models.json"),
        r#"{"kenari": {"baseUrl": "u"}}"#,
    );
    assert!(write_back(&f, &shadow).is_empty());
    assert_eq!(read(&f.real.join("models.json")), r#"{"mine": 1}"#);
}

#[cfg(unix)]
#[test]
fn an_unparsable_file_the_session_wrote_is_recovered_and_the_real_one_is_left_alone() {
    let f = fixture();
    fs::write(f.real.join("auth.json"), r#"{"kenari": 1, "x": 2}"#).unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    atomic_save(&f.root.join("auth.json"), "not json at all");
    match write_back(&f, &shadow).as_slice() {
        [Writeback::Failed {
            recovery: Recovery::Copied(copy),
            ..
        }] => assert_eq!(read(copy), "not json at all"),
        other => panic!("{other:?}"),
    }
    assert_eq!(read(&f.real.join("auth.json")), r#"{"kenari": 1, "x": 2}"#);
}

// ---- R75: write-back is one locked transaction ----------------------------------------

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

/// Two sessions of the same harness, each with its own shadow home over one real
/// directory, each having saved a different login into its copy of `auth.json`.
#[cfg(unix)]
struct TwoSessions {
    f: Fixture,
    a: Shadow,
    b: Shadow,
}

#[cfg(unix)]
fn two_sessions() -> TwoSessions {
    let f = fixture();
    fs::write(
        f.real.join("auth.json"),
        r#"{"native": "n", "kenari": "old"}"#,
    )
    .unwrap();
    let files = || vec![without("auth.json", Format::Json, &["/kenari"])];
    let a = build(&f, files());
    let root_b = f.root.parent().unwrap().join("home-b");
    let b = build_with(&spec(&f.real, files()), &root_b, None, LinkMode::Auto).unwrap();
    save_as_the_harness_does(
        &f.root.join("auth.json"),
        &json!({"native": "n", "login-a": "token-a"}),
    );
    save_as_the_harness_does(
        &root_b.join("auth.json"),
        &json!({"native": "n", "login-b": "token-b"}),
    );
    TwoSessions { f, a, b }
}

/// Runs both write-backs at the same moment. The hook holds each inside its transaction,
/// at `point`, until the other has reached the same point or `window`
/// has passed: without a lock both are inside at once, with one the second is still
/// waiting for the lock when the window ends.
#[cfg(unix)]
fn overlap(
    t: &TwoSessions,
    point: hooks::Point,
    window: Duration,
) -> (Vec<Writeback>, Vec<Writeback>) {
    let inside = Arc::new(AtomicUsize::new(0));
    let hook_inside = inside.clone();
    hooks::on(point, &t.f.real.join("auth.json"), move || {
        hook_inside.fetch_add(1, Ordering::SeqCst);
        let until = std::time::Instant::now() + window;
        while hook_inside.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        let ha = scope.spawn(|| {
            start.wait();
            write_back(&t.f, &t.a)
        });
        let hb = scope.spawn(|| {
            start.wait();
            write_back(&t.f, &t.b)
        });
        (ha.join().unwrap(), hb.join().unwrap())
    })
}

#[cfg(unix)]
#[test]
fn two_overlapping_write_backs_both_keep_their_login() {
    let t = two_sessions();
    let (out_a, out_b) = overlap(&t, hooks::Point::BeforeCommit, Duration::from_millis(400));
    let outcomes = [out_a, out_b].concat();
    let real = json_of(&t.f.real.join("auth.json"));
    // Whichever committed second saw a real file that was no longer the launch one and
    // put its session's file beside it as a conflict copy: nothing was overwritten.
    let saved: Vec<Value> = conflicts(&t.f.real, "auth.json")
        .iter()
        .map(|p| json_of(p))
        .collect();
    let has = |v: &Value, k: &str| v.get(k).is_some();
    let in_real = ["login-a", "login-b"]
        .iter()
        .filter(|k| has(&real, k))
        .count();
    let in_copies = saved
        .iter()
        .filter(|v| has(v, "login-a") || has(v, "login-b"))
        .count();
    assert_eq!(
        (in_real, in_copies),
        (1, 1),
        "one login in the real file, the other in a conflict copy: {real} / {saved:?} / {outcomes:?}"
    );
    assert_eq!(real["native"], "n");
    assert_eq!(
        real.get("kenari"),
        Some(&json!("old")),
        "the hidden login is back"
    );
    assert!(
        outcomes
            .iter()
            .any(|o| matches!(o, Writeback::Restored { .. }))
            && outcomes
                .iter()
                .any(|o| matches!(o, Writeback::Conflict { .. })),
        "{outcomes:?}"
    );
}

#[cfg(unix)]
#[test]
fn two_sessions_that_find_no_file_do_not_both_create_it() {
    let f = fixture();
    let files = || vec![without("auth.json", Format::Json, &["/kenari"])];
    let a = build(&f, files());
    let root_b = f.root.parent().unwrap().join("home-b");
    let b = build_with(&spec(&f.real, files()), &root_b, None, LinkMode::Auto).unwrap();
    fs::write(f.root.join("auth.json"), r#"{"login-a": "token-a"}"#).unwrap();
    fs::write(root_b.join("auth.json"), r#"{"login-b": "token-b"}"#).unwrap();
    let t = TwoSessions { f, a, b };
    let _ = overlap(
        &t,
        hooks::Point::AfterStampCheck,
        Duration::from_millis(400),
    );
    let real = json_of(&t.f.real.join("auth.json"));
    let copies = conflicts(&t.f.real, "auth.json");
    assert_eq!(copies.len(), 1, "{real}");
    let both = [real, json_of(&copies[0])];
    assert!(both.iter().any(|v| v.get("login-a").is_some()));
    assert!(both.iter().any(|v| v.get("login-b").is_some()));
}

fn pi_lock(wait_ms: u64) -> kenari_plan::LockConvention {
    kenari_plan::LockConvention::ProperLockfile {
        stale_ms: 30_000,
        wait_ms,
    }
}

#[cfg(unix)]
#[test]
fn a_write_back_waits_for_the_harnesss_own_lock_and_goes_to_recovery_when_it_cannot_have_it() {
    let f = fixture();
    fs::write(
        f.real.join("auth.json"),
        r#"{"native": "n", "kenari": "old"}"#,
    )
    .unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    save_as_the_harness_does(
        &f.root.join("auth.json"),
        &json!({"native": "n", "login": "token"}),
    );
    // Pi, in another terminal, is in the middle of its own read-modify-write.
    let pi_lock_dir = f.real.join("auth.json.lock");
    fs::create_dir(&pi_lock_dir).unwrap();
    let locks = f.locks().with_native("auth.json", pi_lock(150));
    let outcome = shadow.write_back(&f.recovery, &locks);
    let [Writeback::Failed {
        recovery, message, ..
    }] = outcome.as_slice()
    else {
        panic!("{outcome:?}")
    };
    assert!(message.contains("locked by another process"), "{message}");
    let Recovery::Copied(copy) = recovery else {
        panic!("{recovery:?}")
    };
    assert_eq!(
        json_of(copy)["login"],
        "token",
        "the session's file is kept"
    );
    assert_eq!(
        read(&f.real.join("auth.json")),
        r#"{"native": "n", "kenari": "old"}"#,
        "the real file was not written while somebody else held it"
    );
    assert!(pi_lock_dir.is_dir(), "their lock is left alone");

    // Once Pi is done the same write-back goes through, under the lock, and gives it back.
    fs::remove_dir(&pi_lock_dir).unwrap();
    let outcome = shadow.write_back(&f.recovery, &locks);
    assert!(
        matches!(outcome.as_slice(), [Writeback::Restored { .. }]),
        "{outcome:?}"
    );
    let real = json_of(&f.real.join("auth.json"));
    assert_eq!(real["login"], "token");
    assert_eq!(real["kenari"], "old");
    assert!(!pi_lock_dir.exists(), "the lock is released");
}

#[cfg(unix)]
#[test]
fn a_write_back_that_waits_on_the_harnesss_lock_goes_ahead_when_it_is_released() {
    let f = fixture();
    fs::write(
        f.real.join("auth.json"),
        r#"{"native": "n", "kenari": "old"}"#,
    )
    .unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    save_as_the_harness_does(
        &f.root.join("auth.json"),
        &json!({"native": "n", "login": "token"}),
    );
    let pi_lock_dir = f.real.join("auth.json.lock");
    fs::create_dir(&pi_lock_dir).unwrap();
    let locks = f.locks().with_native("auth.json", pi_lock(10_000));
    let outcome = std::thread::scope(|scope| {
        let dir = &pi_lock_dir;
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            fs::remove_dir(dir).unwrap();
        });
        shadow.write_back(&f.recovery, &locks)
    });
    assert!(
        matches!(outcome.as_slice(), [Writeback::Restored { .. }]),
        "{outcome:?}"
    );
    assert_eq!(json_of(&f.real.join("auth.json"))["login"], "token");
}

// ---- R84: a lock that was lost is never written under ----

/// A stale lock taken over by another process in the middle of the transaction: the
/// directory is replaced by a new one and the new owner has saved its own change.
#[cfg(unix)]
fn another_process_takes_over(real: &Path, name: &str, saved_text: &'static str) {
    let lock = real.join(format!("{name}.lock"));
    let file = real.join(name);
    let target = file.clone();
    hooks::on(hooks::Point::BeforeRename, &target, move || {
        fs::remove_dir(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        fs::write(&file, saved_text).unwrap();
    });
}

#[cfg(unix)]
#[test]
fn a_merge_back_whose_lock_was_taken_over_before_the_rename_goes_to_recovery() {
    let f = fixture();
    fs::write(
        f.real.join("auth.json"),
        r#"{"native": "n", "kenari": "old"}"#,
    )
    .unwrap();
    let shadow = build(&f, vec![without("auth.json", Format::Json, &["/kenari"])]);
    save_as_the_harness_does(
        &f.root.join("auth.json"),
        &json!({"native": "n", "login": "token"}),
    );
    let theirs = r#"{"native": "n", "kenari": "old", "other": "theirs"}"#;
    another_process_takes_over(&f.real, "auth.json", theirs);
    let locks = f.locks().with_native("auth.json", pi_lock(500));
    let outcome = shadow.write_back(&f.recovery, &locks);
    let [Writeback::Failed {
        recovery: Recovery::Copied(copy),
        message,
        ..
    }] = outcome.as_slice()
    else {
        panic!("{outcome:?}")
    };
    assert!(
        message.contains("auth.json") && message.contains("taken over"),
        "{message}"
    );
    assert_eq!(read(&f.real.join("auth.json")), theirs, "their save stands");
    assert_eq!(
        json_of(copy)["login"],
        "token",
        "the session's version is kept"
    );
    assert!(
        f.real.join("auth.json.lock").is_dir(),
        "and so is their lock"
    );
}

#[cfg(unix)]
#[test]
fn a_plain_copy_back_whose_lock_was_taken_over_before_the_rename_goes_to_recovery() {
    let f = fixture();
    fs::write(f.real.join("models.json"), "old").unwrap();
    let shadow = build(&f, vec![]);
    save_as_the_harness_does(
        &f.root.join("models.json"),
        &json!({"edited": "by session"}),
    );
    another_process_takes_over(&f.real, "models.json", "theirs");
    let locks = f.locks().with_native("models.json", pi_lock(500));
    let outcome = shadow.write_back(&f.recovery, &locks);
    let [Writeback::Failed {
        recovery: Recovery::Copied(copy),
        message,
        ..
    }] = outcome.as_slice()
    else {
        panic!("{outcome:?}")
    };
    assert!(message.contains("taken over"), "{message}");
    assert_eq!(read(&f.real.join("models.json")), "theirs");
    assert_eq!(json_of(copy)["edited"], "by session");
}

// ---- R91: kenari's own directories are never linked, owned or written back ----

/// A home laid out like a Linux user's: `~/.config/{goose,kenari,other}`, kenari's state
/// and cache, and the v2 CLI's `~/.kenari`.
#[cfg(unix)]
struct Xdg {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    recovery: PathBuf,
    protected: Protected,
}

#[cfg(unix)]
fn xdg() -> Xdg {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    for d in [
        ".config/goose",
        ".config/kenari",
        ".config/other",
        ".local/state/kenari",
        ".local/state/goose",
        ".local/share/goose",
        ".cache/kenari",
        ".kenari",
    ] {
        fs::create_dir_all(home.join(d)).unwrap();
    }
    fs::write(
        home.join(".config/kenari/credentials"),
        r#"{"key":"kn-secret"}"#,
    )
    .unwrap();
    fs::write(home.join(".config/goose/config.yaml"), "x: 1").unwrap();
    fs::write(home.join(".config/other/a"), "a").unwrap();
    fs::write(home.join(".local/state/kenari/manifest.json"), "{}").unwrap();
    fs::write(home.join(".local/state/goose/s"), "s").unwrap();
    fs::write(home.join(".kenari/credentials.json"), "{}").unwrap();
    let protected = Protected::new(
        &[
            &home.join(".config/kenari"),
            &home.join(".local/state/kenari"),
            &home.join(".cache/kenari"),
            &home.join(".kenari"),
        ],
        kenari_core::paths::Os::Linux,
    );
    let root = dir.path().join("run/shadow-home");
    fs::create_dir(dir.path().join("run")).unwrap();
    let recovery = dir.path().join("state/recovery/run-1");
    Xdg {
        home,
        root,
        recovery,
        protected,
        _dir: dir,
    }
}

/// Every symlink under `root`, followed: none may land in, or on, a protected directory.
#[cfg(unix)]
fn assert_no_link_reaches(protected: &Protected, root: &Path) {
    fn walk(protected: &Protected, dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                let target =
                    fs::canonicalize(&path).unwrap_or_else(|_| fs::read_link(&path).unwrap());
                if protected.is_or_inside(&target) || protected.is_or_contains(&target) {
                    found.push(path);
                }
            } else if meta.is_dir() {
                walk(protected, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(protected, root, &mut found);
    assert!(
        found.is_empty(),
        "links into kenari's own directories: {found:?}"
    );
}

#[cfg(unix)]
fn gone(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

#[cfg(unix)]
#[test]
fn r91_a_goose_like_mirror_of_the_xdg_config_home_leaves_kenaris_directory_out() {
    let x = xdg();
    let spec = spec(
        &x.home.join(".config"),
        vec![replace("goose/custom_providers/kenari.json", "{}")],
    );
    let shadow = build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    // Goose's own files and the user's other config are there.
    assert_eq!(read(&x.root.join("other/a")), "a");
    assert_eq!(read(&x.root.join("goose/config.yaml")), "x: 1");
    // Kenari's directory is not, as a link or as anything else.
    assert!(gone(&x.root.join("kenari")), "kenari/ is in the mirror");
    assert_no_link_reaches(&x.protected, &x.root);
    drop(shadow);
}

#[cfg(unix)]
#[test]
fn r91_a_mirror_of_a_parent_is_real_directories_down_to_the_hole() {
    let x = xdg();
    let spec = spec(&x.home, vec![replace(".config/goose/custom.json", "{}")]);
    let shadow = build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    // The parents of kenari's directories are real directories in the mirror, whose other
    // entries are linked: a link to `.config` would link `.config/kenari` with it.
    for parent in [".config", ".local", ".local/state"] {
        let meta = fs::symlink_metadata(x.root.join(parent)).unwrap();
        assert!(meta.is_dir() && !meta.file_type().is_symlink(), "{parent}");
    }
    assert_eq!(read(&x.root.join(".config/other/a")), "a");
    assert_eq!(read(&x.root.join(".local/state/goose/s")), "s");
    for hole in [
        ".config/kenari",
        ".local/state/kenari",
        ".cache/kenari",
        ".kenari",
    ] {
        assert!(gone(&x.root.join(hole)), "{hole} is in the mirror");
    }
    // `.cache` held only kenari's directory: it is an empty real directory now.
    assert!(fs::read_dir(x.root.join(".cache"))
        .unwrap()
        .next()
        .is_none());
    assert_no_link_reaches(&x.protected, &x.root);
    drop(shadow);
}

#[cfg(unix)]
#[test]
fn r91_a_link_to_kenaris_directory_from_a_dotfile_manager_is_left_out_too() {
    let x = xdg();
    // ~/.config/kenari is a link into a dotfiles repository.
    let dotfiles = x.home.join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    fs::rename(x.home.join(".config/kenari"), dotfiles.join("kenari")).unwrap();
    std::os::unix::fs::symlink(dotfiles.join("kenari"), x.home.join(".config/kenari")).unwrap();
    let protected = Protected::new(
        &[&x.home.join(".config/kenari")],
        kenari_core::paths::Os::Linux,
    );
    let spec = spec(&x.home.join(".config"), vec![replace("goose/k.json", "{}")]);
    build_protected(&spec, &x.root, None, LinkMode::Auto, &protected).unwrap();
    assert!(gone(&x.root.join("kenari")));
    assert_no_link_reaches(&protected, &x.root);
    // And a mirror of the repository itself leaves the real directory out.
    let root2 = x.root.with_file_name("shadow-home-2");
    let spec2 = self::spec(&dotfiles, vec![replace("other.json", "{}")]);
    build_protected(&spec2, &root2, None, LinkMode::Auto, &protected).unwrap();
    assert!(gone(&root2.join("kenari")));
}

/// Nothing in the mirror at `root` leads into, or to a directory holding, one of the
/// protected directories; and kenari's credentials cannot be read through any entry.
#[cfg(unix)]
fn assert_mirror_is_clear(x: &Xdg, root: &Path) {
    assert_no_link_reaches(&x.protected, root);
    fn walk(dir: &Path, found: &mut Vec<PathBuf>, depth: usize) {
        if depth > 6 {
            return;
        }
        let Ok(read) = fs::read_dir(dir) else { return };
        for entry in read.flatten() {
            let path = entry.path();
            if entry.file_name() == "credentials" || entry.file_name() == "manifest.json" {
                found.push(path.clone());
            }
            if path.is_dir() {
                walk(&path, found, depth + 1);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found, 0);
    assert!(
        found.is_empty(),
        "kenari's files are readable in the mirror: {found:?}"
    );
}

#[cfg(unix)]
#[test]
fn r101_a_sibling_alias_of_kenaris_directory_is_not_linked() {
    let x = xdg();
    let config = x.home.join(".config");
    // A person's own alias, absolute and relative, and the same through a chain of links.
    std::os::unix::fs::symlink(config.join("kenari"), config.join("alias")).unwrap();
    std::os::unix::fs::symlink("kenari", config.join("rel")).unwrap();
    std::os::unix::fs::symlink("../.config/kenari", config.join("rel-up")).unwrap();
    std::os::unix::fs::symlink(config.join("alias"), config.join("hop1")).unwrap();
    std::os::unix::fs::symlink("hop1", config.join("hop2")).unwrap();
    // One into a file inside it.
    std::os::unix::fs::symlink(config.join("kenari/credentials"), config.join("creds")).unwrap();
    let spec = spec(
        &config,
        vec![replace("goose/custom_providers/kenari.json", "{}")],
    );
    let shadow = build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    for name in ["alias", "rel", "rel-up", "hop1", "hop2", "creds"] {
        assert!(gone(&x.root.join(name)), "{name} is in the mirror");
    }
    // The user's other entries are still there.
    assert_eq!(read(&x.root.join("other/a")), "a");
    assert_mirror_is_clear(&x, &x.root);
    // And what the session makes under those names is not written back into the alias.
    fs::create_dir(x.root.join("alias")).unwrap();
    fs::write(x.root.join("alias/credentials"), "from the session").unwrap();
    let locks = Locks::new(x.recovery.parent().unwrap().parent().unwrap().join("locks"));
    shadow.write_back(&x.recovery, &locks);
    assert_eq!(
        read(&x.home.join(".config/kenari/credentials")),
        r#"{"key":"kn-secret"}"#
    );
}

#[cfg(unix)]
#[test]
fn r101_a_link_that_dangles_into_kenaris_directory_is_not_linked_either() {
    let x = xdg();
    let config = x.home.join(".config");
    // Nothing is at the end of it today; kenari's directory gets a `later` file tomorrow.
    std::os::unix::fs::symlink(config.join("kenari/later"), config.join("soon")).unwrap();
    std::os::unix::fs::symlink("kenari/later", config.join("soon-rel")).unwrap();
    let spec = spec(&config, vec![replace("goose/k.json", "{}")]);
    build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    assert!(gone(&x.root.join("soon")));
    assert!(gone(&x.root.join("soon-rel")));
}

#[cfg(unix)]
#[test]
fn r101_a_link_to_an_ancestor_of_kenaris_directory_is_a_real_directory_down_to_the_hole() {
    let x = xdg();
    let config = x.home.join(".config");
    // `.config/up` is the home; `.config/me` is `.config` itself.
    std::os::unix::fs::symlink(&x.home, config.join("up")).unwrap();
    std::os::unix::fs::symlink(".", config.join("me")).unwrap();
    let spec = spec(&config, vec![replace("goose/k.json", "{}")]);
    build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    // `up` is not a link in the mirror: a real directory whose entries are the home's, with
    // kenari's directories left out wherever they are.
    let meta = fs::symlink_metadata(x.root.join("up")).unwrap();
    assert!(meta.is_dir() && !meta.file_type().is_symlink());
    assert_eq!(read(&x.root.join("up/.config/other/a")), "a");
    assert_eq!(read(&x.root.join("up/.local/state/goose/s")), "s");
    for hole in [
        "up/.config/kenari",
        "up/.local/state/kenari",
        "up/.cache/kenari",
        "up/.kenari",
    ] {
        assert!(gone(&x.root.join(hole)), "{hole} is in the mirror");
    }
    // A link back to a directory being mirrored is left out, not followed for ever.
    assert!(gone(&x.root.join("me")));
    assert_mirror_is_clear(&x, &x.root);
}

#[cfg(unix)]
#[test]
fn r101_an_alias_of_a_dotfile_managers_target_is_left_out_too() {
    let x = xdg();
    // ~/.config/kenari is a link into a dotfiles repository, and another alias points at the
    // repository's copy.
    let dotfiles = x.home.join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    fs::rename(x.home.join(".config/kenari"), dotfiles.join("kenari")).unwrap();
    std::os::unix::fs::symlink(dotfiles.join("kenari"), x.home.join(".config/kenari")).unwrap();
    std::os::unix::fs::symlink(dotfiles.join("kenari"), x.home.join(".config/second")).unwrap();
    std::os::unix::fs::symlink(&dotfiles, x.home.join(".config/repo")).unwrap();
    let protected = Protected::new(
        &[&x.home.join(".config/kenari")],
        kenari_core::paths::Os::Linux,
    );
    let spec = spec(&x.home.join(".config"), vec![replace("goose/k.json", "{}")]);
    build_protected(&spec, &x.root, None, LinkMode::Auto, &protected).unwrap();
    assert!(gone(&x.root.join("kenari")));
    assert!(gone(&x.root.join("second")), "an alias of the target");
    let repo = fs::symlink_metadata(x.root.join("repo")).unwrap();
    assert!(
        repo.is_dir() && !repo.file_type().is_symlink(),
        "the repository"
    );
    assert!(gone(&x.root.join("repo/kenari")));
    assert_no_link_reaches(&protected, &x.root);
}

#[cfg(unix)]
#[test]
fn r101_links_that_lead_elsewhere_are_linked_as_before() {
    let x = xdg();
    let config = x.home.join(".config");
    std::os::unix::fs::symlink(config.join("other"), config.join("fine")).unwrap();
    std::os::unix::fs::symlink("other/a", config.join("fine-file")).unwrap();
    std::os::unix::fs::symlink(x.home.join("nowhere"), config.join("dangling")).unwrap();
    let spec = spec(&config, vec![replace("goose/k.json", "{}")]);
    build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    assert_eq!(read(&x.root.join("fine/a")), "a");
    assert_eq!(read(&x.root.join("fine-file")), "a");
    assert!(fs::symlink_metadata(x.root.join("dangling")).is_ok());
}

#[cfg(unix)]
#[test]
fn r91_what_the_session_makes_where_the_hole_is_is_never_written_back() {
    let x = xdg();
    let spec = spec(&x.home.join(".config"), vec![replace("goose/k.json", "{}")]);
    let shadow = build_protected(&spec, &x.root, None, LinkMode::Auto, &x.protected).unwrap();
    // A tool that creates its own `kenari` directory in its config home.
    fs::create_dir(x.root.join("kenari")).unwrap();
    fs::write(x.root.join("kenari/credentials"), "from the session").unwrap();
    fs::write(x.root.join("kenari-note"), "an ordinary new file").unwrap();
    let locks = Locks::new(x.recovery.parent().unwrap().parent().unwrap().join("locks"));
    let outcomes = shadow.write_back(&x.recovery, &locks);
    assert_eq!(
        read(&x.home.join(".config/kenari/credentials")),
        r#"{"key":"kn-secret"}"#,
        "{outcomes:?}"
    );
    assert!(
        conflicts(&x.home.join(".config"), "kenari").is_empty(),
        "a conflict copy was made beside kenari's directory"
    );
    // Everything else follows the usual rule.
    assert_eq!(
        read(&x.home.join(".config/kenari-note")),
        "an ordinary new file"
    );
}

#[cfg(unix)]
#[test]
fn r91_a_plan_that_mirrors_or_owns_inside_kenaris_directory_is_refused() {
    let x = xdg();
    for real in [
        x.home.join(".config/kenari"),
        x.home.join(".config/kenari/sub"),
        x.home.join(".kenari"),
    ] {
        let err = build_protected(
            &spec(&real, vec![replace("a.json", "{}")]),
            &x.root,
            None,
            LinkMode::Auto,
            &x.protected,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("bug in kenari"), "{err}");
        assert!(err.contains("own"), "{err}");
        assert!(!x.root.exists(), "{real:?}: the home was created");
    }
    // Owning a file in the hole.
    let err = build_protected(
        &spec(
            &x.home.join(".config"),
            vec![replace("kenari/extra.json", "{}")],
        ),
        &x.root,
        None,
        LinkMode::Auto,
        &x.protected,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("bug in kenari"), "{err}");
    assert!(!x.root.exists());
}

#[cfg(unix)]
#[test]
fn r91_without_protected_directories_the_mirror_is_what_it_was() {
    let x = xdg();
    let spec = spec(&x.home.join(".config"), vec![replace("goose/k.json", "{}")]);
    build_with(&spec, &x.root, None, LinkMode::Auto).unwrap();
    assert!(!gone(&x.root.join("kenari")));
}

#[cfg(unix)]
#[test]
fn merge_back_with_no_edits_copies_toml_as_a_real_file_and_writes_session_changes_back() {
    // Existing permissions.toml: shadow holds a real file (not a symlink) so O_NOFOLLOW succeeds,
    // and session rule additions write back to the real file.
    let f = fixture();
    let initial = "[[rules]]\ntool = \"exec_shell\"\ncommand = \"cargo test\"\naction = \"ask\"\n";
    fs::write(f.real.join("permissions.toml"), initial).unwrap();
    let shadow = build(
        &f,
        vec![owned(
            "permissions.toml",
            ShadowContent::MergeBack {
                format: Format::Toml,
                edits: Vec::new(),
            },
        )],
    );
    let shadow_path = f.root.join("permissions.toml");
    let meta = fs::symlink_metadata(&shadow_path).unwrap();
    assert!(meta.file_type().is_file() && !meta.file_type().is_symlink());
    assert!(read(&shadow_path).contains("cargo test"));

    let updated = format!(
        "{initial}\n[[rules]]\ntool = \"exec_shell\"\ncommand = \"git status\"\naction = \"allow\"\n"
    );
    fs::write(&shadow_path, &updated).unwrap();
    let outcome = write_back(&f, &shadow);
    assert_eq!(
        outcome,
        [Writeback::Restored {
            rel: "permissions.toml".into()
        }]
    );
    let real_after = read(&f.real.join("permissions.toml"));
    assert!(real_after.contains("cargo test"), "{real_after}");
    assert!(real_after.contains("git status"), "{real_after}");

    // Missing real file left untouched in the shadow: write_back does not create a spurious file.
    let f2 = fixture();
    let shadow2 = build(
        &f2,
        vec![owned(
            "permissions.toml",
            ShadowContent::MergeBack {
                format: Format::Toml,
                edits: Vec::new(),
            },
        )],
    );
    let meta2 = fs::symlink_metadata(f2.root.join("permissions.toml")).unwrap();
    assert!(meta2.file_type().is_file() && !meta2.file_type().is_symlink());
    assert!(write_back(&f2, &shadow2).is_empty());
    assert!(!f2.real.join("permissions.toml").exists());
}
