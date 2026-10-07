// Most tests run `/bin/sh`; on Windows only the pure ones apply.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use kenari_plan::Program;

use super::rundir::parse_run_dir_name;
use super::*;
use kenari_core::paths::Os;
use kenari_plan::{NoticeLevel, ShadowContent, ShadowFile, ShadowId, ShadowSpec};
use std::sync::{Mutex, MutexGuard};

mod router;

/// A launch registers process-wide signal handlers, and the signal tests send
/// signals to the test process. Run launch tests one at a time so one test's
/// signal is never forwarded into another test's harness.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

struct Sandbox {
    dir: tempfile::TempDir,
    runtime: PathBuf,
    recovery: PathBuf,
    locks: PathBuf,
    state: PathBuf,
    env: Env,
    exclude: Vec<PathBuf>,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("run");
        let state = dir.path().join("state");
        let recovery = state.join("recovery");
        let locks = state.join("locks");
        let mut env = Env::new();
        env.insert("PATH".into(), "/usr/bin:/bin".into());
        env.insert("KEEP".into(), "kept".into());
        env.insert("DROP".into(), "dropped".into());
        Sandbox {
            dir,
            runtime,
            recovery,
            locks,
            state,
            env,
            exclude: Vec::new(),
        }
    }

    fn host(&self) -> Host<'_> {
        Host {
            env: &self.env,
            os: host_os(),
            runtime: &self.runtime,
            recovery: &self.recovery,
            locks: &self.locks,
            state: &self.state,
            router: RouterInputs::default(),
            exclude: &self.exclude,
            strict_key_env: true,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, plan: LaunchPlan, key: Option<&str>) -> (Result<i32>, String) {
        let mut diag = Vec::new();
        let result = launch_with(&plan, key, &self.host(), &mut diag);
        (result, String::from_utf8(diag).unwrap())
    }

    /// [`Sandbox::run`] for a plan with a router, which needs the caller's inputs.
    fn run_routed(
        &self,
        plan: LaunchPlan,
        key: Option<&str>,
        router: RouterInputs<'_>,
    ) -> (Result<i32>, String) {
        let mut host = self.host();
        host.router = router;
        let mut diag = Vec::new();
        let result = launch_with(&plan, key, &host, &mut diag);
        (result, String::from_utf8(diag).unwrap())
    }

    fn run_ok(&self, plan: LaunchPlan, key: Option<&str>) -> i32 {
        let (result, diag) = self.run(plan, key);
        result.unwrap_or_else(|e| panic!("launch failed: {e}\n{diag}"))
    }

    /// Everything in the runtime directory: run directories and their locks.
    fn leftovers(&self) -> Vec<String> {
        match fs::read_dir(&self.runtime) {
            Ok(read) => read
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

fn sh(script: &str) -> LaunchPlan {
    LaunchPlan::new(Program::Path("/bin/sh".into()))
        .arg("-c")
        .arg(script)
}

// ---- signals and exit codes ----

// A resize has to reach the TUI on POSIX so it can redraw, and must not be
// forwarded on Windows, where kill terminates rather than signals. The other three
// mean termination on both, so they are forwarded everywhere.
#[test]
fn a_resize_is_forwarded_on_posix_and_withheld_on_windows() {
    let names = |os| {
        forwarded_signals(os)
            .into_iter()
            .map(ForwardedSignal::name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(Os::MacOs),
        ["SIGINT", "SIGTERM", "SIGHUP", "SIGWINCH"]
    );
    assert_eq!(
        names(Os::Linux),
        ["SIGINT", "SIGTERM", "SIGHUP", "SIGWINCH"]
    );
    assert_eq!(names(Os::Windows), ["SIGINT", "SIGTERM", "SIGHUP"]);
}

#[cfg(unix)]
fn send_to_self(signal: rustix::process::Signal) {
    let pid = rustix::process::Pid::from_raw(std::process::id() as i32).unwrap();
    rustix::process::kill_process(pid, signal).unwrap();
}

#[cfg(unix)]
fn wait_for(path: &Path) {
    for _ in 0..400 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("{} never appeared", path.display());
}

/// A harness that reports the first signal it gets by exiting with `code`, and
/// gives up with 99 after about ten seconds, so a signal that never arrives fails
/// the test instead of hanging it.
#[cfg(unix)]
fn trap_script(ready: &Path, out: &Path, signal: &str, code: i32) -> String {
    format!(
        "trap 'echo {signal} > {out}; exit {code}' {signal}; touch {ready}; i=0; while [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; exit 99",
        out = out.display(),
        ready = ready.display()
    )
}

// The justification for the split above, kept as a live check rather than a
// comment: a child that listens for a resize is sent one, and on POSIX it must
// arrive, and must not end the child by itself.
#[cfg(unix)]
#[test]
fn a_resize_reaches_a_posix_child() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (ready, out) = (sb.path("ready"), sb.path("out"));
    // Report the resize, keep running, and only exit on a later TERM: a resize
    // that terminated the child would show as the wrong exit code.
    let script = format!(
        "trap 'echo RESIZED > {out}' WINCH; trap 'exit 5' TERM; touch {ready}; i=0; while [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; exit 99",
        out = out.display(),
        ready = ready.display()
    );
    let plan = sh(&script);
    let sender = std::thread::spawn({
        let (ready, out) = (ready.clone(), out.clone());
        move || {
            wait_for(&ready);
            send_to_self(rustix::process::Signal::WINCH);
            wait_for(&out);
            std::thread::sleep(std::time::Duration::from_millis(200));
            send_to_self(rustix::process::Signal::TERM);
        }
    });
    assert_eq!(sb.run_ok(plan, None), 5);
    sender.join().unwrap();
    assert_eq!(fs::read_to_string(&out).unwrap().trim(), "RESIZED");
}

#[cfg(unix)]
#[test]
fn termination_signals_are_forwarded_to_the_harness() {
    let _guard = serial();
    use rustix::process::Signal;
    for (name, signal, code) in [
        ("TERM", Signal::TERM, 11),
        ("INT", Signal::INT, 12),
        ("HUP", Signal::HUP, 13),
    ] {
        let sb = Sandbox::new();
        let (ready, out) = (sb.path("ready"), sb.path("out"));
        let plan = sh(&trap_script(&ready, &out, name, code));
        let sender = std::thread::spawn({
            let ready = ready.clone();
            move || {
                wait_for(&ready);
                send_to_self(signal);
            }
        });
        assert_eq!(sb.run_ok(plan, None), code, "{name}");
        sender.join().unwrap();
        assert_eq!(fs::read_to_string(&out).unwrap().trim(), name);
    }
}

// Port of "supervisor returns child exit code".
#[cfg(unix)]
#[test]
fn the_supervisor_returns_the_childs_exit_code() {
    let _guard = serial();
    let sb = Sandbox::new();
    assert_eq!(sb.run_ok(sh("exit 7"), None), 7);
    assert_eq!(sb.run_ok(sh("exit 0"), None), 0);
}

#[cfg(unix)]
#[test]
fn a_harness_killed_by_a_signal_maps_to_128_plus_the_signal() {
    let _guard = serial();
    let sb = Sandbox::new();
    assert_eq!(sb.run_ok(sh("kill -TERM $$"), None), 128 + 15);
    assert_eq!(sb.run_ok(sh("kill -KILL $$"), None), 128 + 9);
}

// ---- environment ----

#[cfg(unix)]
#[test]
fn env_is_inherited_then_removed_then_set() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"$KEEP|${{DROP-unset}}|$NEW|$OVERRIDDEN\" > {}",
        out.display()
    ))
    .unset("DROP")
    .unset("OVERRIDDEN")
    .env_lit("NEW", "n")
    .env_lit("OVERRIDDEN", "set wins");
    assert_eq!(sb.run_ok(plan, None), 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), "kept|unset|n|set wins\n");
}

// R35: the harness gets the key only from an explicit `EnvValue::Key`. The ambient
// `KENARI_API_KEY` and any other variable holding the key are not inherited, so a plan
// that routes a slot natively never hands the key to the harness (and through it to a
// provider).
#[cfg(unix)]
#[test]
fn the_ambient_key_is_not_inherited_by_the_harness() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env
        .insert("KENARI_API_KEY".into(), "kn-ambient123456789".into());
    sb.env
        .insert("COPY_OF_KEY".into(), "kn-ambient123456789".into());
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"named=[$KENARI_API_KEY] copy=[$COPY_OF_KEY] keep=[$KEEP]\" > {}",
        out.display()
    ));
    assert_eq!(sb.run_ok(plan, Some("kn-ambient123456789")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "named=[] copy=[] keep=[kept]\n"
    );
}

#[cfg(unix)]
#[test]
fn the_named_variable_is_dropped_even_when_no_key_is_known() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env
        .insert("KENARI_API_KEY".into(), "kn-ambient123456789".into());
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"named=[$KENARI_API_KEY]\" > {}",
        out.display()
    ));
    assert_eq!(sb.run_ok(plan, None), 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), "named=[]\n");
}

#[cfg(unix)]
#[test]
fn an_explicit_key_value_still_reaches_the_harness() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env
        .insert("KENARI_API_KEY".into(), "kn-ambient123456789".into());
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY] launch=[$KENARI_KEY_0123456789ABCDEF]\" > {}",
        out.display()
    ))
    .env("KENARI_KEY_0123456789ABCDEF", EnvValue::Key);
    assert_eq!(sb.run_ok(plan, Some("kn-ambient123456789")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "legacy=[] launch=[kn-ambient123456789]\n"
    );
}

// R81: a reference a user wrote to `KENARI_API_KEY` (`${KENARI_API_KEY}`, `{env:..}`,
// `key_env: ..`) must resolve to nothing, so the executor removes the name from the child
// environment whatever the plan did, including a plan that assigns the key to it.
#[cfg(unix)]
#[test]
fn the_legacy_key_name_is_removed_even_when_the_plan_assigns_it() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY] via_value=[$VIA_VALUE] launch=[$KENARI_KEY_0123456789ABCDEF]\" > {}",
        out.display()
    ))
    .env("KENARI_API_KEY", EnvValue::Key)
    .env_lit("KENARI_API_KEY", "kn-literal-copy123456")
    .env("KENARI_KEY_0123456789ABCDEF", EnvValue::Key);
    assert_eq!(sb.run_ok(plan, Some("kn-ambient123456789")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "legacy=[] via_value=[] launch=[kn-ambient123456789]\n"
    );
}

// The transition mode (modules not yet on `SharedCx::key_env`) still delivers an explicit
// assignment, and still drops the inherited one.
#[cfg(unix)]
#[test]
fn the_transition_mode_keeps_only_what_the_plan_assigns() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env
        .insert("KENARI_API_KEY".into(), "kn-ambient123456789".into());
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY]\" > {}",
        out.display()
    ));
    let mut host = sb.host();
    host.strict_key_env = false;
    let mut diag = Vec::new();
    assert_eq!(
        launch_with(&plan, Some("kn-ambient123456789"), &host, &mut diag).unwrap(),
        0
    );
    assert_eq!(fs::read_to_string(&out).unwrap(), "legacy=[]\n");
    let out2 = sb.path("env2.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY]\" > {}",
        out2.display()
    ))
    .env("KENARI_API_KEY", EnvValue::Key);
    assert_eq!(
        launch_with(&plan, Some("kn-ambient123456789"), &host, &mut diag).unwrap(),
        0
    );
    assert_eq!(
        fs::read_to_string(&out2).unwrap(),
        "legacy=[kn-ambient123456789]\n"
    );
}

// R81: a per-launch name left in kenari's own environment (a nested `kenari` run inside a
// harness) is not handed on to the next harness, whatever it holds.
#[cfg(unix)]
#[test]
fn a_stale_launch_key_name_is_not_inherited() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env.insert(
        "KENARI_KEY_FEDCBA9876543210".into(),
        "something-else".into(),
    );
    sb.env.insert("KENARI_KEYSTONE".into(), "kept".into());
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"stale=[$KENARI_KEY_FEDCBA9876543210] other=[$KENARI_KEYSTONE]\" > {}",
        out.display()
    ));
    assert_eq!(sb.run_ok(plan, Some("kn-ambient123456789")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "stale=[] other=[kept]\n"
    );
}

#[cfg(unix)]
#[test]
fn the_key_stand_in_and_paths_resolve_into_the_env() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "printf '%s\\n' \"$K\" \"$S1\" \"$S2\" \"$T\" \"$H\" > {}",
        out.display()
    ))
    .env("K", EnvValue::Key)
    .env("S1", EnvValue::StandIn)
    .env("S2", EnvValue::StandIn)
    .env("T", EnvValue::TempPath(TempId("cfg")))
    .env("H", EnvValue::ShadowPath(ShadowId("home")))
    .temp(
        TempId("cfg"),
        "cfg.json",
        "{\"key\":\"{{kenari:api-key}}\"}",
        1,
    );
    let mut plan = plan;
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![],
    });
    plan.args.push(Arg::TempPath(TempId("cfg")));
    plan.args.push(Arg::ShadowPath(ShadowId("home")));
    assert_eq!(sb.run_ok(plan, Some("kn-test-key")), 0);
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "kn-test-key");
    // 48 hex characters after the prefix, never the key, one per launch.
    let hex = lines[1].strip_prefix("kenari-router-").unwrap();
    assert_eq!(hex.len(), 48);
    assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(lines[1], "kn-test-key");
    assert_eq!(lines[1], lines[2], "two uses in one launch agree");
    assert!(
        lines[3].ends_with("/cfg.json") && lines[3].contains(&std::process::id().to_string()),
        "{}",
        lines[3]
    );
    assert!(lines[4].ends_with("/shadow-home"), "{}", lines[4]);
}

#[cfg(unix)]
#[test]
fn stand_ins_differ_between_launches() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("s.out");
    let plan = || sh(&format!("echo \"$S\" >> {}", out.display())).env("S", EnvValue::StandIn);
    sb.run_ok(plan(), None);
    sb.run_ok(plan(), None);
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_ne!(lines[0], lines[1]);
}

#[cfg(unix)]
#[test]
fn args_reach_the_harness_untouched_in_order() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("args.out");
    let plan = LaunchPlan::new(Program::Path("/bin/sh".into())).args([
        "-c",
        &format!("printf '%s|' \"$@\" > {}", out.display()),
        "argv0",
        "a b",
        "--flag=\"x\"",
        "$HOME",
        "",
    ]);
    sb.run_ok(plan, None);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "a b|--flag=\"x\"|$HOME||"
    );
}

// ---- temp files and the run dir ----

#[cfg(unix)]
#[test]
fn temp_files_are_private_substituted_and_gone_after_exit() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("report");
    let plan = sh(&format!(
        "d=\"$(dirname \"$CFG\")\"; printf '%s\\n%s\\n%s\\n' \"$(cat \"$CFG\")\" \"$(ls -ld \"$CFG\" | cut -c1-10)\" \"$(ls -ld \"$d\" | cut -c1-10)\" > {}",
        out.display()
    ))
    .env("CFG", EnvValue::TempPath(TempId("cfg")))
    .temp(TempId("cfg"), "settings.json", "{\"apiKey\":\"{{kenari:api-key}}\"}", 1);
    assert_eq!(sb.run_ok(plan, Some("kn-secret")), 0);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "{\"apiKey\":\"kn-secret\"}\n-rw-------\ndrwx------\n"
    );
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
    let _ = fs::metadata(&sb.runtime).unwrap().permissions().mode();
}

#[cfg(unix)]
#[test]
fn the_run_dir_is_removed_when_the_harness_fails_or_cannot_start() {
    let _guard = serial();
    let sb = Sandbox::new();
    assert_eq!(
        sb.run_ok(sh("exit 3").temp(TempId("a"), "a", "x", 0), None),
        3
    );
    assert!(sb.leftovers().is_empty());
    let (result, _) = sb.run(
        LaunchPlan::new(Program::Path(sb.path("does-not-exist"))).temp(TempId("a"), "a", "x", 0),
        None,
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("does-not-exist") && err.contains("kenari doctor"),
        "{err}"
    );
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
}

#[cfg(unix)]
#[test]
fn a_run_dir_is_named_pid_dash_random() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("d");
    sb.run_ok(
        sh(&format!(
            "basename \"$(dirname \"$F\")\" > {}",
            out.display()
        ))
        .env("F", EnvValue::TempPath(TempId("f")))
        .temp(TempId("f"), "f", "", 0),
        None,
    );
    let name = fs::read_to_string(&out).unwrap();
    let name = name.trim();
    assert_eq!(parse_run_dir_name(name), Some(std::process::id()), "{name}");
    assert_eq!(name.split_once('-').unwrap().1.len(), 16);
}

#[cfg(unix)]
#[test]
fn a_shadow_home_is_built_run_against_written_back_and_removed() {
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("real-home");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("auth.json"), "old").unwrap();
    fs::write(real.join("models.json"), "user models").unwrap();
    let out = sb.path("seen");
    // The harness reads its login through the link, atomically saves a new one,
    // and sees only the Kenari file where the user's models file would be.
    let script = format!(
        "cat \"$H/auth.json\" > {out}; cat \"$H/models.json\" >> {out}; echo new > \"$H/tmp\"; mv \"$H/tmp\" \"$H/auth.json\"",
        out = out.display()
    );
    let mut plan = sh(&script).env("H", EnvValue::ShadowPath(ShadowId("home")));
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: real.clone(),
        files: vec![ShadowFile {
            rel: "models.json".into(),
            content: ShadowContent::Replace {
                contents: "kenari".into(),
                key_slots: 0,
            },
        }],
    });
    assert_eq!(sb.run_ok(plan, None), 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), "oldkenari");
    assert_eq!(fs::read_to_string(real.join("auth.json")).unwrap(), "new\n");
    assert_eq!(
        fs::read_to_string(real.join("models.json")).unwrap(),
        "user models"
    );
    assert!(sb.leftovers().is_empty());
}

// Removing the run dir must delete the links, not what they point at.
#[cfg(unix)]
#[test]
fn cleanup_never_follows_shadow_links_into_the_real_home() {
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("real-home");
    fs::create_dir_all(real.join("sessions")).unwrap();
    fs::write(real.join("sessions/s"), "precious").unwrap();
    let mut plan = sh("exit 0");
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: real.clone(),
        files: vec![],
    });
    sb.run_ok(plan, None);
    assert_eq!(
        fs::read_to_string(real.join("sessions/s")).unwrap(),
        "precious"
    );
    assert!(sb.leftovers().is_empty());
}

#[cfg(unix)]
#[test]
fn a_write_back_conflict_is_reported_on_stderr_before_launch_returns() {
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("real-home");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("a"), "old").unwrap();
    let script = format!(
        "echo s > \"$H/t\"; mv \"$H/t\" \"$H/a\"; echo other > {}/a",
        real.display()
    );
    let mut plan = sh(&script).env("H", EnvValue::ShadowPath(ShadowId("home")));
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: real.clone(),
        files: vec![],
    });
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    assert!(
        diag.contains("warning:") && diag.contains("a.kenari-conflict"),
        "{diag}"
    );
    assert_eq!(fs::read_to_string(real.join("a")).unwrap(), "other\n");
}

// ---- R67: the key is never on a launch's command line ----

const SHAPED: &str = "kn-testkey1234abcdWXYZ";

#[cfg(unix)]
#[test]
fn a_command_line_that_carries_the_key_or_anything_key_shaped_is_refused_before_anything_runs() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    // The key kenari holds need not look like a key, so the exact value is refused too.
    let plain_key = "plain-secret-without-prefix";
    let cases: Vec<(LaunchPlan, &str)> = vec![
        (sh(&touch).arg(SHAPED), SHAPED),
        (
            sh(&touch).arg(format!("--reasoning-effort={SHAPED}")),
            SHAPED,
        ),
        (
            sh(&touch).arg("--k").arg("kn-0123456789zzzz"),
            "kn-0123456789zzzz",
        ),
        (sh(&touch).arg(format!("--api-key={plain_key}")), plain_key),
        (
            sh(&touch).arg(kenari_plan::KEY_PLACEHOLDER),
            kenari_plan::KEY_PLACEHOLDER,
        ),
        (
            {
                let mut plan = sh(&touch);
                plan.args.push(Arg::Concat(vec![
                    Part::Lit("--effort=".into()),
                    Part::Lit(SHAPED.into()),
                ]));
                plan
            },
            SHAPED,
        ),
        (
            {
                // Split across pieces: only the joined argument is key-shaped.
                let mut plan = sh(&touch);
                plan.args.push(Arg::Concat(vec![
                    Part::Lit("kn-0123".into()),
                    Part::Lit("456789zzzz".into()),
                ]));
                plan
            },
            "kn-0123456789zzzz",
        ),
    ];
    for (plan, shown) in cases {
        let (result, diag) = sb.run(plan, Some(plain_key));
        let err = result.unwrap_err().to_string();
        assert!(err.contains("command line"), "{err}");
        assert!(err.contains("Kenari key"), "{err}");
        // The refusal says what, never the value.
        assert!(
            !err.contains(shown) && !diag.contains(shown),
            "{err} / {diag}"
        );
        assert!(!marker.exists(), "the harness must not have started");
        assert!(sb.leftovers().is_empty(), "nothing was created");
    }
}

#[cfg(unix)]
#[test]
fn ordinary_arguments_and_key_shaped_environment_values_are_not_mistaken_for_a_key_on_argv() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("out");
    let mut plan = sh(&format!("echo \"$0 $1 $2\" > {}", out.display()))
        .arg("--model=kn-x")
        .arg("kn-short")
        .env("KENARI_API_KEY", EnvValue::Key);
    plan.args.push(Arg::Concat(vec![
        Part::Lit("a=".into()),
        Part::Lit("kn-".into()),
    ]));
    assert_eq!(sb.run_ok(plan, Some("kn-realkey1234567890")), 0);
    assert!(fs::read_to_string(&out).unwrap().contains("--model=kn-x"));
}

// ---- R63: several shadow homes per launch ----

fn shadow(id: &'static str, real: &Path, files: Vec<ShadowFile>) -> ShadowSpec {
    ShadowSpec {
        id: ShadowId(id),
        real: real.to_path_buf(),
        files,
    }
}

fn owned_text(rel: &str, text: &str) -> ShadowFile {
    ShadowFile {
        rel: rel.into(),
        content: ShadowContent::Replace {
            contents: text.into(),
            key_slots: kenari_plan::count_key_slots(text),
        },
    }
}

#[cfg(unix)]
#[test]
fn two_shadow_homes_are_built_reached_by_id_written_back_and_removed_independently() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (a, b) = (sb.path("real-a"), sb.path("real-b"));
    for dir in [&a, &b] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(a.join("auth.json"), "a-old").unwrap();
    fs::write(a.join("owned.json"), "a user").unwrap();
    fs::write(b.join("state.db"), "b-old").unwrap();
    fs::write(b.join("owned.json"), "b user").unwrap();
    let out = sb.path("seen");
    // Each home is reached through its own variable, and the second also through an
    // argument and a piece of a composite value.
    let script = format!(
        "{{ for f in \"$HA/auth.json\" \"$HA/owned.json\" \"$HB/state.db\" \"$HB/owned.json\"; do cat \"$f\"; echo; done; echo \"$1\"; echo \"$CC\"; }} > {out}; \
         echo a-new > \"$HA/t\"; mv \"$HA/t\" \"$HA/auth.json\"; \
         echo b-new > \"$HB/t\"; mv \"$HB/t\" \"$HB/state.db\"",
        out = out.display()
    );
    let mut plan = sh(&script)
        .env("HA", EnvValue::ShadowPath(ShadowId("a")))
        .env("HB", EnvValue::ShadowPath(ShadowId("b")))
        .env(
            "CC",
            EnvValue::Concat(vec![
                Part::Lit("root=".into()),
                Part::ShadowPath(ShadowId("b")),
            ]),
        );
    plan.args.push(Arg::Lit("--".into()));
    plan.args.push(Arg::ShadowPath(ShadowId("a")));
    plan.shadows = vec![
        shadow("a", &a, vec![owned_text("owned.json", "a kenari")]),
        shadow("b", &b, vec![owned_text("owned.json", "b kenari")]),
    ];
    assert_eq!(sb.run_ok(plan, None), 0);
    let seen = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(
        lines[..4],
        ["a-old", "a kenari", "b-old", "b kenari"],
        "{seen}"
    );
    // `sh -c script -- <a>`: `$1` is the argument after the script's name slot.
    assert!(lines[4].ends_with("/shadow-a"), "{seen}");
    assert!(
        lines[5].starts_with("root=") && lines[5].ends_with("/shadow-b"),
        "{seen}"
    );
    assert_ne!(lines[4], lines[5].trim_start_matches("root="));
    // Each session save went to its own real home, and nowhere else.
    assert_eq!(fs::read_to_string(a.join("auth.json")).unwrap(), "a-new\n");
    assert_eq!(fs::read_to_string(b.join("state.db")).unwrap(), "b-new\n");
    assert!(!a.join("state.db").exists() && !b.join("auth.json").exists());
    assert_eq!(fs::read_to_string(a.join("owned.json")).unwrap(), "a user");
    assert_eq!(fs::read_to_string(b.join("owned.json")).unwrap(), "b user");
    assert!(sb.leftovers().is_empty());
}

#[cfg(unix)]
#[test]
fn a_conflict_in_one_shadow_home_does_not_stop_the_other_being_written_back() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (a, b) = (sb.path("real-a"), sb.path("real-b"));
    for dir in [&a, &b] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("f"), "old").unwrap();
    }
    let script = format!(
        "echo s-a > \"$HA/t\"; mv \"$HA/t\" \"$HA/f\"; echo s-b > \"$HB/t\"; mv \"$HB/t\" \"$HB/f\"; echo other > {}/f",
        a.display()
    );
    let mut plan = sh(&script)
        .env("HA", EnvValue::ShadowPath(ShadowId("a")))
        .env("HB", EnvValue::ShadowPath(ShadowId("b")));
    plan.shadows = vec![shadow("a", &a, vec![]), shadow("b", &b, vec![])];
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(fs::read_to_string(b.join("f")).unwrap(), "s-b\n");
    assert_eq!(fs::read_to_string(a.join("f")).unwrap(), "other\n");
    assert_eq!(diag.matches("warning:").count(), 1, "{diag}");
    assert!(diag.contains("f.kenari-conflict"), "{diag}");
    assert!(sb.leftovers().is_empty());
}

#[cfg(unix)]
#[test]
fn a_failed_write_back_in_one_shadow_home_is_recovered_under_that_homes_own_name() {
    let _guard = serial();
    let sb = Sandbox::new();
    let good = sb.path("real-good");
    fs::create_dir(&good).unwrap();
    let mut plan = sh("echo g > \"$HG/auth.json\"; echo b > \"$HB/auth.json\"")
        .env("HG", EnvValue::ShadowPath(ShadowId("good")))
        .env("HB", EnvValue::ShadowPath(ShadowId("bad")));
    plan.shadows = vec![
        shadow("good", &good, vec![]),
        shadow("bad", &unwritable_home(&sb), vec![]),
    ];
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(fs::read_to_string(good.join("auth.json")).unwrap(), "g\n");
    let runs: Vec<_> = fs::read_dir(&sb.recovery).unwrap().collect();
    assert_eq!(runs.len(), 1);
    let run = runs[0].as_ref().unwrap().path();
    // The same file name in two homes never collides in recovery.
    assert_eq!(
        fs::read_to_string(run.join("bad").join("auth.json")).unwrap(),
        "b\n"
    );
    assert!(!run.join("good").exists(), "{diag}");
    assert!(sb.leftovers().is_empty());
}

#[cfg(unix)]
#[test]
fn when_one_shadow_homes_only_copy_cannot_be_kept_elsewhere_the_whole_run_dir_is_kept() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let blocker = sb.path("blocker2");
    fs::write(&blocker, "x").unwrap();
    sb.recovery = blocker.join("recovery");
    let good = sb.path("real-good");
    fs::create_dir(&good).unwrap();
    let mut plan = sh("echo g > \"$HG/a\"; echo only-copy > \"$HB/session.log\"")
        .env("HG", EnvValue::ShadowPath(ShadowId("good")))
        .env("HB", EnvValue::ShadowPath(ShadowId("bad")));
    plan.shadows = vec![
        shadow("good", &good, vec![]),
        shadow("bad", &unwritable_home(&sb), vec![]),
    ];
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    let left = sb.leftovers();
    let kept: Vec<_> = left.iter().filter(|n| n.starts_with("kept-")).collect();
    assert_eq!(kept.len(), 1, "{left:?}\n{diag}");
    assert_eq!(
        fs::read_to_string(sb.runtime.join(kept[0]).join("shadow-bad/session.log")).unwrap(),
        "only-copy\n"
    );
    assert_eq!(fs::read_to_string(good.join("a")).unwrap(), "g\n");
}

#[test]
fn shadow_ids_must_be_plain_unique_and_defined() {
    let sb = Sandbox::new();
    let real = sb.path("real");
    let cases: Vec<(Vec<ShadowSpec>, &str)> = vec![
        (
            vec![shadow("a", &real, vec![]), shadow("a", &real, vec![])],
            "shadow home `a` twice",
        ),
        (vec![shadow("", &real, vec![])], "not a plain id"),
        (vec![shadow("Up", &real, vec![])], "not a plain id"),
        (vec![shadow("a/b", &real, vec![])], "not a plain id"),
        (vec![shadow("..", &real, vec![])], "not a plain id"),
    ];
    for (shadows, expect) in cases {
        let mut plan = sh("exit 0");
        plan.shadows = shadows;
        let (result, _) = sb.run(plan, None);
        let err = result.unwrap_err().to_string();
        assert!(err.contains(expect), "{expect}: {err}");
    }
    assert!(sb.leftovers().is_empty());
}

#[cfg(unix)]
#[test]
fn a_shadow_that_fails_to_build_takes_the_earlier_ones_with_it() {
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("real");
    fs::create_dir(&real).unwrap();
    // The second home owns a file that must be parsed as JSON, and the user's is not.
    fs::write(real.join("c.json"), "{ not json").unwrap();
    let mut plan = sh("exit 0");
    plan.shadows = vec![
        shadow("a", &real, vec![]),
        shadow(
            "b",
            &real,
            vec![ShadowFile {
                rel: "c.json".into(),
                content: ShadowContent::Merge {
                    format: kenari_plan::Format::Json,
                    edits: vec![],
                },
            }],
        ),
    ];
    let (result, _) = sb.run(plan, None);
    assert!(result.is_err());
    assert!(sb.leftovers().is_empty());
}

// ---- notices ----

#[cfg(unix)]
#[test]
fn notices_are_printed_to_the_diagnostic_stream_before_the_harness_runs() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let plan = sh(&format!("touch {}", marker.display()))
        .notice(NoticeLevel::Info, "using the Kenari model glm-5-2")
        .notice(NoticeLevel::Warning, "opencode 2.0 is newer than tested");
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(
        diag,
        "note: using the Kenari model glm-5-2\nwarning: opencode 2.0 is newer than tested\n"
    );
}

// R52 / N2: a notice goes through the redaction boundary like every printed line.
#[cfg(unix)]
#[test]
fn a_key_shaped_value_in_a_notice_is_redacted_on_the_diagnostic_stream() {
    let _guard = serial();
    let sb = Sandbox::new();
    let plan = sh("exit 0").notice(
        NoticeLevel::Warning,
        "roles.subagents effort \"kn-testkey1234abcdWXYZ\" is ignored",
    );
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(
        diag, "warning: roles.subagents effort \"kn-****\" is ignored\n",
        "{diag}"
    );
}

// ---- refusals ----

#[test]
fn a_plan_that_uses_the_router_without_declaring_one_is_refused_before_anything_is_created() {
    let sb = Sandbox::new();
    let with_url = sh("exit 0").env("U", EnvValue::RouterUrl { suffix: "/v1" });
    let with_token = sh("exit 0").env("T", EnvValue::RouterToken);
    // Inside a composite value, in an argument or in the environment.
    let in_env = sh("exit 0").env(
        "H",
        EnvValue::Concat(vec![Part::Lit("a: ".into()), Part::RouterToken]),
    );
    let mut in_arg = sh("exit 0");
    in_arg.args.push(Arg::Concat(vec![
        Part::Lit("base_url=".into()),
        Part::RouterUrl { suffix: "" },
    ]));
    for plan in [with_url, with_token, in_env, in_arg] {
        let (result, diag) = sb.run(plan, Some("kn-x"));
        let err = result.unwrap_err().to_string();
        assert!(err.contains("does not declare a router"), "{err}");
        assert!(diag.is_empty());
    }
    assert!(!sb.runtime.exists());
}

// Codex's `-c model_catalog_json="<path>"` and Claude's `ANTHROPIC_CUSTOM_HEADERS` put a
// path or a token inside a larger string, so an argument or a variable can be several
// pieces. The path form is escaped for a TOML basic string: on Windows every
// backslash would otherwise be an escape sequence.
#[cfg(unix)]
#[test]
fn composite_values_join_their_pieces_and_escape_a_toml_path() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("c.out");
    let mut plan = sh(&format!(
        "printf '%s\\n' \"$1\" \"$2\" \"$V\" > {}",
        out.display()
    ))
    .arg("sh")
    .temp(TempId("cat"), "models.json", "{}", 0)
    .env(
        "V",
        EnvValue::Concat(vec![
            Part::Lit("a=".into()),
            Part::TempPath(TempId("cat")),
            Part::Lit(";".into()),
        ]),
    );
    plan.args.push(Arg::Concat(vec![
        Part::Lit("model_catalog_json=\"".into()),
        Part::TempPathToml(TempId("cat")),
        Part::Lit("\"".into()),
    ]));
    plan.args.push(Arg::Concat(vec![]));
    assert_eq!(sb.run_ok(plan, None), 0);
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let path = lines[0]
        .strip_prefix("model_catalog_json=\"")
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or_else(|| panic!("{}", lines[0]));
    assert!(path.ends_with("/models.json"), "{path}");
    assert_eq!(lines[1], "");
    assert_eq!(lines[2], format!("a={path};"));
}

#[test]
fn a_toml_path_escapes_backslashes_and_quotes() {
    let resolver = Resolver {
        router: None,
        temp_paths: &BTreeMap::from([("p", PathBuf::from("C:\\Users\\a \"b\"\\m.json"))]),
        shadows: BTreeMap::new(),
    };
    let toml = resolver.concat(&[Part::TempPathToml(TempId("p"))]).unwrap();
    assert_eq!(toml, "C:\\\\Users\\\\a \\\"b\\\"\\\\m.json");
    let plain = resolver.concat(&[Part::TempPath(TempId("p"))]).unwrap();
    assert_eq!(plain, "C:\\Users\\a \"b\"\\m.json");
    assert!(resolver
        .concat(&[Part::TempPath(TempId("missing"))])
        .is_err());
}

#[test]
fn a_plan_that_needs_the_key_without_one_asks_for_login() {
    let sb = Sandbox::new();
    let (result, _) = sb.run(sh("exit 0").env("K", EnvValue::Key), None);
    assert!(matches!(result.unwrap_err(), Error::LoginRequired));
    let (result, _) = sb.run(
        sh("exit 0").temp(TempId("c"), "c", "{{kenari:api-key}}", 1),
        None,
    );
    assert!(matches!(result.unwrap_err(), Error::LoginRequired));
    assert!(sb.leftovers().is_empty());
}

// ---- R73(b): the key is substituted only where the plan declared a slot ----

/// A plan whose temp file or replaced shadow file holds a different number of key
/// placeholders than it declared, with a marker the harness would create. The launch
/// must fail without creating the run directory and without starting anything.
#[cfg(unix)]
fn key_slot_mismatch(plan: LaunchPlan, marker: &Path, sb: &Sandbox, key: Option<&str>) -> String {
    let (result, _) = sb.run(plan, key);
    let err = result
        .expect_err("a key-slot mismatch must refuse the launch")
        .to_string();
    assert!(!marker.exists(), "the harness started");
    assert!(
        !sb.runtime.exists(),
        "the run directory was created: {:?}",
        sb.leftovers()
    );
    err
}

#[cfg(unix)]
#[test]
fn a_temp_file_with_more_placeholders_than_declared_is_refused_before_the_run_dir_exists() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    // The plan wrote one slot; text copied from a user's file brought a second.
    let plan = sh(&script).temp(
        TempId("cfg"),
        "settings.json",
        "{\"apiKey\":\"{{kenari:api-key}}\",\"name\":\"{{kenari:api-key}}\"}",
        1,
    );
    let err = key_slot_mismatch(plan, &marker, &sb, Some("kn-secret"));
    assert!(err.contains("settings.json"), "{err}");
    assert!(err.contains('1') && err.contains('2'), "{err}");
    assert!(!err.contains("kn-secret"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_temp_file_that_declares_no_slot_refuses_a_placeholder_that_arrived_anyway() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    let plan = sh(&script).temp(
        TempId("cfg"),
        "settings.json",
        "{\"name\":\"{{kenari:api-key}}\"}",
        0,
    );
    // With and without a key: the count is checked before the key is looked at.
    key_slot_mismatch(plan.clone(), &marker, &sb, Some("kn-secret"));
    key_slot_mismatch(plan, &marker, &sb, None);
}

#[cfg(unix)]
#[test]
fn a_temp_file_with_fewer_placeholders_than_declared_is_refused_too() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    let plan = sh(&script).temp(TempId("cfg"), "settings.json", "{}", 1);
    key_slot_mismatch(plan, &marker, &sb, Some("kn-secret"));
}

#[cfg(unix)]
#[test]
fn a_replaced_shadow_file_is_held_to_its_declared_slots_before_the_run_dir_exists() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let script = format!("touch {}", marker.display());
    let mut plan = sh(&script);
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![ShadowFile {
            rel: "a.json".into(),
            content: ShadowContent::Replace {
                contents: "{{kenari:api-key}} {{kenari:api-key}}".into(),
                key_slots: 1,
            },
        }],
    });
    let err = key_slot_mismatch(plan, &marker, &sb, Some("kn-secret"));
    assert!(err.contains("a.json"), "{err}");
}

#[cfg(unix)]
#[test]
fn declared_slots_are_filled_and_nothing_else() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("seen");
    let plan = sh(&format!("cat \"$CFG\" > {}", out.display()))
        .env("CFG", EnvValue::TempPath(TempId("cfg")))
        .temp(
            TempId("cfg"),
            "c",
            "a={{kenari:api-key}};b={{kenari:api-key}}",
            2,
        );
    assert_eq!(sb.run_ok(plan, Some("kn-secret")), 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), "a=kn-secret;b=kn-secret");
}

#[test]
fn a_plan_with_a_dangling_reference_or_bad_temp_name_is_rejected() {
    let sb = Sandbox::new();
    let cases: Vec<(LaunchPlan, &str)> = vec![
        (
            sh("x").env("T", EnvValue::TempPath(TempId("nope"))),
            "does not define it",
        ),
        (
            sh("x").env("H", EnvValue::ShadowPath(ShadowId("home"))),
            "does not define one",
        ),
        (
            sh("x").temp(TempId("a"), "../escape", "", 0),
            "not a plain file name",
        ),
        (
            sh("x").temp(TempId("a"), "dir/file", "", 0),
            "not a plain file name",
        ),
        (
            sh("x").temp(TempId("a"), "", "", 0),
            "not a plain file name",
        ),
        (
            sh("x").temp(TempId("a"), "shadow-home", "", 0),
            "not a plain file name",
        ),
        (
            sh("x").temp(TempId("a"), "shadow-", "", 0),
            "not a plain file name",
        ),
        (
            sh("x").env("H", EnvValue::ShadowPath(ShadowId("other"))),
            "does not define one",
        ),
        (
            {
                let mut plan = sh("x");
                plan.args
                    .push(Arg::Concat(vec![Part::ShadowPath(ShadowId("other"))]));
                plan
            },
            "does not define one",
        ),
        (
            sh("x")
                .temp(TempId("a"), "one", "", 0)
                .temp(TempId("a"), "two", "", 0),
            "twice",
        ),
        (
            sh("x")
                .temp(TempId("a"), "same", "", 0)
                .temp(TempId("b"), "same", "", 0),
            "twice",
        ),
    ];
    for (plan, expect) in cases {
        let (result, _) = sb.run(plan, Some("kn-x"));
        let err = result.unwrap_err().to_string();
        assert!(err.contains(expect), "{expect}: {err}");
    }
    assert!(sb.leftovers().is_empty());
}

// ---- program resolution ----

#[cfg(unix)]
#[test]
fn a_named_program_is_found_on_the_path_skipping_excluded_shims() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let mut sb = Sandbox::new();
    let shims = sb.path("shims");
    let bin = sb.path("bin");
    fs::create_dir(&shims).unwrap();
    fs::create_dir(&bin).unwrap();
    let out = sb.path("who");
    for (dir, who) in [(&shims, "shim"), (&bin, "real")] {
        let file = dir.join("tool");
        fs::write(
            &file,
            format!("#!/bin/sh\necho {who} > {}\n", out.display()),
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths([&shims, &bin]).unwrap();
    sb.env.insert("PATH".into(), path);
    sb.exclude = vec![shims.clone()];
    assert_eq!(sb.run_ok(LaunchPlan::new(Program::Name("tool")), None), 0);
    assert_eq!(fs::read_to_string(&out).unwrap(), "real\n");
}

#[test]
fn a_named_program_that_is_missing_says_where_it_looked() {
    let sb = Sandbox::new();
    let (result, _) = sb.run(LaunchPlan::new(Program::Name("no-such-harness-xyz")), None);
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("no-such-harness-xyz") && err.contains("not found on PATH"),
        "{err}"
    );
    assert!(sb.leftovers().is_empty());
}

// ---- sweeping ----

#[test]
fn run_dir_names_are_recognised_strictly() {
    assert_eq!(parse_run_dir_name("123-abcdef0123456789"), Some(123));
    assert_eq!(parse_run_dir_name("1-a"), Some(1));
    for bad in [
        "",
        "-abc",
        "123-",
        "123",
        "abc-def0",
        "123-xyz",
        "12 3-ab",
        "123-ab-cd",
        "router.sock",
        ".lock",
    ] {
        assert_eq!(parse_run_dir_name(bad), None, "{bad:?}");
    }
}

#[cfg(unix)]
#[test]
fn sweep_removes_dirs_of_dead_pids_and_nothing_else() {
    let root = tempfile::tempdir().unwrap();
    let dead = root.path().join("2147483000-aaaaaaaaaaaaaaaa");
    fs::create_dir(&dead).unwrap();
    fs::write(dead.join("settings.json"), "x").unwrap();
    let mine = root
        .path()
        .join(format!("{}-bbbbbbbbbbbbbbbb", std::process::id()));
    fs::create_dir(&mine).unwrap();
    // pid 1 is alive and not ours.
    let alive = root.path().join("1-cccccccccccccccc");
    fs::create_dir(&alive).unwrap();
    let stranger_dir = root.path().join("not-a-run-dir");
    fs::create_dir(&stranger_dir).unwrap();
    let stranger_file = root.path().join("2147483000-dddddddddddddddd");
    fs::write(&stranger_file, "a file, not a directory").unwrap();

    assert_eq!(sweep_stale(root.path()), vec![dead.clone()]);
    assert!(!dead.exists());
    for kept in [&mine, &alive, &stranger_dir, &stranger_file] {
        assert!(kept.exists(), "{}", kept.display());
    }
}

#[test]
fn sweep_of_a_missing_root_is_a_no_op() {
    assert!(sweep_stale(Path::new("/definitely/not/here")).is_empty());
}

// A held lock is what proves the launch is alive, even when the pid in the name
// is long gone or has been reused by something unrelated.
#[test]
fn sweep_keeps_a_dir_whose_lock_is_held_and_removes_it_once_released() {
    let root = tempfile::tempdir().unwrap();
    // Another process's run: a pid that is long gone, but its lock is held.
    let name = "2147483000-eeeeeeeeeeeeeeee";
    let run = RunDir::create_with_id(root.path(), name).unwrap();
    assert!(sweep_stale(root.path()).is_empty(), "locked, so alive");
    assert!(run.path().exists());
    let path = run.path().to_path_buf();
    drop(run);
    assert!(!path.exists(), "dropping removes the directory");
    assert!(
        fs::read_dir(root.path()).unwrap().next().is_none(),
        "and its lock file"
    );
}

#[test]
fn a_dead_runs_directory_and_lock_are_both_swept() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("2147483000-aaaaaaaaaaaaaaaa");
    fs::create_dir(&dir).unwrap();
    let lock = root.path().join("2147483000-aaaaaaaaaaaaaaaa.lock");
    fs::write(&lock, "").unwrap();
    assert_eq!(sweep_stale(root.path()), vec![dir.clone()]);
    assert!(!dir.exists() && !lock.exists());
}

// Astra exec 9: a run directory used to be visible before its lock was taken, so a
// sweep could find it free and delete it under a live launch. The lock is taken first
// now. A launch that creates run directories while another thread sweeps hard must
// never have one deleted under it.
#[test]
fn a_sweep_never_deletes_a_run_directory_that_is_being_created() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let root = tempfile::tempdir().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sweeper = {
        let (root, stop) = (root.path().to_path_buf(), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                sweep_stale(&root);
            }
        })
    };
    for i in 0..300 {
        // A pid that is long dead, so only the lock says the run is alive.
        let run = RunDir::create_with_id(root.path(), &format!("2147483000-{i:016x}")).unwrap();
        let marker = run.path().join("state");
        fs::write(&marker, "live").unwrap();
        assert!(marker.exists(), "run {i} was swept while it was alive");
        drop(run);
    }
    stop.store(true, Ordering::SeqCst);
    sweeper.join().unwrap();
}

// A lock file with no directory is a launch that died between the two, or a sweep that
// could not remove it. Young ones may belong to a launch about to make its directory.
#[test]
fn a_lock_file_without_a_directory_is_only_swept_when_it_is_old() {
    let root = tempfile::tempdir().unwrap();
    let lock = root.path().join("2147483000-bbbbbbbbbbbbbbbb.lock");
    fs::write(&lock, "").unwrap();
    sweep_stale(root.path());
    assert!(
        lock.exists(),
        "fresh: its launch may be about to make the directory"
    );
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::OpenOptions::new()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(old)
        .unwrap();
    sweep_stale(root.path());
    assert!(!lock.exists(), "old and unlocked: gone");
}

#[cfg(unix)]
#[test]
fn launching_sweeps_the_dead_runs_of_earlier_crashes() {
    let _guard = serial();
    let sb = Sandbox::new();
    let dead = sb.runtime.join("2147483000-ffffffffffffffff");
    fs::create_dir_all(&dead).unwrap();
    fs::write(dead.join("settings.json"), "left by a crash").unwrap();
    assert_eq!(sb.run_ok(sh("exit 0"), None), 0);
    assert!(!dead.exists());
}

#[cfg(unix)]
#[test]
fn two_concurrent_launches_do_not_share_or_sweep_each_other() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (ready, out) = (sb.path("ready"), sb.path("who"));
    let first = sh(&format!(
        "touch {ready}; i=0; while [ ! -e {out} ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; [ -e {out} ]",
        ready = ready.display(),
        out = out.display()
    ));
    let runtime = sb.runtime.clone();
    let env = sb.env.clone();
    let recovery = sb.recovery.clone();
    let locks = sb.locks.clone();
    let state = sb.state.clone();
    let handle = std::thread::spawn(move || {
        let host = Host {
            env: &env,
            os: host_os(),
            runtime: &runtime,
            recovery: &recovery,
            locks: &locks,
            state: &state,
            router: RouterInputs::default(),
            exclude: &[],
            strict_key_env: true,
        };
        launch_with(&first, None, &host, &mut io::sink())
    });
    wait_for(&ready);
    // The second launch sweeps while the first is mid-flight and must leave it alone.
    let live_before = sb.leftovers();
    assert_eq!(
        live_before.len(),
        2,
        "the run directory and its lock: {live_before:?}"
    );
    assert_eq!(sb.run_ok(sh(&format!("touch {}", out.display())), None), 0);
    assert_eq!(handle.join().unwrap().unwrap(), 0);
    assert!(sb.leftovers().is_empty());
}

// ---- helpers ----

#[test]
fn substitute_key_only_needs_a_key_when_the_placeholder_is_present() {
    assert_eq!(substitute_key("plain", None).unwrap(), "plain");
    assert_eq!(
        substitute_key("a {{kenari:api-key}} b {{kenari:api-key}}", Some("kn-1")).unwrap(),
        "a kn-1 b kn-1"
    );
    assert!(matches!(
        substitute_key("{{kenari:api-key}}", None),
        Err(Error::LoginRequired)
    ));
}

#[test]
fn random_hex_has_the_requested_length_and_is_not_constant() {
    assert_eq!(random_hex(24).unwrap().len(), 48);
    assert_ne!(random_hex(16).unwrap(), random_hex(16).unwrap());
}

// The public entry point reads the real environment and Paths.
#[cfg(unix)]
#[test]
fn launch_runs_under_paths_runtime_with_the_process_environment() {
    let _guard = serial();
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        config: dir.path().join("config"),
        state: dir.path().join("state"),
        cache: dir.path().join("cache"),
        runtime: dir.path().join("run"),
        legacy_home: dir.path().join(".kenari"),
    };
    let out = dir.path().join("out");
    let plan = sh(&format!(
        "echo \"$(dirname \"$F\")\" > {}; exit 4",
        out.display()
    ))
    .env("F", EnvValue::TempPath(TempId("f")))
    .temp(TempId("f"), "f", "", 0);
    assert_eq!(
        launch(&plan, None, &paths, &RouterInputs::default()).unwrap(),
        4
    );
    let used = fs::read_to_string(&out).unwrap();
    assert!(Path::new(used.trim()).starts_with(&paths.runtime), "{used}");
    assert_eq!(fs::read_dir(&paths.runtime).unwrap().count(), 0);
}

// ---- R10: a failed write-back never costs the user their data ----

/// A real home that cannot be written: it lives below a regular file, so creating it
/// fails for root as for anyone.
#[cfg(unix)]
fn unwritable_home(sb: &Sandbox) -> PathBuf {
    let blocker = sb.path("blocker");
    fs::write(&blocker, "a file where a directory is needed").unwrap();
    blocker.join("home")
}

#[cfg(unix)]
#[test]
fn a_native_lock_the_plan_declares_is_taken_around_the_write_back() {
    use kenari_plan::{Edit, Format, LockConvention, ShadowContent};
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("agent");
    fs::create_dir(&real).unwrap();
    fs::write(
        real.join("auth.json"),
        r#"{"native": "n", "kenari": "old"}"#,
    )
    .unwrap();
    let mut plan = sh("echo '{\"native\": \"n\", \"login\": \"token\"}' > \"$H/auth.json.tmp\" && mv \"$H/auth.json.tmp\" \"$H/auth.json\"")
        .env("H", EnvValue::ShadowPath(ShadowId("home")))
        .native_lock(
            ShadowId("home"),
            "auth.json",
            LockConvention::ProperLockfile {
                stale_ms: 30_000,
                wait_ms: 100,
            },
        );
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: real.clone(),
        files: vec![ShadowFile {
            rel: "auth.json".into(),
            content: ShadowContent::Merge {
                format: Format::Json,
                edits: vec![Edit::Remove {
                    pointer: "/kenari".into(),
                }],
            },
        }],
    });
    // Another process holds the harness's own lock: the session's login is not written
    // over its file, it is kept in recovery, and the user is told.
    let held = real.join("auth.json.lock");
    fs::create_dir(&held).unwrap();
    let (result, diag) = sb.run(plan.clone(), None);
    assert_eq!(result.unwrap(), 0);
    assert!(diag.contains("locked by another process"), "{diag}");
    assert_eq!(
        fs::read_to_string(real.join("auth.json")).unwrap(),
        r#"{"native": "n", "kenari": "old"}"#
    );
    let kept: Vec<_> = fs::read_dir(&sb.recovery).unwrap().collect();
    assert_eq!(kept.len(), 1, "{diag}");
    // With the lock free the same launch merges the login in and leaves nothing behind.
    fs::remove_dir(&held).unwrap();
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0, "{diag}");
    let real_now: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(real.join("auth.json")).unwrap()).unwrap();
    assert_eq!(real_now["login"], "token");
    assert_eq!(real_now["kenari"], "old");
    assert!(!held.exists());
}

#[cfg(unix)]
#[test]
fn a_failed_write_back_keeps_the_sessions_file_in_the_recovery_directory() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    let mut plan = sh("echo refreshed-login > \"$H/auth.json\"")
        .env("H", EnvValue::ShadowPath(ShadowId("home")));
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: unwritable_home(&sb),
        files: vec![],
    });
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    assert!(
        diag.contains("could not save the session's changes"),
        "{diag}"
    );
    // One run directory under recovery, holding the file the session made.
    let runs: Vec<_> = fs::read_dir(&sb.recovery).unwrap().collect();
    assert_eq!(runs.len(), 1);
    let kept = runs[0]
        .as_ref()
        .unwrap()
        .path()
        .join("home")
        .join("auth.json");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "refreshed-login\n");
    assert!(
        diag.contains(&kept.display().to_string()),
        "the warning says where: {diag}"
    );
    assert_eq!(
        fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
        0o600,
        "it may hold a login"
    );
    assert_eq!(
        fs::metadata(kept.parent().unwrap().parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(
        sb.leftovers().is_empty(),
        "the temporary home itself is gone"
    );
    // And a later launch, which sweeps, leaves it alone.
    sb.run_ok(sh("exit 0"), None);
    assert!(kept.exists(), "recovery data is never swept");
}

#[cfg(unix)]
#[test]
fn when_even_the_recovery_copy_fails_the_temporary_home_is_kept() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    // Recovery below a file: not writable either.
    let blocker = sb.path("blocker2");
    fs::write(&blocker, "x").unwrap();
    sb.recovery = blocker.join("recovery");
    let mut plan =
        sh("echo only-copy > \"$H/session.log\"").env("H", EnvValue::ShadowPath(ShadowId("home")));
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: unwritable_home(&sb),
        files: vec![],
    });
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    let left = sb.leftovers();
    let kept: Vec<_> = left.iter().filter(|n| n.starts_with("kept-")).collect();
    assert_eq!(kept.len(), 1, "{left:?}");
    let home = sb.runtime.join(kept[0]).join("shadow-home");
    assert_eq!(
        fs::read_to_string(home.join("session.log")).unwrap(),
        "only-copy\n"
    );
    assert!(
        diag.contains("kept at") && diag.contains(kept[0].as_str()),
        "{diag}"
    );
    assert!(
        !left.iter().any(|n| n.ends_with(".lock")),
        "no lock is left behind: {left:?}"
    );
    // The sweep never touches a kept directory.
    sweep_stale(&sb.runtime);
    assert!(sb.runtime.join(kept[0]).exists());
}

// R24 (A10): when write-back fails, the recovery copy fails, and the rename that would
// keep the home fails too, the directory is never deleted: it stays where it is and
// its path is printed. The shell makes `kept-<name>` a non-empty directory first, so the
// rename cannot succeed even for root.
#[cfg(unix)]
#[test]
fn when_keeping_the_home_fails_too_it_stays_in_place_and_its_path_is_printed() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let blocker = sb.path("blocker3");
    fs::write(&blocker, "x").unwrap();
    sb.recovery = blocker.join("recovery");
    let mut plan = sh(
        "d=$(dirname \"$H\"); mkdir -p \"$(dirname \"$d\")/kept-$(basename \"$d\")/x\"; echo only-copy > \"$H/session.log\"",
    )
    .env("H", EnvValue::ShadowPath(ShadowId("home")));
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: unwritable_home(&sb),
        files: vec![],
    });
    let (result, diag) = sb.run(plan, None);
    assert_eq!(result.unwrap(), 0);
    let left = sb.leftovers();
    let runs: Vec<&String> = left
        .iter()
        .filter(|n| parse_run_dir_name(n).is_some())
        .collect();
    assert_eq!(
        runs.len(),
        1,
        "the run directory was deleted: {left:?}\n{diag}"
    );
    let home = sb.runtime.join(runs[0]).join("shadow-home");
    assert_eq!(
        fs::read_to_string(home.join("session.log")).unwrap(),
        "only-copy\n",
        "the only copy of the session's file survives"
    );
    assert!(
        diag.contains(&sb.runtime.join(runs[0]).display().to_string()),
        "the path is printed: {diag}"
    );
    // And the sweep leaves it alone, though nothing holds its lock any more.
    sweep_stale(&sb.runtime);
    assert!(
        home.join("session.log").exists(),
        "a later sweep deleted it"
    );
}

// ---- A10 and G1: keeping a run directory is durable and never writes through a link ----

/// A run directory that "another process" owns: a name with a pid that is long gone, so
/// only the lock, a marker or the name decide whether a sweep may delete it.
#[cfg(unix)]
fn orphaned_run(root: &Path, hex: &str) -> RunDir {
    let run = RunDir::create_with_id(root, &format!("2147483000-{hex}")).unwrap();
    fs::write(run.path().join("session.log"), "only copy\n").unwrap();
    run
}

/// Make the rename that `keep` tries fail: a non-empty directory is in the way, which
/// fails for root too.
#[cfg(unix)]
fn block_the_rename(run: &RunDir) {
    let mut name = std::ffi::OsString::from("kept-");
    name.push(run.path().file_name().unwrap());
    fs::create_dir_all(run.path().with_file_name(name).join("x")).unwrap();
}

// A10: with no space for the marker and a rename that cannot happen, nothing in the
// directory says "keep me", and its lock goes with the launch. The sweep of the next
// launch used to see a directory with no lock and no marker and delete the only copy of
// the session. A rename needs no new inode, so the lock file itself becomes the mark.
#[cfg(unix)]
#[test]
fn a_kept_run_directory_stays_protected_when_the_marker_and_the_rename_both_fail() {
    use super::rundir::fault;
    let root = tempfile::tempdir().unwrap();
    // The first run: no room for the marker file. The second: the lock file cannot be
    // renamed but the marker file can be made.
    for (hex, failing) in [
        ("1111111111111111", fault::MARKER_FILE),
        ("1111111111111112", fault::LOCK_RENAME),
    ] {
        let run = orphaned_run(root.path(), hex);
        block_the_rename(&run);
        fault::fail(failing);
        let result = run.keep();
        fault::fail(0);
        let failed = result.unwrap_err();
        assert!(failed.marked, "one of the two marks must have worked");
        assert!(failed.path.join("session.log").exists());

        // The launch is gone: nothing holds a lock. A later launch sweeps.
        assert!(sweep_stale(root.path()).is_empty());
        assert_eq!(
            fs::read_to_string(failed.path.join("session.log")).unwrap(),
            "only copy\n",
            "the only copy of the session was swept ({hex})"
        );
    }
}

// A10: when nothing at all can be written the directory is still not deleted by the
// launch, and the error says that a later sweep may take it, so the path is worth copying.
#[cfg(unix)]
#[test]
fn a_directory_that_could_not_be_marked_at_all_says_so() {
    use super::rundir::fault;
    let root = tempfile::tempdir().unwrap();
    let run = orphaned_run(root.path(), "5555555555555555");
    block_the_rename(&run);
    fault::fail(fault::MARKER_FILE | fault::LOCK_RENAME);
    let result = run.keep();
    fault::fail(0);
    let failed = result.unwrap_err();
    assert!(!failed.marked);
    assert!(
        failed.path.join("session.log").exists(),
        "not deleted by the launch"
    );
}

// A10, the race: a sweep that looked for the marker before it held the lock decided on a
// stale answer. The launch finished keeping the directory in between. The marker is
// looked for again once the lock is held.
#[cfg(unix)]
#[test]
fn a_sweep_that_saw_no_marker_looks_again_once_it_holds_the_lock() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("2147483000-2222222222222222");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("session.log"), "only copy\n").unwrap();
    fs::write(root.path().join("2147483000-2222222222222222.lock"), "").unwrap();

    let swept = super::rundir::sweep_dir_with(&dir, 2147483000, &|| {
        // The launch gets its marker down between the sweep's check and its lock.
        fs::write(dir.join(super::rundir::KEEP_MARKER), "kept\n").unwrap();
    });
    assert!(!swept);
    assert!(dir.join("session.log").exists(), "swept a kept directory");
}

// G1: a marker path that is a symlink to someone's file must not be written through.
#[cfg(unix)]
#[test]
fn keeping_a_directory_never_writes_through_a_symlink_at_the_marker_path() {
    let root = tempfile::tempdir().unwrap();
    let victim = root.path().join("unrelated.conf");
    fs::write(&victim, "precious settings\n").unwrap();

    let run = orphaned_run(root.path(), "3333333333333333");
    std::os::unix::fs::symlink(&victim, run.path().join(super::rundir::KEEP_MARKER)).unwrap();
    let kept = run.keep().unwrap();
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        "precious settings\n",
        "the marker write truncated the file the link points to"
    );
    assert!(kept.join("session.log").exists());

    // The same when the rename fails and the link is all there is: it counts as a
    // marker (it names the directory as one to keep), and a dangling one too.
    let run = orphaned_run(root.path(), "4444444444444444");
    block_the_rename(&run);
    std::os::unix::fs::symlink(
        root.path().join("not-there"),
        run.path().join(super::rundir::KEEP_MARKER),
    )
    .unwrap();
    let failed = run.keep().unwrap_err();
    assert!(
        !root.path().join("not-there").exists(),
        "created through the link"
    );
    assert!(sweep_stale(root.path()).is_empty());
    assert!(failed.path.join("session.log").exists());
}

#[cfg(unix)]
#[test]
fn a_session_that_writes_back_cleanly_leaves_no_recovery_directory() {
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("real-home");
    fs::create_dir(&real).unwrap();
    let mut plan =
        sh("echo fine > \"$H/new.json\"").env("H", EnvValue::ShadowPath(ShadowId("home")));
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: real.clone(),
        files: vec![],
    });
    sb.run_ok(plan, None);
    assert_eq!(fs::read_to_string(real.join("new.json")).unwrap(), "fine\n");
    assert!(!sb.recovery.exists());
}

// ---- environment and errors ----

// Astra exec 18: a value that is not UTF-8 is legal on Unix and has to reach the harness.
#[cfg(unix)]
#[test]
fn an_inherited_value_that_is_not_utf8_reaches_the_harness_unchanged() {
    use std::os::unix::ffi::OsStringExt;
    let _guard = serial();
    let mut sb = Sandbox::new();
    let odd = vec![b'/', b't', 0xff, 0xfe, b'/', b'x'];
    sb.env
        .insert("ODD_PATH".into(), OsString::from_vec(odd.clone()));
    let out = sb.path("odd.out");
    let plan = sh(&format!("printf '%s' \"$ODD_PATH\" > {}", out.display()));
    assert_eq!(sb.run_ok(plan, None), 0);
    assert_eq!(fs::read(&out).unwrap(), odd);
}

#[cfg(unix)]
#[test]
fn a_harness_that_is_not_executable_says_how_to_fix_it() {
    let _guard = serial();
    let sb = Sandbox::new();
    let file = sb.path("harness");
    fs::write(&file, "#!/bin/sh\n").unwrap();
    let (result, _) = sb.run(LaunchPlan::new(Program::Path(file.clone())), None);
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("chmod +x") && err.contains("kenari doctor"),
        "{err}"
    );
    assert!(sb.leftovers().is_empty());
}

// ---- Fable exec 6: a terminal's Ctrl-C reaches the harness once ----

/// What a harness that counts its SIGINTs reports.
#[cfg(unix)]
fn counting_harness(count_file: &Path, ready: &Path) -> String {
    format!(
        "trap 'echo INT >> {count}' INT; touch {ready}; i=0; while [ $i -lt 60 ]; do sleep 0.05; i=$((i+1)); done; exit 0",
        count = count_file.display(),
        ready = ready.display()
    )
}

// The child body for the test below. It only runs inside the pseudo-terminal that the
// parent test starts it in, where the line discipline turns a typed Ctrl-C into a real
// terminal-generated SIGINT for the whole foreground group.
#[cfg(unix)]
#[test]
fn pty_child_launch_and_count_sigints() {
    let Some(dir) = std::env::var_os("KENARI_PTY_CHILD") else {
        return; // not the child: nothing to do
    };
    let dir = PathBuf::from(dir);
    let sb = Sandbox::new();
    let plan = sh(&counting_harness(&dir.join("count"), &dir.join("ready")));
    let code = sb.run_ok(plan, None);
    fs::write(dir.join("exit"), code.to_string()).unwrap();
}

#[cfg(unix)]
#[test]
fn a_ctrl_c_typed_at_the_terminal_reaches_the_harness_once_not_twice() {
    use std::io::Write as _;
    use std::process::Stdio;
    let _guard = serial();
    // `script` gives the command a pseudo-terminal as its controlling terminal, and
    // forwards what we write to it, so a Ctrl-C byte becomes a real SIGINT from the
    // kernel to the foreground group.
    let has_script = std::process::Command::new("script")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_script {
        eprintln!("skipped: `script` (util-linux) is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let command = format!(
        "{} --exact launch::tests::pty_child_launch_and_count_sigints --nocapture --test-threads=1",
        exe.display()
    );
    let mut child = std::process::Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .env("KENARI_PTY_CHILD", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&dir.path().join("ready"));
    child.stdin.as_mut().unwrap().write_all(&[0x03]).unwrap();
    child.stdin.as_mut().unwrap().flush().unwrap();
    wait_for(&dir.path().join("exit"));
    drop(child.stdin.take());
    let _ = child.wait();
    let counted = fs::read_to_string(dir.path().join("count")).unwrap_or_default();
    assert_eq!(
        counted.lines().count(),
        1,
        "the harness saw {} SIGINTs: {counted:?}",
        counted.lines().count()
    );
}

// A `kill -INT` from another process is not delivered by the terminal, so it is
// forwarded: this is the existing termination test, repeated for the count.
#[cfg(unix)]
#[test]
fn an_interrupt_sent_by_another_process_is_forwarded_once() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (ready, count) = (sb.path("ready"), sb.path("count"));
    let plan = sh(&counting_harness(&count, &ready));
    let sender = std::thread::spawn({
        let ready = ready.clone();
        move || {
            wait_for(&ready);
            send_to_self(rustix::process::Signal::INT);
        }
    });
    assert_eq!(sb.run_ok(plan, None), 0);
    sender.join().unwrap();
    assert_eq!(fs::read_to_string(&count).unwrap().lines().count(), 1);
}
