//! Installing the latest release of a harness into the prefix. Nothing is installed
//! globally: every install has its own HOME, its own caches and its own directory under
//! `<prefix>/inst/<id>`. The methods are the ones the smokes under `docs/smoke` found.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::prefix::Prefix;
use super::proc;
use super::recipe::{Entry, Install};
use super::verdict::Exit;

/// What an install gives the rest of the canary.
#[derive(Debug, Default, Clone)]
pub struct Installed {
    /// Directories to put first on PATH.
    pub bin_dirs: Vec<PathBuf>,
    /// Variables the program needs when it runs (Junie's `JUNIE_DATA`).
    pub env: Vec<(String, String)>,
}

pub struct InstallCx<'a> {
    pub prefix: &'a Prefix,
    /// Directories put first on the PATH of every install command (a test's stub `npm`).
    pub path_first: Vec<PathBuf>,
}

const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    LinuxX64,
    LinuxArm64,
    MacArm64,
    MacX64,
}

impl Platform {
    pub fn from_parts(os: &str, arch: &str) -> Result<Platform, String> {
        match (os, arch) {
            ("linux", "x86_64") => Ok(Platform::LinuxX64),
            ("linux", "aarch64") => Ok(Platform::LinuxArm64),
            ("macos", "aarch64") => Ok(Platform::MacArm64),
            ("macos", "x86_64") => Ok(Platform::MacX64),
            _ => Err(format!("the canary has no install recipes for {os} {arch}")),
        }
    }

    pub fn current() -> Result<Platform, String> {
        Platform::from_parts(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// The asset name of uv's release tarball.
    pub fn uv_triple(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "x86_64-unknown-linux-gnu",
            Platform::LinuxArm64 => "aarch64-unknown-linux-gnu",
            Platform::MacArm64 => "aarch64-apple-darwin",
            Platform::MacX64 => "x86_64-apple-darwin",
        }
    }

    /// The path segment of Factory's download URL.
    pub fn factory_path(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "linux/x64",
            Platform::LinuxArm64 => "linux/arm64",
            Platform::MacArm64 => "darwin/arm64",
            Platform::MacX64 => "darwin/x64",
        }
    }

    /// The asset triple of Goose's release tarball. Linux gets the static (musl) build.
    pub fn goose_triple(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "x86_64-unknown-linux-musl",
            Platform::LinuxArm64 => "aarch64-unknown-linux-musl",
            Platform::MacArm64 => "aarch64-apple-darwin",
            Platform::MacX64 => "x86_64-apple-darwin",
        }
    }

    /// The end of the Node archive name nodejs.org ships for this platform.
    pub fn node_suffix(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "linux-x64.tar.xz",
            Platform::LinuxArm64 => "linux-arm64.tar.xz",
            Platform::MacArm64 => "darwin-arm64.tar.gz",
            Platform::MacX64 => "darwin-x64.tar.gz",
        }
    }
}

/// The `node-v24...` archive and its checksum, from a `SHASUMS256.txt`.
pub fn pick_node_archive(shasums: &str, platform: Platform) -> Option<(String, String)> {
    let tail = format!("-{}", platform.node_suffix());
    shasums.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (sha, name) = (words.next()?, words.next()?);
        (name.starts_with("node-v") && name.ends_with(&tail))
            .then(|| (name.to_owned(), sha.to_owned()))
    })
}

/// `tag_name` of a GitHub "latest release" reply.
pub fn release_tag(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("tag_name")?.as_str().map(str::to_owned)
}

pub fn npm_args(dir: &Path, package: &str, ignore_scripts: bool) -> Vec<String> {
    let mut args: Vec<String> = ["install", "--prefix"].map(String::from).to_vec();
    args.push(dir.to_string_lossy().into_owned());
    args.extend(["--no-audit", "--no-fund"].map(String::from));
    if ignore_scripts {
        args.push("--ignore-scripts".into());
    }
    args.push(format!("{package}@latest"));
    args
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Check a file against a checksum file's text (`<hex>` or `<hex>  <name>`).
pub fn verify_sha256(path: &Path, expected_text: &str) -> Result<(), String> {
    let expected = expected_text
        .split_whitespace()
        .next()
        .map(str::to_ascii_lowercase)
        .filter(|w| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "the checksum file does not hold a sha256".to_string())?;
    let got = sha256_file(path)?;
    if got == expected {
        Ok(())
    } else {
        Err(format!(
            "checksum mismatch for {}: expected {expected}, got {got}",
            path.display()
        ))
    }
}

/// A script `<dir>/<name>` that runs `node <package dir>/<script>`.
pub fn write_wrapper(
    dir: &Path,
    name: &str,
    package_dir: &Path,
    script: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let target = package_dir.join(script);
    let quoted = target.to_string_lossy().replace('\'', "'\\''");
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\nexec node '{quoted}' \"$@\"\n"))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    make_executable(&path)?;
    Ok(path)
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot chmod {}: {e}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

fn describe(exit: Exit) -> String {
    match exit {
        Exit::Code(n) => format!("exited with status {n}"),
        Exit::NoCode => "was killed by a signal".to_string(),
        Exit::TimedOut { seconds } => format!("did not finish in {seconds} s"),
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
    }
    None
}

impl InstallCx<'_> {
    fn dir(&self, id: &str) -> PathBuf {
        self.prefix.join("inst").join(id)
    }

    fn tools(&self) -> PathBuf {
        self.prefix.join("tools")
    }

    fn log(&self, id: &str) -> PathBuf {
        self.prefix.join("logs").join(format!("{id}-install.log"))
    }

    fn path_with(&self, extra: &[PathBuf]) -> OsString {
        let mut dirs: Vec<PathBuf> = self.path_first.clone();
        dirs.extend(extra.iter().cloned());
        if let Some(inherited) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&inherited));
        }
        std::env::join_paths(dirs).unwrap_or_default()
    }

    /// Run one install command in the install's own HOME and caches, logging to
    /// `<prefix>/logs/<id>-install.log`.
    fn exec(
        &self,
        id: &str,
        what: &str,
        mut cmd: Command,
        extra_path: &[PathBuf],
    ) -> Result<(), String> {
        let dir = self.dir(id);
        let home = dir.join("home");
        std::fs::create_dir_all(&home)
            .map_err(|e| format!("cannot create {}: {e}", home.display()))?;
        let cache = self.prefix.join("cache");
        cmd.env("HOME", &home)
            .env("TMPDIR", self.prefix.join("tmp"))
            .env("npm_config_cache", cache.join("npm"))
            .env("UV_CACHE_DIR", cache.join("uv"))
            .env("UV_PYTHON_INSTALL_DIR", cache.join("uv-python"))
            .env("UV_TOOL_DIR", dir.join("uv-tools"))
            .env("UV_TOOL_BIN_DIR", dir.join("uv-bin"))
            .env("UV_NO_MODIFY_PATH", "1")
            .env("UV_PYTHON_PREFERENCE", "only-managed")
            .env("PATH", self.path_with(extra_path))
            .current_dir(&dir);
        let log = self.log(id);
        std::fs::create_dir_all(log.parent().unwrap_or(Path::new(".")))
            .map_err(|e| e.to_string())?;
        if let Ok(mut f) = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&log)
        {
            use std::io::Write;
            let _ = writeln!(f, "$ {what}");
        }
        match proc::run(cmd, None, INSTALL_TIMEOUT, &log) {
            Ok(Exit::Code(0)) => Ok(()),
            Ok(exit) => Err(format!(
                "{what} {}: {}",
                describe(exit),
                proc::tail(&log, 700).trim()
            )),
            Err(e) => Err(format!("cannot run {what}: {e}")),
        }
    }

    fn download(&self, id: &str, url: &str, dest: &Path) -> Result<(), String> {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let mut cmd = proc::throttled("curl");
        cmd.args(["-fsSL", "--retry", "3", "-o"]).arg(dest).arg(url);
        self.exec(id, &format!("curl {url}"), cmd, &[])
    }

    /// The directory holding `node` 24 from nodejs.org, fetched once into the prefix.
    fn node24(&self, id: &str) -> Result<PathBuf, String> {
        let root = self.tools().join("node24");
        let bin = root.join("bin");
        if bin.join("node").is_file() {
            return Ok(bin);
        }
        let platform = Platform::current()?;
        let base = "https://nodejs.org/dist/latest-v24.x";
        let sums = self.tools().join("node-SHASUMS256.txt");
        self.download(id, &format!("{base}/SHASUMS256.txt"), &sums)?;
        let text = std::fs::read_to_string(&sums).map_err(|e| e.to_string())?;
        let (name, sha) = pick_node_archive(&text, platform)
            .ok_or_else(|| format!("no Node 24 archive for {platform:?} in SHASUMS256.txt"))?;
        let archive = self.tools().join(&name);
        self.download(id, &format!("{base}/{name}"), &archive)?;
        verify_sha256(&archive, &sha)?;
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let mut tar = proc::throttled("tar");
        tar.arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&root)
            .args(["--strip-components=1"]);
        self.exec(id, "tar (node 24)", tar, &[])?;
        Ok(bin)
    }

    /// uv, fetched once into the prefix.
    fn uv(&self, id: &str) -> Result<PathBuf, String> {
        let root = self.tools().join("uv");
        let uv = root.join("uv");
        if uv.is_file() {
            return Ok(uv);
        }
        let triple = Platform::current()?.uv_triple();
        let archive = self.tools().join("uv.tar.gz");
        self.download(
            id,
            &format!("https://github.com/astral-sh/uv/releases/latest/download/uv-{triple}.tar.gz"),
            &archive,
        )?;
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let mut tar = proc::throttled("tar");
        tar.arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&root)
            .args(["--strip-components=1"]);
        self.exec(id, "tar (uv)", tar, &[])?;
        if uv.is_file() {
            Ok(uv)
        } else {
            Err("uv's archive did not hold a `uv` binary".into())
        }
    }

    pub fn install(&self, id: &str, how: &Install) -> Result<Installed, String> {
        let dir = self.dir(id);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        match how {
            Install::Npm {
                package,
                entry,
                ignore_scripts,
                node24,
            } => {
                let mut extra = Vec::new();
                if *node24 {
                    extra.push(self.node24(id)?);
                }
                let mut cmd = proc::throttled("npm");
                cmd.args(npm_args(&dir, package, *ignore_scripts));
                self.exec(id, &format!("npm install {package}@latest"), cmd, &extra)?;
                let mut bin_dirs = extra;
                match entry {
                    Entry::Bin(name) => {
                        let bin = dir.join("node_modules/.bin");
                        if !bin.join(name).exists() {
                            return Err(format!(
                                "npm installed {package} but linked no `{name}` in {}",
                                bin.display()
                            ));
                        }
                        bin_dirs.push(bin);
                    }
                    Entry::Wrapper {
                        name,
                        package_dir,
                        script,
                    } => {
                        let package_dir = dir.join(package_dir);
                        if !package_dir.join(script).is_file() {
                            return Err(format!("{} has no {script}", package_dir.display()));
                        }
                        bin_dirs.push(
                            write_wrapper(&dir.join("wrapper"), name, &package_dir, script)?
                                .parent()
                                .map(Path::to_path_buf)
                                .unwrap_or_default(),
                        );
                    }
                }
                Ok(Installed {
                    bin_dirs,
                    env: Vec::new(),
                })
            }
            Install::UvTool {
                package,
                bin,
                python,
            } => {
                let uv = self.uv(id)?;
                let mut cmd = proc::throttled(&uv);
                cmd.args(["tool", "install"]);
                if let Some(python) = python {
                    cmd.args(["--python", python]);
                }
                cmd.arg(package);
                self.exec(id, &format!("uv tool install {package}"), cmd, &[])?;
                let bin_dir = dir.join("uv-bin");
                if !bin_dir.join(bin).exists() {
                    return Err(format!(
                        "uv installed {package} but made no `{bin}` in {}",
                        bin_dir.display()
                    ));
                }
                Ok(Installed {
                    bin_dirs: vec![bin_dir],
                    env: Vec::new(),
                })
            }
            Install::HermesRelease => {
                let uv = self.uv(id)?;
                let reply = dir.join("latest-release.json");
                self.download(
                    id,
                    "https://api.github.com/repos/NousResearch/hermes-agent/releases/latest",
                    &reply,
                )?;
                let tag = release_tag(&std::fs::read_to_string(&reply).unwrap_or_default())
                    .ok_or("GitHub's latest-release reply for Hermes Agent has no tag_name")?;
                let src = dir.join("src");
                let venv = dir.join("venv");
                let mut git = proc::throttled("git");
                git.args([
                    "clone",
                    "--depth",
                    "1",
                    "--branch",
                    &tag,
                    "https://github.com/NousResearch/hermes-agent.git",
                ])
                .arg(&src);
                self.exec(id, &format!("git clone hermes-agent {tag}"), git, &[])?;
                let mut venv_cmd = proc::throttled(&uv);
                venv_cmd.args(["venv", "--python", "3.14"]).arg(&venv);
                self.exec(id, "uv venv", venv_cmd, &[])?;
                let python = venv.join("bin/python");
                let mut pip = proc::throttled(&uv);
                pip.args(["pip", "install", "--python"])
                    .arg(&python)
                    .arg("-e")
                    .arg(&src);
                self.exec(id, "uv pip install -e hermes-agent", pip, &[])?;
                // The Messages SDK is an extra of the project.
                let mut sdk = proc::throttled(&uv);
                sdk.args(["pip", "install", "--python"])
                    .arg(&python)
                    .arg("anthropic");
                self.exec(id, "uv pip install anthropic", sdk, &[])?;
                Ok(Installed {
                    bin_dirs: vec![venv.join("bin")],
                    env: Vec::new(),
                })
            }
            Install::FactoryBinary => {
                // The binary and checksum the official installer uses. The installer itself
                // is not run: it copies into ~/.local/bin and kills every running droid.
                let platform = Platform::current()?;
                let latest = dir.join("LATEST");
                self.download(
                    id,
                    "https://downloads.factory.ai/factory-cli/LATEST",
                    &latest,
                )?;
                let version = std::fs::read_to_string(&latest)
                    .map_err(|e| e.to_string())?
                    .trim()
                    .to_owned();
                if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                    return Err(format!(
                        "Factory's LATEST file holds `{version}`, not a version"
                    ));
                }
                let url = format!(
                    "https://downloads.factory.ai/factory-cli/releases/{version}/{}/droid",
                    platform.factory_path()
                );
                let bin = dir.join("bin/droid");
                self.download(id, &url, &bin)?;
                let sum = dir.join("droid.sha256");
                self.download(id, &format!("{url}.sha256"), &sum)?;
                verify_sha256(
                    &bin,
                    &std::fs::read_to_string(&sum).map_err(|e| e.to_string())?,
                )?;
                make_executable(&bin)?;
                Ok(Installed {
                    bin_dirs: vec![dir.join("bin")],
                    env: Vec::new(),
                })
            }
            Install::GooseRelease => {
                let triple = Platform::current()?.goose_triple();
                let archive = dir.join("goose.tar.gz");
                self.download(
                    id,
                    &format!("https://github.com/aaif-goose/goose/releases/latest/download/goose-{triple}.tar.gz"),
                    &archive,
                )?;
                let out = dir.join("extract");
                std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                let mut tar = proc::throttled("tar");
                tar.arg("-xzf").arg(&archive).arg("-C").arg(&out);
                self.exec(id, "tar (goose)", tar, &[])?;
                let goose =
                    find_file(&out, "goose").ok_or("Goose's archive holds no `goose` binary")?;
                make_executable(&goose)?;
                Ok(Installed {
                    bin_dirs: vec![goose.parent().map(Path::to_path_buf).unwrap_or(out)],
                    env: Vec::new(),
                })
            }
            Install::Script {
                url,
                bin_dir,
                bin_dir_env,
                data,
                program,
            } => {
                // The vendor's script with HOME in the prefix. A minimal PATH that holds
                // the directory it installs into keeps scripts that "link into a PATH
                // directory" (Grok's, into /usr/local/bin) from linking anywhere else.
                let home = dir.join("script-home");
                std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
                let script = dir.join("install.sh");
                self.download(id, url, &script)?;
                let bin = home.join(bin_dir);
                std::fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
                let mut cmd = proc::throttled("bash");
                cmd.arg(&script).env_clear();
                cmd.env(
                    "PATH",
                    format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display()),
                )
                .env("TERM", "dumb")
                .env("SHELL", "/bin/sh");
                if let Some(var) = bin_dir_env {
                    cmd.env(var, &bin);
                }
                // `exec` sets HOME, TMPDIR and the rest; the script's own HOME is the one
                // inside the prefix.
                self.exec_with_home(id, &format!("bash install.sh ({url})"), cmd, &home)?;
                if !bin.join(program).exists() {
                    return Err(format!(
                        "{url} ran but left no `{program}` in {}",
                        bin.display()
                    ));
                }
                let env = data
                    .iter()
                    .map(|(var, rel)| {
                        (
                            var.to_string(),
                            home.join(rel).to_string_lossy().into_owned(),
                        )
                    })
                    .collect();
                Ok(Installed {
                    bin_dirs: vec![bin],
                    env,
                })
            }
        }
    }

    /// Like `exec`, but HOME is `home` and nothing else of the parent's environment is
    /// inherited beyond what `cmd` already carries.
    fn exec_with_home(
        &self,
        id: &str,
        what: &str,
        mut cmd: Command,
        home: &Path,
    ) -> Result<(), String> {
        cmd.env("HOME", home)
            .env("TMPDIR", self.prefix.join("tmp"))
            .current_dir(home);
        let log = self.log(id);
        std::fs::create_dir_all(log.parent().unwrap_or(Path::new(".")))
            .map_err(|e| e.to_string())?;
        match proc::run(cmd, None, INSTALL_TIMEOUT, &log) {
            Ok(Exit::Code(0)) => Ok(()),
            Ok(exit) => Err(format!(
                "{what} {}: {}",
                describe(exit),
                proc::tail(&log, 700).trim()
            )),
            Err(e) => Err(format!("cannot run {what}: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platforms_come_from_os_and_arch() {
        assert_eq!(
            Platform::from_parts("linux", "x86_64").unwrap(),
            Platform::LinuxX64
        );
        assert_eq!(
            Platform::from_parts("linux", "aarch64").unwrap(),
            Platform::LinuxArm64
        );
        assert_eq!(
            Platform::from_parts("macos", "aarch64").unwrap(),
            Platform::MacArm64
        );
        assert_eq!(
            Platform::from_parts("macos", "x86_64").unwrap(),
            Platform::MacX64
        );
        let e = Platform::from_parts("windows", "x86_64").unwrap_err();
        assert!(e.contains("windows"), "{e}");
    }

    #[test]
    fn each_vendor_names_the_platform_its_own_way() {
        use Platform::*;
        assert_eq!(LinuxX64.uv_triple(), "x86_64-unknown-linux-gnu");
        assert_eq!(MacArm64.uv_triple(), "aarch64-apple-darwin");
        assert_eq!(LinuxX64.factory_path(), "linux/x64");
        assert_eq!(MacArm64.factory_path(), "darwin/arm64");
        assert_eq!(LinuxX64.goose_triple(), "x86_64-unknown-linux-musl");
        assert_eq!(MacX64.goose_triple(), "x86_64-apple-darwin");
        assert_eq!(LinuxX64.node_suffix(), "linux-x64.tar.xz");
        assert_eq!(MacArm64.node_suffix(), "darwin-arm64.tar.gz");
    }

    #[test]
    fn the_node_archive_and_its_checksum_come_from_shasums() {
        let text = "aaa  node-v24.21.0-darwin-arm64.tar.gz\nbbb  node-v24.21.0-linux-x64.tar.xz\nccc  node-v24.21.0-linux-x64.tar.gz\n";
        let (name, sha) = pick_node_archive(text, Platform::LinuxX64).unwrap();
        assert_eq!(
            (name.as_str(), sha.as_str()),
            ("node-v24.21.0-linux-x64.tar.xz", "bbb")
        );
        assert!(pick_node_archive("zzz  other.txt\n", Platform::LinuxX64).is_none());
    }

    #[test]
    fn the_release_tag_is_read_from_the_api_reply() {
        assert_eq!(
            release_tag(r#"{"tag_name":"v0.21.6","name":"x"}"#).as_deref(),
            Some("v0.21.6")
        );
        assert_eq!(release_tag(r#"{"message":"rate limited"}"#), None);
        assert_eq!(release_tag("not json"), None);
    }

    #[test]
    fn npm_is_told_the_prefix_the_latest_tag_and_not_to_audit() {
        let args = npm_args(Path::new("/p/inst/x"), "@a/b", false);
        assert_eq!(
            args,
            [
                "install",
                "--prefix",
                "/p/inst/x",
                "--no-audit",
                "--no-fund",
                "@a/b@latest"
            ]
        );
        let args = npm_args(Path::new("/p"), "pkg", true);
        assert!(args.contains(&"--ignore-scripts".to_string()));
        assert_eq!(args.last().unwrap(), "pkg@latest");
    }

    #[test]
    fn a_checksum_is_compared_with_either_format_and_a_mismatch_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("bin");
        std::fs::write(&f, "hello").unwrap();
        let sum = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert_eq!(sha256_file(&f).unwrap(), sum);
        verify_sha256(&f, sum).unwrap();
        verify_sha256(&f, &format!("{}  droid\n", sum.to_uppercase())).unwrap();
        let e = verify_sha256(&f, &"0".repeat(64)).unwrap_err();
        assert!(e.contains("checksum"), "{e}");
        assert!(verify_sha256(&f, "").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_wrapper_runs_node_on_the_package_script() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = write_wrapper(
            dir.path(),
            "cline",
            Path::new("/p/node_modules/cline"),
            "bin/cline",
        )
        .unwrap();
        assert_eq!(p, dir.path().join("cline"));
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("#!/bin/sh\n"), "{text}");
        assert!(
            text.contains("exec node '/p/node_modules/cline/bin/cline' \"$@\""),
            "{text}"
        );
        assert!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o111 != 0);
    }

    /// A stub `npm` that records its arguments and makes the binary npm would link.
    #[cfg(unix)]
    fn stub_npm(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let script = r#"#!/bin/sh
LOG="$(dirname "$0")/npm.args"
echo "$@" > "$LOG"
echo "HOME=$HOME" >> "$LOG"
echo "CACHE=$npm_config_cache" >> "$LOG"
while [ $# -gt 0 ]; do
  if [ "$1" = "--prefix" ]; then P=$2; fi
  shift
done
mkdir -p "$P/node_modules/.bin"
printf '#!/bin/sh\necho tool 1.2.3\n' > "$P/node_modules/.bin/tool"
chmod +x "$P/node_modules/.bin/tool"
"#;
        let npm = dir.join("npm");
        std::fs::write(&npm, script).unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_npm_install_runs_in_its_own_home_and_cache_and_returns_the_bin_dir() {
        let t = tempfile::tempdir().unwrap();
        let prefix = Prefix::create(&t.path().join("p"), t.path(), None).unwrap();
        let stub = t.path().join("stub");
        std::fs::create_dir(&stub).unwrap();
        stub_npm(&stub);
        let log = stub.join("npm.args");
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub],
        };
        let how = Install::Npm {
            package: "@v/tool",
            entry: Entry::Bin("tool"),
            ignore_scripts: true,
            node24: false,
        };
        let got = cx.install("tool", &how).unwrap();
        let bin = prefix.join("inst/tool/node_modules/.bin");
        assert_eq!(got.bin_dirs, std::slice::from_ref(&bin));
        assert!(bin.join("tool").is_file());
        let recorded = std::fs::read_to_string(&log).unwrap();
        assert!(
            recorded.contains("--ignore-scripts") && recorded.contains("@v/tool@latest"),
            "{recorded}"
        );
        assert!(
            recorded.contains(&format!("HOME={}", prefix.join("inst/tool/home").display())),
            "{recorded}"
        );
        assert!(
            recorded.contains(&format!("CACHE={}", prefix.join("cache/npm").display())),
            "{recorded}"
        );
        assert!(prefix.join("logs/tool-install.log").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_install_says_why_from_the_end_of_its_log() {
        let t = tempfile::tempdir().unwrap();
        let prefix = Prefix::create(&t.path().join("p"), t.path(), None).unwrap();
        let stub = t.path().join("stub");
        std::fs::create_dir(&stub).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let npm = stub.join("npm");
            std::fs::write(&npm, "#!/bin/sh\necho 'E404 no such package' >&2\nexit 1\n").unwrap();
            std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub],
        };
        let how = Install::Npm {
            package: "nope",
            entry: Entry::Bin("nope"),
            ignore_scripts: false,
            node24: false,
        };
        let e = cx.install("nope", &how).unwrap_err();
        assert!(
            e.contains("E404 no such package") && e.contains("exited with status 1"),
            "{e}"
        );
    }
}
