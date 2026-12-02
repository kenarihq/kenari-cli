//! Shared helpers for the integration tests: an isolated kenari home, the fake gateway,
//! and a tiny canned HTTP server for the endpoints the fake gateway does not have.

#![allow(dead_code)]

pub mod persist;
#[cfg(unix)]
pub mod pty;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use assert_cmd::Command;

use kenari_fakegw::{FakeGateway, Handle, Options, Script};
use tempfile::TempDir;

pub const KEY: &str = "kn-testkey1234abcdWXYZ";
pub const KEY_MASKED: &str = "kn-test…WXYZ";

/// A `KENARI_HOME` in a temp dir, with every other ambient setting removed.
pub struct Home {
    dir: TempDir,
    base_url: Option<String>,
    keychain_service: String,
}

impl Home {
    pub fn new() -> Home {
        Home {
            dir: TempDir::new().unwrap(),
            base_url: None,
            keychain_service: unique_keychain_service(),
        }
    }

    pub fn with_gateway(url: &str) -> Home {
        let mut home = Home::new();
        home.base_url = Some(url.to_string());
        home
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn credentials_file(&self) -> PathBuf {
        self.path().join("config").join("credentials")
    }

    pub fn config_file(&self) -> PathBuf {
        self.path().join("config").join("config.toml")
    }

    pub fn set_gateway(&mut self, url: &str) {
        self.base_url = Some(url.to_string());
    }

    /// `kenari <args>` with a clean environment pointing at this home.
    pub fn kenari(&self, args: &[&str]) -> Command {
        Command::from_std(self.std_command(args))
    }

    /// The same command as a plain `std::process::Command`, for tests that drive a
    /// running process.
    pub fn std_command(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_kenari"));
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("KENARI_HOME", self.path())
            .env("KENARI_CREDENTIAL_STORE", "file")
            // Logout clears the keychain too, so every run gets its own service name and
            // can never read or delete a developer's real `kenari` entry.
            .env("KENARI_KEYCHAIN_SERVICE", &self.keychain_service)
            // And no run opens the real keychain at all: on a Mac or a Windows PC the tests
            // run as a real account, and a delete is a keychain call too.
            .env("KENARI_NO_KEYCHAIN", "1")
            .env("KENARI_ALLOW_HTTP", "1")
            .current_dir(self.path())
            .args(args);
        isolate_profile(&mut cmd, self.path());
        if let Some(url) = &self.base_url {
            cmd.env("KENARI_BASE_URL", url);
        }
        cmd
    }

    /// `kenari <args>` that can find only the programs in `bin`. Detection looks for the
    /// harnesses on PATH, so a test that is not about them must not depend on what the
    /// machine running it happens to have installed.
    pub fn kenari_with_path(&self, bin: &Path, args: &[&str]) -> Command {
        let mut cmd = self.std_command(args);
        cmd.env("PATH", bin);
        Command::from_std(cmd)
    }

    /// A PATH directory with nothing in it.
    pub fn empty_bin(&self) -> PathBuf {
        let bin = self.path().join("empty-bin");
        std::fs::create_dir_all(&bin).unwrap();
        bin
    }

    /// A PATH directory holding one fake program that answers `--version` with
    /// `version_output` and exits 0 for anything else (a shell script on Unix, a `.cmd` file
    /// on Windows). `version_output` has none of `%&|<>^"` in it.
    pub fn bin_with_tool(&self, name: &str, version_output: &str) -> PathBuf {
        let bin = self.path().join("tool-bin");
        std::fs::create_dir_all(&bin).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version_output}'; fi\nexit 0\n"
            );
            let file = bin.join(name);
            std::fs::write(&file, script).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(not(unix))]
        std::fs::write(
            bin.join(format!("{name}.cmd")),
            // No parentheses block around the echo: the version text may hold some.
            format!(
                "@echo off\r\nif \"%~1\"==\"--version\" echo {version_output}\r\nexit /b 0\r\n"
            ),
        )
        .unwrap();
        bin
    }

    /// Like [`Home::bin_with_tool`], but the version it reports is `version_output` only when
    /// neither `MY_COPY` nor `KENARI_API_KEY` is in its environment; otherwise it says `leaked`.
    pub fn bin_with_leak_check(&self, name: &str, version_output: &str) -> PathBuf {
        #[cfg(unix)]
        {
            self.bin_with_script(
                name,
                &format!(
                    "if [ -n \"$MY_COPY$KENARI_API_KEY\" ]; then echo leaked; else echo '{version_output}'; fi"
                ),
            )
        }
        #[cfg(not(unix))]
        {
            let bin = self.path().join("leak-bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(
                bin.join(format!("{name}.cmd")),
                format!(
                    "@echo off\r\nif defined MY_COPY goto leaked\r\nif defined KENARI_API_KEY goto leaked\r\necho {version_output}\r\nexit /b 0\r\n:leaked\r\necho leaked\r\nexit /b 0\r\n"
                ),
            )
            .unwrap();
            bin
        }
    }

    pub fn login(&self) {
        self.kenari(&["login", "--api-key"])
            .write_stdin(format!("{KEY}\n"))
            .assert()
            .success();
    }
}

/// Point every way a program finds the user's profile at `home`. Unix reads `HOME`; Windows
/// ignores it and asks the system for the profile folder unless `USERPROFILE` says
/// otherwise, and keeps application data under `APPDATA`. `SystemRoot` is passed on because
/// Windows networking and batch files fail without it in a cleared environment.
pub fn isolate_profile(cmd: &mut std::process::Command, home: &Path) {
    cmd.env("HOME", home);
    #[cfg(windows)]
    {
        cmd.env("USERPROFILE", home)
            .env("APPDATA", home.join("AppData/Roaming"))
            .env("LOCALAPPDATA", home.join("AppData/Local"));
        for name in ["SystemRoot", "SystemDrive", "COMSPEC"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
    }
}

/// The directory the harness modules look in for per-user application settings: `~/.config`
/// on Linux, `~/Library/Application Support` on macOS, `%APPDATA%` on Windows.
pub fn app_config_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        home.join("AppData/Roaming")
    } else {
        home.join(".config")
    }
}

/// The mode the fake harness reports for a file it read (`null` where the system has no
/// modes) is the private one, 0600. Windows has no file modes: a file there is as private as
/// the directory it is in, and a run directory is inside the user's own profile.
pub fn assert_private(mode: &serde_json::Value, what: &str) {
    if cfg!(unix) {
        assert_eq!(mode, &serde_json::json!(0o600), "{what}");
    } else {
        assert!(mode.is_null(), "{what}: {mode}");
    }
}

/// A keychain service name no other run shares (`kenari-test-<pid>-<n>-<nanos>`).
fn unique_keychain_service() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "kenari-test-{}-{}-{nanos}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn live_fixture() -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../kenari-core/fixtures/catalog/live-2026-10-07.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

pub fn fake_gateway() -> Handle {
    FakeGateway::start(Options {
        models_fixture: live_fixture(),
        script: Script::Text("ok".into()),
    })
}

/// Tiny assertions so the tests read well without another dependency.
pub fn contains(haystack: &str, needle: &str) {
    assert!(
        haystack.contains(needle),
        "expected to find {needle:?} in:\n{haystack}"
    );
}

pub fn lacks(haystack: &str, needle: &str) {
    assert!(
        !haystack.contains(needle),
        "did not expect {needle:?} in:\n{haystack}"
    );
}

pub fn stdout(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).into_owned()
}

pub fn stderr(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).into_owned()
}

/// A one-purpose HTTP server on 127.0.0.1: `handler(path)` gives the status and body.
/// Runs until the test process exits.
pub fn canned_server(handler: impl Fn(&str) -> (u16, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // The whole request is read before answering: closing a socket that still has
            // unread data (a body sent in a second segment) makes the kernel reset the
            // connection, and the client then sees "connection reset by peer" instead of
            // the response.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let path = read_request(&mut stream).map_or_else(|| "/".to_string(), |r| r.path);
            let (status, body) = handler(&path);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// A server that accepts connections and never answers, for the timeout tests.
pub fn silent_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            held.push(stream);
        }
    });
    url
}

/// An origin nothing listens on.
pub fn dead_origin() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    url
}

// ---- end-to-end: fake harnesses, a native upstream ----

use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

/// Whether the example binary has to be (re)built: it is missing, or its source was
/// changed after it was built. A targeted `cargo test -p kenari --test e2e` does not build
/// examples, so an executable that merely exists can be an old one, and the tests would
/// pass against a producer that is not the one in the tree (R50).
pub fn fake_harness_is_stale(binary: &Path, source: &Path) -> bool {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    match (modified(binary), modified(source)) {
        (None, _) => true,
        (Some(built), Some(edited)) => edited > built,
        // No source to compare with (a packaged test run): what is built is what there is.
        (Some(_), None) => false,
    }
}

/// Where the `fake_harness` example was built, building it first when `cargo test` was
/// asked for one test target only (which does not build examples).
pub fn fake_harness_binary() -> PathBuf {
    static BUILD: Once = Once::new();
    let exe = std::env::current_exe().unwrap();
    // target/<profile>/deps/<test>, or target/<profile>/build/<package>/<hash>/out/<test> in
    // the build-dir layout of a newer cargo: the profile directory is the parent of the
    // nearest `deps` or `build` above the test, and the example is in its `examples`.
    let profile_dir = exe
        .ancestors()
        .skip(1)
        .find(|dir| {
            matches!(
                dir.file_name().and_then(|n| n.to_str()),
                Some("deps" | "build")
            )
        })
        .and_then(Path::parent)
        .unwrap_or_else(|| exe.parent().and_then(Path::parent).unwrap())
        .to_path_buf();
    let name = format!("fake_harness{}", std::env::consts::EXE_SUFFIX);
    let path = profile_dir.join("examples").join(name);
    BUILD.call_once(|| {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("fake_harness.rs");
        if !fake_harness_is_stale(&path, &source) {
            return;
        }
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args([
                "build",
                "--example",
                "fake_harness",
                "-p",
                "kenari",
                "-j",
                "4",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("cannot run cargo to build the fake_harness example");
        assert!(status.success(), "building the fake_harness example failed");
    });
    assert!(
        path.exists(),
        "the fake_harness example is not at {}. Run: cargo build --examples -p kenari",
        path.display()
    );
    path
}

impl Home {
    /// A PATH directory with one wrapper script per name in `kinds` (`claude`, `codex`),
    /// each running the `fake_harness` example as that harness.
    pub fn bin_with_fakes(&self, kinds: &[&str]) -> PathBuf {
        let bin = self.path().join("fake-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let harness = fake_harness_binary();
        for kind in kinds {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let file = bin.join(kind);
                std::fs::write(
                    &file,
                    format!("#!/bin/sh\nexec \"{}\" {kind} \"$@\"\n", harness.display()),
                )
                .unwrap();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            // The shape npm gives a Node tool on Windows, and what PATHEXT lookup finds.
            #[cfg(not(unix))]
            std::fs::write(
                bin.join(format!("{kind}.cmd")),
                format!("@echo off\r\n\"{}\" {kind} %*\r\n", harness.display()),
            )
            .unwrap();
        }
        bin
    }

    /// A PATH directory with a program `name` that does nothing and exits with `code`,
    /// whatever it is asked (a shell script on Unix, a `.cmd` file on Windows).
    pub fn bin_with_exit(&self, name: &str, code: i32) -> PathBuf {
        #[cfg(unix)]
        {
            self.bin_with_script(name, &format!("exit {code}"))
        }
        #[cfg(not(unix))]
        {
            let bin = self.path().join("script-bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(
                bin.join(format!("{name}.cmd")),
                format!("@echo off\r\nexit /b {code}\r\n"),
            )
            .unwrap();
            bin
        }
    }

    /// A PATH directory with a shell script `name` that runs `body`.
    #[cfg(unix)]
    pub fn bin_with_script(&self, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.path().join("script-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let file = bin.join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    /// `kenari configure <harness> --yes` with these slot flags, which must succeed.
    pub fn configure(&self, harness: &str, flags: &[&str]) {
        let mut args = vec!["configure", harness, "--yes"];
        args.extend_from_slice(flags);
        self.kenari(&args).assert().success();
    }

    pub fn scenario_file(&self, scenario: &serde_json::Value) -> PathBuf {
        let path = self.path().join("scenario.json");
        std::fs::write(&path, scenario.to_string()).unwrap();
        path
    }

    pub fn report_file(&self) -> PathBuf {
        self.path().join("report.json")
    }

    /// What the fake harness saw, as it wrote it.
    pub fn report(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.report_file())
            .unwrap_or_else(|e| panic!("the fake harness wrote no report: {e}"));
        serde_json::from_str(&text).unwrap()
    }

    /// Everything the run directory holds: empty or missing once a launch is over.
    pub fn run_dir_entries(&self) -> Vec<String> {
        match std::fs::read_dir(self.path().join("run")) {
            Ok(read) => read
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// A gateway serving these `/v1/models` entries (wire format) and answering chat requests.
pub fn gateway_with_models(models: serde_json::Value) -> Handle {
    FakeGateway::start(Options {
        models_fixture: serde_json::json!({ "object": "list", "data": models }),
        script: Script::Text("ok".into()),
    })
}

/// A request the native upstream received. Header values are as sent: this upstream is
/// a stand-in for Anthropic or OpenAI, so it must see exactly what they would.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    /// Names lowercased, values untouched, in arrival order.
    pub headers: Vec<(String, String)>,
    pub body: serde_json::Value,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A second upstream standing in for the harness's own provider. Answers every request
/// `200 {"native": true}` and records it unredacted.
pub struct NativeUpstream {
    pub url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl NativeUpstream {
    pub fn start() -> NativeUpstream {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                if let Some(request) = read_request(&mut stream) {
                    log.lock().unwrap().push(request);
                }
                let reply = r#"{"native":true}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        NativeUpstream { url, seen }
    }

    pub fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn read_request(stream: &mut std::net::TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let split = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let mut body = buf[split + 4..].to_vec();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    while body.len() < length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(Seen {
        method,
        path,
        headers,
        body: serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
    })
}

/// Whether nothing accepts connections at `url` any more.
pub fn nothing_listens_at(url: &str) -> bool {
    std::net::TcpStream::connect(url.trim_start_matches("http://")).is_err()
}

// ---- a terminal ----

/// The output of a command run under a pseudo-terminal, and its exit code.
pub struct Terminal {
    pub code: Option<i32>,
    /// Everything the command wrote, with the terminal's own echo of `input` in it.
    pub output: String,
}

#[cfg(unix)]
impl Home {
    /// `kenari <args>` with a terminal on stdin and stdout, so the interactive flows run,
    /// answered by `input` (one answer per line).
    pub fn in_terminal(&self, bin: &Path, args: &[&str], input: &str) -> Terminal {
        let mut cmd = self.std_command(args);
        cmd.env("PATH", bin)
            // A terminal turns color on, which would put escape codes into the text.
            .env("NO_COLOR", "1");
        let session = pty::run_with_input(cmd, input);
        Terminal {
            code: session.status.code(),
            output: session.output,
        }
    }
}
