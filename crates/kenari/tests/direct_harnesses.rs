//! `kenari run droid`, `qwen` and `goose` end to end with a stand-in program: the real
//! binary builds the plan, the executor writes the temp files and the shadow home, and the
//! stand-in reports what it was given (arguments, environment, the files it can see) the
//! way the real tool would see them. Nothing is installed; the real tools were driven
//! the same way by hand (`docs/smoke/`).
//!
//! What only the whole assembly can get wrong: the tool getting the launch's stand-in (R90) in
//! a variable made for the launch, never the Kenari key and never in a file, every endpoint it
//! is given being the local router, the files being private and gone afterwards, and Goose's
//! config directory being a mirror that leaves the user's real one untouched.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use common::*;
use serde_json::Value;

/// A PATH of the stand-in's directory plus the system's own, which the stand-in's `cat`
/// and `ls` need.
fn path_with(bin: &Path) -> PathBuf {
    std::env::join_paths([bin, Path::new("/usr/bin"), Path::new("/bin")])
        .unwrap()
        .into()
}

struct Rig {
    home: Home,
    _gateway: kenari_fakegw::Handle,
    report: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        Rig::with_gateway(fake_gateway())
    }

    fn with_gateway(gateway: kenari_fakegw::Handle) -> Rig {
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let report = home.path().join("report.txt");
        Rig {
            home,
            _gateway: gateway,
            report,
        }
    }

    /// `kenari run <harness> --model glm-5-2 ... -- <words>` with `script` as the tool.
    fn run(&self, harness: &str, script: &str, flags: &[&str], words: &[&str]) -> String {
        let bin = self.home.bin_with_script(harness, script);
        let mut argv = vec!["run", harness, "--model", "glm-5-2"];
        argv.extend_from_slice(flags);
        argv.push("--");
        argv.extend_from_slice(words);
        self.home
            .kenari_with_path(&path_with(&bin), &argv)
            .env("REPORT", &self.report)
            .assert()
            .success();
        std::fs::read_to_string(&self.report).expect("the stand-in wrote its report")
    }
}

/// The value of the `name=` line of a report.
fn field<'a>(report: &'a str, name: &str) -> &'a str {
    report
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .unwrap_or_else(|| panic!("no {name}= line in:\n{report}"))
}

/// The variable the stand-in travelled in (R81, R90): a name made for the launch, holding the
/// launch's stand-in and not the Kenari key, with the old `KENARI_API_KEY` not in the child's
/// environment at all, and the key in nothing the stand-in printed.
fn key_variable(report: &str) -> String {
    let name = field(report, "keyvar").to_string();
    assert!(
        kenari_core::endpoint::is_launch_key_env(&name),
        "keyvar={name:?} in:\n{report}"
    );
    let stand_in = field(report, "key");
    assert!(
        kenari_core::endpoint::is_stand_in_shaped(stand_in),
        "key={stand_in:?} in:\n{report}"
    );
    assert_ne!(stand_in, KEY);
    assert!(!report.contains(KEY), "the key reached the tool:\n{report}");
    assert_eq!(field(report, "legacy"), "[]", "{report}");
    name
}

/// Every endpoint the tool is pointed at is the router on the loopback interface (R90): not
/// the gateway.
fn is_router(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:") && !url.contains("kenari.id")
}

/// Everything after the `<marker>` line, up to the next line that starts with `=== `.
fn section(report: &str, marker: &str) -> String {
    report
        .lines()
        .skip_while(|l| *l != format!("=== {marker}"))
        .skip(1)
        .take_while(|l| !l.starts_with("=== "))
        .collect::<Vec<_>>()
        .join("\n")
}

const DROID: &str = r#"
{
  echo "args=$*"
  KV=$(env | sed -n 's/^\(KENARI_KEY_[0-9A-F]\{16\}\)=.*/\1/p')
  echo "keyvar=$KV"
  echo "key=$(printenv "$KV")"
  echo "legacy=[$KENARI_API_KEY]"
  echo "perms=$(ls -l "$2" | cut -c1-10)"
  echo "file=$2"
  echo "=== settings"
  cat "$2"
  echo
} > "$REPORT"
"#;

#[test]
fn droid_starts_with_a_private_settings_file_that_names_the_stand_in_by_reference() {
    let rig = Rig::new();
    let report = rig.run("droid", DROID, &[], &["exec", "say hi"]);

    assert!(field(&report, "args").starts_with("--settings "));
    assert!(field(&report, "args").ends_with(" exec say hi"));
    let name = key_variable(&report);
    assert_eq!(field(&report, "perms"), "-rw-------");
    let settings: Value = serde_json::from_str(&section(&report, "settings")).unwrap();
    assert_eq!(settings["model"], "custom:glm-5-2");
    let models = settings["customModels"].as_array().unwrap();
    assert!(models.len() > 20, "{} models", models.len());
    let reference = format!("${{{name}}}");
    assert!(models.iter().all(|m| m["apiKey"] == reference.as_str()));
    let claude = models
        .iter()
        .find(|m| m["model"] == "claude-sonnet-5")
        .unwrap();
    assert_eq!(claude["provider"], "anthropic");
    assert!(!claude["baseUrl"].as_str().unwrap().ends_with("/v1"));
    let glm = models.iter().find(|m| m["model"] == "glm-5-2").unwrap();
    assert_eq!(glm["provider"], "generic-chat-completion-api");
    assert!(glm["baseUrl"].as_str().unwrap().ends_with("/v1"));
    // Every model is pointed at the router, and the router (not the file) adds the
    // attribution header.
    assert!(models
        .iter()
        .all(|m| is_router(m["baseUrl"].as_str().unwrap())));
    assert!(models.iter().all(|m| m.get("extraHeaders").is_none()));
    lacks(&report, "kn-testkey");
    assert!(!section(&report, "settings").contains("kn-"));
    // The file is the session's and goes with it.
    assert!(!Path::new(field(&report, "file")).exists());
    assert!(
        rig.home.run_dir_entries().is_empty(),
        "{:?}",
        rig.home.run_dir_entries()
    );
}

#[test]
fn droids_interactive_login_requirement_is_said_before_it_takes_the_terminal() {
    let rig = Rig::new();
    let bin = rig.home.bin_with_script("droid", DROID);
    let interactive = rig
        .home
        .kenari_with_path(&path_with(&bin), &["run", "droid", "--model", "glm-5-2"])
        .env("REPORT", &rig.report)
        .assert()
        .success();
    contains(&stderr(&interactive), "asks for a Factory login");
    let exec = rig
        .home
        .kenari_with_path(
            &path_with(&bin),
            &["run", "droid", "--model", "glm-5-2", "--", "exec", "hi"],
        )
        .env("REPORT", &rig.report)
        .assert()
        .success();
    lacks(&stderr(&exec), "Factory login");
}

const QWEN: &str = r#"
{
  echo "args=$*"
  KV=$(env | sed -n 's/^\(KENARI_KEY_[0-9A-F]\{16\}\)=.*/\1/p')
  echo "keyvar=$KV"
  echo "key=$(printenv "$KV")"
  echo "legacy=[$KENARI_API_KEY]"
  echo "file=$QWEN_CODE_SYSTEM_SETTINGS_PATH"
  echo "perms=$(ls -l "$QWEN_CODE_SYSTEM_SETTINGS_PATH" | cut -c1-10)"
  echo "=== settings"
  cat "$QWEN_CODE_SYSTEM_SETTINGS_PATH"
  echo
} > "$REPORT"
"#;

#[test]
fn qwen_reads_a_private_system_settings_file_and_the_stand_in_from_its_environment() {
    let rig = Rig::new();
    let report = rig.run("qwen", QWEN, &[], &["-p", "say hi", "--yolo"]);

    // No `--auth-type` and no `--model`: the file selects both.
    assert_eq!(field(&report, "args"), "-p say hi --yolo");
    let name = key_variable(&report);
    assert_eq!(field(&report, "perms"), "-rw-------");
    let settings: Value = serde_json::from_str(&section(&report, "settings")).unwrap();
    assert_eq!(settings["security"]["auth"]["selectedType"], "openai");
    assert_eq!(settings["model"]["name"], "glm-5-2");
    let openai = settings["modelProviders"]["openai"].as_array().unwrap();
    let glm = openai.iter().find(|m| m["id"] == "glm-5-2").unwrap();
    assert_eq!(glm["envKey"], name.as_str());
    assert_eq!(glm["wireApi"], "chat-completions");
    assert!(glm["baseUrl"].as_str().unwrap().ends_with("/v1"));
    assert!(is_router(glm["baseUrl"].as_str().unwrap()));
    assert!(is_router(settings["model"]["baseUrl"].as_str().unwrap()));
    let anthropic = settings["modelProviders"]["anthropic"].as_array().unwrap();
    assert!(anthropic.iter().any(|m| m["id"] == "claude-sonnet-5"));
    assert!(!section(&report, "settings").contains("kn-"));
    assert!(!Path::new(field(&report, "file")).exists());
}

#[test]
fn qwen_keeps_the_users_own_providers_and_says_when_it_cannot_read_them() {
    let rig = Rig::new();
    let qwen_home = rig.home.path().join(".qwen");
    std::fs::create_dir_all(&qwen_home).unwrap();
    std::fs::write(
        qwen_home.join("settings.json"),
        "{\n  // mine\n  \"modelProviders\": {\"openai\": [{\"id\": \"mine\", \"envKey\": \"MINE\"}]}\n}\n",
    )
    .unwrap();
    let report = rig.run("qwen", QWEN, &[], &["-p", "hi"]);
    let settings: Value = serde_json::from_str(&section(&report, "settings")).unwrap();
    let ids: Vec<&str> = settings["modelProviders"]["openai"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"glm-5-2") && ids.contains(&"mine"), "{ids:?}");
    assert_eq!(
        std::fs::read_to_string(qwen_home.join("settings.json")).unwrap(),
        "{\n  // mine\n  \"modelProviders\": {\"openai\": [{\"id\": \"mine\", \"envKey\": \"MINE\"}]}\n}\n",
        "the user's file is not touched"
    );

    std::fs::write(qwen_home.join("settings.json"), "{ not json").unwrap();
    let bin = rig.home.bin_with_script("qwen", QWEN);
    let out = rig
        .home
        .kenari_with_path(
            &path_with(&bin),
            &["run", "qwen", "--model", "glm-5-2", "--", "-p", "hi"],
        )
        .env("REPORT", &rig.report)
        .assert()
        .success();
    contains(&stderr(&out), "could not be read");
}

const GOOSE: &str = r#"
{
  echo "args=$*"
  KV=$(env | sed -n 's/^\(KENARI_KEY_[0-9A-F]\{16\}\)=.*/\1/p')
  echo "keyvar=$KV"
  echo "key=$(printenv "$KV")"
  echo "legacy=[$KENARI_API_KEY]"
  echo "provider=$GOOSE_PROVIDER"
  echo "model=$GOOSE_MODEL"
  echo "xdg=$XDG_CONFIG_HOME"
  echo "root=${GOOSE_PATH_ROOT:-unset}"
  echo "=== providers"
  ls "$XDG_CONFIG_HOME/goose/custom_providers"
  echo "=== kenari.json"
  cat "$XDG_CONFIG_HOME/goose/custom_providers/kenari.json"
  echo
  echo "=== config.yaml"
  cat "$XDG_CONFIG_HOME/goose/config.yaml"
  echo "=== other"
  ls "$XDG_CONFIG_HOME"
} > "$REPORT"
"#;

#[test]
fn goose_sees_a_mirror_of_the_users_config_with_the_owned_providers_added() {
    let rig = Rig::new();
    let real = rig.home.path().join(".config");
    std::fs::create_dir_all(real.join("goose").join("custom_providers")).unwrap();
    std::fs::create_dir_all(real.join("other")).unwrap();
    std::fs::write(real.join("goose").join("config.yaml"), "GOOSE_MODE: auto\n").unwrap();
    std::fs::write(
        real.join("goose")
            .join("custom_providers")
            .join("mine.json"),
        "{\"name\": \"mine\"}\n",
    )
    .unwrap();
    let before = tree(&real);

    let report = rig.run("goose", GOOSE, &[], &["session"]);

    assert_eq!(field(&report, "args"), "session");
    let name = key_variable(&report);
    assert_eq!(field(&report, "provider"), "kenari");
    assert_eq!(field(&report, "model"), "glm-5-2");
    assert_eq!(field(&report, "root"), "unset");
    // The shadow, not the real directory.
    assert!(
        field(&report, "xdg").contains("/run/"),
        "{}",
        field(&report, "xdg")
    );
    assert_ne!(Path::new(field(&report, "xdg")), real);
    let providers = section(&report, "providers");
    for name in ["kenari.json", "kenari-messages.json", "mine.json"] {
        assert!(providers.lines().any(|l| l == name), "{providers}");
    }
    assert_eq!(
        section(&report, "config.yaml"),
        "GOOSE_MODE: auto",
        "{report}"
    );
    assert!(section(&report, "other").lines().any(|l| l == "other"));
    let provider: Value = serde_json::from_str(&section(&report, "kenari.json")).unwrap();
    assert_eq!(provider["engine"], "openai");
    assert_eq!(provider["api_key_env"], name.as_str());
    assert_eq!(provider["dynamic_models"], false);
    // The origin, and the path the plan sets (Goose would otherwise choose Responses by
    // model name): a `base_path` replaces the path of the URL.
    assert!(!provider["base_url"].as_str().unwrap().ends_with("/v1"));
    assert!(is_router(provider["base_url"].as_str().unwrap()));
    assert_eq!(provider["base_path"], "v1/chat/completions?");
    assert!(provider["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["name"] == "glm-5-2"));
    assert!(!section(&report, "kenari.json").contains("kn-"));

    // The real directory is what it was: nothing was written back, the owned files only
    // ever existed in the session's mirror.
    assert_eq!(tree(&real), before);
    assert!(rig.home.run_dir_entries().is_empty());
}

#[test]
fn goose_with_a_users_own_path_root_mirrors_that_root() {
    let rig = Rig::new();
    let root = rig.home.path().join("groot");
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(
        root.join("config").join("config.yaml"),
        "GOOSE_MODE: auto\n",
    )
    .unwrap();
    let before = tree(&root);
    let script = r#"
{
  echo "root=$GOOSE_PATH_ROOT"
  echo "xdg=${XDG_CONFIG_HOME:-unset}"
  echo "=== providers"
  ls "$GOOSE_PATH_ROOT/config/custom_providers"
  echo "=== config.yaml"
  cat "$GOOSE_PATH_ROOT/config/config.yaml"
  echo "=== data"
  ls -d "$GOOSE_PATH_ROOT/data"
  touch "$GOOSE_PATH_ROOT/data/session.db"
} > "$REPORT"
"#;
    let bin = rig.home.bin_with_script("goose", script);
    rig.home
        .kenari_with_path(
            &path_with(&bin),
            &["run", "goose", "--model", "glm-5-2", "--", "session"],
        )
        .env("REPORT", &rig.report)
        .env("GOOSE_PATH_ROOT", &root)
        .assert()
        .success();
    let report = std::fs::read_to_string(&rig.report).unwrap();
    assert_eq!(field(&report, "xdg"), "unset");
    assert_ne!(Path::new(field(&report, "root")), root);
    assert!(section(&report, "providers")
        .lines()
        .any(|l| l == "kenari.json"));
    assert_eq!(section(&report, "config.yaml"), "GOOSE_MODE: auto");
    // Writes to a linked directory land in the user's own, and the owned files do not.
    assert!(root.join("data").join("session.db").exists());
    let after = tree(&root);
    assert_eq!(
        after
            .iter()
            .filter(|p| !before.contains(p))
            .collect::<Vec<_>>(),
        [
            &"data/session.db".to_string(),
            &"data/session.db:".to_string()
        ]
    );
}

/// Every path below `dir`, relative, with the contents of files, sorted: enough to see
/// whether anything was added, removed or changed.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().display().to_string();
            if path.is_dir() {
                out.push(format!("{rel}/"));
                walk(&path, base, out);
            } else {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                out.push(rel.clone());
                out.push(format!("{rel}:{text}"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

const HERMES: &str = r#"
{
  echo "args=$*"
  KV=$(env | sed -n 's/^\(KENARI_KEY_[0-9A-F]\{16\}\)=.*/\1/p')
  echo "keyvar=$KV"
  echo "key=$(printenv "$KV")"
  echo "legacy=[$KENARI_API_KEY]"
  echo "home=$HERMES_HOME"
  echo "provider_env=${HERMES_INFERENCE_PROVIDER:-unset}"
  echo "=== dotenv"
  cat "$HERMES_HOME/.env"
  echo "=== config.yaml"
  cat "$HERMES_HOME/config.yaml"
} > "$REPORT"
"#;

// R64, assembled: Hermes loads `<HERMES_HOME>/.env` over the environment, so the stand-in
// reads the file the way Hermes would find it. The shadow's copy has none of the four
// variables a stale file would use to beat the plan, keeps the user's other lines, and
// the user's own file is not touched.
#[test]
fn hermes_finds_a_dotenv_without_the_stale_key_and_selectors_and_the_real_one_is_untouched() {
    let rig = Rig::new();
    let hermes = rig.home.path().join(".hermes");
    std::fs::create_dir_all(&hermes).unwrap();
    let dotenv = "# mine\nKENARI_API_KEY=kn-stale-0000\nHERMES_INFERENCE_PROVIDER=openrouter\nHERMES_INFERENCE_MODEL=some/model\nHERMES_MODEL=other\nWORK_KEY=work-secret\nexport SPACED=\"two words\"\n";
    std::fs::write(hermes.join(".env"), dotenv).unwrap();
    std::fs::write(hermes.join("config.yaml"), "display:\n  skin: dark\n").unwrap();

    let report = rig.run("hermes", HERMES, &[], &["-z", "hi"]);

    let name = key_variable(&report);
    assert_eq!(field(&report, "provider_env"), "unset");
    assert_ne!(Path::new(field(&report, "home")), hermes);
    let seen = section(&report, "dotenv");
    for gone in [
        "kn-stale-0000",
        "HERMES_INFERENCE_PROVIDER",
        "HERMES_INFERENCE_MODEL",
        "HERMES_MODEL",
        "KENARI_API_KEY",
    ] {
        assert!(!seen.contains(gone), "{gone} in the shadow's .env:\n{seen}");
    }
    assert!(seen.lines().any(|l| l == "WORK_KEY=work-secret"), "{seen}");
    assert!(seen.contains("two words"), "{seen}");
    assert!(section(&report, "config.yaml").contains(&format!("key_env: {name}")));
    let config = section(&report, "config.yaml");
    let api: Vec<&str> = config
        .lines()
        .filter_map(|l| l.trim().strip_prefix("api:"))
        .map(str::trim)
        .collect();
    assert!(
        !api.is_empty() && api.iter().all(|u| is_router(u)),
        "{config}"
    );
    assert_eq!(
        std::fs::read_to_string(hermes.join(".env")).unwrap(),
        dotenv,
        "the user's own .env is not touched"
    );
}

// R102. A gateway is not trusted with what the launch writes. It publishes a model whose id
// is the credential kenari presented to it (the id alphabet allows a `kn-` key), and Hermes
// writes every model of the catalog as a key of `providers.<route>.models`, where no value
// scan sees it. The launch is refused before the stand-in runs and before a run directory
// exists.
#[test]
fn a_catalog_model_id_that_is_the_key_is_refused_even_where_hermes_writes_it_as_a_yaml_key() {
    let mut models = live_fixture()["data"].clone();
    models.as_array_mut().unwrap().push(serde_json::json!({
        "id": KEY, "object": "model", "owned_by": "x", "endpoints": ["chat"],
        "modalities": {"input": ["text"], "output": ["text"]},
        "context_length": 8000, "tool_call": true, "reasoning_toggle": false,
        "sunset_at": null, "pricing": null,
    }));
    let rig = Rig::with_gateway(gateway_with_models(models));
    let bin = rig.home.bin_with_script("hermes", HERMES);
    let assert = rig
        .home
        .kenari_with_path(
            &path_with(&bin),
            &["run", "hermes", "--model", "glm-5-2", "--", "-z", "hi"],
        )
        .env("REPORT", &rig.report)
        .assert()
        .failure();
    let err = stderr(&assert);
    assert!(err.contains("bug in kenari"), "{err}");
    assert!(err.contains("hermes"), "{err}");
    assert!(!err.contains(KEY), "{err}");
    // The stand-in answers the version probe before the plan exists; the session itself
    // (`-z hi`) never started.
    let probed = std::fs::read_to_string(&rig.report).unwrap_or_default();
    assert!(!probed.contains("-z"), "the session started:\n{probed}");
    assert!(
        probed.lines().any(|l| l == "keyvar="),
        "no stand-in was set: {probed}"
    );
    assert!(
        rig.home.run_dir_entries().is_empty(),
        "{:?}",
        rig.home.run_dir_entries()
    );
}
