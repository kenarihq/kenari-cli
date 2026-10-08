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
        Rig::on(fake_gateway())
    }

    /// A rig whose gateway lists exactly these `/v1/models` entries.
    fn with_models(models: Value) -> Rig {
        Rig::on(gateway_with_models(models))
    }

    fn on(gateway: kenari_fakegw::Handle) -> Rig {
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

// ---- R67 ----

/// A key-shaped value that must never be echoed.
const SHAPED: &str = "kn-testkey1234abcdWXYZ";

/// Chat models that speak one protocol each, for the protocol-eligibility checks.
fn protocol_models() -> Value {
    serde_json::json!([
        { "id": "chat-ok", "endpoints": ["chat"], "protocols": ["openai-chat"], "tool_call": true },
        { "id": "resp-only-1", "endpoints": ["chat"], "protocols": ["openai-responses"], "tool_call": true },
        { "id": "msg-only", "endpoints": ["chat"], "protocols": ["anthropic-messages"], "tool_call": true },
    ])
}

fn failed_without_echo(out: &assert_cmd::assert::Assert, needle: &str) {
    contains(&stderr(out), needle);
    lacks(&stderr(out), SHAPED);
    lacks(&stdout(out), SHAPED);
}

#[test]
fn a_key_shaped_effort_is_refused_on_the_flag_in_the_saved_config_and_on_run() {
    let rig = Rig::new();
    // The flag of `configure`: nothing is written.
    let out = rig
        .home
        .kenari(&[
            "configure",
            "droid",
            "--model",
            "glm-5-2",
            "--effort",
            SHAPED,
        ])
        .assert()
        .failure()
        .code(1);
    failed_without_echo(&out, "--effort looks like a Kenari key");
    assert!(!rig.home.config_file().exists(), "nothing was saved");

    // A value already in the config (written by hand): every command that reads it says
    // which key, and none prints it.
    rig.write_config(&format!(
        "version = 3\n[harness.droid]\nmodel = \"glm-5-2\"\neffort = \"{SHAPED}\"\n"
    ));
    let bin = rig.home.bin_with_tool("droid", "0.235.0");
    let out = rig
        .home
        .kenari_with_path(&bin, &["run", "droid", "--dry-run"])
        .assert()
        .failure()
        .code(1);
    failed_without_echo(&out, "harness.droid.effort looks like a Kenari key");
    let out = rig
        .home
        .kenari(&["configure", "droid", "--model", "glm-5-2"])
        .assert()
        .failure()
        .code(1);
    failed_without_echo(&out, "harness.droid.effort looks like a Kenari key");

    // The flag of `run`, with a clean config.
    rig.write_config("version = 3\n[harness.droid]\nmodel = \"glm-5-2\"\n");
    let out = rig
        .home
        .kenari_with_path(&bin, &["run", "droid", "--dry-run", "--effort", SHAPED])
        .assert()
        .failure()
        .code(1);
    failed_without_echo(&out, "--effort looks like a Kenari key");
}

#[test]
fn a_key_shaped_level_is_refused_for_a_routed_slot_flag_too() {
    let rig = Rig::new();
    let mut args: Vec<String> = ["configure", "claude", "--yes"].map(String::from).into();
    for slot in ["opus", "sonnet", "haiku", "fable", "subagents"] {
        args.extend([format!("--{slot}"), "native".into()]);
    }
    args.extend(["--main", "kenari/glm-5-2", "--main-effort", SHAPED].map(String::from));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = rig.home.kenari(&args).assert().failure().code(1);
    failed_without_echo(&out, "--main-effort looks like a Kenari key");
    assert!(!rig.home.config_file().exists(), "nothing was saved");
}

#[test]
fn a_key_shaped_level_typed_at_the_prompt_is_refused() {
    need_a_terminal!();
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("droid", "0.235.0");
    // Droid: model 1, then a level that is a key.
    let term = rig
        .home
        .in_terminal(&bin, &["configure", "droid"], &format!("1\n{SHAPED}\n"));
    assert_eq!(term.code, Some(1), "{}", term.output);
    contains(&term.output, "effort looks like a Kenari key");
    // The terminal shows what was typed; the error and the config must not repeat it.
    let after_echo = term
        .output
        .rsplit_once("Kenari key")
        .map_or("", |(_, rest)| rest);
    lacks(after_echo, SHAPED);
    assert!(!rig.home.config_file().exists(), "nothing was saved");
}

// R22 for launches: a key-shaped value anywhere in the harness's own arguments is refused
// before it starts, so it never reaches `ps`.
#[test]
fn a_key_shaped_argument_is_refused_before_the_harness_starts() {
    let rig = Rig::new();
    let marker = rig.home.path().join("ran");
    let bin = rig.home.bin_with_script(
        "droid",
        &format!(
            "if [ \"$1\" = \"--version\" ]; then echo 'droid 0.235.0'; exit 0; fi\n: > {}",
            marker.display()
        ),
    );
    rig.write_config("version = 3\n[harness.droid]\nmodel = \"glm-5-2\"\n");
    let out = rig
        .home
        .kenari_with_path(&bin, &["droid", "--some-flag", SHAPED])
        .assert()
        .failure()
        .code(1);
    failed_without_echo(&out, "the Kenari key on the command line");
    assert!(!marker.exists(), "the harness never started");
}

#[test]
fn the_picker_offers_only_models_the_harness_can_use_and_a_saved_choice_is_checked() {
    need_a_terminal!();
    let rig = Rig::with_models(protocol_models());
    let bin = rig.home.bin_with_tool("aider", "aider 0.86.2");
    // Aider speaks Chat only: the picker lists the one model that does.
    let term = rig
        .home
        .in_terminal(&bin, &["configure", "aider"], "1\n1\n\n");
    assert_eq!(term.code, Some(0), "{}", term.output);
    contains(&term.output, "kenari/chat-ok");
    lacks(&term.output, "resp-only-1");
    lacks(&term.output, "msg-only");
    assert_eq!(
        rig.config()["harness"]["aider"]["model"].as_str(),
        Some("chat-ok")
    );
}

#[test]
fn configure_refuses_a_model_the_harness_cannot_speak_and_saves_nothing() {
    let rig = Rig::with_models(protocol_models());
    for model in ["resp-only-1", "kenari/msg-only"] {
        let out = rig
            .home
            .kenari(&["configure", "aider", "--model", model])
            .assert()
            .failure()
            .code(1);
        contains(&stderr(&out), "cannot be used with Aider");
        contains(&stderr(&out), "openai-chat");
        assert!(
            !rig.home.config_file().exists(),
            "{model}: nothing was saved"
        );
    }
    // The one that speaks Chat is fine, and so is the small model check for OpenCode,
    // which speaks all three.
    rig.home
        .kenari(&["configure", "aider", "--model", "chat-ok"])
        .assert()
        .success();
    rig.home
        .kenari(&[
            "configure",
            "opencode",
            "--model",
            "resp-only-1",
            "--small-model",
            "msg-only",
        ])
        .assert()
        .success();
}

#[test]
fn a_model_that_is_not_a_chat_model_is_never_offered_or_accepted() {
    let rig = Rig::with_models(serde_json::json!([
        { "id": "chat-ok", "endpoints": ["chat"], "protocols": ["openai-chat"] },
        { "id": "nothing", "endpoints": ["chat"], "protocols": [] },
        { "id": "pictures", "endpoints": ["images"] },
    ]));
    for model in ["nothing", "pictures"] {
        rig.home
            .kenari(&["configure", "aider", "--model", model])
            .assert()
            .failure()
            .code(1);
    }
}

// A launch that needs no model never asks for one, and the typed error is the only
// thing that does: a wrong model is reported, not turned into a question.
#[test]
fn only_a_missing_model_makes_a_launch_ask_for_one() {
    need_a_terminal!();
    let rig = Rig::new();
    rig.write_config("version = 3\n[harness.aider]\nmodel = \"not-a-model\"\n");
    let bin = rig.home.bin_with_script(
        "aider",
        "if [ \"$1\" = \"--version\" ]; then echo 'aider 0.86.2'; exit 0; fi\nexit 4",
    );
    let term = rig.home.in_terminal(&bin, &["aider"], "1\n\n\n\n");
    assert_eq!(term.code, Some(1), "{}", term.output);
    contains(&term.output, "not-a-model");
    lacks(&term.output, "needs a Kenari model");
    lacks(&term.output, "Choose one");
}

#[test]
fn a_none_small_model_overrides_the_default_instead_of_inheriting_it() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("opencode", "1.18.35");
    let dry = |rig: &Rig| {
        stdout(
            &rig.home
                .kenari_with_path(&bin, &["run", "opencode", "--dry-run"])
                .assert()
                .success(),
        )
    };
    rig.write_config(
        "version = 3\n[defaults]\nmodel = \"glm-5-2\"\nsmall_model = \"agnes-2-0-flash:free\"\n",
    );
    // Not set on the harness: the default applies.
    contains(
        &dry(&rig),
        "\"small_model\":\"kenari/agnes-2-0-flash:free\"",
    );
    // `none` on the harness: no small model, and the default is not even checked.
    rig.home
        .kenari(&[
            "configure",
            "opencode",
            "--small-model",
            "none",
            "--model",
            "glm-5-2",
        ])
        .assert()
        .success();
    assert_eq!(
        rig.config()["harness"]["opencode"]["small_model"].as_str(),
        Some("none")
    );
    lacks(&dry(&rig), "small_model");
    // On the command line too.
    rig.write_config(
        "version = 3\n[defaults]\nmodel = \"glm-5-2\"\nsmall_model = \"agnes-2-0-flash:free\"\n",
    );
    let out = rig
        .home
        .kenari_with_path(
            &bin,
            &["run", "opencode", "--dry-run", "--small-model", "none"],
        )
        .assert()
        .success();
    lacks(&stdout(&out), "small_model");
    // It still reads as what it is when shown, with the default it overrides.
    rig.write_config(
        "version = 3\n[defaults]\nsmall_model = \"agnes-2-0-flash:free\"\n[harness.opencode]\nmodel = \"glm-5-2\"\n",
    );
    rig.home
        .kenari(&["configure", "opencode", "--small-model", "none", "--yes"])
        .assert()
        .success();
    let out = rig
        .home
        .kenari_with_path(&bin, &["status"])
        .assert()
        .success();
    contains(&stdout(&out), "small model  none");
    contains(&stdout(&out), "kenari/agnes-2-0-flash:free");
}

#[test]
fn an_unset_small_model_is_shown_with_the_default_it_inherits() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("opencode", "1.18.35");
    rig.write_config(
        "version = 3\n[defaults]\nsmall_model = \"agnes-2-0-flash:free\"\n[harness.opencode]\nmodel = \"glm-5-2\"\n",
    );
    let out = rig
        .home
        .kenari_with_path(&bin, &["status"])
        .assert()
        .success();
    contains(
        &stdout(&out),
        "small model  kenari/agnes-2-0-flash:free (from [defaults])",
    );
}

#[test]
fn the_small_model_picker_tells_inheriting_the_default_from_choosing_none() {
    need_a_terminal!();
    let rig = Rig::new();
    rig.write_config("version = 3\n[defaults]\nsmall_model = \"agnes-2-0-flash:free\"\n");
    let bin = rig.home.bin_with_tool("opencode", "1.18.35");
    // Model 2; small model: entry 1 inherits, entry 2 is none.
    let term = rig
        .home
        .in_terminal(&bin, &["configure", "opencode"], "2\n2\n");
    assert_eq!(term.code, Some(0), "{}", term.output);
    contains(&term.output, "inherit kenari/agnes-2-0-flash:free");
    contains(&term.output, "none (no small model");
    assert_eq!(
        rig.config()["harness"]["opencode"]["small_model"].as_str(),
        Some("none")
    );
    let term = rig
        .home
        .in_terminal(&bin, &["configure", "opencode"], "2\n1\n");
    assert_eq!(term.code, Some(0), "{}", term.output);
    assert!(
        rig.config()["harness"]["opencode"]
            .get("small_model")
            .is_none(),
        "inheriting leaves the key out"
    );
}

#[test]
fn a_saved_model_with_the_kenari_prefix_reads_as_the_bare_id_everywhere() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("droid", "0.235.0");
    rig.write_config("version = 3\n[harness.droid]\nmodel = \"kenari/glm-5-2\"\n");
    // Changing only the level keeps the model, which must still be found in the catalog.
    rig.home
        .kenari(&["configure", "droid", "--effort", "low", "--yes"])
        .assert()
        .success();
    assert_eq!(
        rig.config()["harness"]["droid"]["model"].as_str(),
        Some("glm-5-2")
    );
    rig.write_config("version = 3\n[harness.droid]\nmodel = \"kenari/glm-5-2\"\n");
    let out = rig
        .home
        .kenari_with_path(&bin, &["status"])
        .assert()
        .success();
    contains(&stdout(&out), "model        kenari/glm-5-2");
    lacks(&stdout(&out), "kenari/kenari/");
}

#[test]
fn status_says_the_config_is_unreadable_instead_of_giving_configure_advice() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_tool("opencode", "1.18.35");
    rig.write_config("version = 3\n[harness.opencode\nmodel = \n");
    let out = rig
        .home
        .kenari_with_path(&bin, &["status"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "config     invalid:");
    contains(&text, "opencode");
    contains(&text, "config unreadable");
    lacks(&text, "Run: kenari configure");
    lacks(&text, "not configured");
    lacks(&text, "no model chosen");
}
