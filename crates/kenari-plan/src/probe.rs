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
}
