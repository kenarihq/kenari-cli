//! `configure`, `run`, `status` and `reset` for the harnesses that take a default model
//! instead of slots (everything but Claude Code, Codex and Grok Build), driven through
//! the real binary. The tools are stand-ins; what is asserted is the CLI's own work:
//! which options are accepted (R43), what is saved, what `run` hands the harness, and
//! that nothing reads a default the harness does not declare (R47).

#![cfg(unix)]

mod common;

use common::*;
use serde_json::Value;

struct Rig {
    home: Home,
    _gateway: kenari_fakegw::Handle,
}

impl Rig {
    fn new() -> Rig {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        Rig {
            home,
            _gateway: gateway,
        }
    }

    fn config(&self) -> toml::Table {
        std::fs::read_to_string(self.home.config_file())
            .unwrap_or_default()
            .parse()
            .unwrap()
    }

    fn write_config(&self, text: &str) {
        let path = self.home.config_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// `kenari <args>` with a stand-in `name` on PATH that reports `--version` as `version`.
    fn with_tool(&self, name: &str, version: &str, args: &[&str]) -> assert_cmd::assert::Assert {
        let bin = self.home.bin_with_tool(name, version);
        self.home.kenari_with_path(&bin, args).assert()
    }
}

#[test]
fn configure_saves_a_model_a_small_model_and_a_level_from_flags() {
    let rig = Rig::new();
    let out = rig
        .home
        .kenari(&[
            "configure",
            "droid",
            "--model",
            "kenari/glm-5-2",
            "--effort",
            "high",
        ])
        .assert()
        .success();
    contains(&stdout(&out), "model        kenari/glm-5-2");
    contains(&stdout(&out), "effort       high");
    let table = rig.config();
    assert_eq!(table["harness"]["droid"]["model"].as_str(), Some("glm-5-2"));
    assert_eq!(table["harness"]["droid"]["effort"].as_str(), Some("high"));

    // A second configure with one flag keeps what the first saved.
    rig.home
        .kenari(&["configure", "droid", "--effort", "low", "--yes"])
        .assert()
        .success();
    let table = rig.config();
    assert_eq!(table["harness"]["droid"]["model"].as_str(), Some("glm-5-2"));
    assert_eq!(table["harness"]["droid"]["effort"].as_str(), Some("low"));
}

#[test]
fn configure_takes_a_small_model_only_where_the_harness_has_one() {
    let rig = Rig::new();
    rig.home
        .kenari(&[
            "configure",
            "opencode",
            "--model",
            "glm-5-2",
            "--small-model",
            "agnes-2-0-flash:free",
        ])
        .assert()
        .success();
    assert_eq!(
        rig.config()["harness"]["opencode"]["small_model"].as_str(),
        Some("agnes-2-0-flash:free")
    );
    // OpenCode has no level to pin, Droid has no small model: each is refused by name.
    let out = rig
        .home
        .kenari(&["configure", "opencode", "--effort", "high"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "--effort does not apply to opencode");
    contains(&stderr(&out), "--model, --small-model");
    let out = rig
        .home
        .kenari(&[
            "configure",
            "droid",
            "--model",
            "glm-5-2",
            "--small-model",
            "glm-5-2",
        ])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "--small-model does not apply to droid");
    assert!(
        rig.config()["harness"].get("droid").is_none(),
        "a refused configure saves nothing"
    );
}

#[test]
fn configure_refuses_an_unknown_model_a_missing_model_and_the_wrong_kind_of_flag() {
    let rig = Rig::new();
    let out = rig
        .home
        .kenari(&["configure", "qwen", "--model", "no-such-model"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "kenari/no-such-model");
    contains(&stderr(&out), "kenari models");
    let out = rig
        .home
        .kenari(&["configure", "qwen", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "pass --model");
    let out = rig
        .home
        .kenari(&["configure", "qwen", "--main", "native", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "qwen has no model slots");
    let out = rig
        .home
        .kenari(&["configure", "claude", "--model", "glm-5-2", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "--model does not apply to claude");
    // Not a terminal, no flags: it cannot ask.
    let out = rig
        .home
        .kenari(&["configure", "qwen"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "requires --model");
    assert!(!rig.home.config_file().exists(), "nothing was written");
}

#[test]
fn configure_needs_the_login_to_check_the_model() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.kenari(&["configure", "qwen", "--model", "glm-5-2"])
        .assert()
        .failure()
        .code(1);
    assert!(!home.config_file().exists());
}

#[test]
fn run_uses_the_saved_model_and_flags_beat_it() {
    let rig = Rig::new();
    rig.home
        .kenari(&["configure", "opencode", "--model", "glm-5-2"])
        .assert()
        .success();
    let out = rig
        .with_tool("opencode", "1.18.35", &["run", "opencode", "--dry-run"])
        .success();
    let text = stdout(&out);
    contains(&text, "CONTENT='{\"model\":\"kenari/glm-5-2\",");
    let out = rig
        .with_tool(
            "opencode",
            "1.18.35",
            &[
                "run",
                "opencode",
                "--dry-run",
                "--model",
                "agnes-2-0-flash:free",
            ],
        )
        .success();
    contains(
        &stdout(&out),
        "CONTENT='{\"model\":\"kenari/agnes-2-0-flash:free\",",
    );
}

#[test]
fn run_refuses_a_flag_the_harness_does_not_declare_instead_of_dropping_it() {
    let rig = Rig::new();
    let out = rig
        .with_tool(
            "opencode",
            "1.18.35",
            &[
                "run",
                "opencode",
                "--dry-run",
                "--model",
                "glm-5-2",
                "--effort",
                "high",
            ],
        )
        .failure()
        .code(1);
    contains(&stderr(&out), "--effort does not apply to opencode");
    contains(&stderr(&out), "takes only --model, --small-model");
}

// R47: a `[defaults]` small model belongs to harnesses that have one. For the others it
// is neither used nor checked against the catalog.
#[test]
fn a_default_small_model_the_catalog_lacks_does_not_stop_a_harness_without_one() {
    let rig = Rig::new();
    rig.write_config(
        "version = 3\n[defaults]\nmodel = \"glm-5-2\"\nsmall_model = \"gone-model\"\n",
    );
    rig.with_tool("droid", "0.235.0", &["run", "droid", "--dry-run"])
        .success();
    // OpenCode declares one, so the same default is checked there.
    let out = rig
        .with_tool("opencode", "1.18.35", &["run", "opencode", "--dry-run"])
        .failure()
        .code(1);
    contains(&stderr(&out), "gone-model");
}

// R43: the table's keys and values are checked against what the harness declares.
#[test]
fn the_harness_table_is_checked_for_keys_and_for_values() {
    let rig = Rig::new();
    rig.write_config("version = 3\n[harness.droid]\nmodle = \"glm-5-2\"\n");
    let out = rig
        .with_tool("droid", "0.235.0", &["run", "droid", "--dry-run"])
        .failure()
        .code(1);
    contains(&stderr(&out), "unknown key \"harness.droid.modle\"");
    rig.write_config("version = 3\n[harness.droid]\nmodel = 5\n");
    let out = rig
        .with_tool("droid", "0.235.0", &["run", "droid", "--dry-run"])
        .failure()
        .code(1);
    contains(
        &stderr(&out),
        "harness.droid.model must be a non-empty string",
    );
    let out = rig
        .home
        .kenari(&["configure", "droid", "--effort", "high", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "harness.droid.model must be");
}

#[test]
fn run_without_a_login_says_so_for_every_kind_of_harness() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let bin = home.bin_with_tool("droid", "0.235.0");
    let out = home
        .kenari_with_path(&bin, &["run", "droid", "--model", "glm-5-2"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "kenari login");
}

#[test]
fn status_and_reset_follow_what_configure_saved() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("opencode", "1.18.35");
    // Installed and not configured: `status` says what to run.
    let out = rig
        .home
        .kenari_with_path(&bin, &["status"])
        .assert()
        .success();
    contains(
        &stdout(&out),
        "no model chosen. Run: kenari configure opencode",
    );
    lacks(&stdout(&out), "droid");

    rig.home
        .kenari(&[
            "configure",
            "opencode",
            "--model",
            "glm-5-2",
            "--small-model",
            "agnes-2-0-flash:free",
        ])
        .assert()
        .success();
    let out = rig
        .home
        .kenari_with_path(&bin, &["status"])
        .assert()
        .success();
    contains(&stdout(&out), "model        kenari/glm-5-2");
    contains(&stdout(&out), "small model  kenari/agnes-2-0-flash:free");
    let out = rig
        .home
        .kenari_with_path(&bin, &["status", "--json"])
        .assert()
        .success();
    let json: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(json["models"]["opencode"]["model"], "glm-5-2");
    assert!(json["models"]["droid"].is_null());

    // A key the person wrote beside ours survives a reset.
    let mut text = std::fs::read_to_string(rig.home.config_file()).unwrap();
    text.push_str("preset = \"free\"\n");
    std::fs::write(rig.home.config_file(), text).unwrap();
    rig.home.kenari(&["reset", "opencode"]).assert().success();
    let table = rig.config();
    let opencode = table["harness"]["opencode"].as_table().unwrap();
    assert_eq!(opencode.len(), 1, "{opencode:?}");
    assert_eq!(opencode["preset"].as_str(), Some("free"));
    let out = rig.home.kenari(&["reset"]).assert().success();
    contains(&stdout(&out), "reset configuration");
}

#[test]
fn harnesses_lists_every_registered_harness_with_quick_detection() {
    let rig = Rig::new();
    let out = rig
        .home
        .kenari_with_path(&rig.home.empty_bin(), &["harnesses", "--json"])
        .assert()
        .success();
    let rows: Vec<Value> = serde_json::from_str(&stdout(&out)).unwrap();
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    let registry: Vec<&str> = kenari_harnesses::all()
        .iter()
        .map(|h| h.meta().id)
        .collect();
    assert_eq!(ids, registry);
    assert!(rows.iter().all(|r| r["installed"] == false));
    let out = rig
        .home
        .kenari_with_path(&rig.home.empty_bin(), &["harnesses"])
        .assert()
        .success();
    for id in registry {
        contains(&stdout(&out), id);
    }
}

macro_rules! need_a_terminal {
    () => {
        if !have_a_terminal_tool() {
            eprintln!("skipped: script(1) is not installed");
            return;
        }
    };
}

#[test]
fn configure_in_a_terminal_asks_for_the_model_the_small_model_and_the_level() {
    need_a_terminal!();
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("opencode", "1.18.35");
    // OpenCode has a small model and no level: model 2, small model 1 (none).
    let term = rig
        .home
        .in_terminal(&bin, &["configure", "opencode"], "2\n1\n");
    assert_eq!(term.code, Some(0), "{}", term.output);
    contains(&term.output, "opencode: model");
    contains(&term.output, "opencode: small model");
    contains(&term.output, "none (let OpenCode decide)");
    lacks(&term.output, "effort");
    let table = rig.config();
    let saved = table["harness"]["opencode"]["model"].as_str().unwrap();
    assert!(!saved.is_empty());
    assert!(
        table["harness"]["opencode"].get("small_model").is_none(),
        "none leaves no small model"
    );
    // Droid has a level and no small model: model 1, level high.
    let bin = rig.home.bin_with_tool("droid", "0.235.0");
    let term = rig
        .home
        .in_terminal(&bin, &["configure", "droid"], "1\nhigh\n");
    assert_eq!(term.code, Some(0), "{}", term.output);
    contains(&term.output, "droid: model effort");
    lacks(&term.output, "small model");
    assert_eq!(
        rig.config()["harness"]["droid"]["effort"].as_str(),
        Some("high")
    );
}

#[test]
fn a_launch_that_needs_a_model_asks_for_one_on_a_terminal_and_remembers_it() {
    need_a_terminal!();
    let rig = Rig::new();
    let marker = rig.home.path().join("ran");
    let bin = rig.home.bin_with_script(
        "aider",
        &format!(
            "if [ \"$1\" = \"--version\" ]; then echo 'aider 0.86.2'; exit 0; fi\n: > {}\nexit 4",
            marker.display()
        ),
    );
    let term = rig.home.in_terminal(&bin, &["aider"], "1\n\n\n\n");
    // Aider's own exit code, after the question.
    assert_eq!(term.code, Some(4), "{}", term.output);
    contains(&term.output, "Aider needs a Kenari model");
    assert!(marker.exists(), "aider ran after the question");
    assert!(rig.config()["harness"]["aider"]["model"].as_str().is_some());
}

#[test]
fn a_launch_that_needs_a_model_names_how_to_choose_one_without_a_terminal() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_script(
        "aider",
        "if [ \"$1\" = \"--version\" ]; then echo 'aider 0.86.2'; fi",
    );
    let out = rig
        .home
        .kenari_with_path(&bin, &["aider"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "--model <id>");
    contains(&stderr(&out), "[harness.aider]");
}
