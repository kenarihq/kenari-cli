//! R90 end to end: a harness launched through the executor holds only the launch's
//! stand-in. Its requests reach the gateway (`kenari-fakegw`) through the in-process router
//! with the real key and the attribution header; a request with a wrong stand-in, or with
//! none, is refused at the router and the gateway never sees it. The harness is the
//! `fake_harness` example, kind `gateway`.
//!
//! The plans are built here, not by a harness module: this proves the platform (router,
//! executor, stand-in), whatever a module puts in its plan. A module's own plan is checked
//! by the registry tests of `kenari-harnesses`; the real-binary smokes show the third-party
//! tools behave.

#![cfg(unix)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;
use kenari_core::credentials::ApiKey;
use kenari_core::endpoint::{Protocol, UrlStyle};
use kenari_core::paths::Paths;
use kenari_exec::launch::{launch, RouterInputs};
use kenari_plan::{Arg, EnvValue, LaunchPlan, Program, RouterSpec, TempFile, TempId};
use serde_json::{json, Value};

const TOKEN_VAR: &str = "KENARI_KEY_0123456789ABCDEF";
const ATTRIBUTION: &str = "kenari/9.9.9 gateway/1.0.0";

struct Rig {
    home: Home,
    gateway: kenari_fakegw::Handle,
    paths: Paths,
}

impl Rig {
    fn new() -> Rig {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        let root = home.path().to_path_buf();
        let paths = Paths {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
            runtime: root.join("run"),
            legacy_home: root,
        };
        Rig {
            home,
            gateway,
            paths,
        }
    }

    /// The `gateway` fake harness, pointed at the router with `style`, holding the stand-in
    /// in `TOKEN_VAR`.
    fn plan(&self, style: UrlStyle, trace: bool) -> LaunchPlan {
        let mut plan = LaunchPlan::new(Program::Path(fake_harness_binary()))
            .arg("gateway")
            .env("GW_URL", EnvValue::router_url(Protocol::OpenAiChat, style))
            .env("GW_TOKEN_VAR", EnvValue::Lit(TOKEN_VAR.into()))
            .env(TOKEN_VAR, EnvValue::StandIn)
            .env_lit(
                "FAKE_HARNESS_REPORT",
                self.home.report_file().display().to_string(),
            );
        plan.router = Some(RouterSpec::gateway(self.gateway.url(), trace));
        plan
    }

    fn scenario(&self, plan: LaunchPlan, scenario: &Value) -> LaunchPlan {
        plan.env_lit(
            "FAKE_HARNESS_SCENARIO",
            self.home.scenario_file(scenario).display().to_string(),
        )
    }

    fn launch(&self, plan: &LaunchPlan) -> i32 {
        let attribution = vec![("X-Kenari-Client".to_string(), ATTRIBUTION.to_string())];
        let inputs = RouterInputs {
            attribution: &attribution,
            harness: "gateway",
            ..RouterInputs::default()
        };
        let key = ApiKey::parse(KEY).unwrap();
        launch(plan, Some(&key), &self.paths, &inputs).unwrap()
    }

    fn chats(&self) -> Vec<kenari_fakegw::Recorded> {
        self.gateway
            .requests()
            .into_iter()
            .filter(|r| r.path == "/v1/chat/completions")
            .collect()
    }
}

fn wrong_stand_in() -> String {
    format!("kenari-router-{}", "f".repeat(48))
}

#[test]
fn the_first_request_arrives_with_the_real_key_and_the_attribution_header() {
    let rig = Rig::new();
    let plan = rig.plan(UrlStyle::V1, false);
    assert_eq!(
        rig.launch(&rig.scenario(plan, &json!({ "requests": [{ "name": "first" }] }))),
        0
    );

    let report = rig.home.report();
    assert_eq!(report["responses"][0]["status"], 200, "{report}");
    let chats = rig.chats();
    assert_eq!(chats.len(), 1, "{chats:?}");
    // The recorder masks any credential: a masked key means the Kenari key arrived, and
    // the gateway answered 200 only because it was key-shaped.
    assert_eq!(chats[0].header("authorization"), Some("kn-****"));
    assert_eq!(chats[0].status, 200);
    assert_eq!(chats[0].header("x-kenari-client"), Some(ATTRIBUTION));
    assert_eq!(
        chats[0]
            .headers
            .iter()
            .filter(|(k, _)| k == "x-kenari-client")
            .count(),
        1
    );
    assert_eq!(chats[0].body_json["model"], "glm-5-2");
}

#[test]
fn a_wrong_or_missing_stand_in_is_refused_by_the_router_and_the_gateway_never_sees_it() {
    let rig = Rig::new();
    let plan = rig.plan(UrlStyle::V1, false);
    let scenario = json!({ "requests": [
        { "name": "wrong", "key": wrong_stand_in() },
        { "name": "the-key", "key": KEY },
        { "name": "none", "no_key": true },
        { "name": "right" },
    ]});
    assert_eq!(rig.launch(&rig.scenario(plan, &scenario)), 0);

    let report = rig.home.report();
    let status = |name: &str| {
        report["responses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing in {report}"))["status"]
            .clone()
    };
    assert_eq!(status("wrong"), 401);
    assert_eq!(
        status("the-key"),
        401,
        "the Kenari key is not a router credential"
    );
    assert_eq!(status("none"), 401);
    assert_eq!(status("right"), 200);
    // One request reached the gateway: the right one.
    assert_eq!(rig.chats().len(), 1, "{:?}", rig.gateway.requests());
    // Nothing else did either: not even a refused probe.
    assert_eq!(rig.gateway.requests().len(), 1);
}

#[test]
fn the_child_never_held_the_key_and_the_run_leaves_nothing_behind() {
    let rig = Rig::new();
    let mut plan = rig.plan(UrlStyle::Root, false);
    // A file the plan owns, with the stand-in in it, as Cline's settings will have.
    plan.temp_files.push(TempFile {
        id: TempId("settings"),
        name: "settings.json".into(),
        contents: format!("{{\"apiKey\":\"{}\"}}", kenari_plan::STAND_IN_PLACEHOLDER),
        key_slots: 0,
    });
    plan.args.push(Arg::TempPath(TempId("settings")));
    // The router's address, written as text the plan owns, is the one the variable has.
    plan = plan.env_lit("GW_URL_AS_TEXT", kenari_plan::ROUTER_URL_PLACEHOLDER);
    // The key is also in kenari's own environment under three names; none may reach the child.
    std::env::set_var("KENARI_API_KEY", KEY);
    let scenario = json!({ "requests": [{ "name": "first" }] });
    let code = rig.launch(&rig.scenario(plan, &scenario));
    std::env::remove_var("KENARI_API_KEY");
    assert_eq!(code, 0);

    let report = rig.home.report();
    let text = report.to_string();
    assert!(!text.contains(KEY), "the child saw the key: {text}");
    assert!(!text.contains("KENARI_API_KEY"), "{text}");
    let env = report["env"].as_object().unwrap();
    let token = env[TOKEN_VAR].as_str().unwrap();
    assert!(kenari_core::endpoint::is_stand_in_shaped(token), "{token}");
    assert!(
        env["GW_URL"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:"),
        "{env:?}"
    );
    // Nothing in the run directory, and the router's port is closed.
    let run = rig.paths.runtime.clone();
    assert!(
        entries(&run).is_empty(),
        "left in the run directory: {:?}",
        entries(&run)
    );
    let url = env["GW_URL"]
        .as_str()
        .unwrap()
        .trim_start_matches("http://");
    assert!(
        std::net::TcpStream::connect(url).is_err(),
        "the router is still up"
    );
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|read| read.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

#[test]
fn trace_records_the_requests_without_the_stand_in_or_the_key() {
    let rig = Rig::new();
    let plan = rig.plan(UrlStyle::V1, true);
    let scenario = json!({ "requests": [
        { "name": "wrong", "key": wrong_stand_in() },
        { "name": "right" },
    ]});
    assert_eq!(rig.launch(&rig.scenario(plan, &scenario)), 0);
    let dir = rig.paths.state.join("trace");
    let files = entries(&dir);
    assert_eq!(files.len(), 1, "{files:?}");
    let text = fs::read_to_string(&files[0]).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(
        (lines[0]["route"].as_str(), lines[0]["status"].as_u64()),
        (Some("local"), Some(401))
    );
    assert_eq!(
        (lines[1]["route"].as_str(), lines[1]["status"].as_u64()),
        (Some("kenari"), Some(200))
    );
    assert_eq!(lines[1]["path"], "/v1/chat/completions");
    assert!(
        !text.contains(KEY) && !text.contains("kenari-router-"),
        "the trace holds a credential: {text}"
    );
}

// ---------------------------------------------------------------------------------
// the third-party harnesses, through the real binary (TRANSITION)
// ---------------------------------------------------------------------------------

/// TRANSITION (R90). The third-party harnesses with a stand-in of their own in this rig:
/// each is launched by `kenari run <kind>` against the fake gateway and must (a) never hold
/// the key in its environment, its arguments, its process image or any file under the run
/// directory, (b) make its first request with the stand-in and have it arrive at the gateway
/// with the real key and the attribution header, and (c) have a request with a wrong
/// stand-in refused at the router without the gateway seeing it.
///
/// The modules hand over the key while `ENFORCE_KEY_BOUNDARY` is false, so this has nothing
/// to check yet and says so. The harness branch flips the switch (and the modules move to
/// the stand-in) in the same step, and this test then runs for real: when it does, delete
/// the guard line and this comment. Extend `KINDS` with every kind `fake_harness` gains.
#[test]
fn every_third_party_harness_launched_through_the_binary_never_holds_the_key() {
    if !kenari_exec::launch::ENFORCE_KEY_BOUNDARY {
        eprintln!("R90 transition switch is off: the modules still hand over the key; nothing to check yet");
        return;
    }
    const KINDS: [&str; 4] = ["opencode", "qwen", "aider", "pi"];
    for kind in KINDS {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let bin = home.bin_with_fakes(&[kind]);
        let needle = home.path().join("needle");
        fs::write(&needle, KEY).unwrap();
        let run = |scenario: Value| {
            let path = home.scenario_file(&scenario);
            home.kenari_with_path(&bin, &["run", kind, "--model", "glm-5-2"])
                .env("KENARI_API_KEY", KEY)
                .env("FAKE_HARNESS_SCENARIO", path)
                .env("FAKE_HARNESS_REPORT", home.report_file())
                .env("FAKE_HARNESS_NEEDLE_FILE", &needle)
                .assert()
                .success();
            home.report()
        };
        let chats = |gateway: &kenari_fakegw::Handle| {
            gateway
                .requests()
                .into_iter()
                .filter(|r| r.path == "/v1/chat/completions")
                .collect::<Vec<_>>()
        };

        let report = run(json!({ "requests": [{ "name": "first" }] }));
        assert_eq!(report["responses"][0]["status"], 200, "{kind}: {report}");
        assert!(
            !report.to_string().contains(KEY),
            "{kind}: the harness saw the key"
        );
        let boundary = &report["boundary"];
        assert_eq!(boundary["run_dir_hits"], json!([]), "{kind}: {boundary}");
        assert_eq!(boundary["environ_hit"], json!(false), "{kind}: {boundary}");
        assert_eq!(boundary["cmdline_hit"], json!(false), "{kind}: {boundary}");
        let seen = chats(&gateway);
        assert_eq!(seen.len(), 1, "{kind}: {seen:?}");
        assert_eq!(seen[0].header("authorization"), Some("kn-****"), "{kind}");
        assert!(
            seen[0]
                .header("x-kenari-client")
                .is_some_and(|c| c.starts_with("kenari/")),
            "{kind}: {:?}",
            seen[0].headers
        );

        let report = run(json!({ "requests": [{ "name": "wrong", "key": wrong_stand_in() }] }));
        assert_eq!(report["responses"][0]["status"], 401, "{kind}: {report}");
        assert_eq!(
            chats(&gateway).len(),
            1,
            "{kind}: the gateway saw a refused request"
        );
    }
}
