use std::path::{Path, PathBuf};

/// Read-only access to the machine for `Harness::detect`. The executor implements
/// it for real; tests use a fake. Detection may look, never change.
pub trait Probe {
    /// Resolve a program on PATH the way the launcher will (Windows PATHEXT shims,
    /// `.cmd` before bare names, skipping kenari's own shims).
    fn which(&self, name: &str) -> Option<PathBuf>;
    /// Run `<binary> <args>` with a 5 s timeout and no stdin; stdout+stderr, or None.
    fn output(&self, binary: &Path, args: &[&str]) -> Option<String>;
    fn exists(&self, path: &Path) -> bool;
    /// Small text files only (config files). None when missing or unreadable.
    fn read_to_string(&self, path: &Path) -> Option<String>;
    fn home(&self) -> &Path;
    fn env(&self, name: &str) -> Option<String>;
    fn os(&self) -> kenari_core::paths::Os;
}
