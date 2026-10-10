//! The prefix: the one directory the canary installs into and runs in, and deletes.

use std::path::{Component, Path, PathBuf};

/// Written into a prefix the canary made; deleting refuses a directory without it.
pub const MARKER: &str = ".kenari-canary-prefix";

#[derive(Debug)]
pub struct Prefix {
    pub root: PathBuf,
}

impl Prefix {
    /// Make (or reuse) the prefix at `path`. `cwd` resolves a relative path, `home` is the
    /// directory that must never be a prefix.
    ///
    /// The prefix is deleted when the run ends, so only a directory that is empty or that an
    /// earlier canary marked is accepted: a typo must not point the deletion at real files.
    pub fn create(path: &Path, cwd: &Path, home: Option<&Path>) -> Result<Prefix, String> {
        let root = normalize(&cwd.join(path));
        if root.parent().is_none() {
            return Err(format!(
                "the prefix {} is the filesystem root; pick a directory the canary may delete",
                root.display()
            ));
        }
        if home.is_some_and(|h| normalize(h) == root) {
            return Err(format!(
                "the prefix {} is your home directory; pick a directory the canary may delete",
                root.display()
            ));
        }
        match std::fs::read_dir(&root) {
            Ok(mut entries) => {
                if !root.join(MARKER).is_file() && entries.next().is_some() {
                    return Err(format!(
                        "the prefix {} exists, is not empty and was not made by the canary (no {MARKER} in it); \
                         the canary deletes its prefix, so pick an empty or new directory",
                        root.display()
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read the prefix {}: {e}", root.display())),
        }
        std::fs::create_dir_all(&root)
            .map_err(|e| format!("cannot create the prefix {}: {e}", root.display()))?;
        std::fs::write(
            root.join(MARKER),
            "made by `cargo xtask canary`; safe to delete\n",
        )
        .map_err(|e| format!("cannot write the marker in {}: {e}", root.display()))?;
        Ok(Prefix { root })
    }

    /// Delete the prefix. Refuses a directory the canary did not mark.
    pub fn remove(&self) -> Result<(), String> {
        if !self.root.join(MARKER).is_file() {
            return Err(format!(
                "not deleting {}: it has no {MARKER} marker, so the canary did not make it",
                self.root.display()
            ));
        }
        // A process that was just stopped may still be writing for a moment.
        let mut result = std::fs::remove_dir_all(&self.root);
        for _ in 0..5 {
            if result.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            result = std::fs::remove_dir_all(&self.root);
        }
        result.map_err(|e| format!("cannot delete {}: {e}", self.root.display()))
    }

    pub fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.root.join(rel)
    }
}

/// Lexical normalisation (`.` and `..`, repeated separators), without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_new_directory_is_created_and_marked() {
        let t = tmp();
        let p = Prefix::create(&t.path().join("canary"), t.path(), None).unwrap();
        assert!(p.root.join(MARKER).is_file());
    }

    #[test]
    fn a_relative_path_resolves_against_the_working_directory() {
        let t = tmp();
        let p = Prefix::create(Path::new("rel/canary"), t.path(), None).unwrap();
        assert_eq!(p.root, t.path().join("rel/canary"));
        assert!(p.root.is_absolute());
    }

    #[test]
    fn the_filesystem_root_and_the_home_directory_are_refused() {
        let t = tmp();
        let e = Prefix::create(Path::new("/"), t.path(), None).unwrap_err();
        assert!(e.contains("root"), "{e}");
        let e = Prefix::create(t.path(), t.path(), Some(t.path())).unwrap_err();
        assert!(e.contains("home"), "{e}");
    }

    #[test]
    fn a_directory_with_files_and_no_marker_is_refused() {
        let t = tmp();
        let dir = t.path().join("mine");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("precious.txt"), "x").unwrap();
        let e = Prefix::create(&dir, t.path(), None).unwrap_err();
        assert!(e.contains("not empty"), "{e}");
        assert!(dir.join("precious.txt").exists());
    }

    #[test]
    fn an_empty_existing_directory_is_taken_and_a_marked_one_is_reused() {
        let t = tmp();
        let dir = t.path().join("empty");
        std::fs::create_dir(&dir).unwrap();
        let p = Prefix::create(&dir, t.path(), None).unwrap();
        std::fs::write(p.root.join("installed"), "x").unwrap();
        Prefix::create(&dir, t.path(), None).unwrap();
    }

    #[test]
    fn remove_deletes_a_marked_prefix_and_nothing_else() {
        let t = tmp();
        let p = Prefix::create(&t.path().join("c"), t.path(), None).unwrap();
        std::fs::create_dir_all(p.root.join("inst/x")).unwrap();
        p.remove().unwrap();
        assert!(!p.root.exists());

        let other = t.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("f"), "x").unwrap();
        let unmarked = Prefix {
            root: other.clone(),
        };
        let e = unmarked.remove().unwrap_err();
        assert!(e.contains("marker"), "{e}");
        assert!(other.join("f").exists());
    }
}
