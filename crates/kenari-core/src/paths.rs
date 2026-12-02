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

use crate::{Error, Result};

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

/// Whether `path` is absolute for a program running on `os`. Decided by the text and the OS the
/// paths are for, not by the host that resolves them (`Path::is_absolute` follows the host,
/// where `/xdg/config` is not absolute on Windows): on Windows a drive letter with a separator
/// or a UNC path, elsewhere a leading slash.
pub fn is_absolute_for(os: Os, path: &str) -> bool {
    match os {
        Os::Windows => {
            let b = path.as_bytes();
            let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':';
            (drive && matches!(b[2], b'\\' | b'/'))
                || path.starts_with("\\\\")
                || path.starts_with("//")
        }
        Os::Linux | Os::MacOs => path.starts_with('/'),
    }
}

/// The real process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealEnv;

impl EnvSource for RealEnv {
    fn var(&self, name: &str) -> Option<String> {
        // A non-UTF-8 value cannot name a directory we could print back to the user, so
        // it counts as unset rather than being lossily converted.
        std::env::var(name).ok()
    }

    fn home_dir(&self) -> Option<PathBuf> {
        // `dirs` reads `$HOME` on Unix but asks Windows for the profile folder and ignores
        // the environment. `USERPROFILE` is that folder in every normal session; honouring it
        // gives Windows the override `HOME` gives the others, which is what a test (or a
        // person running kenari against another profile) needs.
        #[cfg(windows)]
        if let Some(profile) = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Some(profile);
        }
        dirs::home_dir()
    }

    fn os(&self) -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }
}

const APP: &str = "kenari";

impl Paths {
    /// Resolve every directory from `env`. Empty variables count as unset, as do
    /// relative XDG values (the XDG spec says to ignore them).
    pub fn resolve(env: &dyn EnvSource) -> Result<Paths> {
        let set = |name: &str| env.var(name).filter(|v| !v.is_empty());
        let home = env.home_dir().filter(|h| !h.as_os_str().is_empty());

        if let Some(root) = set("KENARI_HOME") {
            let root = PathBuf::from(root);
            return Ok(Paths {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
                runtime: root.join("run"),
                legacy_home: root,
            });
        }

        let need_home = || {
            home.clone().ok_or_else(|| {
                Error::msg(
                    "cannot find your home directory. Set HOME, or set KENARI_HOME=<dir> to choose where kenari keeps its files.",
                )
            })
        };
        let legacy_home = need_home()?.join(".kenari");

        let (config, state, cache, runtime) = match env.os() {
            Os::Linux => {
                let xdg = |name: &str, fallback: &[&str]| -> Result<PathBuf> {
                    match set(name)
                        .filter(|p| is_absolute_for(env.os(), p))
                        .map(PathBuf::from)
                    {
                        Some(dir) => Ok(dir.join(APP)),
                        None => {
                            let mut dir = need_home()?;
                            dir.extend(fallback);
                            Ok(dir.join(APP))
                        }
                    }
                };
                let config = xdg("XDG_CONFIG_HOME", &[".config"])?;
                let state = xdg("XDG_STATE_HOME", &[".local", "state"])?;
                let cache = xdg("XDG_CACHE_HOME", &[".cache"])?;
                // XDG_RUNTIME_DIR is per-login and tmpfs-backed, which is what overlays
                // and shadow homes want. Without it they live under state.
                let runtime = match set("XDG_RUNTIME_DIR")
                    .filter(|p| is_absolute_for(env.os(), p))
                    .map(PathBuf::from)
                {
                    Some(dir) => dir.join(APP),
                    None => state.join("run"),
                };
                (config, state, cache, runtime)
            }
            Os::MacOs => {
                let home = need_home()?;
                let config = home.join("Library").join("Application Support").join(APP);
                let state = config.join("state");
                let cache = home.join("Library").join("Caches").join(APP);
                let runtime = state.join("run");
                (config, state, cache, runtime)
            }
            Os::Windows => {
                // APPDATA and LOCALAPPDATA are always set in a real session; the home
                // fallback is for stripped-down service environments.
                let roaming = match set("APPDATA") {
                    Some(dir) => PathBuf::from(dir),
                    None => need_home()?.join("AppData").join("Roaming"),
                };
                let local = match set("LOCALAPPDATA") {
                    Some(dir) => PathBuf::from(dir),
                    None => need_home()?.join("AppData").join("Local"),
                };
                let config = roaming.join(APP);
                let state = local.join(APP).join("state");
                let cache = local.join(APP).join("cache");
                let runtime = state.join("run");
                (config, state, cache, runtime)
            }
        };

        Ok(Paths {
            config,
            state,
            cache,
            runtime,
            legacy_home,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
    pub fn credentials_file(&self) -> PathBuf {
        self.config.join("credentials")
    }
    /// Where the per-tool child keys live when the OS keychain is not used (mode 0600).
    pub fn child_keys_file(&self) -> PathBuf {
        self.config.join("child-keys.json")
    }
    /// The directory of the shims `kenari shim install` writes, `<legacy home>/bin`
    /// (`~/.kenari/bin`, or `$KENARI_HOME/bin`). The launcher never resolves a harness
    /// there, so a shim cannot find itself.
    pub fn shim_dir(&self) -> PathBuf {
        self.legacy_home.join("bin")
    }
    pub fn catalog_cache(&self) -> PathBuf {
        self.cache.join("catalog.json")
    }
    /// The tool list `kenari tools` and `kenari tool` last read from `GET /v1/tools`, kept
    /// for 5 minutes.
    pub fn tools_cache(&self) -> PathBuf {
        self.cache.join("tools.json")
    }
    /// What `kenari status --line` and the launch warning last read from the account
    /// endpoints, kept for 60 seconds.
    pub fn status_line_cache(&self) -> PathBuf {
        self.cache.join("status-line.json")
    }
    pub fn manifest_file(&self) -> PathBuf {
        self.state.join("manifest.json")
    }
    pub fn backups_dir(&self) -> PathBuf {
        self.state.join("backups")
    }
    /// Where kenari keeps the lock files that serialise a write to a file of the user's
    /// (R75). One lock file per real file, named by a hash of its canonical path.
    pub fn locks_dir(&self) -> PathBuf {
        self.state.join("locks")
    }
}

/// A fake environment for tests in this crate and its dependents.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::collections::BTreeMap;

    pub struct FakeEnv {
        pub vars: BTreeMap<String, String>,
        pub home: Option<PathBuf>,
        pub os: Os,
    }

    impl FakeEnv {
        pub fn new(os: Os, home: &str) -> FakeEnv {
            FakeEnv {
                vars: BTreeMap::new(),
                home: Some(PathBuf::from(home)),
                os,
            }
        }
        pub fn with(mut self, name: &str, value: &str) -> FakeEnv {
            self.vars.insert(name.into(), value.into());
            self
        }
    }

    impl EnvSource for FakeEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }
        fn home_dir(&self) -> Option<PathBuf> {
            self.home.clone()
        }
        fn os(&self) -> Os {
            self.os
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeEnv;
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn linux_without_xdg_uses_dotdirs_under_home() {
        let paths = Paths::resolve(&FakeEnv::new(Os::Linux, "/home/ana")).unwrap();
        assert_eq!(paths.config, p("/home/ana/.config/kenari"));
        assert_eq!(paths.state, p("/home/ana/.local/state/kenari"));
        assert_eq!(paths.cache, p("/home/ana/.cache/kenari"));
        assert_eq!(paths.runtime, p("/home/ana/.local/state/kenari/run"));
        assert_eq!(paths.legacy_home, p("/home/ana/.kenari"));
    }

    #[test]
    fn linux_xdg_variables_win_each_on_their_own() {
        let env = FakeEnv::new(Os::Linux, "/home/ana")
            .with("XDG_CONFIG_HOME", "/xdg/config")
            .with("XDG_STATE_HOME", "/xdg/state")
            .with("XDG_CACHE_HOME", "/xdg/cache")
            .with("XDG_RUNTIME_DIR", "/run/user/1000");
        let paths = Paths::resolve(&env).unwrap();
        assert_eq!(paths.config, p("/xdg/config/kenari"));
        assert_eq!(paths.state, p("/xdg/state/kenari"));
        assert_eq!(paths.cache, p("/xdg/cache/kenari"));
        assert_eq!(paths.runtime, p("/run/user/1000/kenari"));
        // The legacy home never follows XDG.
        assert_eq!(paths.legacy_home, p("/home/ana/.kenari"));

        let only_cache = FakeEnv::new(Os::Linux, "/home/ana").with("XDG_CACHE_HOME", "/c");
        let paths = Paths::resolve(&only_cache).unwrap();
        assert_eq!(paths.cache, p("/c/kenari"));
        assert_eq!(paths.config, p("/home/ana/.config/kenari"));
    }

    #[test]
    fn runtime_falls_back_to_state_run_when_the_state_dir_moved() {
        let env = FakeEnv::new(Os::Linux, "/home/ana").with("XDG_STATE_HOME", "/xdg/state");
        assert_eq!(
            Paths::resolve(&env).unwrap().runtime,
            p("/xdg/state/kenari/run")
        );
    }

    #[test]
    fn empty_and_relative_xdg_values_count_as_unset() {
        // `XDG_CONFIG_HOME=` is common in wrapper scripts, and the spec says relative
        // values are invalid and must be ignored.
        let env = FakeEnv::new(Os::Linux, "/home/ana")
            .with("XDG_CONFIG_HOME", "")
            .with("XDG_STATE_HOME", "state")
            .with("XDG_CACHE_HOME", "")
            .with("XDG_RUNTIME_DIR", "");
        let paths = Paths::resolve(&env).unwrap();
        assert_eq!(paths.config, p("/home/ana/.config/kenari"));
        assert_eq!(paths.state, p("/home/ana/.local/state/kenari"));
        assert_eq!(paths.cache, p("/home/ana/.cache/kenari"));
        assert_eq!(paths.runtime, p("/home/ana/.local/state/kenari/run"));
    }

    #[test]
    fn macos_ignores_xdg_and_uses_library() {
        let env = FakeEnv::new(Os::MacOs, "/Users/ana").with("XDG_CONFIG_HOME", "/ignored");
        let paths = Paths::resolve(&env).unwrap();
        assert_eq!(
            paths.config,
            p("/Users/ana/Library/Application Support/kenari")
        );
        assert_eq!(
            paths.state,
            p("/Users/ana/Library/Application Support/kenari/state")
        );
        assert_eq!(paths.cache, p("/Users/ana/Library/Caches/kenari"));
        assert_eq!(
            paths.runtime,
            p("/Users/ana/Library/Application Support/kenari/state/run")
        );
        assert_eq!(paths.legacy_home, p("/Users/ana/.kenari"));
    }

    #[test]
    fn windows_uses_appdata_and_localappdata() {
        let env = FakeEnv::new(Os::Windows, "C:\\Users\\ana")
            .with("APPDATA", "C:\\Users\\ana\\AppData\\Roaming")
            .with("LOCALAPPDATA", "C:\\Users\\ana\\AppData\\Local");
        let paths = Paths::resolve(&env).unwrap();
        let roaming = p("C:\\Users\\ana\\AppData\\Roaming");
        let local = p("C:\\Users\\ana\\AppData\\Local");
        assert_eq!(paths.config, roaming.join("kenari"));
        assert_eq!(paths.state, local.join("kenari").join("state"));
        assert_eq!(paths.cache, local.join("kenari").join("cache"));
        assert_eq!(
            paths.runtime,
            local.join("kenari").join("state").join("run")
        );
        assert_eq!(paths.legacy_home, p("C:\\Users\\ana").join(".kenari"));
    }

    #[test]
    fn windows_without_appdata_derives_it_from_home() {
        let env = FakeEnv::new(Os::Windows, "C:\\Users\\ana").with("APPDATA", "");
        let paths = Paths::resolve(&env).unwrap();
        let home = p("C:\\Users\\ana");
        assert_eq!(
            paths.config,
            home.join("AppData").join("Roaming").join("kenari")
        );
        assert_eq!(
            paths.cache,
            home.join("AppData")
                .join("Local")
                .join("kenari")
                .join("cache")
        );
    }

    #[test]
    fn kenari_home_overrides_all_four_on_every_os() {
        for os in [Os::Linux, Os::MacOs, Os::Windows] {
            let env = FakeEnv::new(os, "/home/ana")
                .with("KENARI_HOME", "/x")
                .with("XDG_CONFIG_HOME", "/ignored");
            let paths = Paths::resolve(&env).unwrap();
            assert_eq!(paths.config, p("/x/config"));
            assert_eq!(paths.state, p("/x/state"));
            assert_eq!(paths.cache, p("/x/cache"));
            assert_eq!(paths.runtime, p("/x/run"));
            // The v2 CLI kept its files directly in KENARI_HOME.
            assert_eq!(paths.legacy_home, p("/x"));
        }
    }

    #[test]
    fn kenari_home_needs_no_home_directory() {
        let mut env = FakeEnv::new(Os::Linux, "/unused").with("KENARI_HOME", "/x");
        env.home = None;
        assert!(Paths::resolve(&env).is_ok());
    }

    #[test]
    fn empty_kenari_home_counts_as_unset() {
        let env = FakeEnv::new(Os::Linux, "/home/ana").with("KENARI_HOME", "");
        assert_eq!(
            Paths::resolve(&env).unwrap().config,
            p("/home/ana/.config/kenari")
        );
    }

    #[test]
    fn no_home_and_no_override_says_how_to_fix_it() {
        for os in [Os::Linux, Os::MacOs, Os::Windows] {
            let mut env = FakeEnv::new(os, "/unused");
            env.home = None;
            let err = Paths::resolve(&env).unwrap_err().to_string();
            assert!(err.contains("KENARI_HOME"), "{err}");
        }
        let mut env = FakeEnv::new(Os::Linux, "/unused");
        env.home = Some(PathBuf::new());
        assert!(Paths::resolve(&env).is_err(), "an empty home is no home");
    }

    #[test]
    fn well_known_files_live_in_their_directories() {
        let paths =
            Paths::resolve(&FakeEnv::new(Os::Linux, "/h").with("KENARI_HOME", "/x")).unwrap();
        assert_eq!(paths.config_file(), p("/x/config/config.toml"));
        assert_eq!(paths.credentials_file(), p("/x/config/credentials"));
        assert_eq!(paths.catalog_cache(), p("/x/cache/catalog.json"));
        assert_eq!(paths.manifest_file(), p("/x/state/manifest.json"));
        assert_eq!(paths.backups_dir(), p("/x/state/backups"));
        assert_eq!(paths.locks_dir(), p("/x/state/locks"));
    }

    #[test]
    fn real_env_reports_this_build_target() {
        let env = RealEnv;
        let expected = if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        };
        assert_eq!(env.os(), expected);
        assert_eq!(env.var("KENARI_TEST_SURELY_UNSET_VARIABLE"), None);
    }
}
