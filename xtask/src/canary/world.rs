//! A scratch world: a HOME, a kenari home, a launch directory and a private fake gateway
//! (a uniquely named copy of `kenari-fakegw`, so nothing that kills processes by name can
//! touch it, and it can be killed by pid). Nothing in a world points at a real endpoint.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kenari_fakegw::Recorded;

use super::prefix::Prefix;
use super::proc::{self, MARKER};
use super::verdict::Child as KeyChild;
use super::watch::{bytes_have_stand_in, scan_bytes};

/// The two binaries under test.
#[derive(Debug, Clone)]
pub struct Bins {
    pub kenari: PathBuf,
    pub fakegw: PathBuf,
}

/// Use the binaries given, or build `kenari` and `kenari-fakegw` (throttled, `-j 4`).
pub fn ensure_bins(
    root: &Path,
    kenari: Option<&Path>,
    fakegw: Option<&Path>,
) -> Result<Bins, String> {
    if kenari.is_none() || fakegw.is_none() {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        eprintln!("canary: building kenari and kenari-fakegw (cargo build -j 4)");
        let status = proc::throttled(cargo)
            .args(["build", "-j", "4", "-p", "kenari", "-p", "kenari-fakegw"])
            .current_dir(root)
            .status()
            .map_err(|e| format!("cannot run cargo: {e}"))?;
        if !status.success() {
            return Err("cargo build -p kenari -p kenari-fakegw failed".into());
        }
    }
    let target = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => root.join(dir),
        None => root.join("target"),
    };
    let built = |name: &str| {
        target
            .join("debug")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    };
    let absolute = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let bins = Bins {
        kenari: kenari.map_or_else(|| built("kenari"), absolute),
        fakegw: fakegw.map_or_else(|| built("kenari-fakegw"), absolute),
    };
    for path in [&bins.kenari, &bins.fakegw] {
        if !path.is_file() {
            return Err(format!("{} does not exist", path.display()));
        }
    }
    Ok(bins)
}

pub struct WorldSpec<'a> {
    pub name: &'a str,
    pub prefix: &'a Prefix,
    pub bins: &'a Bins,
    /// The `/v1/models` body the gateway serves.
    pub fixture: PathBuf,
    /// Directories put first on the PATH of every command in the world.
    pub path_dirs: Vec<PathBuf>,
    /// Variables every command in the world gets (an installer's `JUNIE_DATA`).
    pub env: Vec<(String, String)>,
    /// Fake gateway `--script` value (default `text:pong`).
    pub script: Option<&'a str>,
}

/// Worlds that exist: (token, pid of the gateway), so an interrupt can clean up after them.
static WORLDS: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());

fn worlds() -> std::sync::MutexGuard<'static, Vec<(String, u32)>> {
    WORLDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The tokens of the worlds that exist now.
#[cfg(test)]
pub fn world_tokens() -> Vec<String> {
    worlds().iter().map(|(t, _)| t.clone()).collect()
}

/// Kill every world's gateway and everything marked with its token. For an interrupt.
pub fn reap_all() {
    let all = worlds().clone();
    for (token, gateway) in all {
        #[cfg(unix)]
        {
            use rustix::process::{kill_process, Pid, Signal};
            if let Some(pid) = i32::try_from(gateway).ok().and_then(Pid::from_raw) {
                let _ = kill_process(pid, Signal::KILL);
            }
        }
        #[cfg(not(unix))]
        let _ = gateway;
        proc::reap_marked(&token);
    }
}

pub struct World {
    pub root: PathBuf,
    pub home: PathBuf,
    pub kenari_home: PathBuf,
    pub work: PathBuf,
    pub port: u16,
    pub key: String,
    token: String,
    tmp: PathBuf,
    path: std::ffi::OsString,
    env: Vec<(String, String)>,
    kenari_bin: PathBuf,
    gateway: Option<Child>,
}

impl World {
    pub fn start(spec: &WorldSpec<'_>) -> Result<World, String> {
        let root = spec.prefix.join("worlds").join(spec.name);
        let _ = std::fs::remove_dir_all(&root);
        let (home, kenari_home, work) = (root.join("home"), root.join("kenari"), root.join("work"));
        let tmp = spec.prefix.join("tmp");
        for dir in [
            &home,
            &kenari_home,
            &work,
            &root.join("logs"),
            &tmp,
            &spec.prefix.join("bin"),
        ] {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        // Unique per world, not per name: two worlds of one name (parallel tests) must not
        // reap each other's processes.
        static SEQUENCE: AtomicU32 = AtomicU32::new(0);
        let token = format!(
            "{}-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::SeqCst),
            spec.name
        );
        let key = fresh_key()?;

        // A copy of the gateway under a name nothing else has.
        let copy = spec.prefix.join("bin").join(format!(
            "kenari-fakegw-canary-{}-{}{}",
            std::process::id(),
            spec.name,
            std::env::consts::EXE_SUFFIX
        ));
        std::fs::copy(&spec.bins.fakegw, &copy)
            .map_err(|e| format!("cannot copy the fake gateway to {}: {e}", copy.display()))?;

        let mut path_dirs: Vec<PathBuf> = spec.path_dirs.clone();
        if let Some(inherited) = std::env::var_os("PATH") {
            path_dirs.extend(std::env::split_paths(&inherited));
        }
        let path = std::env::join_paths(path_dirs).map_err(|e| format!("bad PATH: {e}"))?;

        let mut world = World {
            root: root.clone(),
            home,
            kenari_home,
            work,
            port: 0,
            key,
            token,
            tmp,
            path,
            env: spec.env.clone(),
            kenari_bin: spec.bins.kenari.clone(),
            gateway: None,
        };

        let out = root.join("gw.out");
        // The copy was just written. Another thread of this process that forks before its
        // child execs holds the written file open for that moment, and executing it then
        // fails with "Text file busy" (ETXTBSY). That passes at once, so try again.
        let mut attempt = 0;
        world.port = loop {
            attempt += 1;
            let file = std::fs::File::create(&out)
                .map_err(|e| format!("cannot create {}: {e}", out.display()))?;
            let mut gw = proc::throttled(&copy);
            gw.arg("--fixture")
                .arg(&spec.fixture)
                .args(["--port", "0", "--record"])
                .arg(root.join("rec.jsonl"))
                .args(["--script", spec.script.unwrap_or("text:pong")])
                .stdin(Stdio::null())
                .stdout(Stdio::from(file.try_clone().map_err(|e| e.to_string())?))
                .stderr(Stdio::from(file));
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut gw, 0);
            let started = match gw.spawn() {
                Ok(child) => child,
                Err(e) if attempt < 5 && text_file_busy(&e.to_string()) => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                Err(e) => return Err(format!("cannot start the fake gateway: {e}")),
            };
            worlds().push((world.token.clone(), started.id()));
            world.gateway = Some(started);
            let gateway = world.gateway.as_mut().expect("just set");
            match wait_for_port(&out, gateway, Duration::from_secs(20)) {
                Ok(port) => break port,
                Err(why) if attempt < 5 && text_file_busy(&why) => {
                    if let Some(mut gone) = world.gateway.take() {
                        let pid = gone.id();
                        let _ = gone.kill();
                        let _ = gone.wait();
                        worlds().retain(|(t, p)| !(*t == world.token && *p == pid));
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(why) => return Err(why),
            }
        };

        // Log in with the fake key (the fake gateway takes any `kn-` string as a login key).
        let login = world.kenari(&["login", "--api-key"]);
        let exit = proc::run(
            login,
            Some(&format!("{}\n", world.key)),
            Duration::from_secs(60),
            &world.log("login.log"),
        )
        .map_err(|e| format!("cannot run kenari login: {e}"))?;
        if exit != super::verdict::Exit::Code(0) {
            return Err(format!(
                "kenari login against the fake gateway failed: {}",
                proc::tail(&world.log("login.log"), 600)
            ));
        }
        Ok(world)
    }

    fn base(&self, program: impl AsRef<OsStr>) -> Command {
        let mut cmd = proc::throttled(program);
        cmd.env_clear()
            .env("PATH", &self.path)
            .env("HOME", &self.home)
            .env("TMPDIR", &self.tmp)
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .env(MARKER, &self.token)
            .current_dir(&self.work);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    /// `kenari <args>` in this world, with kenari's own variables set.
    pub fn kenari(&self, args: &[&str]) -> Command {
        let mut cmd = self.base(&self.kenari_bin);
        cmd.args(args)
            .env("KENARI_HOME", &self.kenari_home)
            .env("KENARI_BASE_URL", self.gateway_url())
            .env("KENARI_ALLOW_HTTP", "1")
            .env("KENARI_CREDENTIAL_STORE", "file")
            // The forced file store still clears the keychain on `remove`, under the real
            // `kenari` service: on a runner with a real user keychain (such as the macOS
            // runner), that would delete existing child keys. The canary never opens the
            // keychain.
            .env("KENARI_NO_KEYCHAIN", "1")
            .env("HOSTNAME", "canaryhost");
        cmd
    }

    /// `program args` in this world, with none of kenari's variables: what a person's own
    /// shell gives a program they start by hand.
    pub fn plain(&self, program: &str, args: &[&str]) -> Command {
        let mut cmd = self.base(program);
        cmd.args(args);
        cmd
    }

    fn gateway_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Kill whatever the world left running, daemons included.
    pub fn reap(&self) -> usize {
        proc::reap_marked(&self.token)
    }

    pub fn log(&self, name: &str) -> PathBuf {
        self.root.join("logs").join(name)
    }

    /// kenari's run directory (`<kenari home>/run`).
    pub fn run_dir(&self) -> PathBuf {
        self.kenari_home.join("run")
    }

    pub fn records(&self) -> Vec<Recorded> {
        std::fs::read_to_string(self.root.join("rec.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// Replace `{home}`, `{work}`, `{world}` and `{gateway}` in a recipe's text.
    pub fn expand(&self, template: &str) -> String {
        template
            .replace("{home}", &self.home.to_string_lossy())
            .replace("{work}", &self.work.to_string_lossy())
            .replace("{world}", &self.root.to_string_lossy())
            .replace("{gateway}", &self.gateway_url())
    }

    /// Paths (relative to the world) of files that hold the key or its hex part, anywhere in
    /// the world except kenari's own directory.
    pub fn files_with_key(&self, key: &str) -> Vec<String> {
        scan_for_key(&self.root, key, std::slice::from_ref(&self.kenari_home))
    }

    /// Scan the world (outside kenari's own directory) for files holding a per-launch
    /// stand-in, recording any unreadable paths or oversized files as well.
    pub fn files_with_stand_in(&self) -> WorldScan {
        scan_for_stand_in(&self.root, std::slice::from_ref(&self.kenari_home))
    }

    /// The active child keys the gateway lists for the login key.
    pub fn children(&self) -> Result<Vec<KeyChild>, String> {
        let (status, body) = http(self.port, "GET", "/v1/account/keys", Some(&self.key), None)?;
        if status != 200 {
            return Err(format!("listing child keys answered {status}: {body}"));
        }
        let json: serde_json::Value =
            serde_json::from_str(&body).map_err(|e| format!("bad key list: {e}"))?;
        let list = json
            .get("data")
            .and_then(|d| d.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(list
            .iter()
            .map(|c| KeyChild {
                id: c["id"].as_str().unwrap_or_default().to_owned(),
                label: c["label"].as_str().unwrap_or_default().to_owned(),
                active: c.get("active").and_then(|a| a.as_bool()).unwrap_or(true),
            })
            .collect())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        worlds().retain(|(t, _)| *t != self.token);
        if let Some(mut gw) = self.gateway.take() {
            let _ = gw.kill();
            let _ = gw.wait();
        }
        proc::reap_marked(&self.token);
    }
}

fn fresh_key() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| format!("no randomness: {e}"))?;
    Ok(format!(
        "kn-{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

/// Whether an error says the executable was still open for writing (ETXTBSY).
fn text_file_busy(message: &str) -> bool {
    message.contains("Text file busy") || message.contains("os error 26")
}

/// The port in `listening on http://127.0.0.1:<port>`, once the gateway has printed it. A
/// gateway that exits first is reported at once.
fn wait_for_port(
    out: &Path,
    gateway: &mut std::process::Child,
    timeout: Duration,
) -> Result<u16, String> {
    let started = Instant::now();
    loop {
        let text = std::fs::read_to_string(out).unwrap_or_default();
        if let Some(port) = text
            .lines()
            .find_map(|l| l.split("127.0.0.1:").nth(1))
            .and_then(|rest| rest.trim().parse::<u16>().ok())
        {
            return Ok(port);
        }
        let exited = matches!(gateway.try_wait(), Ok(Some(_)));
        if exited || started.elapsed() > timeout {
            let text = std::fs::read_to_string(out).unwrap_or(text);
            return Err(format!("the fake gateway did not report a port: {text}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Files larger than this are not scanned during a world scan and are reported as unread.
pub const MAX_WORLD_FILE: u64 = 512 << 20;

const SCAN_CHUNK: usize = 1 << 20;
const SCAN_OVERLAP: usize = 128;

fn file_matches_chunked(
    path: &Path,
    chunk: usize,
    overlap: usize,
    predicate: &impl Fn(&[u8]) -> bool,
) -> std::io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; overlap + chunk];
    let mut carry = 0usize;
    loop {
        let n = file.read(&mut buf[carry..])?;
        if n == 0 {
            return Ok(false);
        }
        let total = carry + n;
        if predicate(&buf[..total]) {
            return Ok(true);
        }
        let keep = total.min(overlap);
        buf.copy_within(total - keep..total, 0);
        carry = keep;
    }
}

/// Result of scanning a scratch world directory.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorldScan {
    pub hits: Vec<String>,
    /// Directories or files that could not be inspected (unreadable or over the size cap).
    pub unread: Vec<String>,
}

/// Files under `dir` (not following links, not entering `skip`) matching `predicate`,
/// relative to `dir`, sorted. Unreadable directories or files and files over `max_file`
/// are recorded in `unread` rather than skipped silently.
fn scan_files_with_cap(
    dir: &Path,
    skip: &[PathBuf],
    max_file: u64,
    predicate: &impl Fn(&[u8]) -> bool,
) -> WorldScan {
    fn rel(base: &Path, path: &Path) -> String {
        let r = path
            .strip_prefix(base)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if r.is_empty() {
            ".".into()
        } else {
            r
        }
    }
    fn walk(
        base: &Path,
        dir: &Path,
        skip: &[PathBuf],
        max_file: u64,
        predicate: &impl Fn(&[u8]) -> bool,
        out: &mut WorldScan,
    ) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                out.unread.push(format!("{} ({err})", rel(base, dir)));
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    out.unread.push(format!("{} ({err})", rel(base, dir)));
                    continue;
                }
            };
            let path = entry.path();
            if skip.iter().any(|s| path.starts_with(s)) {
                continue;
            }
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) => {
                    out.unread.push(format!("{} ({err})", rel(base, &path)));
                    continue;
                }
            };
            if meta.is_dir() {
                walk(base, &path, skip, max_file, predicate, out);
            } else if meta.is_file() {
                if meta.len() > max_file {
                    out.unread.push(format!(
                        "{} ({} bytes, over {max_file}-byte cap)",
                        rel(base, &path),
                        meta.len()
                    ));
                } else {
                    match file_matches_chunked(&path, SCAN_CHUNK, SCAN_OVERLAP, predicate) {
                        Ok(true) => out.hits.push(rel(base, &path)),
                        Ok(false) => {}
                        Err(err) => {
                            out.unread.push(format!("{} ({err})", rel(base, &path)));
                        }
                    }
                }
            }
        }
    }
    let mut out = WorldScan::default();
    walk(dir, dir, skip, max_file, predicate, &mut out);
    out.hits.sort();
    out.unread.sort();
    out
}

/// Files under `dir` (not following links, not entering `skip`) that hold `key` or its hex
/// part, relative to `dir`, sorted. A file over 512 MiB is not read.
pub fn scan_for_key(dir: &Path, key: &str, skip: &[PathBuf]) -> Vec<String> {
    scan_files_with_cap(dir, skip, MAX_WORLD_FILE, &|bytes| {
        let found = scan_bytes(bytes, key);
        found.key || found.tail
    })
    .hits
}

/// Files under `dir` (not following links, not entering `skip`) that hold a per-launch
/// stand-in, relative to `dir`, sorted, together with any unreadable or oversized entries.
pub fn scan_for_stand_in(dir: &Path, skip: &[PathBuf]) -> WorldScan {
    scan_files_with_cap(dir, skip, MAX_WORLD_FILE, &bytes_have_stand_in)
}

/// One HTTP request to 127.0.0.1:`port`; the status and the body.
pub fn http(
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    let mut request =
        format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(token) = bearer {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
    } else {
        request.push_str("\r\n");
    }
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read: {e}"))?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no HTTP response")?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("no HTTP status")?;
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        unchunk(body)
    } else {
        body.to_owned()
    };
    Ok((status, body))
}

fn unchunk(mut rest: &str) -> String {
    let mut out = String::new();
    while let Some((size, after)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::canary::proc;
    use std::sync::OnceLock;
    use std::time::Duration;

    /// The workspace root of this checkout.
    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn bins() -> &'static Bins {
        static BINS: OnceLock<Bins> = OnceLock::new();
        BINS.get_or_init(|| {
            ensure_bins(&root(), None, None).expect("build kenari and kenari-fakegw")
        })
    }

    fn fixture() -> PathBuf {
        root().join("crates/kenari-core/fixtures/catalog/live-2026-10-07.json")
    }

    fn start(dir: &Path, name: &str) -> (Prefix, World) {
        let prefix = Prefix::create(&dir.join("prefix"), dir, None).unwrap();
        let spec = WorldSpec {
            name,
            prefix: &prefix,
            bins: bins(),
            fixture: fixture(),
            path_dirs: Vec::new(),
            env: vec![("SENTINEL_FROM_SPEC".into(), "yes".into())],
            script: None,
        };
        let world = World::start(&spec).expect("start a world");
        (prefix, world)
    }

    fn run_text(world: &World, cmd: Command) -> (crate::canary::verdict::Exit, String) {
        let log = world.log(&format!("t-{}.log", std::process::id()));
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&log);
        let exit = proc::run(cmd, None, Duration::from_secs(60), &log).unwrap();
        (exit, std::fs::read_to_string(&log).unwrap_or_default())
    }

    #[test]
    fn a_world_has_a_private_gateway_a_login_and_dies_with_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let (prefix, world) = start(dir.path(), "w1");
        assert!(world.port > 1024);
        assert!(world.key.starts_with("kn-") && world.key.len() == 51);
        let copy = std::fs::read_dir(prefix.join("bin"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .find(|n| n.starts_with("kenari-fakegw-canary-"))
            .expect("a uniquely named copy of the gateway");
        assert!(copy.contains(&std::process::id().to_string()), "{copy}");
        assert!(
            world.kenari_home.join("config/credentials").is_file(),
            "logged in"
        );
        let (code, text) = run_text(&world, world.kenari(&["harnesses", "--json"]));
        assert_eq!(code, crate::canary::verdict::Exit::Code(0), "{text}");
        let port = world.port;
        assert!(http(port, "GET", "/v1/models", None, None).unwrap().0 == 200);
        drop(world);
        assert!(
            http(port, "GET", "/v1/models", None, None).is_err(),
            "the gateway outlived its world"
        );
    }

    #[test]
    fn commands_get_a_clean_environment_and_plain_ones_none_of_kenari() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w2");
        let (_, env) = run_text(&world, world.plain("env", &[]));
        assert!(
            env.contains(&format!("HOME={}", world.home.display())),
            "{env}"
        );
        assert!(env.contains("SENTINEL_FROM_SPEC=yes"));
        assert!(env.contains("KENARI_CANARY_WORLD="));
        assert!(
            !env.contains("CARGO_MANIFEST_DIR"),
            "the parent's environment leaked in"
        );
        assert!(
            !env.contains("KENARI_BASE_URL") && !env.contains("KENARI_HOME"),
            "{env}"
        );
        let (_, env) = run_text(&world, world.kenari(&["--help"]));
        assert!(!env.is_empty());
        let mut with = world.kenari(&[]);
        let _ = &mut with;
        let envs: Vec<_> = world
            .kenari(&[])
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for want in [
            "KENARI_HOME",
            "KENARI_BASE_URL",
            "KENARI_ALLOW_HTTP",
            "KENARI_CREDENTIAL_STORE",
            "KENARI_NO_KEYCHAIN",
            "HOME",
            "PATH",
        ] {
            assert!(
                envs.iter().any(|k| k == want),
                "{want} missing from {envs:?}"
            );
        }
        assert!(!envs.iter().any(|k| k == "KENARI_API_KEY"));
    }

    #[test]
    fn binaries_given_by_a_relative_path_are_made_absolute() {
        // The commands run in the world's work directory, so a relative path would not resolve.
        let rel_kenari =
            Path::new("target/debug").join(format!("kenari{}", std::env::consts::EXE_SUFFIX));
        let rel_gw = Path::new("target/debug")
            .join(format!("kenari-fakegw{}", std::env::consts::EXE_SUFFIX));
        let bins = ensure_bins(&root(), Some(&rel_kenari), Some(&rel_gw));
        // Relative to the working directory of the test (the xtask crate), neither exists;
        // the error names an absolute path rather than the relative one.
        let e = bins.unwrap_err();
        assert!(
            Path::new(e.trim_end_matches(" does not exist")).is_absolute(),
            "{e}"
        );
    }

    #[test]
    fn reaping_a_world_kills_what_it_left_running_but_not_its_own_gateway() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w6");
        let mut stray = world.plain("sleep", &["60"]);
        let mut child = stray
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        if cfg!(target_os = "linux") {
            assert!(
                world.reap() >= 1,
                "the stray process carries the world's marker"
            );
            let _ = child.wait();
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
        let (status, _) = http(world.port, "GET", "/v1/models", None, None)
            .expect("the gateway was reaped with the strays");
        assert_eq!(status, 200);
    }

    #[test]
    fn a_world_is_registered_for_an_interrupt_while_it_lives() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w0");
        let token = world.token.clone();
        assert!(world_tokens().contains(&token));
        drop(world);
        assert!(!world_tokens().contains(&token));
    }

    #[test]
    fn templates_expand_to_the_world() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w3");
        let out = world.expand("{home}|{work}|{world}|{gateway}");
        assert_eq!(
            out,
            format!(
                "{}|{}|{}|http://127.0.0.1:{}",
                world.home.display(),
                world.work.display(),
                world.root.display(),
                world.port
            )
        );
    }

    #[test]
    fn the_key_is_found_in_the_world_but_not_in_kenari_s_own_directory() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w4");
        std::fs::create_dir_all(world.home.join(".config/x")).unwrap();
        std::fs::write(
            world.home.join(".config/x/leak.json"),
            format!("{{\"k\":\"{}\"}}", world.key),
        )
        .unwrap();
        std::fs::write(world.work.join("clean.txt"), "nothing").unwrap();
        let hits = world.files_with_key(&world.key);
        assert_eq!(
            hits,
            ["home/.config/x/leak.json"],
            "the credentials file holds the key but is kenari's own"
        );
        assert!(
            std::fs::read_to_string(world.kenari_home.join("config/credentials"))
                .unwrap()
                .contains(&world.key)
        );
    }

    #[test]
    fn a_stand_in_written_anywhere_in_the_world_is_found_outside_kenari_home() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w4b");
        let stand_in = "kenari-router-0123456789abcdef0123456789abcdef0123456789abcdef";
        std::fs::create_dir_all(world.home.join(".dsh")).unwrap();
        std::fs::write(world.home.join(".dsh/leaked.yml"), stand_in).unwrap();
        std::fs::write(world.kenari_home.join("ignored.txt"), stand_in).unwrap();
        let scan = world.files_with_stand_in();
        assert_eq!(scan.hits, ["home/.dsh/leaked.yml"]);
        assert!(scan.unread.is_empty(), "{:?}", scan.unread);
    }

    #[test]
    fn world_scan_reports_oversized_files_and_unreadable_paths() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        // A stand-in straddling a chunk boundary is still found by the streaming scanner.
        let boundary = dir.path().join("boundary.bin");
        let mut data = vec![b'x'; 26];
        data.extend_from_slice(b"kenari-router-abcdef0123456789");
        data.extend_from_slice(&[b'y'; 40]);
        std::fs::write(&boundary, &data).unwrap();
        assert!(file_matches_chunked(&boundary, 32, 32, &bytes_have_stand_in).unwrap());

        std::fs::write(dir.path().join("small.txt"), "ok").unwrap();
        std::fs::write(dir.path().join("big.bin"), vec![b'a'; 64]).unwrap();
        let scan = scan_files_with_cap(dir.path(), &[], 16, &bytes_have_stand_in);
        assert!(scan.hits.is_empty());
        assert_eq!(scan.unread.len(), 2, "{:?}", scan.unread);
        assert!(
            scan.unread
                .iter()
                .any(|u| u.contains("big.bin") && u.contains("16-byte cap")),
            "{:?}",
            scan.unread
        );

        let missing = scan_files_with_cap(
            &dir.path().join("no-such-dir"),
            &[],
            MAX_WORLD_FILE,
            &bytes_have_stand_in,
        );
        assert_eq!(missing.unread.len(), 1, "{:?}", missing.unread);

        if !rustix::process::geteuid().is_root() {
            let locked_dir = dir.path().join("locked_dir");
            std::fs::create_dir(&locked_dir).unwrap();
            let locked_file = dir.path().join("locked_file.txt");
            std::fs::write(&locked_file, "secret").unwrap();
            std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
            std::fs::set_permissions(&locked_file, std::fs::Permissions::from_mode(0o000)).unwrap();
            let scan = scan_files_with_cap(dir.path(), &[], MAX_WORLD_FILE, &bytes_have_stand_in);
            std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(&locked_file, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(
                scan.unread.iter().any(|u| u.starts_with("locked_dir ")),
                "{:?}",
                scan.unread
            );
            assert!(
                scan.unread
                    .iter()
                    .any(|u| u.starts_with("locked_file.txt ")),
                "{:?}",
                scan.unread
            );
        }
    }

    #[test]
    fn requests_the_gateway_recorded_are_read_back_and_children_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, world) = start(dir.path(), "w5");
        let (status, _) = http(world.port, "GET", "/v1/models", None, None).unwrap();
        assert_eq!(status, 200);
        let recs = world.records();
        assert!(
            recs.iter()
                .any(|r| r.method == "GET" && r.path == "/v1/models"),
            "{recs:?}"
        );
        assert!(world.children().unwrap().is_empty());
        let (status, body) = http(
            world.port,
            "POST",
            "/v1/account/keys",
            Some(&world.key),
            Some(r#"{"tool":"kilo","host":"canaryhost"}"#),
        )
        .unwrap();
        assert!(status == 200 || status == 201, "{status} {body}");
        let kids = world.children().unwrap();
        assert_eq!(kids.len(), 1);
        assert!(kids[0].label.contains("kilo") && kids[0].active, "{kids:?}");
    }
}
