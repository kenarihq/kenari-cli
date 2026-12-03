//! ZCode (`zcode`): detection across platforms and CLI binary, unverified tested state,
//! placement checks, local gateway acceptance, step details (API formats, context window,
//! plain-text key notice, lowercase "API key" label), and install plan snapshots.

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_plan::{Depth, FileState, Harness, KeyPlacement, Op, Probe, ProbeOutput};

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

struct OsProbe {
    inner: FakeProbe,
    os: Os,
}

impl Probe for OsProbe {
    fn which(&self, name: &str) -> Option<PathBuf> {
        self.inner.which(name)
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        self.inner.read_to_string(path)
    }

    fn read_file(&self, path: &Path) -> FileState {
        self.inner.read_file(path)
    }

    fn env(&self, name: &str) -> Option<String> {
        self.inner.env(name)
    }

    fn home(&self) -> &Path {
        self.inner.home()
    }

    fn os(&self) -> Os {
        self.os
    }

    fn output(&self, program: &Path, args: &[&str], limit: usize) -> Option<ProbeOutput> {
        self.inner.output(program, args, limit)
    }

    fn cwd(&self) -> Option<PathBuf> {
        self.inner.cwd()
    }

    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        self.inner.canonicalize(path)
    }
}

fn world(name: &str) -> World {
    World::new(catalog(name))
}

#[test]
fn detection_finds_cli_binary_data_dir_env_override_macos_bundle_and_windows_install() {
    let empty = FakeProbe::new();
    assert!(!ZCode.detect(&empty, Depth::Quick).installed);

    let cli = FakeProbe::new().with_binary("zcode");
    let found_cli = ZCode.detect(&cli, Depth::Quick);
    assert!(found_cli.installed);
    assert!(found_cli.binary.is_some());
    assert!(cli.asked.borrow().iter().all(|q| !q.starts_with("run ")));

    let linux = FakeProbe::new().with_file("/home/u/.zcode/v2/provider_config.json", "{}");
    let found = ZCode.detect(&linux, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.config_paths, [PathBuf::from("/home/u/.zcode/v2")]);

    let moved = FakeProbe::new()
        .with_env("ZCODE_DATA_BASE_DIR", "/data/zcode-base")
        .with_file("/data/zcode-base/.zcode/v2/provider_config.json", "{}");
    let found_moved = ZCode.detect(&moved, Depth::Quick);
    assert!(found_moved.installed);
    assert_eq!(
        found_moved.config_paths,
        [PathBuf::from("/data/zcode-base/.zcode/v2")]
    );

    let mac = OsProbe {
        inner: FakeProbe::new().with_file(
            "/Applications/ZCode.app/Contents/Info.plist",
            "<dict><key>CFBundleShortVersionString</key><string>4.0.0</string></dict>",
        ),
        os: Os::MacOs,
    };
    let found_mac = ZCode.detect(&mac, Depth::Quick);
    assert!(found_mac.installed);
    assert_eq!(found_mac.version, Some("4.0.0".parse().unwrap()));

    let win = OsProbe {
        inner: FakeProbe::new()
            .with_env("LOCALAPPDATA", "/local")
            .with_file("/local/Programs/ZCode/ZCode.exe", ""),
        os: Os::Windows,
    };
    assert!(ZCode.detect(&win, Depth::Quick).installed);
}

#[test]
fn tested_is_none_until_verified_in_a_running_app() {
    assert!(ZCode.tested().is_none());
}

#[test]
fn steps_specify_api_formats_context_windows_plaintext_storage_and_exact_label() {
    let plan = world("rich")
        .install(&ZCode, KeyPlacement::Paste)
        .expect("rich plan");
    let Op::Instruct { steps } = &plan.ops[0] else {
        panic!("expected instruct op");
    };
    let text = steps.join("\n");
    assert!(
        text.contains("Chat completions for most Kenari models"),
        "{text}"
    );
    assert!(
        text.contains("Anthropic messages for Claude models"),
        "{text}"
    );
    assert!(
        text.contains("Responses for OpenAI Responses models"),
        "{text}"
    );
    assert!(text.contains("Context window: 1000000"), "{text}");
    assert!(text.contains("Context window: 256000"), "{text}");
    assert!(text.contains("plain text"), "{text}");
    assert!(text.contains("API key"), "{text}");
    assert!(!text.contains("API Key"), "{text}");
    assert_eq!(
        plan.paste.as_ref().unwrap().into,
        "Settings > Model settings > Add provider > Custom endpoint > API key"
    );
}

#[test]
fn zcode_accepts_a_local_gateway_and_refuses_non_paste_placements() {
    let mut w = world("rich");
    w.gateway = Gateway::parse("http://127.0.0.1:4321", true).unwrap();
    let plan = w.install(&ZCode, KeyPlacement::Paste).expect("local ok");
    let text = serde_json::to_string(&plan).unwrap();
    assert!(text.contains("http://127.0.0.1:4321/v1"), "{text}");

    for other in [KeyPlacement::Literal, KeyPlacement::Env("KENARI_API_KEY")] {
        assert!(w.install(&ZCode, other).is_err());
    }
}

#[test]
fn snapshot_rich_catalog() {
    let plan = world("rich")
        .install(&ZCode, KeyPlacement::Paste)
        .expect("rich plan");
    crate::snapshot_json!(serde_json::to_value(plan).expect("plan"));
}

#[test]
fn snapshot_sparse_catalog() {
    let plan = world("sparse")
        .install(&ZCode, KeyPlacement::Paste)
        .expect("sparse plan");
    crate::snapshot_json!(serde_json::to_value(plan).expect("plan"));
}

#[test]
fn snapshot_empty_catalog() {
    let plan = world("empty")
        .install(&ZCode, KeyPlacement::Paste)
        .expect("empty plan");
    crate::snapshot_json!(serde_json::to_value(plan).expect("plan"));
}
