//! Installers that write outside their prefix. Grok's `install.sh` links `grok` and `agent`
//! into `/usr/local/bin` when it can; a JVM program (Junie) creates `~/.junie` in the
//! account's real home whatever HOME says. The canary records what a declared path was
//! before, and afterwards removes what is new (or puts a changed link back) and says so.
//! Anything else that appeared at the top of the real home or in `/usr/local/bin` is only
//! reported: on a shared machine it may belong to someone else. The real home is watched only
//! when `HOME` is an absolute path to a directory; otherwise that part is off and the report
//! says so.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Was {
    Absent,
    /// A file or directory.
    Present,
    Link(PathBuf),
}

fn state(path: &Path) -> Was {
    match std::fs::symlink_metadata(path) {
        Err(_) => Was::Absent,
        Ok(m) if m.file_type().is_symlink() => {
            Was::Link(std::fs::read_link(path).unwrap_or_default())
        }
        Ok(_) => Was::Present,
    }
}

/// The account's real home, as `HOME` names it. Watching it needs an absolute path that is a
/// directory: an unset, empty or relative `HOME` would make the "home" the current directory
/// and report whatever happens to be there (M5-4). `Err` says why watching is off.
pub fn real_home(var: Option<std::ffi::OsString>) -> Result<PathBuf, String> {
    let Some(var) = var else {
        return Err("HOME is not set".into());
    };
    let path = PathBuf::from(&var);
    if !path.is_absolute() {
        return Err(format!(
            "HOME is `{}`, which is not an absolute path",
            path.display()
        ));
    }
    if !path.is_dir() {
        return Err(format!(
            "HOME is `{}`, which is not a directory",
            path.display()
        ));
    }
    Ok(path)
}

/// The paths a harness's install or run is known to write outside its prefix. Without a
/// known real home, the ones under it are not watched.
pub fn declared(id: &str, real_home: Option<&Path>) -> Vec<PathBuf> {
    match id {
        // The installer links into the first writable PATH directory it finds.
        "grok" => vec![
            PathBuf::from("/usr/local/bin/grok"),
            PathBuf::from("/usr/local/bin/agent"),
        ],
        // A JVM program takes its home from the account database, not from HOME.
        "junie" => real_home.map(|h| h.join(".junie")).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The directories whose top-level names are watched for anything new.
pub fn watched_dirs(real_home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = real_home.map(Path::to_path_buf).into_iter().collect();
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

fn names(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

pub struct Outside {
    declared: Vec<(PathBuf, Was)>,
    listings: Vec<(PathBuf, BTreeSet<String>)>,
}

impl Outside {
    pub fn snapshot(declared: Vec<PathBuf>, watched: Vec<PathBuf>) -> Outside {
        Outside {
            declared: declared
                .into_iter()
                .map(|p| {
                    let was = state(&p);
                    (p, was)
                })
                .collect(),
            listings: watched
                .into_iter()
                .map(|d| {
                    let n = names(&d);
                    (d, n)
                })
                .collect(),
        }
    }

    /// Undo what the declared paths gained, and report. Empty when nothing was written.
    pub fn finish(self) -> Vec<String> {
        let mut notes = Vec::new();
        let mut handled: BTreeSet<PathBuf> = BTreeSet::new();
        for (path, was) in &self.declared {
            handled.insert(path.clone());
            let now = state(path);
            if now == *was {
                continue;
            }
            match (was, &now) {
                (Was::Absent, _) => {
                    let removed = match std::fs::symlink_metadata(path) {
                        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
                        _ => std::fs::remove_file(path),
                    };
                    notes.push(match removed {
                        Ok(()) => format!(
                            "wrote {} outside the prefix; removed it",
                            path.display()
                        ),
                        Err(e) => format!(
                            "wrote {} outside the prefix and it could not be removed ({e}); remove it by hand",
                            path.display()
                        ),
                    });
                }
                (Was::Link(target), _) => {
                    let _ = std::fs::remove_file(path);
                    #[cfg(unix)]
                    let put_back = std::os::unix::fs::symlink(target, path);
                    #[cfg(not(unix))]
                    let put_back: std::io::Result<()> = Err(std::io::Error::other("no symlinks"));
                    notes.push(match put_back {
                        Ok(()) => format!(
                            "changed the link {} outside the prefix; restored it to {}",
                            path.display(),
                            target.display()
                        ),
                        Err(e) => format!(
                            "changed the link {} outside the prefix and it could not be restored to {} ({e})",
                            path.display(),
                            target.display()
                        ),
                    });
                }
                (Was::Present, _) => notes.push(format!(
                    "{} changed outside the prefix; it existed before, so it was left as it is",
                    path.display()
                )),
            }
        }
        for (dir, before) in &self.listings {
            let new: Vec<String> = names(dir)
                .difference(before)
                .filter(|n| !handled.contains(&dir.join(n)))
                .cloned()
                .collect();
            if !new.is_empty() {
                notes.push(format!(
                    "new in {}: {} (left in place; it may belong to another process)",
                    dir.display(),
                    new.join(", ")
                ));
            }
        }
        notes
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn grok_and_junie_have_declared_paths_and_the_rest_none() {
        let home = Path::new("/home/someone");
        let grok = declared("grok", Some(home));
        assert!(grok.contains(&PathBuf::from("/usr/local/bin/grok")));
        assert!(grok.contains(&PathBuf::from("/usr/local/bin/agent")));
        assert_eq!(declared("junie", Some(home)), [home.join(".junie")]);
        assert!(declared("aider", Some(home)).is_empty());
    }

    // M5-4: an empty or relative HOME names the current directory, not a home.
    #[test]
    fn a_home_that_is_not_an_absolute_directory_is_not_watched_and_says_why() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("file");
        std::fs::write(&file, "x").unwrap();
        for (var, why) in [
            (None, "not set"),
            (Some(""), "not an absolute path"),
            (Some("relative/home"), "not an absolute path"),
            (Some("/nonexistent-home-m5-4"), "not a directory"),
            (Some(file.to_str().unwrap()), "not a directory"),
        ] {
            let e = real_home(var.map(Into::into)).unwrap_err();
            assert!(e.contains(why), "{var:?}: {e}");
        }
        assert_eq!(
            real_home(Some(t.path().into())).unwrap(),
            t.path().to_path_buf()
        );
        // With no real home nothing under it is declared or listed.
        assert!(declared("junie", None).is_empty());
        assert_eq!(watched_dirs(None), [PathBuf::from("/usr/local/bin")]);
        assert_eq!(declared("junie", Some(t.path())), [t.path().join(".junie")]);
        assert_eq!(watched_dirs(Some(t.path())).len(), 2);
    }

    #[test]
    fn a_declared_path_that_did_not_exist_is_removed_and_said() {
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("grok");
        let dir = t.path().join(".junie");
        let out = Outside::snapshot(vec![link.clone(), dir.clone()], vec![]);
        symlink("/elsewhere/grok", &link).unwrap();
        std::fs::create_dir_all(dir.join("instances")).unwrap();
        let notes = out.finish();
        assert!(!link.exists() && std::fs::symlink_metadata(&link).is_err());
        assert!(!dir.exists());
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].contains("grok") && notes[0].contains("removed"),
            "{notes:?}"
        );
        assert!(notes[1].contains(".junie"), "{notes:?}");
    }

    #[test]
    fn a_link_that_was_there_is_put_back_when_the_installer_changed_it() {
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("grok");
        symlink("/original/grok", &link).unwrap();
        let out = Outside::snapshot(vec![link.clone()], vec![]);
        std::fs::remove_file(&link).unwrap();
        symlink("/prefix/grok", &link).unwrap();
        let notes = out.finish();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("/original/grok")
        );
        assert!(notes[0].contains("restored"), "{notes:?}");
    }

    #[test]
    fn a_declared_path_that_was_there_and_is_unchanged_is_left_alone_and_silent() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join(".junie");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("mine"), "x").unwrap();
        let out = Outside::snapshot(vec![dir.clone()], vec![t.path().to_path_buf()]);
        let notes = out.finish();
        assert!(dir.join("mine").exists());
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn something_new_in_a_watched_directory_is_reported_and_left_in_place() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("old"), "x").unwrap();
        let out = Outside::snapshot(vec![], vec![t.path().to_path_buf()]);
        std::fs::write(t.path().join("stranger"), "x").unwrap();
        let notes = out.finish();
        assert!(
            t.path().join("stranger").exists(),
            "an undeclared file is never removed"
        );
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("stranger") && notes[0].contains("left in place"),
            "{notes:?}"
        );
    }

    #[test]
    fn a_declared_path_is_not_reported_twice() {
        let t = tempfile::tempdir().unwrap();
        let junie = t.path().join(".junie");
        let out = Outside::snapshot(vec![junie.clone()], vec![t.path().to_path_buf()]);
        std::fs::create_dir(&junie).unwrap();
        let notes = out.finish();
        assert_eq!(notes.len(), 1, "{notes:?}");
    }
}
