//! The rig of the M4 end-to-end tests: a HOME of its own with kenari's directories beside
//! it, the fake gateway with its account endpoints, and the real binary with the fake
//! persistent targets switched on (docs/m4-platform.md).

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use kenari_exec::targetkit::Snapshot;
use kenari_fakegw::{FakeGateway, Handle, LoginKind, Options, Script};
use serde_json::{json, Value};
use tempfile::TempDir;

/// The key `kenari login` stores: to the fake gateway an unknown key is the login key.
pub const LOGIN: &str = "kn-1091n1091n1091n1091n1091n1091n1091n1091n1091n10911";
pub const OTHER_LOGIN: &str = "kn-2222n2222n2222n2222n2222n2222n2222n2222n2222n22222";

pub struct Rig {
    pub dir: TempDir,
    pub gw: Handle,
    base_url: String,
    keychain_service: String,
    pub extra_env: Vec<(String, String)>,
}

impl Rig {
    pub fn new() -> Rig {
        Rig::with_gateway(
            FakeGateway::builder(options())
                .spawn()
                .expect("a fake gateway"),
        )
    }

    /// The login key starts as a dashboard key.
    pub fn with_dashboard_key() -> Rig {
        Rig::with_gateway(
            FakeGateway::builder(options())
                .login_key_kind(LoginKind::Dashboard)
                .spawn()
                .expect("a fake gateway"),
        )
    }

    pub fn with_gateway(gw: Handle) -> Rig {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        let base_url = gw.url();
        Rig {
            dir,
            gw,
            base_url,
            keychain_service: format!(
                "kenari-test-persist-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ),
            extra_env: Vec::new(),
        }
    }

    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    pub fn kenari_home(&self) -> PathBuf {
        self.dir.path().join("kenari")
    }

    pub fn bin(&self) -> PathBuf {
        self.dir.path().join("bin")
    }

    /// `rel` (written with `/`) below HOME, joined component by component so the path has
    /// the separators of the system: kenari prints paths that way, and tests look for them.
    pub fn at(&self, rel: &str) -> PathBuf {
        self.home().join(rel.split('/').collect::<PathBuf>())
    }

    pub fn std_command(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_kenari"));
        cmd.env_clear()
            .env("PATH", self.bin())
            .env("KENARI_HOME", self.kenari_home())
            .env("KENARI_CREDENTIAL_STORE", "file")
            .env("KENARI_KEYCHAIN_SERVICE", &self.keychain_service)
            .env("KENARI_NO_KEYCHAIN", "1")
            .env("KENARI_ALLOW_HTTP", "1")
            .env("KENARI_BASE_URL", &self.base_url)
            .env("KENARI_FAKE_TARGETS", "1")
            .env("HOSTNAME", "testhost")
            .env("NO_COLOR", "1")
            .current_dir(self.dir.path())
            .args(args);
        super::isolate_profile(&mut cmd, &self.home());
        for (k, v) in &self.extra_env {
            cmd.env(k, v);
        }
        cmd
    }

    pub fn kenari(&self, args: &[&str]) -> Command {
        Command::from_std(self.std_command(args))
    }

    /// `kenari login --api-key` with `key` on stdin.
    pub fn login_with(&self, key: &str) {
        self.kenari(&["login", "--api-key"])
            .write_stdin(format!("{key}\n"))
            .assert()
            .success();
    }

    pub fn login(&self) {
        self.login_with(LOGIN);
    }

    /// The app is installed: its directory exists, with a version.
    pub fn install_app(&self, id: &str, version: &str) {
        let dir = self.at(&format!(".config/{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("VERSION"), format!("{version}\n")).unwrap();
    }

    /// A program on the rig's PATH that answers `--version` with `version` and otherwise
    /// does nothing and succeeds. On Windows it is a `.cmd` file, the shape npm's own
    /// launchers take and the one PATHEXT lookup finds.
    pub fn fake_binary(&self, name: &str, version: &str) -> PathBuf {
        #[cfg(unix)]
        {
            self.fake_script(name, version, "exit 0")
        }
        #[cfg(not(unix))]
        {
            let file = self.bin().join(format!("{name}.cmd"));
            std::fs::write(
                &file,
                format!("@echo off\r\nif \"%~1\"==\"--version\" (echo {version}& exit /b 0)\r\nexit /b 0\r\n"),
            )
            .unwrap();
            file
        }
    }

    /// Like `fake_binary`, but when it is not asked for its version it runs the shell
    /// script `body`.
    #[cfg(unix)]
    pub fn fake_script(&self, name: &str, version: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let file = self.bin().join(name);
        std::fs::write(
            &file,
            format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version}'; exit 0; fi\n{body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    /// Copy a canary fixture's `home/` into HOME.
    pub fn use_fixture(&self, id: &str, scenario: &str) {
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../kenari-harnesses/fixtures/canary")
            .join(id)
            .join(scenario)
            .join("home");
        copy_tree(&from, &self.home());
        self.relocate_editor_data();
    }

    /// The fixtures are laid out as on Linux, where a VS Code family editor keeps its data
    /// in `~/.config/<editor>`. On macOS and Windows that is `~/Library/Application Support`
    /// and `%APPDATA%`, which is where the harness modules look, so the editors' directories
    /// move there. Everything else stays: the tools keep `~/.config/<tool>` on every system,
    /// with the one exception below.
    fn relocate_editor_data(&self) {
        if cfg!(all(unix, not(target_os = "macos"))) {
            return;
        }
        let target = super::app_config_dir(&self.home());
        for editor in ["Code", "Code - Insiders", "Cursor", "VSCodium", "Windsurf"] {
            let from = self.home().join(".config").join(editor);
            if from.is_dir() {
                std::fs::create_dir_all(&target).unwrap();
                std::fs::rename(&from, target.join(editor)).unwrap();
            }
        }
        // Claude Code Router keeps its database in `~/.claude-code-router` except on Windows,
        // where it is `%APPDATA%\claude-code-router`.
        let router = self.home().join(".claude-code-router");
        if cfg!(windows) && router.is_dir() {
            std::fs::create_dir_all(&target).unwrap();
            std::fs::rename(&router, target.join("claude-code-router")).unwrap();
        }
    }

    /// Where a VS Code family editor keeps its settings file in this rig's home.
    pub fn editor_settings(&self, editor: &str) -> PathBuf {
        super::app_config_dir(&self.home())
            .join(editor)
            .join("User/settings.json")
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot::of(&self.home())
    }

    pub fn manifest(&self) -> Value {
        let path = self.kenari_home().join("state/manifest.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap(),
            Err(_) => json!({}),
        }
    }

    /// The child keys kept in the credential file, by harness.
    pub fn stored_children(&self) -> Value {
        let path = self.kenari_home().join("config/child-keys.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<Value>(&text).unwrap()["children"].clone(),
            Err(_) => json!({}),
        }
    }

    /// Every file under HOME and kenari's directories that holds `needle`.
    pub fn files_holding(&self, needle: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for root in [self.home(), self.kenari_home()] {
            collect(&root, needle.as_bytes(), &mut found);
        }
        found.sort();
        found
    }

    /// The settings file of `fake-literal`, parsed (the fixture's comments make it JSONC,
    /// so only the api_key is picked out).
    pub fn literal_key(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.at(".config/fake-literal/settings.jsonc")).ok()?;
        let after = text.split("\"api_key\": \"kn-").nth(1)?;
        Some(format!("kn-{}", after.split('"').next()?))
    }
}

fn options() -> Options {
    Options {
        models_fixture: super::live_fixture(),
        script: Script::Text("ok".into()),
    }
}

fn collect(dir: &Path, needle: &[u8], found: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for item in read.flatten() {
        let path = item.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect(&path, needle, found);
        } else if meta.is_file() {
            let bytes = std::fs::read(&path).unwrap_or_default();
            if bytes.windows(needle.len()).any(|w| w == needle) {
                found.push(path);
            }
        }
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for item in std::fs::read_dir(from).unwrap().flatten() {
        let src = item.path();
        let dst = to.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&dst).unwrap();
            copy_tree(&src, &dst);
        } else {
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}
