//! `kenari update [--check]`: ported from `src/update.js` of the Node CLI.
//!
//! kenari ships through four doors (npm, Homebrew, the cargo-dist installers, and
//! source builds), and only the owner of the install may replace the binary. So the
//! command works out which door this copy came through and hands the update to that
//! tool, or says how to update when kenari must not (a source build, a `cargo install`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Error, Result};
use semver::Version;

use crate::cmd::harnesses::real_probe;
use crate::ctx::{say, Ctx};
use crate::i18n::t;

/// The release list, not `/releases/latest`: that endpoint skips prereleases, so a beta
/// saw no release at all.
const RELEASES_URL: &str = "https://api.github.com/repos/kenarihq/kenari-cli/releases?per_page=100";
/// Overrides [`RELEASES_URL`]. Exists so tests can serve the release list locally.
const RELEASES_URL_ENV: &str = "KENARI_UPDATE_URL";
const TIMEOUT: Duration = Duration::from_secs(5);

/// kenari.id pins the current release, where GitHub's `releases/latest` skips prereleases.
const INSTALLER: &str = if cfg!(windows) {
    "powershell -ExecutionPolicy Bypass -c \"irm https://kenari.id/install.ps1 | iex\""
} else {
    "curl --proto '=https' --tlsv1.2 -LsSf https://kenari.id/install.sh | sh"
};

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
    fn label(self) -> String {
        match self {
            Method::Npm => "npm".to_string(),
            Method::Homebrew => "Homebrew".to_string(),
            Method::Installer => t!("update.method.installer"),
            Method::Unmanaged => t!("update.method.unmanaged"),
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
/// Prereleases count only when `prereleases` is set.
fn latest_version(prereleases: bool) -> Result<Version> {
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
        .map_err(|e| Error::msg(t!("update.cannot_reach", url = url, why = e)))?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(Error::msg(t!("update.no_release", url = url)));
    }
    if status != 200 {
        return Err(Error::msg(t!(
            "update.bad_status",
            status = status,
            url = url
        )));
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::msg(t!("update.cannot_read", why = e)))?;
    parse_latest(&body, prereleases)
}

/// The highest version in a GitHub release list. Drafts never count, and neither do
/// prereleases unless `prereleases` is set: GitHub's flag and the version's own
/// pre-release part are both checked, so a release published without the flag still
/// stays away from stable installs. A tag that is not a version is skipped. One page of
/// 100 is enough: GitHub lists the newest first, and the highest version is among them.
fn parse_latest(body: &str, prereleases: bool) -> Result<Version> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|_| Error::msg(t!("update.not_json")))?;
    json.as_array()
        .into_iter()
        .flatten()
        .filter(|release| release.get("draft").and_then(|d| d.as_bool()) != Some(true))
        .filter(|release| {
            prereleases || release.get("prerelease").and_then(|p| p.as_bool()) != Some(true)
        })
        .filter_map(|release| release.get("tag_name")?.as_str())
        .filter_map(|tag| Version::parse(tag.trim_start_matches('v')).ok())
        .filter(|version| prereleases || version.pre.is_empty())
        .max()
        .ok_or_else(|| Error::msg(t!("update.no_version")))
}

pub fn update(ctx: &Ctx, check_only: bool) -> Result<i32> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| Error::msg(t!("update.cannot_locate", why = e)))?;
    let method = detect_method(&exe, receipt_path().is_some_and(|p| p.is_file()));

    // A binary we must not touch fails before any network call, as the Node CLI did.
    if method == Method::Unmanaged && !check_only {
        return Err(Error::msg(unmanaged_help(&exe)));
    }

    let current = Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is semver");
    // A beta follows the betas, and the stable release after them. A stable install
    // never moves to a prerelease.
    let prereleases = !current.pre.is_empty();
    let latest = latest_version(prereleases)?;
    say!("{:<9}{current}", t!("update.label.current"));
    say!("{:<9}{latest}", t!("update.label.latest"));
    say!("{:<9}{}", t!("update.label.install"), method.label());
    if latest <= current {
        ctx.out.ok(&t!("update.up_to_date"));
        return Ok(0);
    }
    if check_only {
        say!("{}", t!("update.available"));
        if method == Method::Unmanaged {
            say!("{}", unmanaged_help(&exe));
        }
        return Ok(0);
    }

    match method {
        Method::Npm => delegate(ctx, npm_bin(), &["i", "-g", "@kenarihq/kenari@latest"])?,
        Method::Homebrew => delegate(ctx, "brew", &["upgrade", "kenari"])?,
        Method::Installer => run_installer_updater(ctx, &exe, prereleases)?,
        Method::Unmanaged => unreachable!("refused above"),
    }
    ctx.out.ok(&t!("update.updated", latest = latest));
    Ok(0)
}

fn unmanaged_help(exe: &Path) -> String {
    t!(
        "update.unmanaged_help",
        exe = exe.display(),
        installer = INSTALLER
    )
}

fn npm_bin() -> &'static str {
    if cfg!(windows) {
        "npm.cmd"
    } else {
        "npm"
    }
}

fn delegate(ctx: &Ctx, program: &str, args: &[&str]) -> Result<()> {
    let key = ctx.key().ok().flatten();
    let probe = real_probe(ctx, key.as_ref().map(|(key, _)| key));
    let status = probe
        .command(program)
        .args(args)
        .status()
        .map_err(|e| Error::msg(t!("update.cannot_run", program = program, why = e)))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::msg(t!(
            "update.failed",
            command = format!("{program} {}", args.join(" ")),
            status = status
        )))
    }
}

/// cargo-dist installs `kenari-update` (built from axoupdater) next to the binary and
/// records the receipt it reads. Running it is the supported way to update. Without
/// `--prerelease` it looks for the latest stable release only, so a beta passes it to
/// install the same version the check above printed.
fn run_installer_updater(ctx: &Ctx, exe: &Path, prereleases: bool) -> Result<()> {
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
            Error::msg(t!(
                "update.updater_missing",
                name = name,
                installer = INSTALLER
            ))
        })?;
    let args: &[&str] = if prereleases { &["--prerelease"] } else { &[] };
    delegate(ctx, &updater.to_string_lossy(), args)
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

    fn latest(body: &str, prereleases: bool) -> Option<Version> {
        parse_latest(body, prereleases).ok()
    }

    #[test]
    fn the_latest_tag_may_carry_a_v_prefix() {
        assert_eq!(
            latest(r#"[{"tag_name":"v1.2.3"}]"#, false),
            Some(Version::new(1, 2, 3))
        );
        assert_eq!(
            latest(r#"[{"tag_name":"0.4.0"}]"#, false),
            Some(Version::new(0, 4, 0))
        );
    }

    #[test]
    fn the_highest_version_wins_whatever_the_order() {
        let body = r#"[
            {"tag_name":"v1.0.0-beta.2","prerelease":true},
            {"tag_name":"v1.0.0-beta.3","prerelease":true},
            {"tag_name":"v0.9.0"}
        ]"#;
        assert_eq!(
            latest(body, true),
            Some(Version::parse("1.0.0-beta.3").unwrap())
        );
    }

    #[test]
    fn a_stable_install_never_sees_a_prerelease() {
        // By GitHub's flag, and by the version itself when the flag was left off.
        let body = r#"[
            {"tag_name":"v1.1.0-beta.1","prerelease":true},
            {"tag_name":"v2.0.0-rc.1","prerelease":false},
            {"tag_name":"v1.0.1"}
        ]"#;
        assert_eq!(latest(body, false), Some(Version::new(1, 0, 1)));
    }

    #[test]
    fn a_beta_moves_on_to_the_stable_release() {
        let body = r#"[
            {"tag_name":"v1.0.0","prerelease":false},
            {"tag_name":"v1.0.0-beta.3","prerelease":true}
        ]"#;
        assert_eq!(latest(body, true), Some(Version::new(1, 0, 0)));
    }

    #[test]
    fn only_prereleases_are_no_release_for_a_stable_install() {
        // The 1.0.0 betas on GitHub today: what `/releases/latest` answered with a 404.
        let body = r#"[
            {"tag_name":"v1.0.0-beta.2","prerelease":true},
            {"tag_name":"v1.0.0-beta.1","prerelease":true}
        ]"#;
        assert_eq!(latest(body, false), None);
        assert_eq!(
            latest(body, true),
            Some(Version::parse("1.0.0-beta.2").unwrap())
        );
    }

    #[test]
    fn drafts_and_tags_that_are_not_versions_are_skipped() {
        let body = r#"[
            {"tag_name":"v9.0.0","draft":true},
            {"tag_name":"nightly"},
            {"name":"no tag"},
            {"tag_name":"v1.2.3"}
        ]"#;
        assert_eq!(latest(body, true), Some(Version::new(1, 2, 3)));
    }

    #[test]
    fn a_list_with_no_version_is_an_error() {
        assert!(parse_latest("[]", true).is_err());
        assert!(parse_latest(r#"[{"tag_name":"nightly"}]"#, true).is_err());
        assert!(parse_latest(r#"{"tag_name":"v1.2.3"}"#, true).is_err());
        assert!(parse_latest("nope", true).is_err());
    }
}
