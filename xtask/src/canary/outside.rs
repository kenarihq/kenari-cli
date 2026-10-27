//! Installers that write outside their prefix. Grok's `install.sh` links `grok` and `agent`
//! into `/usr/local/bin` when it can; a JVM program (Junie) creates `~/.junie` in the
//! account's real home whatever HOME says.
//!
//! Cleaning up after them never deletes by a bare path (decision M5-3). A declared path that
//! was absent is recorded with its identity, the (device, inode) of the entry itself, right
//! after the step that made it. At the end it is moved into the prefix's quarantine (which
//! goes with the prefix) only if the path still has that identity; a path that was replaced
//! meanwhile is reported and left alone. A declared path that existed before and was
//! replaced or deleted is reported with what to do, and never restored by the canary.
//! Anything else that appeared at the top of the real home or in `/usr/local/bin` is only
//! reported: on a shared machine it may belong to someone else. The real home is watched only
//! when `HOME` is an absolute path to a directory; otherwise that part is off and the report
//! says so.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// The identity of a directory entry itself (a link is not followed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Id {
    dev: u64,
    ino: u64,
}

fn identity(meta: &std::fs::Metadata) -> Option<Id> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(Id {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

fn id_of(path: &Path) -> Option<Id> {
    std::fs::symlink_metadata(path)
        .ok()
        .and_then(|m| identity(&m))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Was {
    Absent,
    /// A file or directory, with its identity.
    Present(Option<Id>),
    Link(Option<Id>, PathBuf),
}

fn state(path: &Path) -> Was {
    match std::fs::symlink_metadata(path) {
        Err(_) => Was::Absent,
        Ok(m) if m.file_type().is_symlink() => {
            Was::Link(identity(&m), std::fs::read_link(path).unwrap_or_default())
        }
        Ok(m) => Was::Present(identity(&m)),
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

/// `~<user>` of the account running the canary, by name from the account database: the home
/// a JVM program (Junie) writes into whatever `HOME` says.
const ACCOUNT_HOME_SH: &str = r#"n=$(id -un) || exit 1
case $n in ''|*[!A-Za-z0-9._-]*) exit 1 ;; esac
eval "d=~$n"
printf '%s' "$d""#;

/// The account's home from the account database, when it can be found. A CI runner may point
/// `HOME` somewhere else (the hub's macOS runner gives jobs their own), and that is not where
/// Junie writes. `None` off Unix, or when the lookup fails.
pub fn account_home() -> Option<PathBuf> {
    if !cfg!(unix) {
        return None;
    }
    let out = std::process::Command::new("sh")
        .args(["-c", ACCOUNT_HOME_SH])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8(out.stdout).ok()?);
    (path.is_absolute() && path.is_dir()).then_some(path)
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

struct Declared {
    path: PathBuf,
    was: Was,
    /// What the path was when it was first seen to exist, when it did not before.
    made: Option<Option<Id>>,
}

pub struct Outside {
    declared: Vec<Declared>,
    listings: Vec<(PathBuf, BTreeSet<String>)>,
    quarantine: PathBuf,
}

impl Outside {
    pub fn snapshot(declared: Vec<PathBuf>, watched: Vec<PathBuf>, quarantine: PathBuf) -> Outside {
        Outside {
            declared: declared
                .into_iter()
                .map(|path| {
                    let was = state(&path);
                    Declared {
                        path,
                        was,
                        made: None,
                    }
                })
                .collect(),
            listings: watched
                .into_iter()
                .map(|d| {
                    let n = names(&d);
                    (d, n)
                })
                .collect(),
            quarantine,
        }
    }

    /// Record the identity of every declared path that did not exist and does now. Called
    /// right after each step that may have made one.
    pub fn observe(&mut self) {
        for d in &mut self.declared {
            if d.was == Was::Absent && d.made.is_none() {
                if let Ok(meta) = std::fs::symlink_metadata(&d.path) {
                    d.made = Some(identity(&meta));
                }
            }
        }
    }

    /// Clean up what the declared paths gained, and report. Empty when nothing was written.
    pub fn finish(mut self) -> Vec<String> {
        self.finish_with(&|from, to| std::fs::rename(from, to))
    }

    fn finish_with(&mut self, rename: &dyn Fn(&Path, &Path) -> io::Result<()>) -> Vec<String> {
        self.observe();
        let mut notes = Vec::new();
        let mut handled: BTreeSet<PathBuf> = BTreeSet::new();
        let mut taken = 0usize;
        for d in &self.declared {
            let path = &d.path;
            handled.insert(path.clone());
            let now = state(path);
            match (&d.was, &d.made) {
                (Was::Absent, None) => {}
                (Was::Absent, Some(made)) => {
                    taken += 1;
                    notes.push(take_down(path, *made, &self.quarantine, taken, rename));
                }
                (Was::Link(id, target), _) => {
                    if now != d.was {
                        notes.push(format!(
                            "{} was a link to {} and was replaced outside the prefix (it is {} now); \
                             the canary does not restore it. To put it back: ln -sfn {} {}",
                            path.display(),
                            target.display(),
                            what_now(&now),
                            shell_quote(target),
                            shell_quote(path),
                        ));
                    }
                    let _ = id;
                }
                (Was::Present(_), _) => {
                    if now != d.was {
                        notes.push(match now {
                            Was::Absent => format!(
                                "{} existed before and was deleted outside the prefix; the canary does not restore it. Check what it held and put it back by hand",
                                path.display()
                            ),
                            _ => format!(
                                "{} existed before and was replaced outside the prefix; it was left as it is. Check it by hand",
                                path.display()
                            ),
                        });
                    }
                }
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

fn what_now(now: &Was) -> String {
    match now {
        Was::Absent => "gone".into(),
        Was::Present(_) => "a file or directory".into(),
        Was::Link(_, to) => format!("a link to {}", to.display()),
    }
}

fn shell_quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-+@:,=".contains(&b))
    {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Move `path` into the quarantine if it is still the entry that was recorded.
fn take_down(
    path: &Path,
    made: Option<Id>,
    quarantine: &Path,
    n: usize,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> String {
    let shown = path.display();
    let Some(made) = made else {
        return format!(
            "wrote {shown} outside the prefix; this platform cannot tell it from a replacement, so it was left in place. Remove it by hand"
        );
    };
    if id_of(path) != Some(made) {
        return format!(
            "{shown} was replaced after the installer made it; it is not the installer's, so it was left in place"
        );
    }
    let name = path
        .file_name()
        .map_or_else(|| "entry".to_string(), |n| n.to_string_lossy().into_owned());
    let dest = quarantine.join(format!("{n}-{name}"));
    if let Err(e) = std::fs::create_dir_all(quarantine) {
        return format!(
            "wrote {shown} outside the prefix and the quarantine {} could not be made ({e}); remove it by hand",
            quarantine.display()
        );
    }
    match rename(path, &dest) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            return remove_beside(path, made, rename);
        }
        Err(e) => {
            return format!(
                "wrote {shown} outside the prefix and it could not be moved into the quarantine ({e}); remove it by hand"
            );
        }
    }
    // The move took whatever was at the path at that instant; the quarantined entry is ours
    // alone, so the check now is not racy.
    if id_of(&dest) == Some(made) {
        return format!(
            "wrote {shown} outside the prefix; moved it into the quarantine {}, which is removed with the prefix",
            quarantine.display()
        );
    }
    put_back(&dest, path, "replaced while the canary was moving it")
}

/// The quarantine is on another filesystem: rename the entry to a private name beside it
/// (atomic, same directory), check that what was renamed is the recorded entry, and only
/// then delete it.
fn remove_beside(path: &Path, made: Id, rename: &dyn Fn(&Path, &Path) -> io::Result<()>) -> String {
    let shown = path.display();
    let beside = path.with_file_name(format!(
        ".kenari-canary-{}-{}",
        std::process::id(),
        path.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    ));
    if let Err(e) = rename(path, &beside) {
        return format!(
            "wrote {shown} outside the prefix and it could not be moved aside ({e}); remove it by hand"
        );
    }
    if id_of(&beside) != Some(made) {
        return put_back(&beside, path, "replaced while the canary was removing it");
    }
    let removed = match std::fs::symlink_metadata(&beside) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(&beside),
        _ => std::fs::remove_file(&beside),
    };
    match removed {
        Ok(()) => format!("wrote {shown} outside the prefix; removed it"),
        Err(e) => format!(
            "wrote {shown} outside the prefix and it could not be removed ({e}); it is now {}; remove it by hand",
            beside.display()
        ),
    }
}

/// The entry at `held` is not the one expected; give it back to `path` if that is free.
fn put_back(held: &Path, path: &Path, why: &str) -> String {
    let shown = path.display();
    if std::fs::symlink_metadata(path).is_err() && std::fs::rename(held, path).is_ok() {
        return format!(
            "{shown} was {why}; it is not the installer's, so it was put back as it was found"
        );
    }
    format!(
        "{shown} was {why}; it is not the installer's and could not be put back: it is at {}. Move it back by hand",
        held.display()
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn the_account_home_comes_from_the_account_database_not_from_home() {
        let found = account_home().expect("the account running the tests has a home directory");
        assert!(found.is_absolute() && found.is_dir(), "{}", found.display());
        // Whatever HOME says, the lookup is by account name.
        let again = std::process::Command::new("sh")
            .args(["-c", ACCOUNT_HOME_SH])
            .env("HOME", "/nonexistent-canary-home")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(again.stdout).unwrap(),
            found.to_string_lossy()
        );
    }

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

    // M5-3: the path an installer made is recorded with its identity, and only a path that
    // still has it is moved into the quarantine.
    #[test]
    fn a_path_replaced_after_it_was_recorded_is_reported_and_left_alone() {
        let t = tempfile::tempdir().unwrap();
        let junie = t.path().join(".junie");
        let mut out = Outside::snapshot(vec![junie.clone()], vec![], t.path().join("q"));
        std::fs::create_dir(&junie).unwrap();
        std::fs::write(junie.join("installer"), "x").unwrap();
        out.observe();
        // Someone else's directory takes the name. The installer's own is kept (renamed),
        // so the new one cannot get the same inode number back.
        std::fs::rename(&junie, t.path().join("aside")).unwrap();
        std::fs::create_dir(&junie).unwrap();
        std::fs::write(junie.join("theirs"), "precious").unwrap();
        let notes = out.finish();
        assert_eq!(
            std::fs::read_to_string(junie.join("theirs")).unwrap(),
            "precious",
            "{notes:?}"
        );
        assert!(
            notes.len() == 1 && notes[0].contains("replaced") && notes[0].contains("left"),
            "{notes:?}"
        );
        assert!(
            !t.path().join("q").exists()
                || std::fs::read_dir(t.path().join("q"))
                    .unwrap()
                    .next()
                    .is_none()
        );
    }

    #[test]
    fn a_path_that_still_has_its_identity_is_moved_into_the_quarantine() {
        let t = tempfile::tempdir().unwrap();
        let junie = t.path().join(".junie");
        let q = t.path().join("q");
        let mut out = Outside::snapshot(vec![junie.clone()], vec![], q.clone());
        std::fs::create_dir(&junie).unwrap();
        std::fs::write(junie.join("installer"), "x").unwrap();
        out.observe();
        let notes = out.finish();
        assert!(std::fs::symlink_metadata(&junie).is_err(), "{notes:?}");
        let moved: Vec<_> = std::fs::read_dir(&q).unwrap().flatten().collect();
        assert_eq!(moved.len(), 1, "{notes:?}");
        assert!(moved[0].path().join("installer").is_file());
        assert!(
            notes.len() == 1 && notes[0].contains("quarantine"),
            "{notes:?}"
        );
    }

    #[test]
    fn a_link_that_was_there_and_was_replaced_is_reported_with_the_way_back_and_not_restored() {
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("grok");
        symlink("/original/grok", &link).unwrap();
        let out = Outside::snapshot(vec![link.clone()], vec![], t.path().join("q"));
        std::fs::remove_file(&link).unwrap();
        symlink("/prefix/grok", &link).unwrap();
        let notes = out.finish();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("/prefix/grok"),
            "nothing is restored by itself"
        );
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("replaced")
                && notes[0].contains("ln -sfn /original/grok")
                && notes[0].contains(&link.display().to_string()),
            "{notes:?}"
        );
    }

    #[test]
    fn a_file_or_directory_that_was_there_and_was_replaced_or_deleted_is_reported_not_touched() {
        let t = tempfile::tempdir().unwrap();
        let (dir, file) = (t.path().join(".junie"), t.path().join("agent"));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(&file, "mine").unwrap();
        let out = Outside::snapshot(vec![dir.clone(), file.clone()], vec![], t.path().join("q"));
        std::fs::rename(&dir, t.path().join("aside")).unwrap();
        std::fs::create_dir(&dir).unwrap(); // replaced
        std::fs::remove_file(&file).unwrap(); // deleted
        let notes = out.finish();
        assert!(dir.is_dir() && !file.exists());
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].contains("replaced") && notes[0].contains("by hand"),
            "{notes:?}"
        );
        assert!(notes[1].contains("deleted"), "{notes:?}");
    }

    #[test]
    fn a_quarantine_on_another_filesystem_falls_back_to_a_private_name_beside_the_path() {
        let t = tempfile::tempdir().unwrap();
        let junie = t.path().join(".junie");
        let mut out = Outside::snapshot(vec![junie.clone()], vec![], t.path().join("q"));
        std::fs::create_dir(&junie).unwrap();
        std::fs::write(junie.join("installer"), "x").unwrap();
        out.observe();
        // Moving into the quarantine crosses a filesystem; moving beside the path does not.
        let quarantine = t.path().join("q");
        let rename = move |from: &Path, to: &Path| {
            if to.starts_with(&quarantine) {
                Err(io::Error::from(io::ErrorKind::CrossesDevices))
            } else {
                std::fs::rename(from, to)
            }
        };
        let notes = out.finish_with(&rename);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("removed it"), "{notes:?}");
        assert!(std::fs::read_dir(t.path()).unwrap().flatten().all(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            !n.starts_with(".kenari-canary-") && n != ".junie"
        }));
    }

    #[test]
    fn a_replacement_that_slips_in_while_the_move_happens_is_put_back() {
        let t = tempfile::tempdir().unwrap();
        let junie = t.path().join(".junie");
        let mut out = Outside::snapshot(vec![junie.clone()], vec![], t.path().join("q"));
        std::fs::create_dir(&junie).unwrap();
        out.observe();
        // After the identity check and before the move, someone swaps the directory.
        let (path, aside) = (junie.clone(), t.path().join("aside"));
        let rename = move |from: &Path, to: &Path| {
            if from == path {
                std::fs::rename(&path, &aside)?;
                std::fs::create_dir(&path)?;
                std::fs::write(path.join("theirs"), "precious")?;
            }
            std::fs::rename(from, to)
        };
        let notes = out.finish_with(&rename);
        assert_eq!(
            std::fs::read_to_string(junie.join("theirs")).unwrap(),
            "precious",
            "{notes:?}"
        );
        assert!(
            notes.len() == 1 && notes[0].contains("put back"),
            "{notes:?}"
        );
    }

    #[test]
    fn a_declared_path_that_did_not_exist_is_removed_and_said() {
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("grok");
        let dir = t.path().join(".junie");
        let out = Outside::snapshot(vec![link.clone(), dir.clone()], vec![], t.path().join("q"));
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
    fn a_declared_path_that_was_there_and_is_unchanged_is_left_alone_and_silent() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join(".junie");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("mine"), "x").unwrap();
        let out = Outside::snapshot(
            vec![dir.clone()],
            vec![t.path().to_path_buf()],
            t.path().join("q"),
        );
        let notes = out.finish();
        assert!(dir.join("mine").exists());
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn something_new_in_a_watched_directory_is_reported_and_left_in_place() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("old"), "x").unwrap();
        let out = Outside::snapshot(vec![], vec![t.path().to_path_buf()], t.path().join("q"));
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
        let elsewhere = tempfile::tempdir().unwrap();
        let junie = t.path().join(".junie");
        let out = Outside::snapshot(
            vec![junie.clone()],
            vec![t.path().to_path_buf()],
            elsewhere.path().join("q"),
        );
        std::fs::create_dir(&junie).unwrap();
        let notes = out.finish();
        assert_eq!(notes.len(), 1, "{notes:?}");
    }
}
