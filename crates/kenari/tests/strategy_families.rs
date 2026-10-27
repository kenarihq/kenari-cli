//! One end-to-end test per delivery strategy family, through the real `kenari` binary and
//! a stand-in harness (the `fake_harness` example) that reads what the real tool reads:
//!
//! | family | harness | what the stand-in reads |
//! |---|---|---|
//! | Env | OpenCode | `OPENCODE_CONFIG_CONTENT` and the stand-in variable its `env` list names |
//! | Overlay | Qwen Code | the private temp file `QWEN_CODE_SYSTEM_SETTINGS_PATH` names |
//! | Flags | Aider | the arguments and the three files they name |
//! | ShadowHome | Pi | `PI_CODING_AGENT_DIR`, a mirror of the user's directory |
//!
//! (Router is `e2e.rs`, and under R90 every family goes through it.) Each one proves the
//! plan's files and variables reach the child, the child holds the launch's stand-in and never
//! the key, the child's request goes to the router and reaches the gateway with the right
//! path, model, the real key (attached by the router) and the attribution header (added by the
//! router), and everything the plan created is gone after exit. The ShadowHome
//! test also proves write-back: a file the harness saves reaches the user's real
//! directory, a file the plan owns does not.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use serde_json::{json, Value};

struct Rig {
    home: Home,
    gateway: kenari_fakegw::Handle,
    bin: PathBuf,
}

impl Rig {
    fn new(kind: &str) -> Rig {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let bin = home.bin_with_fakes(&[kind]);
        Rig { home, gateway, bin }
    }

    /// `kenari run <kind> --model glm-5-2 [flags] -- <words>`, with the scenario in place.
    fn run(&self, kind: &str, scenario: &Value, words: &[&str]) -> assert_cmd::assert::Assert {
        let path = self.home.scenario_file(scenario);
        let mut argv = vec!["run", kind, "--model", "glm-5-2"];
        if !words.is_empty() {
            argv.push("--");
            argv.extend_from_slice(words);
        }
        self.home
            .kenari_with_path(&self.bin, &argv)
            .env("FAKE_HARNESS_SCENARIO", path)
            .env("FAKE_HARNESS_REPORT", self.home.report_file())
            .assert()
    }

    /// The one chat request the stand-in made, as the gateway recorded it.
    fn chat_request(&self) -> kenari_fakegw::Recorded {
        let seen: Vec<_> = self
            .gateway
            .requests()
            .into_iter()
            .filter(|r| r.path == "/v1/chat/completions")
            .collect();
        assert_eq!(seen.len(), 1, "{seen:?}");
        seen.into_iter().next().unwrap()
    }

    /// What the session left behind: nothing in the run directory.
    fn assert_clean(&self) {
        assert!(
            self.home.run_dir_entries().is_empty(),
            "left in the run directory: {:?}",
            self.home.run_dir_entries()
        );
    }
}

/// The request reached the gateway through the router: the real key the router attached
/// (the harness only held the stand-in) and the one attribution header the router added.
fn assert_request(rig: &Rig, harness_and_version: &str) {
    let request = rig.chat_request();
    assert_eq!(request.status, 200);
    assert_eq!(request.body_json["model"], "glm-5-2");
    // The recorder masks any credential it sees, so the header's presence as a masked
    // key is what shows the key was sent; the 200 shows the gateway accepted it.
    assert_eq!(
        request.header("authorization"),
        Some("kn-****"),
        "{:?}",
        request.headers
    );
    assert_eq!(
        request.header("x-kenari-client"),
        Some(format!("kenari/{} {harness_and_version}", env!("CARGO_PKG_VERSION")).as_str())
    );
    // Exactly one: the harness's config no longer carries it, the router adds it.
    let attribution = request
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("x-kenari-client"))
        .count();
    assert_eq!(attribution, 1, "{:?}", request.headers);
}

/// The variable the stand-in travels in (R81, R90): `KENARI_KEY_` and 16 uppercase hex
/// digits, the one the harness's own configuration names, holding the launch's stand-in and
/// not the Kenari key; the old `KENARI_API_KEY` is not in the child's environment at all.
fn assert_key_variable(report: &Value) -> String {
    let name = report["key_var"].as_str().unwrap_or_default().to_string();
    assert!(
        kenari_core::endpoint::is_launch_key_env(&name),
        "the configuration names {name:?}"
    );
    assert_stand_in(&report["env"][&name]);
    assert!(
        report["env"].get("KENARI_API_KEY").is_none(),
        "the legacy name reached the child"
    );
    name
}

/// A value the harness holds as its credential: the stand-in, never the key.
fn assert_stand_in(value: &Value) {
    let text = value.as_str().unwrap_or_default();
    assert!(
        kenari_core::endpoint::is_stand_in_shaped(text),
        "not a stand-in: {value}"
    );
    assert_ne!(text, KEY);
}

/// The router's address, as a harness's config carries it: on the loopback interface, and not
/// the gateway the router forwards to (the fake gateway is on loopback too, so the port
/// tells them apart).
fn assert_router_url(rig: &Rig, url: &str, suffix: &str) {
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(url.ends_with(suffix), "{url}");
    assert_ne!(url, format!("{}{suffix}", rig.gateway.url()), "{url}");
}

fn response_status(report: &Value) -> u64 {
    report["responses"][0]["status"].as_u64().unwrap_or(0)
}

// ---- Env: the config and the key are variables of the child ----

#[test]
fn env_family_the_config_and_the_stand_in_reach_the_child_as_variables_and_nothing_is_left() {
    let rig = Rig::new("opencode");
    // A value of the user's own is replaced, not merged into the plan.
    rig.home
        .kenari_with_path(&rig.bin, &["run", "opencode", "--model", "glm-5-2"])
        .env("OPENCODE_CONFIG_CONTENT", r#"{"model":"mine/other"}"#)
        .env("FAKE_HARNESS_SCENARIO", rig.home.scenario_file(&json!({})))
        .env("FAKE_HARNESS_REPORT", rig.home.report_file())
        .assert()
        .success();
    let report = rig.home.report();
    let name = assert_key_variable(&report);
    let config = &report["config"];
    assert_eq!(config["model"], "kenari/glm-5-2");
    assert_eq!(config["provider"]["kenari"]["env"][0], name.as_str());
    assert_eq!(
        config["provider"]["kenari"]["options"]["apiKey"],
        format!("{{env:{name}}}")
    );
    // The config names the variable; the key is not in it.
    assert!(!report["env"]["OPENCODE_CONFIG_CONTENT"]
        .as_str()
        .unwrap()
        .contains("kn-"));
    let base = config["provider"]["kenari"]["api"].as_str().unwrap();
    assert_router_url(&rig, base, "/v1");
    assert_router_url(
        &rig,
        config["provider"]["kenari"]["options"]["baseURL"]
            .as_str()
            .unwrap(),
        "/v1",
    );
    assert_eq!(response_status(&report), 200);
    assert_request(&rig, "opencode/1.18.35");
    rig.assert_clean();
    // The harness's own arguments are untouched, and its exit code is the session's.
    rig.home
        .kenari_with_path(
            &rig.bin,
            &["run", "opencode", "--model", "glm-5-2", "--", "run", "hi"],
        )
        .env("FAKE_HARNESS_REPORT", rig.home.report_file())
        .env("FAKE_HARNESS_EXIT", "7")
        .assert()
        .code(7);
    assert_eq!(rig.home.report()["args"], json!(["run", "hi"]));
}

// ---- Overlay: a private temp file named by a variable ----

#[test]
fn overlay_family_a_private_temp_file_reaches_the_child_and_is_deleted_after_it() {
    let rig = Rig::new("qwen");
    rig.run("qwen", &json!({}), &["-p", "hi"]).success();
    let report = rig.home.report();
    let file = &report["settings_file"];
    let path = file["path"].as_str().unwrap();
    // Read by the session while it ran: private, inside the run directory, no key in it.
    assert_private(&file["mode"], "the settings file");
    assert!(path.replace('\\', "/").contains("/run/"), "{path}");
    let text = file["contents"].as_str().unwrap();
    lacks(text, "kn-");
    let settings: Value = serde_json::from_str(text).unwrap();
    assert_eq!(settings["model"]["name"], "glm-5-2");
    assert_router_url(&rig, settings["model"]["baseUrl"].as_str().unwrap(), "/v1");
    assert_eq!(settings["security"]["auth"]["selectedType"], "openai");
    let name = assert_key_variable(&report);
    assert_eq!(
        settings["modelProviders"]["openai"][0]["envKey"],
        name.as_str()
    );
    assert_eq!(report["args"], json!(["-p", "hi"]));
    assert_eq!(response_status(&report), 200);
    assert_request(&rig, "qwen/0.25.0");
    // Gone with the session.
    assert!(!Path::new(path).exists(), "{path} outlived the session");
    assert!(!Path::new(path).parent().unwrap().exists());
    rig.assert_clean();
}

// ---- Flags: arguments, and the files they name ----

#[test]
fn flags_family_the_arguments_and_the_files_they_name_reach_the_child() {
    let rig = Rig::new("aider");
    rig.run("aider", &json!({}), &["--message", "hi"]).success();
    let report = rig.home.report();
    let args: Vec<&str> = report["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let at = |flag: &str| args.iter().position(|a| *a == flag).unwrap();
    assert_eq!(args[at("--model") + 1], "openai/glm-5-2");
    assert_router_url(&rig, args[at("--openai-api-base") + 1], "/v1");
    // The user's own arguments come last and untouched.
    assert_eq!(&args[args.len() - 2..], ["--message", "hi"]);
    // The key is on no argument.
    assert!(args.iter().all(|a| !a.contains("kn-")), "{args:?}");

    let mut paths = Vec::new();
    // No model-settings file any more: the router adds the attribution header (R90).
    assert!(report.get("settings_file").is_none(), "{report}");
    for field in ["metadata_file", "env_file"] {
        let file = &report[field];
        assert_private(&file["mode"], field);
        paths.push(file["path"].as_str().unwrap().to_string());
    }
    let metadata: Value =
        serde_json::from_str(report["metadata_file"]["contents"].as_str().unwrap()).unwrap();
    assert!(metadata["openai/glm-5-2"]["max_input_tokens"].is_number());
    // The env file is where the placeholders became the stand-in and the router's address,
    // in a file only the user reads; the key is in none of it.
    let env_file = report["env_file"]["contents"].as_str().unwrap();
    let stand_in = report["env"]["OPENAI_API_KEY"]
        .as_str()
        .unwrap()
        .to_string();
    contains(env_file, &format!("OPENAI_API_KEY={stand_in}"));
    contains(env_file, &format!("AIDER_OPENAI_API_KEY={stand_in}"));
    lacks(env_file, KEY);
    lacks(report["metadata_file"]["contents"].as_str().unwrap(), "kn-");
    assert_stand_in(&report["env"]["OPENAI_API_KEY"]);
    assert_stand_in(&report["env"]["AIDER_OPENAI_API_KEY"]);
    assert_eq!(
        report["env"]["OPENAI_API_KEY"],
        report["env"]["AIDER_OPENAI_API_KEY"]
    );
    assert_router_url(
        &rig,
        report["env"]["OPENAI_API_BASE"].as_str().unwrap(),
        "/v1",
    );
    assert!(report["env"].get("KENARI_API_KEY").is_none());
    assert_eq!(response_status(&report), 200);
    assert_request(&rig, "aider/0.86.2");
    for path in paths {
        assert!(!Path::new(&path).exists(), "{path} outlived the session");
    }
    rig.assert_clean();
}

// ---- ShadowHome: a mirror of the user's directory, with write-back ----

const USER_SETTINGS: &str = "{\"theme\":\"mine\"}\n";
const USER_MODELS: &str =
    "{\"providers\":{\"mine\":{\"baseUrl\":\"http://elsewhere/v1\",\"models\":[]}}}\n";

/// The user's `~/.pi/agent`: settings, their own provider file, and a sessions directory.
fn user_pi_dir(rig: &Rig) -> PathBuf {
    let dir = rig.home.path().join(".pi/agent");
    std::fs::create_dir_all(dir.join("sessions")).unwrap();
    std::fs::write(dir.join("settings.json"), USER_SETTINGS).unwrap();
    std::fs::write(dir.join("models.json"), USER_MODELS).unwrap();
    std::fs::write(dir.join("sessions/old.jsonl"), "old\n").unwrap();
    dir
}

/// Whether this account may create a file symlink (always on Unix).
fn file_symlinks_allowed(scratch: &Path) -> bool {
    #[cfg(windows)]
    {
        let probe = scratch.join("symlink-privilege-probe");
        let made = std::os::windows::fs::symlink_file(scratch.join("nowhere"), &probe).is_ok();
        let _ = std::fs::remove_file(&probe);
        made
    }
    #[cfg(not(windows))]
    {
        let _ = scratch;
        true
    }
}

#[test]
fn shadow_home_family_the_mirror_reaches_the_child_and_what_it_saves_is_written_back() {
    let rig = Rig::new("pi");
    let real = user_pi_dir(&rig);
    let scenario = json!({ "actions": [
        // A program saving its settings the usual way: temp file, then rename over.
        {"do": "atomic_save", "file": "settings.json", "text": "{\"theme\":\"saved\"}\n"},
        // A first login, a file that did not exist.
        {"do": "create", "file": "auth.json", "text": "{\"token\":\"t\"}\n"},
        // A session log, written through the linked directory.
        {"do": "append_linked", "file": "sessions/new.jsonl", "text": "turn\n"},
        // The file the plan owns: the harness edits it, and the edit must not escape.
        {"do": "edit_owned", "file": "models.json", "text": "// harness edit\n"},
    ]});
    rig.run("pi", &scenario, &[]).success();
    let report = rig.home.report();

    // What the child saw: a directory that is not the real one, with the user's files
    // linked, the owned file a file of its own, and the user's own provider kept.
    let shadow = report["dir"].as_str().unwrap();
    assert_ne!(Path::new(shadow), real);
    assert_eq!(report["env"]["PI_CODING_AGENT_DIR"], shadow);
    // A file is linked when the account may make a file symlink. A plain Windows account
    // may not (no Developer Mode, not elevated): kenari copies the file into the mirror
    // instead, and the write-back below is the same contract either way.
    let file_entry = if file_symlinks_allowed(rig.home.path()) {
        "link"
    } else {
        "file"
    };
    assert_eq!(report["listing"]["settings.json"], file_entry);
    assert_eq!(report["listing"]["sessions"], "link");
    assert_eq!(report["listing"]["models.json"], "file");
    assert_eq!(report["settings_before"], USER_SETTINGS);
    let models: Value =
        serde_json::from_str(report["models_file"]["contents"].as_str().unwrap()).unwrap();
    assert_router_url(
        &rig,
        models["providers"]["kenari"]["baseUrl"].as_str().unwrap(),
        "/v1",
    );
    let name = assert_key_variable(&report);
    assert_eq!(models["providers"]["kenari"]["apiKey"], format!("${name}"));
    assert!(
        models["providers"]["mine"].is_object(),
        "the user's provider is kept"
    );
    assert_eq!(report["files_with_the_key"], json!([]));
    let args = report["args"].as_array().unwrap();
    assert_eq!(
        args[..4],
        [
            json!("--provider"),
            json!("kenari"),
            json!("--model"),
            json!("glm-5-2")
        ]
    );
    assert!(
        report["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["error"].is_null()),
        "{}",
        report["actions"]
    );
    assert_eq!(response_status(&report), 200);
    assert_request(&rig, "pi/1.0.4");

    // After exit: the mirror is gone ...
    assert!(!Path::new(shadow).exists(), "{shadow} outlived the session");
    rig.assert_clean();
    // ... what the harness saved is the user's now ...
    assert_eq!(
        std::fs::read_to_string(real.join("settings.json")).unwrap(),
        "{\"theme\":\"saved\"}\n"
    );
    assert_eq!(
        std::fs::read_to_string(real.join("auth.json")).unwrap(),
        "{\"token\":\"t\"}\n"
    );
    assert_eq!(
        std::fs::read_to_string(real.join("sessions/new.jsonl")).unwrap(),
        "turn\n"
    );
    assert_eq!(
        std::fs::read_to_string(real.join("sessions/old.jsonl")).unwrap(),
        "old\n"
    );
    // ... and what the plan owns is not: the user's models.json is as it was.
    assert_eq!(
        std::fs::read_to_string(real.join("models.json")).unwrap(),
        USER_MODELS
    );
    let names: Vec<String> = std::fs::read_dir(&real)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| !n.contains("kenari-conflict") && !n.contains(".tmp-")),
        "{names:?}"
    );
}

#[test]
fn shadow_home_family_works_on_a_machine_with_no_directory_yet_and_after_a_failed_session() {
    let rig = Rig::new("pi");
    let real = rig.home.path().join(".pi/agent");
    assert!(!real.exists());
    let path = rig.home.scenario_file(&json!({ "actions": [
        {"do": "create", "file": "auth.json", "text": "{\"token\":\"t\"}\n"},
    ]}));
    // The session's own exit code is kenari's, and the write-back still happens.
    rig.home
        .kenari_with_path(&rig.bin, &["run", "pi", "--model", "glm-5-2"])
        .env("FAKE_HARNESS_SCENARIO", path)
        .env("FAKE_HARNESS_REPORT", rig.home.report_file())
        .env("FAKE_HARNESS_EXIT", "3")
        .assert()
        .code(3);
    let report = rig.home.report();
    assert_eq!(report["listing"]["models.json"], "file");
    assert_eq!(response_status(&report), 200);
    assert_eq!(
        std::fs::read_to_string(real.join("auth.json")).unwrap(),
        "{\"token\":\"t\"}\n"
    );
    assert!(
        !real.join("models.json").exists(),
        "an owned file is never created"
    );
    assert!(!Path::new(report["dir"].as_str().unwrap()).exists());
    rig.assert_clean();
}

// A launch notice is for the person at the terminal, so it is printed before the harness
// takes it over, never after. Droid says its interactive app asks for a Factory login;
// stderr is shared with the session, so the order of the two lines is the order they came.
#[test]
fn a_launch_notice_is_printed_before_the_session_starts() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    #[cfg(unix)]
    let bin = home.bin_with_script(
        "droid",
        "if [ \"$1\" = \"--version\" ]; then echo 0.235.0; exit 0; fi\necho SESSION-STARTED >&2",
    );
    #[cfg(not(unix))]
    let bin = {
        let bin = home.path().join("script-bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("droid.cmd"),
            "@echo off\r\nif \"%~1\"==\"--version\" (echo 0.235.0& exit /b 0)\r\necho SESSION-STARTED 1>&2\r\n",
        )
        .unwrap();
        bin
    };
    let out = home
        .kenari_with_path(&bin, &["run", "droid", "--model", "glm-5-2"])
        .assert()
        .success();
    let text = stderr(&out);
    let notice = text.find("asks for a Factory login").expect(&text);
    let session = text.find("SESSION-STARTED").expect(&text);
    assert!(notice < session, "{text}");
}
