//! Shared helpers for the integration tests: an isolated kenari home, the fake gateway,
//! and a tiny canned HTTP server for the endpoints the fake gateway does not have.

#![allow(dead_code)]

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
            .env("HOME", self.path())
            .env("KENARI_HOME", self.path())
            .env("KENARI_CREDENTIAL_STORE", "file")
            // Logout clears the keychain too, so every run gets its own service name and
            // can never read or delete a developer's real `kenari` entry.
            .env("KENARI_KEYCHAIN_SERVICE", &self.keychain_service)
            .env("KENARI_ALLOW_HTTP", "1")
            .current_dir(self.path())
            .args(args);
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

    /// A PATH directory holding one fake program: a shell script that answers
    /// `--version` with `version_output` and exits 0 for anything else.
    #[cfg(unix)]
    pub fn bin_with_tool(&self, name: &str, version_output: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.path().join("tool-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version_output}'; fi\nexit 0\n"
        );
        let file = bin.join(name);
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    pub fn login(&self) {
        self.kenari(&["login", "--api-key"])
            .write_stdin(format!("{KEY}\n"))
            .assert()
            .success();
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
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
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
