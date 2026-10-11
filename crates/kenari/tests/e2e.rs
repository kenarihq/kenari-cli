//! `kenari claude` and `kenari codex` end to end: the real binary starts its router, a
//! fake harness (the `fake_harness` example) reads the address and credentials it was
//! given from its environment and arguments exactly as the real one would, and makes real
//! HTTP requests through the router to two upstreams: `kenari-fakegw` as Kenari, and a
//! second server standing in for the harness's own provider.
//!
//! What is asserted is what only the whole assembly can get wrong: routing by slot, the
//! credential swap, the Kenari key never leaving the router, the capability header, the
//! catalog file Codex reads, and that nothing outlives the session.

mod common;

use assert_cmd::assert::Assert;
use common::*;
use kenari_fakegw::Handle;
use serde_json::{json, Value};

/// The user's own login with the native provider, as the fake harness sends it.
const NATIVE_TOKEN: &str = "native-oauth-secret-0123";
const NATIVE_MODEL: &str = "claude-opus-4-1";

struct Rig {
    home: Home,
    gateway: Handle,
    native: NativeUpstream,
    bin: std::path::PathBuf,
}

impl Rig {
    fn new(kinds: &[&str]) -> Rig {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let bin = home.bin_with_fakes(kinds);
        Rig {
            home,
            gateway,
            native: NativeUpstream::start(),
            bin,
        }
    }

    /// `kenari <harness> <args>` with the scenario in place and the native provider
    /// pointed at the second upstream.
    fn run(&self, harness: &str, scenario: &Value, args: &[&str]) -> Assert {
        let path = self.home.scenario_file(scenario);
        let mut argv = vec![harness];
        argv.extend_from_slice(args);
        let native_var = match harness {
            "claude" => "KENARI_CLAUDE_NATIVE_BASE_URL",
            _ => "KENARI_CODEX_NATIVE_BASE_URL",
        };
        self.home
            .kenari_with_path(&self.bin, &argv)
            .env(native_var, &self.native.url)
            .env("FAKE_HARNESS_SCENARIO", path)
            .env("FAKE_HARNESS_REPORT", self.home.report_file())
            .env("FAKE_NATIVE_TOKEN", NATIVE_TOKEN)
            .assert()
    }

    /// What the gateway received on a chat route, in order.
    fn gateway_requests(&self, path: &str) -> Vec<kenari_fakegw::Recorded> {
        self.gateway
            .requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }
}

fn response<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["responses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no response named {name} in {report}"))
}

const CLAUDE_ALL: [&str; 6] = ["main", "opus", "sonnet", "haiku", "fable", "subagents"];

/// `--main native --opus native ...` with `overrides` for some slots.
fn claude_flags(overrides: &[(&str, &str)]) -> Vec<String> {
    CLAUDE_ALL
        .iter()
        .flat_map(|slot| {
            let value = overrides
                .iter()
                .find(|(s, _)| s == slot)
                .map_or("native", |(_, v)| v);
            [format!("--{slot}"), value.to_string()]
        })
        .collect()
}

fn configure_claude(rig: &Rig, overrides: &[(&str, &str)], extra: &[&str]) {
    let flags = claude_flags(overrides);
    let mut all: Vec<&str> = flags.iter().map(String::as_str).collect();
    all.extend_from_slice(extra);
    rig.home.configure("claude", &all);
}

// R35: the Kenari key in the environment (the supported way to supply it) reaches
// neither the commands kenari runs to detect the harness nor the harness itself, unless
// the plan hands it over explicitly. All slots are native here, so nothing may carry it.
#[test]
fn an_ambient_kenari_key_reaches_neither_the_probe_commands_nor_the_session() {
    let rig = Rig::new(&["claude"]);
    configure_claude(&rig, &[], &[]);
    let path = rig.home.scenario_file(&json!({ "requests": [] }));
    let probes = rig.home.path().join("probes.jsonl");
    // R90: the key is looked for in the run directory and in the session's own process
    // image too. The file holds the key; the session is only told where it is.
    let needle = rig.home.path().join("needle");
    std::fs::write(&needle, KEY).unwrap();
    rig.home
        .kenari_with_path(&rig.bin, &["claude"])
        .env("KENARI_API_KEY", KEY)
        .env("MY_COPY_OF_THE_KEY", KEY)
        .env("FAKE_HARNESS_NEEDLE_FILE", needle)
        .env("FAKE_HARNESS_SCENARIO", path)
        .env("FAKE_HARNESS_REPORT", rig.home.report_file())
        .env("FAKE_HARNESS_PROBE_REPORT", &probes)
        .assert()
        .success();

    let session = rig.home.report();
    let env = session["env"].as_object().unwrap();
    assert!(!env.contains_key("KENARI_API_KEY"), "session env: {env:?}");
    assert!(
        !env.contains_key("MY_COPY_OF_THE_KEY"),
        "session env: {env:?}"
    );
    assert!(!session.to_string().contains(KEY), "{session}");
    let boundary = &session["boundary"];
    assert_eq!(boundary["run_dir_hits"], json!([]), "{boundary}");
    assert_eq!(boundary["environ_hit"], json!(false), "{boundary}");
    assert_eq!(boundary["cmdline_hit"], json!(false), "{boundary}");

    let text = std::fs::read_to_string(&probes).expect("detection ran `claude --version`");
    assert!(!text.is_empty());
    assert!(!text.contains(KEY), "a probe saw the key: {text}");
}

// ---- Claude Code ----

#[test]
fn claude_routes_each_request_by_slot_swaps_only_the_kenari_credential_and_leaves_nothing_behind() {
    let rig = Rig::new(&["claude"]);
    configure_claude(&rig, &[("sonnet", "kenari/glm-5-2")], &[]);
    let scenario = json!({ "requests": [
        // The sonnet slot: kenari set the variable, so Claude Code asks for kenari/glm-5-2.
        {"name": "sonnet", "model_env": "ANTHROPIC_DEFAULT_SONNET_MODEL", "model": "claude-sonnet-4-5",
         "auth": "native", "capability": true},
        // A slot kenari left alone: Claude Code asks for Anthropic's own model.
        {"name": "opus", "model": NATIVE_MODEL, "auth": "native", "capability": true},
        // A side request for the fixed slot's family follows it; one for another family stays.
        {"name": "side-sonnet", "model": "claude-sonnet-4-5", "auth": "native", "capability": true,
         "headers": {"x-claude-code-request-class": "auxiliary"}},
        {"name": "side-haiku", "model": "claude-haiku-4-5", "auth": "native", "capability": true,
         "headers": {"x-claude-code-request-class": "auxiliary"}},
        // Without the capability token nothing else on the machine can use the router.
        {"name": "no-token", "model_env": "ANTHROPIC_DEFAULT_SONNET_MODEL", "model": "x",
         "auth": "native", "capability": false},
    ]});
    rig.run("claude", &scenario, &[]).success();
    let report = rig.home.report();

    assert_eq!(response(&report, "sonnet")["status"], 200);
    assert_eq!(response(&report, "opus")["status"], 200);
    assert_eq!(response(&report, "side-sonnet")["status"], 200);
    assert_eq!(response(&report, "side-haiku")["status"], 200);
    assert_eq!(response(&report, "no-token")["status"], 403);

    // The Kenari upstream: the two requests that belong to Kenari, and only those.
    let seen = rig.gateway_requests("/v1/messages");
    assert_eq!(seen.len(), 2, "{seen:#?}");
    for request in &seen {
        // The gateway accepts only a Kenari key, so a 200 is the proof that the
        // harness's own credential was replaced and did not travel on.
        assert_eq!(request.status, 200, "{request:#?}");
        assert_eq!(
            request.body_json["model"], "glm-5-2",
            "the kenari/ prefix is stripped"
        );
        let client = request.header("x-kenari-client").unwrap();
        assert!(
            client.starts_with("kenari/") && client.ends_with("claude/2.1.290"),
            "{client}"
        );
        assert!(
            request.header("x-kenari-capability").is_none(),
            "the token stays local"
        );
        assert!(request.header("authorization").is_some());
    }

    // The native upstream: exactly the other two, with the user's credential untouched
    // and none of kenari's headers or key.
    let native = rig.native.requests();
    assert_eq!(native.len(), 2, "{native:#?}");
    assert_eq!(native[0].body["model"], NATIVE_MODEL);
    assert_eq!(native[1].body["model"], "claude-haiku-4-5");
    for request in &native {
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {NATIVE_TOKEN}").as_str())
        );
        assert!(request.header("x-kenari-capability").is_none());
        assert!(
            request.header("x-kenari-client").is_none(),
            "attribution is for Kenari only"
        );
        let all = format!("{request:?}");
        lacks(&all, KEY);
    }

    // What the harness was given: a router address, no credential of its own to swap
    // in or out (a native slot exists, so its own login stays), never the key.
    let env = &report["env"];
    let base = env["ANTHROPIC_BASE_URL"].as_str().unwrap();
    assert!(base.starts_with("http://127.0.0.1:"), "{base}");
    assert_ne!(base, rig.gateway.url());
    assert!(env.get("ANTHROPIC_AUTH_TOKEN").is_none());
    assert!(env.get("ANTHROPIC_API_KEY").is_none());
    assert_eq!(env["ANTHROPIC_DEFAULT_SONNET_MODEL"], "kenari/glm-5-2");
    assert!(env.get("ANTHROPIC_DEFAULT_OPUS_MODEL").is_none());
    assert_eq!(env["CLAUDE_CODE_GATEWAY_HINT_HEADERS"], "1");
    let headers = env["ANTHROPIC_CUSTOM_HEADERS"].as_str().unwrap();
    assert!(headers.starts_with("X-Kenari-Capability: "), "{headers}");
    lacks(&report.to_string(), KEY);

    // After the session: the router's port is closed and the run directory is gone.
    assert!(nothing_listens_at(base), "the router outlived the session");
    assert!(
        rig.home.run_dir_entries().is_empty(),
        "{:?}",
        rig.home.run_dir_entries()
    );
}

#[test]
fn claude_with_every_slot_on_kenari_holds_a_stand_in_credential_and_never_reaches_the_native_provider(
) {
    let rig = Rig::new(&["claude"]);
    let all = [
        ("main", "kenari/glm-5-2"),
        ("opus", "kenari/glm-5-2"),
        ("sonnet", "kenari/glm-5-2"),
        ("haiku", "kenari/glm-5-2"),
        ("fable", "kenari/glm-5-2"),
        ("subagents", "kenari/glm-5-2"),
    ];
    configure_claude(&rig, &all, &[]);
    let scenario = json!({ "requests": [
        {"name": "main", "model_env": "ANTHROPIC_MODEL", "model": "x", "auth": "env", "capability": true},
        // Anthropic's built-in ids (titles, compaction) have nowhere native to go.
        {"name": "builtin", "model": "claude-haiku-4-5", "auth": "env", "capability": true},
    ]});
    rig.run("claude", &scenario, &[]).success();
    let report = rig.home.report();

    let env = &report["env"];
    let stand_in = env["ANTHROPIC_AUTH_TOKEN"].as_str().unwrap();
    assert!(stand_in.starts_with("kenari-router-"), "{stand_in}");
    assert_ne!(stand_in, KEY);
    assert!(env.get("ANTHROPIC_API_KEY").is_none());
    lacks(&report.to_string(), KEY);

    let seen = rig.gateway_requests("/v1/messages");
    assert_eq!(seen.len(), 2, "{seen:#?}");
    for request in &seen {
        // The stand-in is not a Kenari key: the gateway would answer 401 if it arrived.
        assert_eq!(
            request.status, 200,
            "the stand-in reached the gateway: {request:#?}"
        );
        assert_eq!(request.body_json["model"], "glm-5-2");
    }
    assert_eq!(response(&report, "main")["status"], 200);
    assert_eq!(response(&report, "builtin")["status"], 200);
    assert!(
        rig.native.requests().is_empty(),
        "nothing may reach the native provider"
    );
}

#[test]
fn claude_in_bare_mode_gets_the_stand_in_as_an_api_key() {
    let rig = Rig::new(&["claude"]);
    let all: Vec<(&str, &str)> = CLAUDE_ALL.iter().map(|s| (*s, "kenari/glm-5-2")).collect();
    configure_claude(&rig, &all, &[]);
    let scenario = json!({ "requests": [
        {"name": "main", "model_env": "ANTHROPIC_MODEL", "model": "x", "auth": "env", "capability": true},
    ]});
    rig.run("claude", &scenario, &["--bare"]).success();
    let report = rig.home.report();
    let env = &report["env"];
    // `--bare` reads only ANTHROPIC_API_KEY.
    assert!(env["ANTHROPIC_API_KEY"]
        .as_str()
        .unwrap()
        .starts_with("kenari-router-"));
    assert!(env.get("ANTHROPIC_AUTH_TOKEN").is_none());
    assert_eq!(report["args"], json!(["--bare"]));
    let seen = rig.gateway_requests("/v1/messages");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].status, 200, "x-api-key is replaced too: {seen:#?}");
}

#[test]
fn a_pinned_level_reaches_the_gateway_and_kenari_status_reports_it() {
    let rig = Rig::new(&["claude"]);
    configure_claude(
        &rig,
        &[("sonnet", "kenari/glm-5-2")],
        &["--sonnet-effort", "max"],
    );
    let scenario = json!({ "requests": [
        // The session asks for a lower level; the slot's pin wins.
        {"name": "sonnet", "model_env": "ANTHROPIC_DEFAULT_SONNET_MODEL", "model": "x",
         "auth": "native", "capability": true, "effort": "low"},
    ]});
    rig.run("claude", &scenario, &[]).success();

    let seen = rig.gateway_requests("/v1/messages");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body_json["output_config"]["effort"], "max");

    let status = rig
        .home
        .kenari_with_path(&rig.bin, &["status"])
        .assert()
        .success();
    let text = stdout(&status);
    // The fake gateway reports no gated level, so it reads `unreported`, never `none`.
    assert!(
        text.lines().any(|l| l.starts_with("effort")
            && l.contains("kenari/glm-5-2 requested=max (pinned) gated=unreported 200")),
        "{text}"
    );
    let json = stdout(
        &rig.home
            .kenari_with_path(&rig.bin, &["status", "--json"])
            .assert()
            .success(),
    );
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["effort"][0]["model"], "glm-5-2");
    assert_eq!(v["effort"][0]["pinned"], true);
    assert_eq!(v["effort"][0]["gated"], Value::Null);
    assert_eq!(v["routing"]["claude"]["sonnet"], "kenari/glm-5-2");
    assert_eq!(v["routing"]["claude"]["main"], "native");
    assert_eq!(v["effort_pins"]["claude"]["sonnet"], "max");
    // The effort file is private state, not the config.
    let file = rig.home.path().join("state").join("effort.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    #[cfg(not(unix))]
    assert!(file.is_file());
}

// `kenari trace <harness>` (`run --trace`): one redacted line per request in a private file the user
// can attach to a support ticket. The image routes have no per-account traces on the
// server, so this is the only record there is.
#[test]
fn trace_writes_one_redacted_line_per_request_to_a_private_file_and_says_where() {
    let rig = Rig::new(&["claude"]);
    configure_claude(&rig, &[("sonnet", "kenari/glm-5-2")], &[]);
    let scenario = rig.home.scenario_file(&json!({ "requests": [
        {"name": "sonnet", "model_env": "ANTHROPIC_DEFAULT_SONNET_MODEL", "model": "x",
         "auth": "native", "capability": true},
        {"name": "opus", "model": NATIVE_MODEL, "auth": "native", "capability": true},
    ]}));
    let assert = rig
        .home
        .kenari_with_path(&rig.bin, &["trace", "claude"])
        .env("KENARI_CLAUDE_NATIVE_BASE_URL", &rig.native.url)
        .env("FAKE_HARNESS_SCENARIO", scenario)
        .env("FAKE_HARNESS_REPORT", rig.home.report_file())
        .env("FAKE_NATIVE_TOKEN", NATIVE_TOKEN)
        .assert()
        .success();
    let dir = rig.home.path().join("state").join("traces");
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.ends_with("Z-claude.jsonl"), "{name}");
    contains(&stderr(&assert), &files[0].display().to_string());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let text = std::fs::read_to_string(&files[0]).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    let routes: Vec<&str> = lines.iter().map(|l| l["route"].as_str().unwrap()).collect();
    assert!(
        routes.contains(&"kenari") && routes.contains(&"native"),
        "{routes:?}"
    );
    assert!(lines
        .iter()
        .all(|l| l["status"] == 200 && l["path"] == "/v1/messages"));
    // Neither credential, neither the router's token, nor any header or body is in it.
    for secret in [KEY, NATIVE_TOKEN, "kenari-router-"] {
        lacks(&text, secret);
    }
    let token = rig.home.report()["env"]["ANTHROPIC_CUSTOM_HEADERS"]
        .as_str()
        .unwrap()
        .trim_start_matches("X-Kenari-Capability: ")
        .to_string();
    lacks(&text, &token);
}

#[test]
fn a_native_only_claude_needs_no_login_and_keeps_the_exit_code() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let native = NativeUpstream::start();
    let bin = home.bin_with_fakes(&["claude"]);
    let flags = claude_flags(&[]);
    let mut args = vec!["claude", "--yes"];
    args.extend(flags.iter().map(String::as_str));
    home.kenari(
        &["configure"]
            .iter()
            .chain(args.iter())
            .copied()
            .collect::<Vec<_>>(),
    )
    .assert()
    .success();
    let scenario = home.scenario_file(&json!({ "requests": [
        {"name": "opus", "model": NATIVE_MODEL, "auth": "native", "capability": true},
    ]}));
    let assert = home
        .kenari_with_path(&bin, &["claude"])
        .env("KENARI_CLAUDE_NATIVE_BASE_URL", &native.url)
        .env("FAKE_HARNESS_SCENARIO", scenario)
        .env("FAKE_HARNESS_REPORT", home.report_file())
        .env("FAKE_NATIVE_TOKEN", NATIVE_TOKEN)
        .env("FAKE_HARNESS_EXIT", "7")
        .assert()
        .code(7);
    // Nothing was announced: a native-only session has no capabilities to report.
    let err = stderr(&assert);
    lacks(&err, "effort");
    assert_eq!(native.requests().len(), 1);
    assert!(
        gateway.requests().is_empty(),
        "no catalog or request went to Kenari"
    );
    assert!(nothing_listens_at(
        home.report()["base_url"].as_str().unwrap()
    ));
}

#[test]
fn a_launch_that_needs_kenari_without_a_login_stops_before_the_harness_starts() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    let bin = home.bin_with_fakes(&["claude"]);
    let flags = claude_flags(&[("sonnet", "kenari/glm-5-2")]);
    let mut args = vec!["configure", "claude", "--yes"];
    args.extend(flags.iter().map(String::as_str));
    home.kenari(&args).assert().success();
    home.kenari(&["logout"]).assert().success();
    let assert = home
        .kenari_with_path(&bin, &["claude"])
        .env("FAKE_HARNESS_REPORT", home.report_file())
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&assert), "kenari login");
    assert!(!home.report_file().exists());
}

#[test]
fn a_model_the_gateway_no_longer_lists_stops_the_launch_and_names_the_fix() {
    let rig = Rig::new(&["claude"]);
    configure_claude(&rig, &[("sonnet", "kenari/glm-5-2")], &[]);
    // The gateway now serves another catalog; the cache is the old one, so drop it.
    let other = gateway_with_models(json!([{"id": "other-model", "endpoints": ["chat"]}]));
    std::fs::remove_dir_all(rig.home.path().join("cache")).ok();
    let mut cmd = rig.home.kenari_with_path(&rig.bin, &["claude"]);
    let assert = cmd
        .env("KENARI_BASE_URL", other.url())
        .assert()
        .failure()
        .code(1);
    let err = stderr(&assert);
    contains(&err, "selected model \"kenari/glm-5-2\" is unavailable");
    contains(&err, "kenari configure claude");
    assert!(!rig.home.report_file().exists());
}

// ---- Codex ----

#[test]
fn codex_routes_by_model_reads_a_merged_catalog_and_leaves_nothing_behind() {
    let rig = Rig::new(&["codex"]);
    rig.home.configure(
        "codex",
        &[
            "--main",
            "picker",
            "--review",
            "inherit",
            "--subagents",
            "kenari/glm-5-2",
        ],
    );
    let scenario = json!({ "requests": [
        // A model picked from the merged catalog: Kenari's, under its prefix.
        {"name": "kenari-main", "model": "kenari/glm-5-2", "auth": "native"},
        // The fixed subagent slot, by the override kenari gave Codex.
        {"name": "subagent", "model_override": "agents.default_subagent_model", "model": "x", "auth": "native"},
        // Codex's own model with the user's own login.
        {"name": "native-main", "model": "gpt-5", "auth": "native"},
    ]});
    rig.run("codex", &scenario, &["--some-user-flag", "value"])
        .success();
    let report = rig.home.report();

    // The overrides come first and the user's arguments last, untouched.
    let args: Vec<&str> = report["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(&args[..2], ["-c", "model_provider=\"kenari_router\""]);
    assert_eq!(&args[args.len() - 2..], ["--some-user-flag", "value"]);
    assert!(
        args.contains(&"agents.default_subagent_model=\"kenari/glm-5-2\""),
        "{args:?}"
    );
    assert!(args.contains(&"features.enable_request_compression=false"));
    assert!(!args.iter().any(|a| a.contains(KEY)));

    assert_eq!(response(&report, "kenari-main")["status"], 200);
    assert_eq!(response(&report, "subagent")["status"], 200);
    assert_eq!(response(&report, "native-main")["status"], 200);

    // Kenari's two requests: the key replaced Codex's login, the prefix is gone.
    let seen = rig.gateway_requests("/v1/responses");
    assert_eq!(seen.len(), 2, "{seen:#?}");
    for request in &seen {
        assert_eq!(request.status, 200, "{request:#?}");
        assert_eq!(request.body_json["model"], "glm-5-2");
        let client = request.header("x-kenari-client").unwrap();
        assert!(client.ends_with("codex/0.144.1"), "{client}");
    }
    // The native request reached the native base with Codex's own login, no more.
    let native = rig.native.requests();
    assert_eq!(native.len(), 1, "{native:#?}");
    assert_eq!(native[0].path, "/responses");
    assert_eq!(native[0].body["model"], "gpt-5");
    assert_eq!(
        native[0].header("authorization"),
        Some(format!("Bearer {NATIVE_TOKEN}").as_str())
    );
    assert!(native[0].header("x-kenari-client").is_none());
    lacks(&format!("{native:?}"), KEY);

    // The catalog Codex read: its own models, then the Kenari ones cloned from them.
    let catalog = &report["catalog"];
    let models = catalog["contents"]["models"].as_array().unwrap();
    assert_eq!(models[0]["slug"], "gpt-5");
    assert_eq!(models[0]["base_instructions"], "native instructions");
    let slugs: Vec<&str> = models.iter().map(|m| m["slug"].as_str().unwrap()).collect();
    assert!(slugs.contains(&"kenari/glm-5-2"), "{slugs:?}");
    let kenari = models
        .iter()
        .find(|m| m["slug"] == "kenari/glm-5-2")
        .unwrap();
    assert_eq!(kenari["display_name"], "Kenari glm-5-2");
    assert_eq!(kenari["visibility"], "list");
    assert!(
        slugs.len() > 20,
        "the whole preset is offered: {}",
        slugs.len()
    );
    assert_private(&catalog["mode"], "the catalog file");

    // And it is gone, with the router and the run directory, once Codex has exited.
    let path = std::path::Path::new(catalog["path"].as_str().unwrap());
    assert!(path.starts_with(rig.home.path()), "{}", path.display());
    assert!(!path.exists(), "the catalog file outlived the session");
    assert!(nothing_listens_at(report["base_url"].as_str().unwrap()));
    assert!(rig.home.run_dir_entries().is_empty());
}

/// R93. Codex sends its own login on every request, so the router cannot tell a Kenari
/// request of this launch from another program's by the credential. It asks for the
/// capability header Codex builds from the variable its provider names; a Kenari request
/// without it is refused and never forwarded, a native request needs nothing of the kind
/// and has the header taken off it.
#[test]
fn r93_a_kenari_request_without_codexs_capability_header_is_refused_and_not_forwarded() {
    let rig = Rig::new(&["codex"]);
    rig.home.configure(
        "codex",
        &[
            "--main",
            "kenari/glm-5-2",
            "--review",
            "inherit",
            "--subagents",
            "inherit",
        ],
    );
    let scenario = json!({ "requests": [
        {"name": "anonymous", "model": "kenari/glm-5-2", "auth": "native", "capability": false},
        {"name": "codex", "model": "kenari/glm-5-2", "auth": "native"},
        {"name": "native", "model": "gpt-5", "auth": "native"},
    ]});
    rig.run("codex", &scenario, &[]).success();
    let report = rig.home.report();
    assert_eq!(response(&report, "anonymous")["status"], 403);
    assert_eq!(response(&report, "codex")["status"], 200);
    assert_eq!(response(&report, "native")["status"], 200);
    let seen = rig.gateway_requests("/v1/responses");
    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert!(seen[0].header("x-kenari-capability").is_none(), "{seen:#?}");
    let native = rig.native.requests();
    assert_eq!(native.len(), 1, "{native:#?}");
    assert!(native[0].header("x-kenari-capability").is_none());
}

#[test]
fn a_native_only_codex_writes_no_catalog_and_does_not_need_kenari() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let native = NativeUpstream::start();
    let bin = home.bin_with_fakes(&["codex"]);
    home.configure(
        "codex",
        &[
            "--main",
            "native",
            "--review",
            "inherit",
            "--subagents",
            "inherit",
        ],
    );
    let scenario = home.scenario_file(&json!({ "requests": [
        {"name": "native", "model": "gpt-5", "auth": "native"},
    ]}));
    home.kenari_with_path(&bin, &["codex"])
        .env("KENARI_CODEX_NATIVE_BASE_URL", &native.url)
        .env("FAKE_HARNESS_SCENARIO", scenario)
        .env("FAKE_HARNESS_REPORT", home.report_file())
        .env("FAKE_NATIVE_TOKEN", NATIVE_TOKEN)
        .assert()
        .success();
    let report = home.report();
    assert!(report["catalog"].is_null());
    assert_eq!(native.requests().len(), 1);
    assert!(gateway.requests().is_empty());
}

#[test]
fn codex_refuses_an_override_that_would_leave_the_router_before_starting_it() {
    let rig = Rig::new(&["codex"]);
    rig.home.configure(
        "codex",
        &[
            "--main",
            "picker",
            "--review",
            "inherit",
            "--subagents",
            "inherit",
        ],
    );
    let assert = rig
        .run(
            "codex",
            &json!({"requests": []}),
            &["-c", "model_provider=\"other\""],
        )
        .failure()
        .code(1);
    contains(
        &stderr(&assert),
        "unsafe Codex routing override: model_provider",
    );
    assert!(!rig.home.report_file().exists());
}

// ---- reporting that does not need a harness to be running ----

#[test]
fn harnesses_json_never_carries_the_native_codex_catalog() {
    let rig = Rig::new(&["codex"]);
    let assert = rig
        .home
        .kenari_with_path(&rig.bin, &["harnesses", "--json"])
        .assert()
        .success();
    let out = stdout(&assert);
    lacks(&out, "native instructions");
    lacks(&out, "base_instructions");
    let v: Value = serde_json::from_str(&out).unwrap();
    let codex = v
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "codex")
        .unwrap();
    assert_eq!(codex["installed"], true);
    assert_eq!(codex["version"], "0.144.1");
    assert!(codex.get("extra").is_none());
    let status = stdout(
        &rig.home
            .kenari_with_path(&rig.bin, &["status", "--json"])
            .assert()
            .success(),
    );
    lacks(&status, "native instructions");
}
