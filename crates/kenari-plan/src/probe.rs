use std::path::{Path, PathBuf};

/// The byte limit for output that is read for a few words (`--version`,
/// `login status`): each stream, in bytes.
pub const SMALL_OUTPUT: usize = 256 * 1024;

/// What a probed command printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutput {
    /// stdout then stderr, as text.
    pub text: String,
    /// The command printed more than the limit allowed, or a descendant held its pipes
    /// open past the grace period: `text` is a prefix, and parsing it as a whole
    /// document would be wrong.
    pub truncated: bool,
}

impl ProbeOutput {
    /// Output that was read in full.
    pub fn complete(text: impl Into<String>) -> ProbeOutput {
        ProbeOutput {
            text: text.into(),
            truncated: false,
        }
    }
}

/// Read-only access to the machine for `Harness::detect`. The executor implements
/// it for real; tests use a fake. Detection may look, never change.
pub trait Probe {
    /// Resolve a program on PATH the way the launcher will (Windows PATHEXT shims,
    /// `.cmd` before bare names, skipping kenari's own shims).
    fn which(&self, name: &str) -> Option<PathBuf>;
    /// Run `<binary> <args>` with a 5 s timeout and no stdin, keeping at most `limit`
    /// bytes of each stream. stdout+stderr, or None when it cannot start or does not
    /// finish. `ProbeOutput::truncated` says when the limit (or a lingering descendant)
    /// cut the output short, so a caller that needs the whole of it can say so instead
    /// of reporting a half-read document as missing.
    fn output(&self, binary: &Path, args: &[&str], limit: usize) -> Option<ProbeOutput>;
    fn exists(&self, path: &Path) -> bool;
    /// Small text files only (config files). None when missing or unreadable.
    fn read_to_string(&self, path: &Path) -> Option<String>;
    fn home(&self) -> &Path;
    fn env(&self, name: &str) -> Option<String>;
    fn os(&self) -> kenari_core::paths::Os;

    /// The directory the harness will be launched in, when the probe knows it. It is
    /// what `SharedCx::cwd` holds at launch time; a probe without one (a test fake that
    /// does not care) answers `None`.
    fn cwd(&self) -> Option<PathBuf> {
        None
    }

    /// `path` with every link resolved (`realpath`), `None` when it does not exist or
    /// cannot be resolved. A harness that decides by path (Qwen Code's workspace trust
    /// compares a folder and its real path) needs it; a probe that cannot say answers
    /// `None`, which a harness must read as "no more to know", the way `realpath`
    /// failing on a missing path does.
    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        let _ = path;
        None
    }

    /// A small text file of the project the harness will run in, `rel` being relative
    /// to [`Probe::cwd`] (`.vibe/config.toml`). The read-only way for `detect` to look at
    /// project-level config without knowing the directory itself. `None` when there is no
    /// launch directory, the file is missing or unreadable, or `rel` is not a plain
    /// relative path: an absolute path or a `..` could be made to read anything, and a
    /// project file name never needs either.
    fn read_project_file(&self, rel: &Path) -> Option<String> {
        if !is_plain_relative(rel) {
            return None;
        }
        self.read_to_string(&self.cwd()?.join(rel))
    }
}

/// Whether `rel` stays inside the directory it is joined to: relative, no `..`, no
/// root or drive prefix, not empty.
pub fn is_plain_relative(rel: &Path) -> bool {
    !rel.as_os_str().is_empty()
        && rel.components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// A probe with a launch directory and some files, and nothing else.
    struct Fake {
        cwd: Option<PathBuf>,
        files: BTreeMap<PathBuf, String>,
        home: PathBuf,
    }

    impl Probe for Fake {
        fn which(&self, _: &str) -> Option<PathBuf> {
            None
        }
        fn output(&self, _: &Path, _: &[&str], _: usize) -> Option<ProbeOutput> {
            None
        }
        fn exists(&self, path: &Path) -> bool {
            self.files.contains_key(path)
        }
        fn read_to_string(&self, path: &Path) -> Option<String> {
            self.files.get(path).cloned()
        }
        fn home(&self) -> &Path {
            &self.home
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
        fn os(&self) -> kenari_core::paths::Os {
            kenari_core::paths::Os::Linux
        }
        fn cwd(&self) -> Option<PathBuf> {
            self.cwd.clone()
        }
    }

    fn fake(cwd: Option<&str>) -> Fake {
        let mut files = BTreeMap::new();
        files.insert(
            PathBuf::from("/work/proj/.vibe/config.toml"),
            "active_model = \"x\"".to_string(),
        );
        files.insert(PathBuf::from("/work/secret"), "no".to_string());
        files.insert(PathBuf::from("/etc/passwd"), "root".to_string());
        Fake {
            cwd: cwd.map(PathBuf::from),
            files,
            home: PathBuf::from("/home/u"),
        }
    }

    #[test]
    fn a_project_file_is_read_relative_to_the_launch_directory() {
        let probe = fake(Some("/work/proj"));
        assert_eq!(
            probe
                .read_project_file(Path::new(".vibe/config.toml"))
                .as_deref(),
            Some("active_model = \"x\"")
        );
        assert_eq!(
            probe
                .read_project_file(Path::new("./.vibe/config.toml"))
                .as_deref(),
            Some("active_model = \"x\"")
        );
        assert_eq!(
            probe.read_project_file(Path::new(".vibe/missing.toml")),
            None
        );
    }

    #[test]
    fn a_project_file_needs_a_launch_directory() {
        assert_eq!(
            fake(None).read_project_file(Path::new(".vibe/config.toml")),
            None
        );
    }

    #[test]
    fn a_project_file_never_leaves_the_launch_directory() {
        let probe = fake(Some("/work/proj"));
        for rel in ["../secret", ".vibe/../../secret", "/etc/passwd", "", "."] {
            assert_eq!(probe.read_project_file(Path::new(rel)), None, "{rel:?}");
        }
    }

    #[test]
    fn plain_relative_paths_are_the_only_ones_accepted() {
        for ok in ["a", "a/b.toml", "./a", ".vibe/config.toml"] {
            assert!(is_plain_relative(Path::new(ok)), "{ok}");
        }
        for bad in ["", "/a", "../a", "a/../b", ".."] {
            assert!(!is_plain_relative(Path::new(bad)), "{bad}");
        }
    }
}
