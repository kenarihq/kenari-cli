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
    let dir = rig.paths.state.join("traces");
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
// the third-party harnesses, through the real binary
// ---------------------------------------------------------------------------------

/// The third-party harnesses with a stand-in of their own in this rig: each is launched by
/// `kenari run <kind>` against the fake gateway and must (a) never hold the key in its
/// environment, its arguments, its process image or any file under the run directory, (b)
/// make its first request with the stand-in and have it arrive at the gateway with the real
/// key and the attribution header, and (c) have a request with a wrong stand-in refused at
/// the router without the gateway seeing it. Extend `KINDS` with every kind `fake_harness`
/// gains; `every_harness_through_the_binary_holds_no_key_in_env_args_or_run_dir` covers all
/// twelve modules with a script instead of a request.
#[test]
fn every_third_party_harness_launched_through_the_binary_never_holds_the_key() {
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

/// What the stand-in program of `every_harness_through_the_binary_holds_no_key_in_env_args_or_run_dir`
/// reports: its own environment and arguments, and every file under the run directory (links
/// followed, so the shadow homes are read through) that holds the key. The key comes from a
/// file, so it is in nobody's environment or argument list.
/// `the_probe_sees_a_key_in_its_own_environment_and_arguments` proves on each host that a key
/// there would be in the report.
#[cfg(unix)]
const PROBE: &str = r#"
if [ "$1" = "--version" ]; then echo 1.0.0; exit 0; fi
ARGS_SEEN="$(printf '%s\n' "$0" "$@")"
# The process image: /proc on Linux. Elsewhere the program records what it was given itself
# (`env` prints the environment this shell received and exports), and `ps -E` is added only
# where it shows an environment at all: it shows none on macOS 26.
image() {
  if [ -r "/proc/$$/environ" ]; then
    tr '\0' '\n' < "/proc/$$/$1"
  elif [ "$1" = environ ]; then
    env
    if ps -ww -E -o command= -p $$ 2>/dev/null | grep -q ' PATH='; then
      ps -ww -E -o command= -p $$
    fi
  else
    printf '%s\n' "$ARGS_SEEN"
    ps -ww -o command= -p $$
  fi
}
{
  echo "=== environ"
  image environ
  echo "=== cmdline"
  image cmdline
  echo "=== run dir files"
  find -L "$KENARI_HOME/run" -type f 2>/dev/null
  echo "=== run dir files holding the key"
  grep -RlFf "$NEEDLE_FILE" "$KENARI_HOME/run" 2>/dev/null
  echo "=== run dir text"
  find -L "$KENARI_HOME/run" -type f -exec cat {} + 2>/dev/null
  echo "=== links"
  find "$KENARI_HOME/run" -type l 2>/dev/null | while read -r l; do readlink -f "$l"; done
  echo "=== end"
} > "$REPORT"
"#;

/// R90 spec, Tests/Executor: the real key appears in no child environment value, no
/// argument and no file under the run directory, for every harness. All twelve modules run
/// through the real binary with a script as the tool: the report is searched for the key (and
/// for the legacy variable), the run directory is searched with the key as the pattern, and
/// the stand-in has to be somewhere the harness can read it.
// Unix only: the stand-in tool here is a shell script that reads the process image with `tr`,
// `find` and `grep`. The same boundary is checked on every system, with a compiled stand-in
// that reads its own environment, arguments and the run directory, by
// `every_third_party_harness_launched_through_the_binary_never_holds_the_key` above.
/// The probe's report is only worth its "no key" assertions if a key the program was given
/// shows up in it. Run here on every Unix host CI uses (/proc on Linux, the program's own
/// record on macOS), with the key in the environment and then in the arguments.
#[cfg(unix)]
#[test]
fn the_probe_sees_a_key_in_its_own_environment_and_arguments() {
    let home = Home::new();
    let bin = home.bin_with_script("probe", PROBE);
    let needle = home.path().join("needle");
    fs::write(&needle, "not-the-key").unwrap();
    let report = home.path().join("probe.txt");
    let run = |env: &[(&str, &str)], args: &[&str]| -> String {
        let status = std::process::Command::new(bin.join("probe"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("KENARI_HOME", home.path())
            .env("NEEDLE_FILE", &needle)
            .env("REPORT", &report)
            .envs(env.iter().copied())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
        fs::read_to_string(&report).unwrap()
    };
    let section = |text: &str, name: &str| -> String {
        text.split(&format!("=== {name}\n"))
            .nth(1)
            .and_then(|rest| rest.split("\n=== ").next())
            .unwrap_or("")
            .to_string()
    };
    let leaked_env = run(&[("SOME_TOOL_API_KEY", KEY)], &[]);
    assert!(
        section(&leaked_env, "environ").contains(KEY),
        "a key in the environment is not in the report:\n{leaked_env}"
    );
    let leaked_arg = run(&[], &["--api-key", KEY]);
    assert!(
        section(&leaked_arg, "cmdline").contains(KEY),
        "a key in the arguments is not in the report:\n{leaked_arg}"
    );
    let clean = run(&[], &[]);
    assert!(!clean.contains(KEY), "{clean}");
}

#[cfg(unix)]
#[test]
fn every_harness_through_the_binary_holds_no_key_in_env_args_or_run_dir() {
    const HARNESSES: [&str; 12] = [
        "opencode", "kilo", "crush", "pi", "kimi", "vibe", "droid", "qwen", "goose", "aider",
        "hermes", "cline",
    ];
    for id in HARNESSES {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let bin = home.bin_with_script(id, PROBE);
        let needle = home.path().join("needle");
        fs::write(&needle, KEY).unwrap();
        let report = home.path().join("probe.txt");
        // The system's own directories too: the probe needs `tr`, `find` and `grep`.
        let path = std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
            .unwrap();
        home.kenari_with_path(Path::new(&path), &["run", id, "--model", "glm-5-2"])
            .env("KENARI_API_KEY", KEY)
            .env("NEEDLE_FILE", &needle)
            .env("REPORT", &report)
            .assert()
            .success();
        let text = fs::read_to_string(&report).unwrap_or_else(|e| panic!("{id}: no report: {e}"));
        assert!(
            text.contains("=== end"),
            "{id}: the probe did not finish:\n{text}"
        );
        assert!(
            !text.contains(KEY),
            "{id}: the key reached the harness:\n{text}"
        );
        assert!(
            !text.contains("KENARI_API_KEY"),
            "{id}: the legacy name reached it:\n{text}"
        );
        let hits: Vec<&str> = text
            .split("=== run dir files holding the key\n")
            .nth(1)
            .and_then(|rest| rest.split("=== run dir text").next())
            .unwrap_or("")
            .lines()
            .collect();
        assert!(
            hits.is_empty(),
            "{id}: files under the run dir hold the key: {hits:?}"
        );
        // R91: no link in the session's home leads into kenari's own config, state or cache.
        // `readlink -f` prints real paths, and a temporary directory is itself behind a link
        // on macOS (/var -> /private/var), so both spellings are compared.
        let real_home = home.path().canonicalize().unwrap();
        let kenari_dirs: Vec<PathBuf> = ["config", "state", "cache"]
            .iter()
            .flat_map(|d| [home.path().join(d), real_home.join(d)])
            .collect();
        let links = text.split("=== links\n").nth(1).unwrap_or("");
        for line in links.lines().take_while(|l| !l.starts_with("=== ")) {
            let target = Path::new(line);
            assert!(
                !kenari_dirs
                    .iter()
                    .any(|d| target.starts_with(d) || d.starts_with(target)),
                "{id}: the session links kenari's own directory: {line}"
            );
        }
        // The harness can read the stand-in: in its environment, or in a file kenari wrote.
        assert!(
            text.contains(kenari_core::endpoint::STAND_IN_PREFIX),
            "{id}: the harness was given no stand-in:\n{text}"
        );
        assert!(
            home.run_dir_entries().is_empty(),
            "{id}: {:?}",
            home.run_dir_entries()
        );
    }
}
