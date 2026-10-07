//! `kenari update [--check]`: ported from `src/update.js` of the Node CLI.
//!
//! kenari ships through four doors (npm, Homebrew, the cargo-dist installers, and
//! source builds), and only the owner of the install may replace the binary. So the
//! command works out which door this copy came through and hands the update to that
//! tool, or says how to update when kenari must not (a source build, a `cargo install`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Error, Result};
use semver::Version;

use crate::ctx::{say, Ctx};

const RELEASES_URL: &str = "https://api.github.com/repos/kenarihq/kenari/releases/latest";
/// Overrides [`RELEASES_URL`]. Exists so tests can serve the release list locally.
const RELEASES_URL_ENV: &str = "KENARI_UPDATE_URL";
const TIMEOUT: Duration = Duration::from_secs(5);

const INSTALLER_SH: &str = "curl --proto '=https' --tlsv1.2 -LsSf \
https://github.com/kenarihq/kenari/releases/latest/download/kenari-installer.sh | sh";

/// How this copy of kenari got onto the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `npm i -g @kenarihq/kenari`.
    Npm,
    /// `brew install kenarihq/tap/kenari`.
    Homebrew,
    /// The cargo-dist shell or PowerShell installer, which leaves a receipt.
    Installer,
    /// A source build, `cargo install`, or anything else kenari must not overwrite.
    Unmanaged,
}

impl Method {
    fn label(self) -> &'static str {
        match self {
            Method::Npm => "npm",
            Method::Homebrew => "Homebrew",
            Method::Installer => "the kenari installer",
            Method::Unmanaged => "a source build or cargo install",
        }
    }
}

/// Decide from where the running binary lives. Pure so it can be tested with paths.
pub fn detect_method(exe: &Path, receipt_exists: bool) -> Method {
    let text = exe.to_string_lossy().replace('\\', "/");
    if text.contains("/node_modules/@kenarihq/kenari") {
        return Method::Npm;
    }
    let in_cellar = text.split('/').any(|part| part == "Cellar");
    let brew_prefix = ["/opt/homebrew/", "/home/linuxbrew/.linuxbrew/"]
        .iter()
        .any(|prefix| text.starts_with(prefix));
    if in_cellar || brew_prefix {
        return Method::Homebrew;
    }
    // A build directory is a git checkout, whatever else is lying around.
    let parts: Vec<&str> = text.split('/').collect();
    let in_target = parts
        .windows(2)
        .any(|w| w[0] == "target" && (w[1] == "debug" || w[1] == "release"))
        || parts
            .windows(3)
            .any(|w| w[0] == "target" && w[2] == "release");
    if in_target {
        return Method::Unmanaged;
    }
    if receipt_exists {
        Method::Installer
    } else {
        Method::Unmanaged
    }
}

/// Where the installer records itself: `<config>/kenari/kenari-receipt.json`, with the
/// config dir being `%LOCALAPPDATA%` on Windows and `$XDG_CONFIG_HOME` or `~/.config`
/// elsewhere. This is cargo-dist's layout, not kenari's own config dir.
fn receipt_path() -> Option<PathBuf> {
    let env = RealEnv;
    let base = if cfg!(windows) {
        env.var("LOCALAPPDATA").filter(|v| !v.is_empty())?.into()
    } else {
        match env
            .var("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty() && Path::new(v).is_absolute())
        {
            Some(dir) => PathBuf::from(dir),
            None => env.home_dir()?.join(".config"),
        }
    };
    Some(base.join("kenari").join("kenari-receipt.json"))
}

/// The newest published version, from the GitHub releases API (or the test override).
fn latest_version() -> Result<Version> {
    let url = std::env::var(RELEASES_URL_ENV)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| RELEASES_URL.to_string());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .user_agent(kenari_core::gateway::user_agent())
        .build()
        .into();
    let mut response = agent
        .get(&url)
        .header("accept", "application/vnd.github+json")
        .call()
        .map_err(|e| Error::msg(format!("cannot reach the release list at {url}: {e}")))?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(Error::msg(format!(
            "no release has been published yet (HTTP 404 from {url})"
        )));
    }
    if status != 200 {
        return Err(Error::msg(format!(
            "cannot read the release list (HTTP {status} from {url})"
        )));
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::msg(format!("cannot read the release list: {e}")))?;
    parse_latest(&body)
}

fn parse_latest(body: &str) -> Result<Version> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|_| Error::msg("the release list is not valid JSON"))?;
    let tag = json
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or_else(|| Error::msg("the release list names no version"))?;
    Version::parse(tag.trim_start_matches('v'))
        .map_err(|_| Error::msg(format!("the latest release tag `{tag}` is not a version")))
}

pub fn update(_ctx: &Ctx, check_only: bool) -> Result<i32> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| Error::msg(format!("cannot locate the running kenari: {e}")))?;
    let method = detect_method(&exe, receipt_path().is_some_and(|p| p.is_file()));

    // A binary we must not touch fails before any network call, as the Node CLI did.
    if method == Method::Unmanaged && !check_only {
        return Err(Error::msg(unmanaged_help(&exe)));
    }

    let current = Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is semver");
    let latest = latest_version()?;
    say!("current  {current}");
    say!("latest   {latest}");
    say!("install  {}", method.label());
    if latest <= current {
        say!("ok: already up to date");
        return Ok(0);
    }
    if check_only {
        say!("update available");
        if method == Method::Unmanaged {
            say!("{}", unmanaged_help(&exe));
        }
        return Ok(0);
    }

    match method {
        Method::Npm => delegate(npm_bin(), &["i", "-g", "@kenarihq/kenari@latest"])?,
        Method::Homebrew => delegate("brew", &["upgrade", "kenari"])?,
        Method::Installer => run_installer_updater(&exe)?,
        Method::Unmanaged => unreachable!("refused above"),
    }
    say!("ok: updated to {latest}");
    Ok(0)
}

fn unmanaged_help(exe: &Path) -> String {
    format!(
        "this kenari ({}) was not installed by an installer kenari can update, so it will not \
         replace it. To update, rebuild from source (git pull, then cargo install --path \
         crates/kenari --locked --force), or install a release:\n  {INSTALLER_SH}",
        exe.display()
    )
}

fn npm_bin() -> &'static str {
    if cfg!(windows) {
        "npm.cmd"
    } else {
        "npm"
    }
}

fn delegate(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| Error::msg(format!("cannot run `{program}`: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "`{program} {}` failed ({status})",
            args.join(" ")
        )))
    }
}

/// cargo-dist installs `kenari-update` (built from axoupdater) next to the binary and
/// records the receipt it reads. Running it is the supported way to update.
fn run_installer_updater(exe: &Path) -> Result<()> {
    let name = if cfg!(windows) {
        "kenari-update.exe"
    } else {
        "kenari-update"
    };
    let updater = exe
        .parent()
        .map(|dir| dir.join(name))
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            Error::msg(format!(
                "the installer's updater ({name}) is missing next to kenari. Reinstall with:\n  {INSTALLER_SH}"
            ))
        })?;
    delegate(&updater.to_string_lossy(), &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(path: &str, receipt: bool) -> Method {
        detect_method(Path::new(path), receipt)
    }

    #[test]
    fn install_methods_are_told_apart_by_path() {
        assert_eq!(
            method(
                "/usr/local/lib/node_modules/@kenarihq/kenari/node_modules/.bin/kenari",
                false
            ),
            Method::Npm
        );
        assert_eq!(
            method(
                "C:\\Users\\me\\AppData\\Roaming\\npm\\node_modules\\@kenarihq\\kenari\\bin\\kenari.exe",
                false
            ),
            Method::Npm
        );
        assert_eq!(
            method("/opt/homebrew/Cellar/kenari/1.0.0/bin/kenari", false),
            Method::Homebrew
        );
        assert_eq!(
            method("/usr/local/Cellar/kenari/1.0.0/bin/kenari", false),
            Method::Homebrew
        );
        assert_eq!(
            method("/home/linuxbrew/.linuxbrew/bin/kenari", false),
            Method::Homebrew
        );
        assert_eq!(method("/home/u/.cargo/bin/kenari", true), Method::Installer);
        assert_eq!(
            method("/home/u/.cargo/bin/kenari", false),
            Method::Unmanaged
        );
    }

    #[test]
    fn a_build_directory_is_never_updated_even_with_a_receipt() {
        assert_eq!(
            method("/home/u/src/kenari/target/debug/kenari", true),
            Method::Unmanaged
        );
        assert_eq!(
            method("/home/u/src/kenari/target/release/kenari", true),
            Method::Unmanaged
        );
        assert_eq!(
            method(
                "/home/u/src/kenari/target/x86_64-unknown-linux-musl/release/kenari",
                true
            ),
            Method::Unmanaged
        );
    }

    #[test]
    fn the_latest_tag_may_carry_a_v_prefix() {
        assert_eq!(
            parse_latest(r#"{"tag_name":"v1.2.3"}"#).unwrap(),
            Version::new(1, 2, 3)
        );
        assert_eq!(
            parse_latest(r#"{"tag_name":"0.4.0"}"#).unwrap(),
            Version::new(0, 4, 0)
        );
        assert!(parse_latest(r#"{"tag_name":"nightly"}"#).is_err());
        assert!(parse_latest("{}").is_err());
        assert!(parse_latest("nope").is_err());
    }
}
