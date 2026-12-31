//! R91, the part of the key boundary that can be enforced: kenari's own config, state,
//! cache and credential directories are never linked into a harness's session and never
//! named by a plan.
//!
//! What R90 promises is that a harness is never *given* the key: not in its environment,
//! its argument list, or any file kenari writes or links for it. A harness that reads
//! arbitrary files of the same user (OpenCode's `{file:...}`, a prompt-injected shell tool)
//! can still read kenari's credential store like every other secret of that user; only an
//! operating system boundary closes that. What kenari controls is what it hands over, and
//! that includes the shadow homes it builds: Goose's XDG mirror of `~/.config` would link
//! `~/.config/kenari` (the credentials file) into the session if nothing stopped it.

use std::path::{Component, Path, PathBuf};

use kenari_core::paths::{Os, Paths};

/// The directories kenari keeps for itself.
#[derive(Debug, Clone, Default)]
pub struct Protected {
    dirs: Vec<PathBuf>,
    /// Windows and macOS name files without regard to case.
    fold_case: bool,
    /// Windows takes `/` and `\` for the same separator, so a text that names a directory
    /// with either one names it. (Also true on a Windows host for any target, whose own
    /// path handling writes `\`.)
    either_slash: bool,
}

/// `path` made absolute and with `.` and `..` resolved by name, no file system access.
fn lexical(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// What a path leads to, as far as the protected directories go (R101).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Clear,
    /// A protected directory, or something inside one.
    Inside,
    /// A directory that holds a protected one.
    Contains,
}

/// The end of a chain of links, by name, for a chain that does not resolve on disk.
/// `None` for a path that is not a link, or a chain that is too long or loops.
fn follow_links(path: &Path) -> Option<PathBuf> {
    let mut current = path.to_path_buf();
    let mut hops = 0;
    // The end of the chain is a path that is not a link, or is not there at all.
    while std::fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink()) {
        hops += 1;
        if hops > 40 {
            return None;
        }
        let target = std::fs::read_link(&current).ok()?;
        current = lexical(&current.parent()?.join(target));
    }
    (hops > 0).then_some(current)
}

/// Where `path` really is, for a path that need not exist: the deepest ancestor that does is
/// resolved through its links and the rest is kept by name. `canonicalize` alone gives up on
/// an entry that is not there yet, and a file about to be created below a linked directory
/// (`/var` is a link to `/private/var` on macOS, so every temporary directory is one) would
/// keep the spelling that no protected directory is written in.
fn resolved(path: &Path) -> Option<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(path) {
        return Some(real);
    }
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        missing.push(current.file_name()?);
        if let Ok(mut real) = std::fs::canonicalize(parent) {
            real.extend(missing.iter().rev());
            return Some(real);
        }
        current = parent;
    }
    None
}

impl Protected {
    /// Nothing protected: for callers (and tests) that build a shadow on their own.
    pub fn none() -> Protected {
        Protected::default()
    }

    /// The directories of `paths` that a harness must never be given: config (the
    /// credentials file is in it), state, cache and the v2 CLI's home (its
    /// `credentials.json`). The runtime directory is the session's own and is not.
    pub fn of(paths: &Paths, os: Os) -> Protected {
        let credentials = paths.credentials_file();
        let mut dirs: Vec<PathBuf> = vec![
            paths.config.clone(),
            paths.state.clone(),
            paths.cache.clone(),
            credentials,
        ];
        if paths.config.starts_with(&paths.legacy_home) {
            // `KENARI_HOME` makes the v2 home the root of all three: the root is not
            // kenari's alone (a person can point it at their home), so only the v2 files
            // that hold a credential are named.
            let mut protect_files = |dir: &Path| {
                for file in ["credentials.json", "config.json"] {
                    dirs.push(dir.join(file));
                }
            };
            protect_files(&paths.legacy_home);
            if let Ok(entries) = std::fs::read_dir(&paths.legacy_home) {
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().starts_with("migrated-")
                        && entry.path().is_dir()
                    {
                        protect_files(&entry.path());
                    }
                }
            }
        } else {
            dirs.push(paths.legacy_home.clone());
        }
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        Protected::new(&refs, os)
    }

    /// Each of `dirs` by name and, when it exists, where it really is (a dotfile manager
    /// links `~/.config/kenari` elsewhere).
    pub fn new(dirs: &[&Path], os: Os) -> Protected {
        let mut all: Vec<PathBuf> = Vec::new();
        for dir in dirs {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let named = lexical(dir);
            if let Some(real) = resolved(&named) {
                if !all.contains(&real) {
                    all.push(real);
                }
            }
            if !all.contains(&named) {
                all.push(named);
            }
        }
        Protected {
            dirs: all,
            fold_case: os != Os::Linux,
            either_slash: cfg!(windows) || os == Os::Windows,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty()
    }

    fn starts_with(&self, path: &Path, prefix: &Path) -> bool {
        if !self.fold_case {
            return path.starts_with(prefix);
        }
        let fold = |p: &Path| p.to_string_lossy().to_lowercase();
        Path::new(&fold(path)).starts_with(Path::new(&fold(prefix)))
    }

    /// The forms of `path` to compare: as named, and where it really is. A link that
    /// points nowhere (yet) is followed by name, hop by hop, so a link to a protected path
    /// that does not exist today still counts as one.
    fn forms(path: &Path) -> Vec<PathBuf> {
        let named = lexical(path);
        let mut forms = vec![named.clone()];
        let real = match std::fs::canonicalize(&named) {
            Ok(real) => Some(real),
            Err(_) => match follow_links(&named) {
                Some(end) => Some(resolved(&end).unwrap_or(end)),
                None => resolved(&named),
            },
        };
        if let Some(real) = real.filter(|real| *real != named) {
            forms.push(real);
        }
        forms
    }

    /// Where the entry `path` leads (R101): inside a protected directory, to an ancestor of
    /// one, or neither. A link, a chain of links and a relative link are followed to the end,
    /// so an alias of kenari's directory is recognised as the directory it is.
    pub fn reach(&self, path: &Path) -> Reach {
        if self.is_or_inside(path) {
            Reach::Inside
        } else if self.is_or_contains(path) {
            Reach::Contains
        } else {
            Reach::Clear
        }
    }

    /// `path` is one of the protected directories or something inside one.
    pub fn is_or_inside(&self, path: &Path) -> bool {
        Protected::forms(path)
            .iter()
            .any(|form| self.dirs.iter().any(|dir| self.starts_with(form, dir)))
    }

    /// `path` is a protected directory's ancestor (or the directory itself): handing a
    /// harness this directory hands it the protected one inside.
    pub fn is_or_contains(&self, path: &Path) -> bool {
        Protected::forms(path)
            .iter()
            .any(|form| self.dirs.iter().any(|dir| self.starts_with(dir, form)))
    }

    /// The protected directories strictly inside `root`, relative to it: where a mirror of
    /// `root` has to leave a hole.
    pub fn below(&self, root: &Path) -> Vec<PathBuf> {
        let mut holes: Vec<PathBuf> = Vec::new();
        for root in Protected::forms(root) {
            for dir in &self.dirs {
                if self.starts_with(dir, &root) && dir != &root {
                    let rel: PathBuf = dir.components().skip(root.components().count()).collect();
                    if !rel.as_os_str().is_empty() && !holes.contains(&rel) {
                        holes.push(rel);
                    }
                }
            }
        }
        holes
    }

    /// Whether `text` names one of the protected directories (or something inside one):
    /// the directory's path appearing in it on its own, not as part of a longer name.
    pub fn named_in(&self, text: &str) -> Option<&Path> {
        let is_path_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '~');
        for dir in &self.dirs {
            let needle = dir.to_string_lossy();
            if needle.len() < 2 {
                continue;
            }
            let (hay, needle) = if self.fold_case {
                (text.to_lowercase(), needle.to_lowercase())
            } else {
                (text.to_string(), needle.to_string())
            };
            let (hay, needle) = if self.either_slash {
                (hay.replace('\\', "/"), needle.replace('\\', "/"))
            } else {
                (hay, needle)
            };
            let mut from = 0;
            while let Some(at) = hay[from..].find(needle.as_str()) {
                let start = from + at;
                let end = start + needle.len();
                let before_ok = hay[..start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_path_char(c));
                let after_ok = hay[end..].chars().next().is_none_or(|c| !is_path_char(c));
                if before_ok && after_ok {
                    return Some(dir);
                }
                from = start + needle.len().max(1);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protected() -> Protected {
        Protected::new(
            &[
                Path::new("/h/.config/kenari"),
                Path::new("/h/.local/state/kenari"),
                Path::new("/h/.kenari"),
            ],
            Os::Linux,
        )
    }

    fn paths_of(root: &str) -> Paths {
        Paths {
            config: PathBuf::from(format!("{root}/config")),
            state: PathBuf::from(format!("{root}/state")),
            cache: PathBuf::from(format!("{root}/cache")),
            runtime: PathBuf::from(format!("{root}/run")),
            legacy_home: PathBuf::from(root),
        }
    }

    #[test]
    fn the_directories_of_the_paths_are_protected_and_a_kenari_home_is_not_wholly() {
        // A normal layout: the v2 home is kenari's alone.
        let normal = Paths {
            config: "/h/.config/kenari".into(),
            state: "/h/.local/state/kenari".into(),
            cache: "/h/.cache/kenari".into(),
            runtime: "/run/user/1000/kenari".into(),
            legacy_home: "/h/.kenari".into(),
        };
        let p = Protected::of(&normal, Os::Linux);
        for dir in [
            "/h/.config/kenari/credentials",
            "/h/.local/state/kenari/recovery",
            "/h/.cache/kenari",
            "/h/.kenari/bin",
        ] {
            assert!(p.is_or_inside(Path::new(dir)), "{dir}");
        }
        assert!(!p.is_or_inside(Path::new("/run/user/1000/kenari/123-ab")));
        // KENARI_HOME=/h: the root is the person's home as far as anyone can tell, so the
        // directories under it are protected and the root, with the harnesses' homes in it,
        // is not.
        let p = Protected::of(&paths_of("/h"), Os::Linux);
        assert!(p.is_or_inside(Path::new("/h/config/credentials")));
        assert!(p.is_or_inside(Path::new("/h/credentials.json")));
        assert!(!p.is_or_inside(Path::new("/h/.config/goose")));
        assert!(!p.is_or_inside(Path::new("/h/.hermes")));
        assert!(!p.is_or_inside(Path::new("/h/run/1-ab")));
    }

    #[test]
    fn a_shared_home_protects_the_migrated_files() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths_of(home.path().to_str().unwrap());
        let archive = home.path().join("migrated-20261007T123456Z-2");
        std::fs::create_dir(&archive).unwrap();
        let p = Protected::of(&paths, Os::Linux);
        assert_eq!(p.reach(&archive), Reach::Contains);
        for file in ["credentials.json", "config.json"] {
            assert!(p.is_or_inside(&archive.join(file)));
        }
        assert!(!p.is_or_inside(&archive.join("notes")));
        assert!(!p.is_or_inside(&home.path().join("other/config.json")));
    }

    #[test]
    fn inside_and_containing_are_told_apart() {
        let p = protected();
        assert!(p.is_or_inside(Path::new("/h/.config/kenari")));
        assert!(p.is_or_inside(Path::new("/h/.config/kenari/credentials")));
        assert!(p.is_or_inside(Path::new("/h/.config/kenari/../kenari/x")));
        assert!(!p.is_or_inside(Path::new("/h/.config")));
        assert!(!p.is_or_inside(Path::new("/h/.config/kenari-other")));
        assert!(p.is_or_contains(Path::new("/h/.config")));
        assert!(p.is_or_contains(Path::new("/h")));
        assert!(p.is_or_contains(Path::new("/h/.config/kenari")));
        assert!(!p.is_or_contains(Path::new("/h/.config/goose")));
        assert!(!p.is_or_contains(Path::new("/h/.config/kenari/credentials")));
    }

    #[test]
    fn a_mirror_of_a_parent_gets_a_hole_where_the_directory_is() {
        let p = protected();
        assert_eq!(p.below(Path::new("/h/.config")), [PathBuf::from("kenari")]);
        assert_eq!(
            p.below(Path::new("/h/.local")),
            [PathBuf::from("state/kenari")]
        );
        let mut all = p.below(Path::new("/h"));
        all.sort();
        assert_eq!(
            all,
            [
                PathBuf::from(".config/kenari"),
                PathBuf::from(".kenari"),
                PathBuf::from(".local/state/kenari")
            ]
        );
        assert!(p.below(Path::new("/h/.config/kenari")).is_empty());
        assert!(p.below(Path::new("/elsewhere")).is_empty());
    }

    /// `/h` as text on this system: a path on Windows has a drive, so it is `C:/h` there,
    /// and that is the spelling a text naming the directory has to carry.
    fn h() -> String {
        std::path::absolute("/h")
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    }

    #[test]
    fn a_text_names_a_directory_only_on_a_path_boundary() {
        let (p, h) = (protected(), h());
        assert!(p.named_in(&format!("--dir={h}/.config/kenari/x")).is_some());
        assert!(p.named_in(&format!("{h}/.kenari")).is_some());
        assert!(p.named_in(&format!("cd '{h}/.kenari'; ls")).is_some());
        assert!(p.named_in(&format!("{h}/.kenari-backup")).is_none());
        assert!(p.named_in(&format!("{h}/.config/kenari2")).is_none());
        assert!(p.named_in(&format!("/x{h}/.kenari")).is_none());
        assert!(p.named_in("nothing here").is_none());
    }

    #[test]
    fn windows_and_macos_ignore_case() {
        let p = Protected::new(&[Path::new("/H/.Config/Kenari")], Os::MacOs);
        assert!(p.is_or_inside(Path::new("/h/.config/kenari/credentials")));
        assert!(p
            .named_in(&format!("{}/.config/KENARI", h().to_lowercase()))
            .is_some());
        let linux = Protected::new(&[Path::new("/H/.Config/Kenari")], Os::Linux);
        assert!(!linux.is_or_inside(Path::new("/h/.config/kenari/credentials")));
    }

    #[test]
    fn a_link_to_the_directory_is_the_directory() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let real = tmp.path().join("dotfiles/kenari");
            std::fs::create_dir_all(&real).unwrap();
            std::fs::create_dir_all(tmp.path().join(".config")).unwrap();
            let link = tmp.path().join(".config/kenari");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let p = Protected::new(&[link.as_path()], Os::Linux);
            // The directory it names and the one it really is.
            assert!(p.is_or_inside(&real.join("credentials")));
            assert!(p.is_or_inside(&link.join("credentials")));
            assert!(p.is_or_contains(&tmp.path().join("dotfiles")));
        }
    }

    // macOS keeps every temporary directory behind a link (/var -> /private/var), and a
    // person's home can be one too: a file that does not exist yet, below a linked
    // directory, is the protected file all the same.
    #[cfg(unix)]
    #[test]
    fn a_new_file_below_a_linked_parent_is_inside_the_directory_the_parent_leads_to() {
        let tmp = tempfile::tempdir().unwrap();
        let real_parent = tmp.path().join("real");
        std::fs::create_dir_all(real_parent.join("kenari")).unwrap();
        let linked_parent = tmp.path().join("linked");
        std::os::unix::fs::symlink(&real_parent, &linked_parent).unwrap();
        let by_real_name = Protected::new(&[real_parent.join("kenari").as_path()], Os::Linux);
        assert!(by_real_name.is_or_inside(&linked_parent.join("kenari/credentials")));
        assert_eq!(
            by_real_name.reach(&linked_parent.join("kenari/new/deeper")),
            Reach::Inside
        );
        let by_link_name = Protected::new(&[linked_parent.join("kenari").as_path()], Os::Linux);
        assert!(by_link_name.is_or_inside(&real_parent.join("kenari/credentials")));
        assert_eq!(
            by_link_name.reach(&linked_parent.join("other")),
            Reach::Clear
        );
    }
}
