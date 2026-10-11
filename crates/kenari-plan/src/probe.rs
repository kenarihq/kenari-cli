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

/// Why a file that exists was not read (R82). The text of the file is never part of it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnreadReason {
    /// Larger than the limit a probe reads (`limit` bytes).
    TooLarge {
        limit: u64,
    },
    /// A directory, a pipe, a device: something no loader reads as a file either, or
    /// that must not be opened.
    NotRegular,
    PermissionDenied,
    NotUtf8,
    /// Any other error, in words.
    Other(String),
}

impl std::fmt::Display for UnreadReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnreadReason::TooLarge { limit } => write!(f, "it is larger than {limit} bytes"),
            UnreadReason::NotRegular => f.write_str("it is not a regular file"),
            UnreadReason::PermissionDenied => f.write_str("permission denied"),
            UnreadReason::NotUtf8 => f.write_str("it is not valid UTF-8"),
            UnreadReason::Other(why) => f.write_str(why),
        }
    }
}

/// What a probe found at a path (R82). `Absent` and `Unread` are different facts: a
/// harness that checks a file's contents for something it must refuse can pass an absent
/// file, and must not pass one that exists and was not read, because the loader that
/// reads it later may well succeed where the probe did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// There is nothing at the path.
    Absent,
    /// The file, in full.
    Text(String),
    /// Something is there and its contents were not read.
    Unread(UnreadReason),
}

impl FileState {
    pub fn text(&self) -> Option<&str> {
        match self {
            FileState::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn into_text(self) -> Option<String> {
        match self {
            FileState::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn is_absent(&self) -> bool {
        matches!(self, FileState::Absent)
    }

    pub fn unread(&self) -> Option<&UnreadReason> {
        match self {
            FileState::Unread(reason) => Some(reason),
            _ => None,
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
    /// [`Probe::read_to_string`] that says why there is no text (R82): `Absent` when there
    /// is nothing at `path`, `Unread` when something is there and was not read (too
    /// large, not a regular file, permission, not UTF-8, any other error). The default
    /// derives it from `exists` and `read_to_string` for a probe that cannot be more
    /// precise; the real probe overrides it.
    fn read_file(&self, path: &Path) -> FileState {
        match self.read_to_string(path) {
            Some(text) => FileState::Text(text),
            None if self.exists(path) => FileState::Unread(UnreadReason::Other(
                "it exists but could not be read".to_string(),
            )),
            None => FileState::Absent,
        }
    }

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

    /// [`Probe::read_project_file`] with the distinction of [`Probe::read_file`]. A path
    /// that is not a plain relative one, or no launch directory, is `Absent`: there is no
    /// project file to read.
    fn read_project_file_state(&self, rel: &Path) -> FileState {
        if !is_plain_relative(rel) {
            return FileState::Absent;
        }
        match self.cwd() {
            Some(cwd) => self.read_file(&cwd.join(rel)),
            None => FileState::Absent,
        }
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

    // ---- R82: absent is not unread ----

    #[test]
    fn the_default_file_state_tells_a_missing_file_from_one_that_could_not_be_read() {
        let mut probe = fake(Some("/work/proj"));
        // `exists` is true and `read_to_string` is None: a file the probe could not read.
        struct Unreadable(Fake);
        impl Probe for Unreadable {
            fn which(&self, n: &str) -> Option<PathBuf> {
                self.0.which(n)
            }
            fn output(&self, b: &Path, a: &[&str], l: usize) -> Option<ProbeOutput> {
                self.0.output(b, a, l)
            }
            fn exists(&self, path: &Path) -> bool {
                path == Path::new("/work/proj/.env") || self.0.exists(path)
            }
            fn read_to_string(&self, path: &Path) -> Option<String> {
                self.0.read_to_string(path)
            }
            fn home(&self) -> &Path {
                self.0.home()
            }
            fn env(&self, n: &str) -> Option<String> {
                self.0.env(n)
            }
            fn os(&self) -> kenari_core::paths::Os {
                self.0.os()
            }
            fn cwd(&self) -> Option<PathBuf> {
                self.0.cwd()
            }
        }
        probe.cwd = Some(PathBuf::from("/work/proj"));
        let probe = Unreadable(probe);
        assert_eq!(
            probe.read_file(Path::new("/work/proj/.vibe/config.toml")),
            FileState::Text("active_model = \"x\"".into())
        );
        assert_eq!(
            probe.read_file(Path::new("/work/proj/nothing")),
            FileState::Absent
        );
        assert!(matches!(
            probe.read_file(Path::new("/work/proj/.env")),
            FileState::Unread(UnreadReason::Other(_))
        ));
        assert!(matches!(
            probe.read_project_file_state(Path::new(".env")),
            FileState::Unread(_)
        ));
        assert_eq!(
            probe.read_project_file_state(Path::new("../secret")),
            FileState::Absent
        );
    }

    #[test]
    fn a_detection_records_what_it_could_not_read_and_refuses_on_it() {
        use crate::Detection;
        struct Big;
        impl Probe for Big {
            fn which(&self, _: &str) -> Option<PathBuf> {
                None
            }
            fn output(&self, _: &Path, _: &[&str], _: usize) -> Option<ProbeOutput> {
                None
            }
            fn exists(&self, _: &Path) -> bool {
                true
            }
            fn read_to_string(&self, _: &Path) -> Option<String> {
                None
            }
            fn read_file(&self, path: &Path) -> FileState {
                if path.ends_with("small") {
                    FileState::Text("a=1".into())
                } else if path.ends_with("gone") {
                    FileState::Absent
                } else {
                    FileState::Unread(UnreadReason::TooLarge { limit: 1 << 20 })
                }
            }
            fn home(&self) -> &Path {
                Path::new("/home/u")
            }
            fn env(&self, _: &str) -> Option<String> {
                None
            }
            fn os(&self) -> kenari_core::paths::Os {
                kenari_core::paths::Os::Linux
            }
            fn cwd(&self) -> Option<PathBuf> {
                Some(PathBuf::from("/work/proj"))
            }
        }
        let mut detection = Detection::default();
        let home = Path::new("/home/u");
        assert_eq!(
            detection.read(&Big, &home.join("small")).as_deref(),
            Some("a=1")
        );
        assert_eq!(detection.read(&Big, &home.join("gone")), None);
        assert!(detection.unread.is_empty(), "{:?}", detection.unread);
        assert_eq!(detection.read(&Big, &home.join(".env")), None);
        assert_eq!(detection.read_project(&Big, Path::new(".env")), None);
        assert_eq!(detection.unread.len(), 2);
        assert_eq!(
            detection.unread_file(&home.join(".env")).unwrap().reason,
            UnreadReason::TooLarge { limit: 1 << 20 }
        );
        assert!(detection
            .unread_file(Path::new("/work/proj/.env"))
            .is_some());
        assert!(detection.unread_file(&home.join("small")).is_none());
        // A file that is fine, or not asked about, never refuses.
        detection
            .refuse_if_unread(&[&home.join("small"), &home.join("other")], "the key")
            .unwrap();
        let err = detection
            .refuse_if_unread(&[&home.join("small"), &home.join(".env")], "the key")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&home.join(".env").display().to_string()),
            "{err}"
        );
        assert!(err.contains("could not be read"), "{err}");
        assert!(err.contains("larger than 1048576 bytes"), "{err}");
        assert!(err.contains("the key"), "{err}");
        // Serialized detection stays as it was when nothing is unread.
        let quiet = serde_json::to_value(Detection::default()).unwrap();
        assert!(quiet.get("unread").is_none(), "{quiet}");
    }

    #[test]
    fn every_reason_reads_as_a_sentence_without_the_text_of_the_file() {
        for (reason, needle) in [
            (UnreadReason::TooLarge { limit: 10 }, "larger than 10 bytes"),
            (UnreadReason::NotRegular, "not a regular file"),
            (UnreadReason::PermissionDenied, "permission"),
            (UnreadReason::NotUtf8, "not valid UTF-8"),
            (UnreadReason::Other("boom".into()), "boom"),
        ] {
            let text = reason.to_string();
            assert!(text.contains(needle), "{text}");
        }
    }
}
