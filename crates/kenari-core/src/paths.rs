//! Where kenari keeps things. DESIGN.md §9.
//!
//! | | Linux | macOS | Windows |
//! |---|---|---|---|
//! | config | `$XDG_CONFIG_HOME/kenari` or `~/.config/kenari` | `~/Library/Application Support/kenari` | `%APPDATA%\kenari` |
//! | state | `$XDG_STATE_HOME/kenari` or `~/.local/state/kenari` | `~/Library/Application Support/kenari/state` | `%LOCALAPPDATA%\kenari\state` |
//! | cache | `$XDG_CACHE_HOME/kenari` or `~/.cache/kenari` | `~/Library/Caches/kenari` | `%LOCALAPPDATA%\kenari\cache` |
//! | runtime | `$XDG_RUNTIME_DIR/kenari` or `<state>/run` | `<state>/run` | `<state>/run` |
//!
//! `KENARI_HOME=/x` overrides all four: `/x/config`, `/x/state`, `/x/cache`, `/x/run`
//! (containers, tests). The v2 Node CLI used `~/.kenari` (or `KENARI_HOME`) with
//! `config.json` and `credentials.json` directly inside: see [`Paths::legacy_home`].

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub runtime: PathBuf,
    /// The v2 CLI's home, used only by migration.
    pub legacy_home: PathBuf,
}

/// The process environment, injected so tests never read the real one.
pub trait EnvSource {
    fn var(&self, name: &str) -> Option<String>;
    fn home_dir(&self) -> Option<PathBuf>;
    fn os(&self) -> Os;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
}

impl Paths {
    pub fn resolve(env: &dyn EnvSource) -> crate::Result<Paths> {
        let _ = env;
        todo!("M1: per the table above; empty env values count as unset")
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
    pub fn credentials_file(&self) -> PathBuf {
        self.config.join("credentials")
    }
    pub fn catalog_cache(&self) -> PathBuf {
        self.cache.join("catalog.json")
    }
    pub fn manifest_file(&self) -> PathBuf {
        self.state.join("manifest.json")
    }
    pub fn backups_dir(&self) -> PathBuf {
        self.state.join("backups")
    }
}
