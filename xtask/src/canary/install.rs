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
    /// Warnings for the report: what was installed instead of the latest release, and why.
    pub notes: Vec<String>,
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

    /// The prebuilt binary asset name of `can1357/oh-my-pi` for this platform.
    pub fn omp_asset(self) -> &'static str {
        match self {
            Platform::LinuxX64 => "omp-linux-x64",
            Platform::LinuxArm64 => "omp-linux-arm64",
            Platform::MacArm64 => "omp-darwin-arm64",
            Platform::MacX64 => "omp-darwin-x64",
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

/// The tag a `https://github.com/<owner>/<repo>/releases/latest` page redirects to, from the
/// response headers curl wrote (`-D`). A retried request appends its headers, so the last
/// `location` counts. `None` when there is no redirect to a tag (a repository without releases
/// redirects to its release list).
pub fn tag_from_latest_redirect(headers: &str) -> Option<String> {
    let location = headers.lines().rev().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("location")
            .then(|| value.trim())
    })?;
    let tag = location.rsplit_once("/releases/tag/")?.1;
    let ok = !tag.is_empty()
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b));
    ok.then(|| tag.to_owned())
}

/// curl's retry settings for every download and lookup of the canary, which must survive a
/// blip: five tries with curl's own backoff (doubling from one second), on every error (a
/// reset connection, curl 35 or 56, is not a "transient" error to plain `--retry`), each try
/// bounded: it gives up connecting after 20 s and aborts when it moves less than 1 kB/s for
/// 30 s. Not a total time per try, which a large download on a slow line would meet:
/// lookups add [`LOOKUP_MAX_TIME`].
const RETRY_EVERY_ERROR: &[&str] = &[
    "--retry",
    "5",
    "--retry-all-errors",
    "--retry-max-time",
    "300",
    "--connect-timeout",
    "20",
    "--speed-limit",
    "1000",
    "--speed-time",
    "30",
];

/// The total time of one try of a lookup, whose reply is a few headers or a little JSON.
const LOOKUP_MAX_TIME: &[&str] = &["--max-time", "60"];

/// How long the canary waits before the second and the third `git ls-remote`.
const LS_REMOTE_BACKOFF: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];

/// One line of a failed command's error: the last line of its log that is not the canary's
/// own `$ command` line, or the whole error, flattened, when there is none.
fn one_line(error: &str) -> String {
    error
        .lines()
        .map(str::trim)
        .rev()
        .find(|l| !l.is_empty() && !l.starts_with("$ "))
        .map(str::to_owned)
        .unwrap_or_else(|| error.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// How many releases before the latest the canary tries when the latest does not install.
const HERMES_WALK_BACK: usize = 3;

/// The numbers of a release tag (`v0.22.5`, `v2026.9.24`); `None` for anything else, such as
/// a prerelease or a build (`v0.22.5+canary.20261026T071310Z`).
fn release_numbers(tag: &str) -> Option<Vec<u64>> {
    let numbers: Option<Vec<u64>> = tag
        .strip_prefix('v')
        .unwrap_or(tag)
        .split('.')
        .map(|n| n.parse().ok())
        .collect();
    numbers.filter(|n| !n.is_empty())
}

/// `latest`, then up to `back` releases before it from `tags`, newest first. Only tags of the
/// latest's numbering count: a repository that moved from dates (`v2026.9.24`) to versions
/// (`v0.22.5`) keeps both, and the dates are not newer.
pub fn release_candidates(latest: &str, tags: &[String], back: usize) -> Vec<String> {
    let mut out = vec![latest.to_owned()];
    let Some(top) = release_numbers(latest) else {
        return out;
    };
    let dated = |n: &[u64]| n.first().is_some_and(|y| *y >= 1000);
    let mut older: Vec<(Vec<u64>, &String)> = tags
        .iter()
        .filter_map(|t| release_numbers(t).map(|n| (n, t)))
        .filter(|(n, _)| dated(n) == dated(&top) && *n < top)
        .collect();
    older.sort_by(|a, b| b.0.cmp(&a.0));
    older.dedup_by(|a, b| a.0 == b.0);
    out.extend(older.into_iter().take(back).map(|(_, t)| t.clone()));
    out
}

/// Whether an install failed because uv found no set of dependencies that fits (the release
/// itself does not install), as opposed to the network or anything else.
pub fn is_resolution_failure(error: &str) -> bool {
    error.contains("No solution found when resolving dependencies")
}

/// How the install error starts when every recent release of a harness was tried and each was
/// refused by its own dependency resolution: the harness is broken upstream, not by kenari.
const NO_RELEASE_INSTALLS: &str = "no release of the last ";

/// Whether an install error says no recent release installs upstream. The canary records that
/// harness as blocked (neither green nor red) instead of failing the night on it.
pub fn upstream_refused(e: &str) -> bool {
    e.starts_with(NO_RELEASE_INSTALLS)
}

/// Why uv refused one install attempt, read from the part of the install log at `log` that
/// the attempt wrote (from byte `from` on), or `None` when it failed for any other reason.
/// The whole part, not the tail an error message carries: uv prints its marker before the
/// conflict explanation, which often runs past the tail.
pub fn attempt_refusal(log: &Path, from: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(log).ok()?;
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    is_resolution_failure(&text).then(|| resolution_reason(&text))
}

/// One line on why uv could not resolve: the first conflict it names.
pub fn resolution_reason(error: &str) -> String {
    let flat = error.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.split_once("Because ")
        .and_then(|(_, rest)| rest.split(", we can conclude").next())
        .map(|why| format!("uv: {why}"))
        .unwrap_or_else(|| "uv found no solution for its dependencies".to_owned())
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

/// The only variables of the runner's environment an install step may see, and then only
/// when they are set: the network settings an install behind a proxy needs (M5-1). Anything
/// else the runner carries (tokens, cloud credentials, a session's own secrets) stays out of
/// reach of a package's lifecycle script.
pub const PASS_THROUGH: &[&str] = &[
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// The complete environment of an install step: `PATH`, a `HOME` and `TMPDIR` inside the
/// prefix, `LANG=C.UTF-8`, and whichever of [`PASS_THROUGH`] `lookup` finds.
pub fn install_env(
    path: OsString,
    home: &Path,
    tmp: &Path,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Vec<(String, OsString)> {
    let mut vars: Vec<(String, OsString)> = vec![
        ("PATH".into(), path),
        ("HOME".into(), home.as_os_str().to_owned()),
        ("TMPDIR".into(), tmp.as_os_str().to_owned()),
        ("LANG".into(), "C.UTF-8".into()),
    ];
    for name in PASS_THROUGH {
        if let Some(value) = lookup(name) {
            vars.push(((*name).to_owned(), value));
        }
    }
    vars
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

    /// Replace the whole environment of `cmd` with [`install_env`].
    fn scrub(&self, cmd: &mut Command, home: &Path, path: OsString) {
        cmd.env_clear();
        for (name, value) in install_env(path, home, &self.prefix.join("tmp"), |n| {
            std::env::var_os(n)
        }) {
            cmd.env(name, value);
        }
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
        // Nothing of the runner's environment: see `install_env`. What follows is the
        // canary's own configuration, all of it inside the prefix.
        self.scrub(&mut cmd, &home, self.path_with(extra_path));
        cmd.env("npm_config_cache", cache.join("npm"))
            .env("UV_CACHE_DIR", cache.join("uv"))
            .env("UV_PYTHON_INSTALL_DIR", cache.join("uv-python"))
            .env("UV_TOOL_DIR", dir.join("uv-tools"))
            .env("UV_TOOL_BIN_DIR", dir.join("uv-bin"))
            .env("UV_NO_MODIFY_PATH", "1")
            .env("UV_PYTHON_PREFERENCE", "only-managed")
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
        cmd.arg("-fsSL")
            .args(RETRY_EVERY_ERROR)
            .arg("-o")
            .arg(dest)
            .arg(url);
        self.exec(id, &format!("curl {url}"), cmd, &[])
    }

    /// The tag of the latest release of the GitHub repository `repo` (`owner/name`). First
    /// from where the release page redirects, which the API's rate limit for unauthenticated
    /// callers (60 an hour, per address: a shared CI address meets it) does not cover; then
    /// from the API. Both retry on every error.
    fn latest_github_tag(&self, id: &str, repo: &str, dir: &Path) -> Result<String, String> {
        let headers = dir.join("latest-release.headers");
        let _ = std::fs::remove_file(&headers);
        let mut page = proc::throttled("curl");
        page.arg("-fsS")
            .args(RETRY_EVERY_ERROR)
            .args(LOOKUP_MAX_TIME)
            .args(["-o", "/dev/null", "-D"])
            .arg(&headers)
            .arg(format!("https://github.com/{repo}/releases/latest"));
        let from_page = self
            .exec(
                id,
                &format!("curl the latest release page of {repo}"),
                page,
                &[],
            )
            .and_then(|()| {
                tag_from_latest_redirect(&std::fs::read_to_string(&headers).unwrap_or_default())
                    .ok_or_else(|| format!("the latest release page of {repo} named no tag"))
            });
        let page_error = match from_page {
            Ok(tag) => return Ok(tag),
            Err(e) => e,
        };
        let reply = dir.join("latest-release.json");
        let mut api = proc::throttled("curl");
        api.arg("-fsSL")
            .args(RETRY_EVERY_ERROR)
            .args(LOOKUP_MAX_TIME)
            .arg("-o")
            .arg(&reply)
            .arg(format!(
                "https://api.github.com/repos/{repo}/releases/latest"
            ));
        self.exec(
            id,
            &format!("curl the latest release of {repo} from the API"),
            api,
            &[],
        )
        .map_err(|e| format!("{page_error}; then {e}"))?;
        release_tag(&std::fs::read_to_string(&reply).unwrap_or_default()).ok_or_else(|| {
            format!("{page_error}; then GitHub's latest-release reply for {repo} had no tag_name")
        })
    }

    /// The tag names of the GitHub repository `repo`, from git (no API, no rate limit). Three
    /// tries on any error, with a wait between them.
    fn remote_tags(&self, id: &str, repo: &str, dir: &Path) -> Result<Vec<String>, String> {
        let mut waits = LS_REMOTE_BACKOFF.iter();
        loop {
            match self.remote_tags_once(id, repo, dir) {
                Ok(tags) => return Ok(tags),
                Err(e) => match waits.next() {
                    Some(wait) => {
                        if !cfg!(test) {
                            std::thread::sleep(*wait);
                        }
                    }
                    None => return Err(e),
                },
            }
        }
    }

    fn remote_tags_once(&self, id: &str, repo: &str, dir: &Path) -> Result<Vec<String>, String> {
        let out = dir.join("remote-tags.txt");
        let mut git = proc::throttled("sh");
        git.args([
            "-c",
            r#"git ls-remote --tags --refs "$1" > "$2""#,
            "sh",
            &format!("https://github.com/{repo}.git"),
        ])
        .arg(&out);
        self.exec(id, &format!("git ls-remote --tags {repo}"), git, &[])?;
        let text = std::fs::read_to_string(&out).map_err(|e| e.to_string())?;
        Ok(text
            .lines()
            .filter_map(|l| l.split_whitespace().nth(1)?.strip_prefix("refs/tags/"))
            .map(str::to_owned)
            .collect())
    }

    /// Hermes Agent at `tag` in a venv of its own; the directory to put on PATH.
    fn install_hermes(
        &self,
        id: &str,
        uv: &Path,
        dir: &Path,
        repo: &str,
        tag: &str,
    ) -> Result<PathBuf, String> {
        let src = dir.join(format!("src-{tag}"));
        let venv = dir.join(format!("venv-{tag}"));
        let mut git = proc::throttled("git");
        git.args(["clone", "--depth", "1", "--branch", tag])
            .arg(format!("https://github.com/{repo}.git"))
            .arg(&src);
        self.exec(id, &format!("git clone hermes-agent {tag}"), git, &[])?;
        let mut venv_cmd = proc::throttled(uv);
        venv_cmd.args(["venv", "--python", "3.14"]).arg(&venv);
        self.exec(id, "uv venv", venv_cmd, &[])?;
        let python = venv.join("bin/python");
        let mut pip = proc::throttled(uv);
        pip.args(["pip", "install", "--python"])
            .arg(&python)
            .arg("-e")
            .arg(&src);
        self.exec(
            id,
            &format!("uv pip install -e hermes-agent {tag}"),
            pip,
            &[],
        )?;
        // The Messages SDK is an extra of the project.
        let mut sdk = proc::throttled(uv);
        sdk.args(["pip", "install", "--python"])
            .arg(&python)
            .arg("anthropic");
        self.exec(id, "uv pip install anthropic", sdk, &[])?;
        Ok(venv.join("bin"))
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
                    notes: Vec::new(),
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
                    notes: Vec::new(),
                })
            }
            Install::HermesRelease => {
                let uv = self.uv(id)?;
                let repo = "NousResearch/hermes-agent";
                let latest = self.latest_github_tag(id, repo, &dir)?;
                // The newest release a user can install: the latest, or when uv cannot
                // resolve its dependencies, the ones before it (at most three). Without the
                // list of releases only the latest can be tried, and the report says so.
                let (tags, unlisted) = match self.remote_tags(id, repo, &dir) {
                    Ok(tags) => (tags, None),
                    Err(e) => (Vec::new(), Some(one_line(&e))),
                };
                let candidates = release_candidates(&latest, &tags, HERMES_WALK_BACK);
                let mut refused: Vec<(String, String)> = Vec::new();
                for tag in &candidates {
                    let log = self.log(id);
                    let from = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
                    match self.install_hermes(id, &uv, &dir, repo, tag) {
                        Ok(bin) => {
                            let mut notes = match refused.first() {
                                Some((first, why)) => vec![format!(
                                    "hermes {first} does not install upstream ({why}), tested {tag}"
                                )],
                                None => Vec::new(),
                            };
                            if let Some(git) = &unlisted {
                                notes.push(format!(
                                    "could not list hermes releases ({git}), tested the latest, \
                                     {tag}, with no older release to fall back on"
                                ));
                            }
                            return Ok(Installed {
                                bin_dirs: vec![bin],
                                env: Vec::new(),
                                notes,
                            });
                        }
                        Err(e) => match attempt_refusal(&log, from) {
                            Some(why) => refused.push((tag.clone(), why)),
                            None => return Err(e),
                        },
                    }
                }
                if let (Some(git), [(tag, why)]) = (&unlisted, refused.as_slice()) {
                    return Err(format!(
                        "could not list hermes releases ({git}), and {tag} does not install \
                         upstream ({why})"
                    ));
                }
                let tried: Vec<String> = refused
                    .iter()
                    .map(|(tag, why)| format!("{tag}: {why}"))
                    .collect();
                Err(format!(
                    "{NO_RELEASE_INSTALLS}{} installs upstream: {}",
                    candidates.len(),
                    tried.join("; ")
                ))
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
                    notes: Vec::new(),
                })
            }
            Install::GooseRelease => {
                // The `stable` tag, as Goose's own installer (download_cli.sh) uses: GitHub's
                // latest release can lack the CLI archives (v1.62.0 shipped only goose-acp).
                let triple = Platform::current()?.goose_triple();
                let archive = dir.join("goose.tar.gz");
                self.download(
                    id,
                    &format!("https://github.com/aaif-goose/goose/releases/download/stable/goose-{triple}.tar.gz"),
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
                    notes: Vec::new(),
                })
            }
            Install::OmpRelease => {
                let asset = Platform::current()?.omp_asset();
                let base = "https://github.com/can1357/oh-my-pi/releases/latest/download";
                let bin = dir.join("bin/omp");
                self.download(id, &format!("{base}/{asset}"), &bin)?;
                let sums = dir.join("SHA256SUMS.txt");
                self.download(id, &format!("{base}/SHA256SUMS.txt"), &sums)?;
                let text = std::fs::read_to_string(&sums).map_err(|e| e.to_string())?;
                let line = text
                    .lines()
                    .find(|l| {
                        l.split_whitespace()
                            .nth(1)
                            .map(|name| name.trim_start_matches('*'))
                            == Some(asset)
                    })
                    .ok_or_else(|| format!("oh-my-pi SHA256SUMS.txt has no entry for {asset}"))?;
                verify_sha256(&bin, line)?;
                make_executable(&bin)?;
                Ok(Installed {
                    bin_dirs: vec![dir.join("bin")],
                    env: Vec::new(),
                    notes: Vec::new(),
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
                cmd.arg(&script);
                self.scrub(
                    &mut cmd,
                    &home,
                    format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display()).into(),
                );
                cmd.env("TERM", "dumb").env("SHELL", "/bin/sh");
                if let Some(var) = bin_dir_env {
                    cmd.env(var, &bin);
                }
                // The script's own HOME is the one inside the prefix.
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
                    notes: Vec::new(),
                })
            }
        }
    }

    /// Like `exec`, for a command whose environment the caller has already set (with
    /// [`InstallCx::scrub`]) and which runs in `home`.
    fn exec_with_home(
        &self,
        id: &str,
        what: &str,
        mut cmd: Command,
        home: &Path,
    ) -> Result<(), String> {
        cmd.current_dir(home);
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
    fn the_release_tag_is_read_from_where_the_latest_release_page_redirects() {
        let headers = "HTTP/2 302 \r\ndate: Mon, 26 Oct 2026 02:40:00 GMT\r\n\
            Location: https://github.com/NousResearch/hermes-agent/releases/tag/v2026.10.20\r\n\r\n";
        assert_eq!(
            tag_from_latest_redirect(headers).as_deref(),
            Some("v2026.10.20")
        );
        // A retry appends its headers: the last redirect counts.
        let twice = "HTTP/2 302\r\nlocation: https://github.com/o/r/releases/tag/v1\r\n\r\n\
             HTTP/2 302\r\nlocation: https://github.com/o/r/releases/tag/v2\r\n\r\n";
        assert_eq!(tag_from_latest_redirect(twice).as_deref(), Some("v2"));
        // No release: the page redirects to the release list.
        assert_eq!(
            tag_from_latest_redirect("HTTP/2 302\r\nlocation: https://github.com/o/r/releases\r\n"),
            None
        );
        assert_eq!(tag_from_latest_redirect("HTTP/2 200\r\n\r\n"), None);
        assert_eq!(
            tag_from_latest_redirect("location: https://github.com/o/r/releases/tag/a b;rm\r\n"),
            None,
            "a tag goes to git as an argument: only plain names"
        );
    }

    #[test]
    fn the_candidates_are_the_latest_and_the_three_releases_before_it_in_its_numbering() {
        let tags: Vec<String> = [
            "v2026.9.24",
            "v2026.9.7",
            "v0.22.2",
            "v0.22.2+canary.20261016T065950Z",
            "v0.22.3",
            "v0.22.4",
            "v0.22.4+canary.20261022T070155Z",
            "v0.22.5",
            "v0.22.5+canary.20261026T071310Z",
            "v0.21.6",
            "v0.22.0-rc1",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            release_candidates("v0.22.5", &tags, 3),
            ["v0.22.5", "v0.22.4", "v0.22.3", "v0.22.2"]
        );
        assert_eq!(release_candidates("v0.22.5", &[], 3), ["v0.22.5"]);
        assert_eq!(
            release_candidates("v2026.9.24", &tags, 3),
            ["v2026.9.24", "v2026.9.7"]
        );
        assert_eq!(release_candidates("main", &tags, 3), ["main"]);
    }

    #[test]
    fn only_a_resolution_failure_walks_back_and_its_reason_is_one_line() {
        let uv = "uv pip install -e hermes-agent exited with status 1: Using Python 3.14.10 \
            error: No solution found when resolving dependencies:\n  cause: Because \
            browser-harness>=0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 depends on \
            browser-harness==0.1.13, we can conclude that hermes-agent==0.0.0 and pillow==13.0.0 \
            are incompatible.";
        assert!(is_resolution_failure(uv));
        assert_eq!(
            resolution_reason(uv),
            "uv: browser-harness>=0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 \
             depends on browser-harness==0.1.13"
        );
        assert!(!is_resolution_failure(
            "uv pip install exited with status 2: error: Failed to fetch: https://pypi.org/simple/pillow/"
        ));
        assert!(!is_resolution_failure(
            "git clone hermes-agent v0.22.5 exited with status 128: Could not resolve host"
        ));
    }

    #[test]
    fn a_resolution_failure_is_read_from_the_whole_attempt_not_the_message_tail() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("hermes-install.log");
        let mut f = std::fs::File::create(&log).unwrap();
        writeln!(f, "$ uv pip install -e hermes-agent v0.22.5").unwrap();
        writeln!(f, "error: No solution found when resolving dependencies:").unwrap();
        writeln!(
            f,
            "  cause: Because browser-harness>=0.1.13 depends on pillow==12.3.0 and \
             hermes-agent==0.0.0 depends on browser-harness==0.1.13, we can conclude that \
             hermes-agent==0.0.0 and pillow==13.0.0 are incompatible."
        )
        .unwrap();
        for i in 0..20 {
            writeln!(f, "      And because pillow=={i}.0.0 has no wheels with a matching tag, we can conclude more.").unwrap();
        }
        drop(f);
        // The tail an error message carries has lost the marker.
        assert!(!is_resolution_failure(&proc::tail(&log, 700)));
        assert_eq!(
            attempt_refusal(&log, 0).as_deref(),
            Some(
                "uv: browser-harness>=0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 \
                 depends on browser-harness==0.1.13"
            )
        );
        // The next attempt fails on the network: the earlier refusal in the same log does
        // not make it one.
        let from = std::fs::metadata(&log).unwrap().len();
        let mut f = std::fs::File::options().append(true).open(&log).unwrap();
        writeln!(f, "$ uv pip install -e hermes-agent v0.22.4").unwrap();
        writeln!(f, "error: Failed to fetch: https://pypi.org/simple/pillow/").unwrap();
        drop(f);
        assert_eq!(attempt_refusal(&log, from), None);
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

    #[test]
    fn an_install_environment_is_the_allowlist_and_nothing_else() {
        let held = |name: &str| -> Option<OsString> {
            [
                "HTTPS_PROXY",
                "no_proxy",
                "NODE_EXTRA_CA_CERTS",
                "NPM_TOKEN",
                "GH_TOKEN",
            ]
            .contains(&name)
            .then(|| OsString::from(format!("v-{name}")))
        };
        let vars = install_env(
            "/bin".into(),
            Path::new("/p/home"),
            Path::new("/p/tmp"),
            held,
        );
        let names: Vec<&str> = vars.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "PATH",
                "HOME",
                "TMPDIR",
                "LANG",
                "HTTPS_PROXY",
                "no_proxy",
                "NODE_EXTRA_CA_CERTS"
            ]
        );
        let value = |k: &str| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(value("HOME"), Some("/p/home".into()));
        assert_eq!(value("TMPDIR"), Some("/p/tmp".into()));
        assert_eq!(value("LANG"), Some("C.UTF-8".into()));
        // Nothing set, nothing passed: the four basics only.
        let bare = install_env("/bin".into(), Path::new("/h"), Path::new("/t"), |_| None);
        assert_eq!(bare.len(), 4);
    }

    /// Stub tools that dump the environment they run in next to themselves, then do just
    /// enough of the real tool's job for the install to go on.
    #[cfg(unix)]
    fn stub_dumping(dir: &Path, names: &[&str]) {
        use std::os::unix::fs::PermissionsExt;
        for name in names {
            let body = format!(
                r##"#!/bin/sh
env > "$(dirname "$0")/{name}.env"
case "{name}" in
  curl)
    # the last argument is the url, the one after -o the destination
    while [ $# -gt 1 ]; do if [ "$1" = "-o" ]; then OUT=$2; fi; shift; done
    printf '#!/bin/sh\nenv > "$HOME/script.env"\nmkdir -p "$HOME/.local/bin"\nprintf "#!/bin/sh\\n" > "$HOME/.local/bin/prog"\nchmod +x "$HOME/.local/bin/prog"\n' > "$OUT" ;;
  npm)
    while [ $# -gt 0 ]; do if [ "$1" = "--prefix" ]; then P=$2; fi; shift; done
    mkdir -p "$P/node_modules/.bin"
    printf '#!/bin/sh\n' > "$P/node_modules/.bin/tool"
    chmod +x "$P/node_modules/.bin/tool" ;;
  uv)
    mkdir -p "$UV_TOOL_BIN_DIR"
    printf '#!/bin/sh\n' > "$UV_TOOL_BIN_DIR/tool"
    chmod +x "$UV_TOOL_BIN_DIR/tool" ;;
esac
"##
            );
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// The names of the variables a stub recorded.
    #[cfg(unix)]
    fn recorded_vars(file: &Path) -> Vec<String> {
        std::fs::read_to_string(file)
            .unwrap_or_else(|e| panic!("{} was not recorded: {e}", file.display()))
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, _)| k.to_owned()))
            .collect()
    }

    // M5-1: a planted secret in the runner's environment must reach no install step.
    #[cfg(unix)]
    #[test]
    fn no_install_step_sees_a_secret_of_the_runners_environment() {
        const SECRET: &str = "CANARY_SECRET_M5_1";
        // The only test that touches this variable, and nothing else reads it.
        std::env::set_var(SECRET, "hunter2");
        let t = tempfile::tempdir().unwrap();
        let prefix = Prefix::create(&t.path().join("p"), t.path(), None).unwrap();
        let stub = t.path().join("stub");
        std::fs::create_dir(&stub).unwrap();
        stub_dumping(&stub, &["npm", "curl", "tar", "uv"]);
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub.clone()],
        };
        // A stub `uv` where the canary would have unpacked the real one.
        std::fs::create_dir_all(prefix.join("tools/uv")).unwrap();
        std::fs::copy(stub.join("uv"), prefix.join("tools/uv/uv")).unwrap();
        // For the stub's dump to land next to it, the copy needs a directory of its own.
        let uv_dump = prefix.join("tools/uv/uv.env");

        // npm (and with it every lifecycle script it would run)
        let npm = Install::Npm {
            package: "@v/tool",
            entry: Entry::Bin("tool"),
            ignore_scripts: false,
            node24: false,
        };
        cx.install("npm-tool", &npm).unwrap();
        // uv
        let uv = Install::UvTool {
            package: "tool",
            bin: "tool",
            python: None,
        };
        cx.install("uv-tool", &uv).unwrap();
        // curl, then the vendor script it fetched
        let script = Install::Script {
            url: "https://example.invalid/install.sh",
            bin_dir: ".local/bin",
            bin_dir_env: None,
            data: None,
            program: "prog",
        };
        cx.install("script-tool", &script).unwrap();
        // tar
        let mut tar = proc::throttled("tar");
        tar.arg("-xf");
        cx.exec("tar-tool", "tar", tar, &[]).unwrap();

        let dumps = [
            ("npm", stub.join("npm.env")),
            ("curl", stub.join("curl.env")),
            ("tar", stub.join("tar.env")),
            ("uv", uv_dump),
            (
                "the vendor script",
                prefix.join("inst/script-tool/script-home/script.env"),
            ),
        ];
        for (what, file) in dumps {
            let vars = recorded_vars(&file);
            assert!(!vars.is_empty(), "{what} recorded nothing");
            assert!(
                !vars.iter().any(|v| v == SECRET),
                "{what} saw {SECRET}: {vars:?}"
            );
        }
        std::env::remove_var(SECRET);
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

    /// Stubs for a Hermes install: `curl` names `v0.22.5` the latest release and records
    /// its arguments, `git` fails `ls-remote` as often as `<stub>/ls-fails` says, then lists
    /// v0.22.3 to v0.22.5, and the prefix's `uv` refuses to resolve the tags in
    /// `<prefix>/tools/uv/refuse`.
    #[cfg(unix)]
    fn hermes_stubs(stub: &Path, prefix: &Prefix, ls_fails: u32, refuse: &[&str]) {
        use std::os::unix::fs::PermissionsExt;
        let write = |path: &Path, body: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write(
            &stub.join("curl"),
            r#"#!/bin/sh
echo "$@" >> "$(dirname "$0")/curl.args"
while [ $# -gt 0 ]; do
  case "$1" in -D) H=$2 ;; -o) O=$2 ;; esac
  shift
done
if [ -n "${H:-}" ]; then
  printf 'HTTP/2 302\r\nlocation: https://github.com/NousResearch/hermes-agent/releases/tag/v0.22.5\r\n\r\n' > "$H"
fi
if [ -n "${O:-}" ] && [ "$O" != /dev/null ]; then : > "$O"; fi
"#,
        );
        write(
            &stub.join("git"),
            r#"#!/bin/sh
D="$(dirname "$0")"
case "$1" in
  ls-remote)
    echo ls-remote >> "$D/git.calls"
    n=$(cat "$D/ls-fails")
    if [ "$n" -gt 0 ]; then
      echo $((n - 1)) > "$D/ls-fails"
      echo "fatal: unable to access 'https://github.com/NousResearch/hermes-agent.git/': Recv failure: Connection reset by peer" >&2
      exit 128
    fi
    printf 'a\trefs/tags/v0.22.3\nb\trefs/tags/v0.22.4\nc\trefs/tags/v0.22.5\n' ;;
  clone)
    for a in "$@"; do last=$a; done
    mkdir -p "$last" ;;
esac
"#,
        );
        std::fs::write(stub.join("ls-fails"), format!("{ls_fails}\n")).unwrap();
        let uv = prefix.join("tools/uv/uv");
        write(
            &uv,
            r#"#!/bin/sh
D="$(dirname "$0")"
case "$1" in
  venv) mkdir -p "$4/bin" ;;
  pip)
    for a in "$@"; do last=$a; done
    t=${last##*src-}
    if grep -qx "$t" "$D/refuse"; then
      echo "error: No solution found when resolving dependencies:"
      echo "  Because hermes-agent==$t depends on pillow==1.0, we can conclude that it cannot be used."
      exit 1
    fi ;;
esac
"#,
        );
        std::fs::write(prefix.join("tools/uv/refuse"), refuse.join("\n") + "\n").unwrap();
    }

    #[cfg(unix)]
    fn hermes_cx(t: &Path, ls_fails: u32, refuse: &[&str]) -> (Prefix, PathBuf) {
        let prefix = Prefix::create(&t.join("p"), t, None).unwrap();
        let stub = t.join("stub");
        std::fs::create_dir(&stub).unwrap();
        hermes_stubs(&stub, &prefix, ls_fails, refuse);
        (prefix, stub)
    }

    #[cfg(unix)]
    #[test]
    fn a_download_retries_every_error_and_bounds_each_try() {
        let t = tempfile::tempdir().unwrap();
        let (prefix, stub) = hermes_cx(t.path(), 0, &[]);
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub.clone()],
        };
        let dest = prefix.join("tools/uv.tar.gz");
        cx.download("uv", "https://example.invalid/uv.tar.gz", &dest)
            .unwrap();
        let args = std::fs::read_to_string(stub.join("curl.args")).unwrap();
        // A reset connection (curl 35, 56) is not "transient" to a plain --retry.
        assert!(
            args.contains(&RETRY_EVERY_ERROR.join(" ")),
            "the download does not retry every error: {args}"
        );
        assert!(args.contains("--retry-all-errors"), "{args}");
        assert!(args.contains("--connect-timeout"), "{args}");
    }

    #[cfg(unix)]
    #[test]
    fn a_tag_list_that_fails_once_still_walks_back() {
        let t = tempfile::tempdir().unwrap();
        let (prefix, stub) = hermes_cx(t.path(), 1, &["v0.22.5"]);
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub.clone()],
        };
        let got = cx.install("hermes", &Install::HermesRelease).unwrap();
        assert_eq!(
            got.bin_dirs,
            [prefix.join("inst/hermes/venv-v0.22.4/bin")],
            "{:?}",
            got.notes
        );
        assert_eq!(got.notes.len(), 1, "{:?}", got.notes);
        assert!(
            got.notes[0].contains("v0.22.5 does not install upstream")
                && got.notes[0].contains("tested v0.22.4"),
            "{:?}",
            got.notes
        );
        let calls = std::fs::read_to_string(stub.join("git.calls")).unwrap();
        assert_eq!(calls.lines().count(), 2, "{calls}");
    }

    #[cfg(unix)]
    #[test]
    fn a_tag_list_that_never_comes_is_named_not_blamed_on_upstream() {
        let t = tempfile::tempdir().unwrap();
        let (prefix, stub) = hermes_cx(t.path(), 99, &["v0.22.5"]);
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub.clone()],
        };
        let e = cx.install("hermes", &Install::HermesRelease).unwrap_err();
        assert!(
            e.starts_with("could not list hermes releases (")
                && e.contains("Connection reset by peer")
                && e.contains("), and v0.22.5 does not install upstream (uv: hermes-agent==v0.22.5 depends on pillow==1.0)"),
            "{e}"
        );
        assert!(!e.contains("no release of the last"), "{e}");
        assert!(
            !upstream_refused(&e),
            "a tag list that never came is not upstream: {e}"
        );
        assert!(!e.contains('\n'), "one line: {e}");
        let calls = std::fs::read_to_string(stub.join("git.calls")).unwrap();
        assert_eq!(calls.lines().count(), 3, "three tries: {calls}");
    }

    #[cfg(unix)]
    #[test]
    fn every_release_refused_upstream_reads_as_upstream() {
        let t = tempfile::tempdir().unwrap();
        let (prefix, stub) = hermes_cx(t.path(), 0, &["v0.22.3", "v0.22.4", "v0.22.5"]);
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub],
        };
        let e = cx.install("hermes", &Install::HermesRelease).unwrap_err();
        assert!(
            e.starts_with("no release of the last 3 installs upstream: v0.22.5: "),
            "{e}"
        );
        assert!(upstream_refused(&e), "{e}");
        assert!(!upstream_refused("uv: download failed"));
    }

    #[cfg(unix)]
    #[test]
    fn a_latest_that_installs_without_a_tag_list_warns_that_there_was_no_walk_back() {
        let t = tempfile::tempdir().unwrap();
        let (prefix, stub) = hermes_cx(t.path(), 99, &[]);
        let cx = InstallCx {
            prefix: &prefix,
            path_first: vec![stub],
        };
        let got = cx.install("hermes", &Install::HermesRelease).unwrap();
        assert_eq!(got.bin_dirs, [prefix.join("inst/hermes/venv-v0.22.5/bin")]);
        assert_eq!(got.notes.len(), 1, "{:?}", got.notes);
        assert!(
            got.notes[0].contains("could not list hermes releases")
                && got.notes[0].contains("Connection reset by peer")
                && got.notes[0].contains("v0.22.5"),
            "{:?}",
            got.notes
        );
    }
}
