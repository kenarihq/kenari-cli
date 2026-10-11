//! The test helpers of a persistent target (docs/m4-platform.md). Behind the `targetkit`
//! feature: a target module's tests turn it on as a dev-dependency, nothing that ships does.
//!
//! A [`Canary`] is a throwaway HOME (optionally a copy of a fixture tree) with kenari's own
//! directories beside it, never inside. Drive a plan through the real executor with
//! [`install`], [`sync`] and [`remove`], or run the whole contract of the milestone with
//! [`assert_roundtrip`]: `setup` then `remove` restores every file of HOME byte for byte,
//! `sync` of an unchanged plan changes nothing, and the key is in no file but the copies the
//! plan declared.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_core::paths::Paths;
use kenari_plan::InstallPlan;

use crate::install::{self, InstallOpts, Report};
use crate::manifest::Manifest;

/// One entry of a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    File { bytes: Vec<u8>, mode: u32 },
    Dir { mode: u32 },
    Link { target: PathBuf },
}

/// Every entry under a directory, by path relative to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot(pub BTreeMap<PathBuf, Entry>);

impl Snapshot {
    /// Read `root` recursively. Links are recorded, not followed.
    pub fn of(root: &Path) -> Snapshot {
        let mut map = BTreeMap::new();
        walk(root, root, &mut map);
        Snapshot(map)
    }

    /// What differs from `other`, one line each: added, removed, changed content or mode.
    pub fn diff(&self, other: &Snapshot) -> Vec<String> {
        let mut out = Vec::new();
        for (path, entry) in &self.0 {
            match other.0.get(path) {
                None => out.push(format!("removed: {}", slashed(path))),
                Some(now) if now != entry => out.push(format!(
                    "changed: {} ({})",
                    slashed(path),
                    describe_change(entry, now)
                )),
                Some(_) => {}
            }
        }
        for path in other.0.keys() {
            if !self.0.contains_key(path) {
                out.push(format!("added: {}", slashed(path)));
            }
        }
        out
    }
}

/// A path in a difference line, written with `/` on every system so the lines read, and are
/// compared, the same wherever the tests run.
fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn describe_change(before: &Entry, now: &Entry) -> String {
    match (before, now) {
        (Entry::File { bytes: a, mode: ma }, Entry::File { bytes: b, mode: mb }) => {
            let mut parts = Vec::new();
            if a != b {
                parts.push(format!("{} bytes became {}", a.len(), b.len()));
            }
            if ma != mb {
                parts.push(format!("mode {ma:o} became {mb:o}"));
            }
            parts.join(", ")
        }
        _ => "a different kind of entry".to_string(),
    }
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Entry>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for item in read.flatten() {
        let path = item.path();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let mode = mode_of(&meta);
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&path).unwrap_or_default();
            out.insert(rel, Entry::Link { target });
        } else if meta.is_dir() {
            out.insert(rel, Entry::Dir { mode });
            walk(root, &path, out);
        } else {
            let bytes = std::fs::read(&path).unwrap_or_default();
            out.insert(rel, Entry::File { bytes, mode });
        }
    }
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_meta: &std::fs::Metadata) -> u32 {
    0
}

/// A throwaway HOME and kenari's directories beside it.
pub struct Canary {
    _root: tempfile::TempDir,
    /// `$HOME` of the app being set up.
    pub home: PathBuf,
    /// kenari's config, state, cache and runtime, outside `home`.
    pub paths: Paths,
}

impl Canary {
    /// An empty HOME.
    pub fn empty() -> Canary {
        Canary::build(None)
    }

    /// A HOME that starts as a copy of `fixture_home` (the `home/` directory of a canary
    /// fixture, see docs/m4-platform.md): files, directories, modes and links.
    pub fn from_fixture(fixture_home: &Path) -> Canary {
        Canary::build(Some(fixture_home))
    }

    fn build(fixture: Option<&Path>) -> Canary {
        let root = tempfile::Builder::new()
            .prefix("kenari-canary-")
            .tempdir()
            .expect("a temporary directory");
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).expect("a HOME");
        if let Some(fixture) = fixture {
            copy_tree(fixture, &home);
        }
        let kenari = root.path().join("kenari");
        let paths = Paths {
            config: kenari.join("config"),
            state: kenari.join("state"),
            cache: kenari.join("cache"),
            runtime: kenari.join("run"),
            legacy_home: kenari.clone(),
        };
        Canary {
            _root: root,
            home,
            paths,
        }
    }

    /// A path under HOME.
    pub fn at(&self, rel: &str) -> PathBuf {
        self.home.join(rel)
    }

    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.at(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(&path, text).expect("a file");
        path
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.at(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot::of(&self.home)
    }

    pub fn manifest(&self) -> Manifest {
        Manifest::read(&self.paths).expect("a readable manifest")
    }

    /// Every file under HOME or kenari's directories that holds `needle`, as a path.
    pub fn files_holding(&self, needle: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for root in [&self.home, self.paths.legacy_home.as_path()] {
            collect_holding(root, needle.as_bytes(), &mut found);
        }
        found.sort();
        found.dedup();
        found
    }
}

fn collect_holding(dir: &Path, needle: &[u8], found: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for item in read.flatten() {
        let path = item.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect_holding(&path, needle, found);
        } else if meta.is_file() {
            let bytes = std::fs::read(&path).unwrap_or_default();
            if !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle) {
                found.push(path);
            }
        }
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for item in std::fs::read_dir(from)
        .unwrap_or_else(|e| panic!("fixture {}: {e}", from.display()))
        .flatten()
    {
        let src = item.path();
        let dst = to.join(item.file_name());
        let meta = std::fs::symlink_metadata(&src).expect("fixture metadata");
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&src).expect("a link"), &dst)
                .expect("a link");
        } else if meta.is_dir() {
            std::fs::create_dir_all(&dst).expect("a directory");
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).expect("a copy");
        }
    }
}

/// The options a canary run uses: no browser, a short lock wait, and the person's consent to
/// plain-text copies exactly when the plan declares some.
pub fn opts_for(plan: &InstallPlan) -> InstallOpts {
    InstallOpts {
        allow_literal_key: !plan.secret_copies.is_empty(),
        open_browser: false,
        lock_timeout: Duration::from_secs(2),
        ..InstallOpts::default()
    }
}

/// `setup --persist` of `plan` for `harness`, through the real executor.
pub fn install(c: &Canary, harness: &str, plan: &InstallPlan, key: &str) -> Report {
    install::install(harness, plan, key, &c.paths, &opts_for(plan))
        .unwrap_or_else(|e| panic!("install of {harness} failed: {e}"))
}

/// `sync`: the same, over what is recorded.
pub fn sync(c: &Canary, harness: &str, plan: &InstallPlan, key: &str) -> Report {
    install::sync(harness, plan, key, &c.paths, &opts_for(plan))
        .unwrap_or_else(|e| panic!("sync of {harness} failed: {e}"))
}

/// `remove`, through the real executor.
pub fn remove(c: &Canary, harness: &str) -> Report {
    install::remove(harness, &c.paths, &InstallOpts::default())
        .unwrap_or_else(|e| panic!("remove of {harness} failed: {e}"))
}

/// The files that hold `key` after an install: exactly the copies `plan` declared.
pub fn assert_key_only_in_declared_copies(c: &Canary, plan: &InstallPlan, key: &str) {
    let mut declared: Vec<PathBuf> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    declared.sort();
    let holding = c.files_holding(key);
    let stray: Vec<&PathBuf> = holding.iter().filter(|p| !declared.contains(p)).collect();
    assert!(
        stray.is_empty(),
        "the key is in files the plan did not declare as copies: {stray:?}"
    );
    for copy in &declared {
        assert!(
            holding.contains(copy),
            "{} is declared as a copy of the key and does not hold it",
            copy.display()
        );
    }
}

/// The contract of the milestone, for one plan on one HOME:
///
/// 1. install, then the key is in no file but the copies the plan declares (and a copy is
///    mode 0600);
/// 2. sync of the same plan changes nothing;
/// 3. remove puts every file of HOME back byte for byte (content, mode, links) and leaves
///    the key nowhere, kenari's backups included, and no record of the harness.
///
/// Returns the HOME as it was after the install, for assertions of the target's own.
pub fn assert_roundtrip(c: &Canary, harness: &str, plan: &InstallPlan, key: &str) -> Snapshot {
    let before = c.snapshot();
    install(c, harness, plan, key);
    let installed = c.snapshot();
    assert_key_only_in_declared_copies(c, plan, key);
    #[cfg(unix)]
    for copy in &plan.secret_copies {
        let meta = std::fs::metadata(&copy.path).expect("a copy of the key");
        assert_eq!(
            mode_of(&meta) & 0o077,
            0,
            "{} holds the key and is readable by others",
            copy.path.display()
        );
    }

    let again = sync(c, harness, plan, key);
    assert!(
        !again.changed(),
        "sync of an unchanged plan changed something: {:?}",
        again.changes
    );
    assert_eq!(
        c.snapshot().diff(&installed),
        Vec::<String>::new(),
        "sync of an unchanged plan rewrote files"
    );

    remove(c, harness);
    let after = c.snapshot();
    let diff = before.diff(&after);
    assert!(
        diff.is_empty(),
        "remove did not restore HOME byte for byte:\n  {}",
        diff.join("\n  ")
    );
    let left = c.files_holding(key);
    assert!(left.is_empty(), "the key is still in {left:?} after remove");
    assert!(
        !c.manifest().harnesses.contains_key(harness),
        "{harness} is still recorded after remove"
    );
    installed
}

#[cfg(test)]
mod tests;
