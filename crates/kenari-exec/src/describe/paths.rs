//! Saying many files in one directory as one line (M4-3): a target that writes one file per
//! model (Junie keeps a profile for each) would otherwise print a line, a diff and a consent
//! sentence per model. `--plan` still lists every path; this is for the plan a person agrees
//! to and the report of what was done.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// From this many files in one directory (and of one kind), they are said as one line.
pub const COLLAPSE_AT: usize = 6;

/// A run of files in one directory, as one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collapsed {
    /// Which of the inputs it stands for, in input order.
    pub members: Vec<usize>,
    /// `72 files under ~/.junie/models/, kenari-*.json`.
    pub text: String,
}

/// The directories that hold at least [`COLLAPSE_AT`] of `files`, where `files` is
/// `(kind, path)` and only files of one kind are counted together (a created file and an
/// edited one are different lines). Paths under `home` are shown with `~`.
pub fn collapse<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a Path)>,
    home: Option<&Path>,
) -> Vec<Collapsed> {
    collapse_with(files, home, &super::Words::default().files_under)
}

/// [`collapse`] with the sentence of the caller's language: `files_under` takes `{n}`, `{dir}`
/// and `{pattern}`.
pub fn collapse_with<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a Path)>,
    home: Option<&Path>,
    files_under: &str,
) -> Vec<Collapsed> {
    let mut groups: BTreeMap<(&str, &Path), Vec<(usize, &Path)>> = BTreeMap::new();
    let mut order: Vec<(&str, &Path)> = Vec::new();
    for (i, (kind, path)) in files.into_iter().enumerate() {
        let Some(dir) = path.parent() else { continue };
        let key = (kind, dir);
        if !groups.contains_key(&key) {
            order.push(key);
        }
        groups.entry(key).or_default().push((i, path));
    }
    let mut out: Vec<Collapsed> = order
        .into_iter()
        .filter_map(|key| {
            let members = groups.remove(&key)?;
            if members.len() < COLLAPSE_AT {
                return None;
            }
            let names: Vec<String> = members
                .iter()
                .map(|(_, p)| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .collect();
            Some(Collapsed {
                text: super::fill(
                    files_under,
                    &[
                        ("n", &members.len().to_string()),
                        ("dir", &dir_text(key.1, home)),
                        ("pattern", &pattern(&names)),
                    ],
                ),
                members: members.iter().map(|(i, _)| *i).collect(),
            })
        })
        .collect();
    out.sort_by_key(|c| c.members[0]);
    out
}

/// The paths as lines for a person: every path, except that a run of them in one directory is
/// one line (at the place of its first).
pub fn summarize(paths: &[PathBuf], home: Option<&Path>) -> Vec<String> {
    summarize_with(paths, home, &super::Words::default().files_under)
}

/// [`summarize`] with the sentence of the caller's language (see [`collapse_with`]).
pub fn summarize_with(paths: &[PathBuf], home: Option<&Path>, files_under: &str) -> Vec<String> {
    let collapsed = collapse_with(paths.iter().map(|p| ("", p.as_path())), home, files_under);
    let mut out = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        match collapsed.iter().find(|c| c.members.contains(&i)) {
            Some(c) if c.members[0] == i => out.push(c.text.clone()),
            Some(_) => {}
            None => out.push(path.display().to_string()),
        }
    }
    out
}

fn dir_text(dir: &Path, home: Option<&Path>) -> String {
    // Under the home it is said as `~/a/b/` on every system, the way the docs write it; any
    // other directory is as the system writes it, with the separator it uses.
    let shown = match home.and_then(|h| dir.strip_prefix(h).ok()) {
        Some(rest) => {
            let mut shown = "~".to_string();
            for part in rest.components() {
                shown.push('/');
                shown.push_str(&part.as_os_str().to_string_lossy());
            }
            shown
        }
        None => dir.display().to_string(),
    };
    if shown.ends_with(['/', '\\']) {
        shown
    } else if shown.contains('\\') {
        format!("{shown}\\")
    } else {
        format!("{shown}/")
    }
}

/// `kenari-*.json` from `kenari-a.json` and `kenari-b.json`: what every name starts and ends
/// with, around a star.
fn pattern(names: &[String]) -> String {
    let Some(first) = names.first() else {
        return "*".to_string();
    };
    let mut prefix = first.clone();
    let mut suffix = first.clone();
    for name in &names[1..] {
        let keep = prefix
            .chars()
            .zip(name.chars())
            .take_while(|(a, b)| a == b)
            .count();
        prefix = prefix.chars().take(keep).collect();
        let keep = suffix
            .chars()
            .rev()
            .zip(name.chars().rev())
            .take_while(|(a, b)| a == b)
            .count();
        suffix = suffix.chars().skip(suffix.chars().count() - keep).collect();
    }
    // Names that are one inside the other would count their overlap twice.
    let shortest = names.iter().map(|n| n.chars().count()).min().unwrap_or(0);
    let spare = shortest.saturating_sub(prefix.chars().count());
    if suffix.chars().count() > spare {
        suffix = suffix
            .chars()
            .skip(suffix.chars().count() - spare)
            .collect();
    }
    format!("{prefix}*{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn many(dir: &str, names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| Path::new(dir).join(n)).collect()
    }

    #[test]
    fn six_files_in_one_directory_are_one_line_with_a_pattern_and_the_home_as_a_tilde() {
        let paths = many(
            "/h/.junie/models",
            &[
                "kenari-a.json",
                "kenari-b-1.json",
                "kenari-c.json",
                "kenari-d.json",
                "kenari-e.json",
                "kenari-f.json",
            ],
        );
        assert_eq!(
            summarize(&paths, Some(Path::new("/h"))),
            ["6 files under ~/.junie/models/, kenari-*.json"]
        );
        // Outside the home the directory is the absolute one.
        assert_eq!(
            summarize(&paths, Some(Path::new("/elsewhere"))),
            ["6 files under /h/.junie/models/, kenari-*.json"]
        );
        assert_eq!(
            summarize(&paths, None),
            ["6 files under /h/.junie/models/, kenari-*.json"]
        );
    }

    #[test]
    fn fewer_than_six_are_listed_and_other_directories_and_kinds_are_not_mixed_in() {
        let mut paths = many("/h/m", &["a.json", "b.json", "c.json", "d.json", "e.json"]);
        assert_eq!(summarize(&paths, None).len(), 5);
        paths.extend(many("/h/other", &["x.json"]));
        paths.extend(many("/h/m", &["f.json"]));
        let lines = summarize(&paths, None);
        // Six in /h/m (the sixth comes later in the list), one elsewhere, in place of the first.
        let other = Path::new("/h/other").join("x.json").display().to_string();
        assert_eq!(lines, ["6 files under /h/m/, *.json", other.as_str()]);
        // Two kinds in one directory are counted separately.
        let files: Vec<(&str, PathBuf)> = many("/h/m", &["a", "b", "c"])
            .into_iter()
            .map(|p| ("Create", p))
            .chain(
                many("/h/m", &["d", "e", "f"])
                    .into_iter()
                    .map(|p| ("Edit", p)),
            )
            .collect();
        assert!(collapse(files.iter().map(|(k, p)| (*k, p.as_path())), None).is_empty());
    }

    #[test]
    fn the_pattern_does_not_count_a_shared_stretch_twice() {
        let paths = many("/d", &["aa", "aaa", "aaaa", "aaaaa", "aaaaaa", "aaaaaaa"]);
        assert_eq!(summarize(&paths, None), ["6 files under /d/, aa*"]);
        let paths = many("/d", &["1", "2", "3", "4", "5", "6"]);
        assert_eq!(summarize(&paths, None), ["6 files under /d/, *"]);
    }
}
