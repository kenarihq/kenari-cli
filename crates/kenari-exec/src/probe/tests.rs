use super::*;
use kenari_plan::SMALL_OUTPUT;

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

fn strings(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

// npm installs `tool`, `tool.cmd` and `tool.ps1` side by side. Windows can only
// run the ones with an extension it knows, so picking the bare name is what
// produced "not found" for a file that exists. Platform is injected so the
// Windows behaviour is covered from any machine.
#[test]
fn binary_candidates_asks_for_the_windows_extensions_and_leaves_posix_alone() {
    assert_eq!(
        binary_candidates("claude", &env(&[]), Os::Linux),
        ["claude"]
    );
    assert_eq!(
        binary_candidates("claude", &env(&[]), Os::MacOs),
        ["claude"]
    );
    // PATHEXT order is preserved, and each extension is offered in both cases
    // because PATHEXT is uppercase while npm writes the shim in lowercase.
    assert_eq!(
        binary_candidates("claude", &env(&[("PATHEXT", ".EXE;.CMD")]), Os::Windows),
        [
            "claude.EXE",
            "claude.exe",
            "claude.CMD",
            "claude.cmd",
            "claude"
        ]
    );
    let order = binary_candidates("claude", &env(&[]), Os::Windows);
    // An executable beats a script, and the bare name is the last resort rather
    // than the first pick: an extensionless real executable still runs on
    // Windows, a shebang script does not.
    let pos = |n: &str| order.iter().position(|c| c == n).unwrap();
    assert!(pos("claude.exe") < pos("claude.cmd"));
    assert_eq!(order.last().unwrap(), "claude");
    let unique: std::collections::BTreeSet<_> = order.iter().collect();
    assert_eq!(unique.len(), order.len(), "no duplicate candidates");
    // A lowercase PATHEXT entry must not produce the same name twice.
    assert_eq!(
        binary_candidates("claude", &env(&[("PATHEXT", ".cmd")]), Os::Windows),
        ["claude.cmd", "claude"]
    );
    // A name that already carries an extension is taken as given.
    assert_eq!(
        binary_candidates("claude.cmd", &env(&[]), Os::Windows),
        ["claude.cmd"]
    );
}

// Windows spells the variable `Path`; an exact PATHEXT of the wrong case must
// still be honoured there, and only there.
#[test]
fn env_lookup_is_case_insensitive_only_on_windows() {
    let e = env(&[("pathext", ".EXE")]);
    assert_eq!(
        binary_candidates("t", &e, Os::Windows),
        ["t.EXE", "t.exe", "t"]
    );
    assert_eq!(env_get(&e, "PATHEXT", Os::Linux), None);
    assert_eq!(
        env_get(&env(&[("PATH", "")]), "PATH", Os::Linux),
        None,
        "empty counts as unset"
    );
}

#[cfg(unix)]
fn write_exec(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A program called `tool` in `dir` that prints a line: the shell script `sh` on Unix, the
/// batch file `cmd` (named `tool.cmd`) on Windows. Returns the path to hand to the probe.
fn write_tool(dir: &Path, sh: &str, cmd: &str) -> PathBuf {
    #[cfg(unix)]
    {
        let _ = cmd;
        let tool = dir.join("tool");
        write_exec(&tool, sh);
        tool
    }
    #[cfg(not(unix))]
    {
        let _ = sh;
        let tool = dir.join("tool.cmd");
        std::fs::write(&tool, cmd).unwrap();
        tool
    }
}

/// The system the probe in these tests describes: the one they run on.
fn this_os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else {
        Os::Linux
    }
}

/// Output with Windows line ends read as the line ends Unix writes.
fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// `probe.output(tool, args, limit)` for a tool [`write_exec`] has just written: tried
/// again while it "cannot start", up to about two seconds. `None` also means a program
/// that is not there at all, so this is only for tools that are.
fn output_of(
    probe: &RealProbe,
    tool: &Path,
    args: &[&str],
    limit: usize,
) -> Option<kenari_plan::ProbeOutput> {
    for _ in 0..100 {
        if let Some(out) = probe.output(tool, args, limit) {
            return Some(out);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

// R70: the flake. A script written a moment ago can fail to start with ETXTBSY ("text file
// busy") when another test thread forks in the instant its write descriptor is open: the
// child holds a copy until it execs. Writing and closing first does not close that window,
// so the exec is retried. Held open here on purpose, so the race is deterministic.
//
// Linux only: ETXTBSY is a Linux refusal. macOS starts a script that is open for writing
// without complaint, so there is no failed first attempt to retry there, and Windows has no
// scripts started this way. The other tests in this file cover a tool that runs at once.
#[cfg(target_os = "linux")]
#[test]
fn a_script_that_is_busy_for_writing_is_retried_until_it_can_run() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    write_exec(&tool, "#!/bin/sh\necho ran\n");
    let probe = probe_with_path(dir.path());
    let held = std::fs::OpenOptions::new().write(true).open(&tool).unwrap();
    // The premise: while somebody holds it open for writing, one attempt cannot start it.
    assert_eq!(probe.output(&tool, &[], SMALL_OUTPUT), None);
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(held);
    });
    let out = output_of(&probe, &tool, &[], SMALL_OUTPUT).expect("started once it was free");
    assert_eq!(out.text, "ran\n");
    release.join().unwrap();
}

#[cfg(unix)]
#[test]
fn resolve_binary_prefers_the_runnable_windows_shim_over_the_bare_one() {
    let dir = tempfile::tempdir().unwrap();
    write_exec(&dir.path().join("tool"), "#!/usr/bin/env node\n");
    write_exec(&dir.path().join("tool.cmd"), "@echo off\r\n");
    let e = env(&[
        ("PATH", dir.path().to_str().unwrap()),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD"),
    ]);
    // Windows filesystems are case insensitive, so the name comes back in
    // whatever case PATHEXT asked for. Compare lowercased.
    let found = resolve_binary("tool", &e, Os::Windows, &[]).unwrap();
    assert_eq!(
        found.file_name().unwrap().to_str().unwrap().to_lowercase(),
        "tool.cmd"
    );
    // Same directory, POSIX: the bare shim is the runnable one.
    let found = resolve_binary("tool", &e, Os::Linux, &[]).unwrap();
    assert_eq!(found.file_name().unwrap(), "tool");
}

// A bare name is still resolvable on Windows when nothing better exists, because
// an extensionless file can be a real executable image. Only the preference
// changed.
#[cfg(unix)]
#[test]
fn resolve_binary_on_windows_still_accepts_a_bare_name_when_it_is_the_only_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("tool");
    write_exec(&bare, "binary\n");
    let e = env(&[("PATH", dir.path().to_str().unwrap())]);
    assert_eq!(
        resolve_binary("tool", &e, Os::Windows, &[]).unwrap(),
        dunce::canonicalize(&bare).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn resolve_binary_skips_excluded_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("tool");
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &first).unwrap();
    let e = env(&[("PATH", dir.path().to_str().unwrap())]);
    let err = resolve_binary("tool", &e, Os::Linux, std::slice::from_ref(&first)).unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");
    assert_eq!(
        resolve_binary("tool", &e, Os::Linux, &[]).unwrap(),
        dunce::canonicalize(&first).unwrap()
    );
}

// The shim directory is excluded as a whole: a shim may be a script or a copy
// whose real path is not kenari's executable.
#[cfg(unix)]
#[test]
fn resolve_binary_skips_everything_in_an_excluded_directory_and_continues_down_path() {
    let shims = tempfile::tempdir().unwrap();
    let real = tempfile::tempdir().unwrap();
    write_exec(&shims.path().join("tool"), "#!/bin/sh\n");
    write_exec(&real.path().join("tool"), "#!/bin/sh\n");
    let path = std::env::join_paths([shims.path(), real.path()]).unwrap();
    let e = env(&[("PATH", path.to_str().unwrap())]);
    let found = resolve_binary("tool", &e, Os::Linux, &[shims.path().to_path_buf()]).unwrap();
    assert_eq!(
        found,
        dunce::canonicalize(real.path().join("tool")).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn resolve_binary_ignores_files_that_are_not_executable_and_directories() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    std::fs::write(&plain, "x").unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let e = env(&[("PATH", dir.path().to_str().unwrap())]);
    assert!(resolve_binary("plain", &e, Os::Linux, &[]).is_err());
    assert!(resolve_binary("sub", &e, Os::Linux, &[]).is_err());
}

#[test]
fn resolve_binary_names_what_it_searched_and_what_to_run() {
    let e = env(&[("PATH", "/nonexistent-a:/nonexistent-b")]);
    let msg = resolve_binary("nope", &e, Os::Linux, &[])
        .unwrap_err()
        .to_string()
        .replace('\\', "/");
    assert!(
        msg.contains("/nonexistent-a/nope") && msg.contains("/nonexistent-b/nope"),
        "{msg}"
    );
    assert!(msg.contains("kenari doctor"), "{msg}");
    let msg = resolve_binary("nope", &env(&[]), Os::Linux, &[])
        .unwrap_err()
        .to_string();
    assert!(msg.contains("empty PATH"), "{msg}");
    assert!(resolve_binary("", &env(&[]), Os::Linux, &[]).is_err());
}

#[cfg(unix)]
#[test]
fn resolve_binary_with_a_separator_checks_that_path_exists() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("x");
    std::fs::write(&file, "").unwrap();
    assert_eq!(
        resolve_binary(file.to_str().unwrap(), &env(&[]), Os::Linux, &[]).unwrap(),
        file
    );
    assert!(resolve_binary("/definitely/not/here", &env(&[]), Os::Linux, &[]).is_err());
}

#[cfg(unix)]
fn probe_with_path(dir: &Path) -> RealProbe {
    let mut e = strings(&[("PATH", dir.to_str().unwrap()), ("KENARI_TEST_VAR", "yes")]);
    e.insert("HOME".into(), "/home/test".into());
    RealProbe::new("/home/test".into(), e, Os::Linux)
}

#[cfg(unix)]
#[test]
fn probe_output_returns_stdout_then_stderr_whatever_the_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    write_exec(&tool, "#!/bin/sh\necho out-$1\necho err >&2\nexit 3\n");
    let probe = probe_with_path(dir.path());
    assert_eq!(
        output_of(&probe, &tool, &["--version"], SMALL_OUTPUT)
            .map(|o| o.text)
            .as_deref(),
        Some("out---version\nerr\n")
    );
}

#[cfg(unix)]
#[test]
fn probe_output_has_no_stdin_and_only_the_snapshot_environment() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    // `cat` would block forever on an inherited terminal; /dev/null ends it.
    write_exec(
        &tool,
        "#!/bin/sh\nread line; echo \"stdin=[$line]\"; echo \"var=$KENARI_TEST_VAR home=$HOME\"\n",
    );
    let probe = probe_with_path(dir.path());
    let out = output_of(&probe, &tool, &[], SMALL_OUTPUT).unwrap().text;
    // HOME is whatever the snapshot says, not the test runner's.
    assert_eq!(out, "stdin=[]\nvar=yes home=/home/test\n");
}

#[cfg(unix)]
#[test]
fn probe_output_is_none_when_the_program_cannot_start() {
    let probe = RealProbe::new("/".into(), BTreeMap::new(), Os::Linux);
    assert_eq!(
        probe.output(Path::new("/definitely/not/here"), &[], SMALL_OUTPUT),
        None
    );
}

// A hung `--version` must not hang `kenari doctor`.
#[cfg(unix)]
#[test]
fn probe_output_gives_up_after_five_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    write_exec(&tool, "#!/bin/sh\nexec /bin/sleep 30\n");
    let probe = probe_with_path(dir.path());
    // A start that failed at once (the busy script of R70) is not the give-up: try again.
    let mut took = Duration::ZERO;
    for _ in 0..100 {
        let started = Instant::now();
        assert_eq!(probe.output(&tool, &[], SMALL_OUTPUT), None);
        took = started.elapsed();
        if took >= Duration::from_secs(1) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        took >= Duration::from_secs(5) && took < Duration::from_secs(10),
        "{took:?}"
    );
}

#[test]
fn probe_reads_small_files_only_and_reports_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("small.toml");
    std::fs::write(&small, "a = 1\n").unwrap();
    let big = dir.path().join("big.log");
    std::fs::write(&big, vec![b'x'; (READ_LIMIT + 1) as usize]).unwrap();
    let bin = dir.path().join("bin.dat");
    std::fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
    let probe = RealProbe::new(
        "/h".into(),
        strings(&[("A", "1"), ("EMPTY", "")]),
        Os::MacOs,
    );
    assert_eq!(probe.read_to_string(&small).as_deref(), Some("a = 1\n"));
    assert_eq!(probe.read_to_string(&big), None);
    assert_eq!(probe.read_to_string(&bin), None, "not text");
    assert_eq!(probe.read_to_string(&dir.path().join("missing")), None);
    assert!(probe.exists(&small) && !probe.exists(&dir.path().join("missing")));
    assert_eq!(probe.home(), Path::new("/h"));
    assert_eq!(probe.env("A").as_deref(), Some("1"));
    assert_eq!(probe.env("EMPTY"), None);
    assert_eq!(probe.env("NOPE"), None);
    assert_eq!(probe.os(), Os::MacOs);
}

// R71: detection may read project-level config, relative to the launch directory.
#[test]
fn probe_reads_a_project_file_relative_to_the_launch_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".vibe")).unwrap();
    std::fs::write(
        dir.path().join(".vibe/config.toml"),
        "active_model = \"x\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().parent().unwrap().join("outside.toml"), "a = 1\n").ok();
    let probe = RealProbe::new("/h".into(), BTreeMap::new(), Os::Linux).with_cwd(dir.path());
    assert_eq!(probe.cwd().as_deref(), Some(dir.path()));
    assert_eq!(
        probe
            .read_project_file(Path::new(".vibe/config.toml"))
            .as_deref(),
        Some("active_model = \"x\"\n")
    );
    assert_eq!(probe.read_project_file(Path::new(".vibe/none.toml")), None);
    // Nothing outside the directory, by `..` or by an absolute path.
    let outside = dir.path().parent().unwrap().join("outside.toml");
    assert_eq!(probe.read_project_file(Path::new("../outside.toml")), None);
    assert_eq!(probe.read_project_file(&outside), None);
    // No launch directory, no project file.
    let bare = RealProbe::new("/h".into(), BTreeMap::new(), Os::Linux);
    assert_eq!(bare.cwd(), None);
    assert_eq!(bare.read_project_file(Path::new(".vibe/config.toml")), None);
}

#[test]
fn from_process_launches_where_kenari_runs() {
    let probe = RealProbe::from_process("/h".into(), &[]);
    assert_eq!(probe.cwd(), std::env::current_dir().ok());
}

// A project file belongs to whoever made the repository. Reading it must never block on
// a named pipe or follow a name to a device.
#[cfg(unix)]
#[test]
fn probe_never_opens_anything_but_a_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.toml");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let probe = RealProbe::new("/h".into(), BTreeMap::new(), Os::Linux).with_cwd(dir.path());
    // Returns at once instead of waiting for a writer.
    assert_eq!(probe.read_project_file(Path::new("pipe.toml")), None);
    assert_eq!(probe.read_to_string(&fifo), None);
    assert_eq!(probe.read_to_string(Path::new("/dev/zero")), None);
    assert_eq!(probe.read_to_string(dir.path()), None, "a directory");
}

#[cfg(unix)]
#[test]
fn probe_which_excludes_kenaris_own_executable_and_shim_dir() {
    let shims = tempfile::tempdir().unwrap();
    let real = tempfile::tempdir().unwrap();
    write_exec(&shims.path().join("pi"), "#!/bin/sh\n");
    write_exec(&real.path().join("pi"), "#!/bin/sh\n");
    let path = std::env::join_paths([shims.path(), real.path()]).unwrap();
    let probe = RealProbe::new(
        "/h".into(),
        strings(&[("PATH", path.to_str().unwrap())]),
        Os::Linux,
    )
    .exclude(shims.path());
    assert_eq!(
        probe.which("pi"),
        Some(dunce::canonicalize(real.path().join("pi")).unwrap())
    );
    assert_eq!(probe.which("absent"), None);
}

#[test]
fn from_process_excludes_the_running_executable() {
    let probe = RealProbe::from_process("/h".into(), &[PathBuf::from("/x/.kenari/bin")]);
    let exe = std::env::current_exe().unwrap();
    assert!(probe.exclude.contains(&exe));
    assert!(probe.exclude.contains(&PathBuf::from("/x/.kenari/bin")));
    assert_eq!(probe.os(), host_os());
}

// ---- run_with_timeout ----

#[cfg(unix)]
fn sh_target(script: &str) -> SpawnTarget {
    SpawnTarget::new("/bin/sh", ["-c", script].map(OsString::from))
}

#[cfg(unix)]
fn plain_env() -> Env {
    env(&[("PATH", "/usr/bin:/bin")])
}

#[cfg(unix)]
#[test]
fn run_with_timeout_returns_status_and_both_streams() {
    let out = run_with_timeout(
        &sh_target("echo out; echo err >&2; exit 3"),
        &plain_env(),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(out.stdout, b"out\n");
    assert_eq!(out.stderr, b"err\n");
    assert!(!out.incomplete);
}

#[cfg(unix)]
#[test]
fn run_with_timeout_gives_the_command_nothing_but_the_given_environment() {
    // Cargo sets CARGO_PKG_NAME for every test process, so it is in ours.
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
    let out = run_with_timeout(
        &sh_target("echo \"[$CARGO_PKG_NAME][$ONLY]\""),
        &env(&[("PATH", "/usr/bin:/bin"), ("ONLY", "here")]),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(out.stdout, b"[][here]\n");
}

// Astra exec 14: the shell exits at once but a descendant keeps stdout and stderr open.
// The old install path joined its reader threads and so waited for the descendant.
#[cfg(unix)]
#[test]
fn a_descendant_holding_the_pipes_does_not_hold_the_caller() {
    let started = Instant::now();
    let out = run_with_timeout(
        &sh_target("echo started; sleep 20 & exit 0"),
        &plain_env(),
        Duration::from_secs(60),
    )
    .unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"started\n", "what arrived is kept");
    assert!(out.incomplete, "and the caller is told it is a prefix");
}

#[cfg(unix)]
fn gone(pid: i32) -> bool {
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    matches!(rustix::process::test_kill_process(pid), Err(e) if e == rustix::io::Errno::SRCH)
}

#[cfg(unix)]
#[test]
fn a_timeout_stops_the_whole_tree_not_just_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let script = format!("sleep 30 & echo $! > {}; wait", pidfile.display());
    let started = Instant::now();
    let err = run_with_timeout(
        &sh_target(&script),
        &plain_env(),
        Duration::from_millis(600),
    )
    .unwrap_err();
    assert!(matches!(err, RunFailure::TimedOut), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // Reaped by init a moment after it dies; give it time.
    for _ in 0..100 {
        if gone(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the background `sleep` outlived the timeout");
}

#[cfg(unix)]
#[test]
fn output_is_bounded_and_a_chatty_command_still_finishes() {
    let out = run_with_timeout(
        &sh_target("head -c 2000000 /dev/zero"),
        &plain_env(),
        Duration::from_secs(20),
    )
    .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout.len(), CAPTURE_LIMIT);
    assert!(out.incomplete);
}

#[test]
fn a_missing_program_is_a_spawn_failure_naming_the_io_error() {
    let target = SpawnTarget::new("/definitely/not/here", Vec::new());
    match run_with_timeout(&target, &env(&[]), Duration::from_secs(1)) {
        Err(RunFailure::Spawn(e)) => assert_eq!(e.kind(), io::ErrorKind::NotFound),
        other => panic!("{other:?}"),
    }
}

// Fable exec 1, Astra exec 2, R30 (A7): only Windows can show that std quotes batch
// arguments itself, so this runs on the Windows runner (still `cfg(windows)`; CI runs it
// once the workflows are enabled). It asserts what the earlier version of this test did
// not: the launch succeeds (an error is a failure, not an excuse), the script exits 0,
// and every argument is read back exactly, including an empty one, `&`, `>`, `%` and a
// path with spaces. The script copies each argument into a quoted `set` and prints it
// through delayed expansion, so the script's own parsing cannot hide or add a problem.
#[cfg(windows)]
#[test]
fn a_cmd_shim_in_a_spaced_directory_gets_metacharacters_as_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("my tools");
    std::fs::create_dir_all(&spaced).unwrap();
    let script = spaced.join("probe.cmd");
    std::fs::write(
        &script,
        concat!(
            "@echo off\r\n",
            "setlocal EnableDelayedExpansion\r\n",
            "set \"a1=%~1\"\r\n",
            "set \"a2=%~2\"\r\n",
            "set \"a3=%~3\"\r\n",
            "set \"a4=%~4\"\r\n",
            "set \"a5=%~5\"\r\n",
            "echo [!a1!]\r\n",
            "echo [!a2!]\r\n",
            "echo [!a3!]\r\n",
            "echo [!a4!]\r\n",
            "echo [!a5!]\r\n",
            "exit /b 0\r\n",
        ),
    )
    .unwrap();
    let marker = dir.path().join("marker");
    let injected = format!("x&echo hacked>{}", marker.display());
    let args = [injected.as_str(), ">redirected.txt", "50%", "", "a b"];
    let target = SpawnTarget::new(&script, args.map(OsString::from));
    let out = run_with_timeout(&target, &process_env(), Duration::from_secs(20))
        .expect("the batch file must launch: a spaced path and these arguments are valid");
    assert!(!marker.exists(), "an argument ran as a command");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().map(str::trim_end).collect();
    let expected: Vec<String> = args.iter().map(|a| format!("[{a}]")).collect();
    assert_eq!(lines, expected, "arguments read back exactly");
    assert!(
        !std::path::Path::new("redirected.txt").exists(),
        "`>` was text, not a redirection"
    );
}

// R45 / F5: the probe keeps what the caller's limit allows, not a fixed 256 KiB, and
// says when it cut the output short, so a caller reading a large JSON document can tell
// "the tool printed nothing useful" from "the tool printed more than I kept".
#[cfg(unix)]
#[test]
fn probe_output_keeps_up_to_the_callers_limit_and_reports_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    write_exec(
        &tool,
        "#!/bin/sh\nPATH=/usr/bin:/bin\nhead -c 300000 /dev/zero | tr '\\0' 'x'\n",
    );
    let probe = probe_with_path(dir.path());

    let whole = output_of(&probe, &tool, &[], 1024 * 1024).unwrap();
    assert_eq!(whole.text.len(), 300_000);
    assert!(!whole.truncated);

    let small = output_of(&probe, &tool, &[], SMALL_OUTPUT).unwrap();
    assert_eq!(small.text.len(), SMALL_OUTPUT);
    assert!(small.truncated);

    let tiny = output_of(&probe, &tool, &[], 1000).unwrap();
    assert_eq!(tiny.text.len(), 1000);
    assert!(tiny.truncated);
}

// R35: a probe runs the harness's own commands (`--version`, `login status`, a catalog
// dump). None of them gets the Kenari key by inheritance, whatever the variable is
// called, and the other variables still arrive.
#[test]
fn a_probe_never_hands_the_kenari_key_to_the_command_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let tool = write_tool(
        dir.path(),
        "#!/bin/sh\necho \"named=[$KENARI_API_KEY] copy=[$MY_COPY] other=[$OTHER]\"\n",
        "@echo off\r\necho named=[%KENARI_API_KEY%] copy=[%MY_COPY%] other=[%OTHER%]\r\n",
    );
    let probe = RealProbe::new(
        "/home/test".into(),
        strings(&[
            ("PATH", dir.path().to_str().unwrap()),
            ("KENARI_API_KEY", "kn-ambient123456789"),
            ("MY_COPY", "kn-ambient123456789"),
            ("OTHER", "kept"),
        ]),
        this_os(),
    )
    .without_key("kn-ambient123456789");
    let out = output_of(&probe, &tool, &[], SMALL_OUTPUT).unwrap().text;
    assert_eq!(unix_lines(&out), "named=[] copy=[] other=[kept]\n");
}

// R92: a probe does not get a value that holds the key, nor an argument that does.
#[test]
fn r92_a_probe_gets_no_value_that_contains_the_key_and_is_not_run_with_an_argument_that_does() {
    let dir = tempfile::tempdir().unwrap();
    let tool = write_tool(
        dir.path(),
        "#!/bin/sh\necho \"hdr=[$HDR] other=[$OTHER] args=[$*]\"\n",
        "@echo off\r\necho hdr=[%HDR%] other=[%OTHER%] args=[%*]\r\n",
    );
    let key = "kn-ambient123456789";
    let probe = RealProbe::new(
        "/home/test".into(),
        strings(&[
            ("PATH", dir.path().to_str().unwrap()),
            ("HDR", "Authorization: Bearer kn-ambient123456789"),
            ("OTHER", "kept"),
        ]),
        this_os(),
    )
    .without_key(key);
    let out = output_of(&probe, &tool, &["--version"], SMALL_OUTPUT)
        .unwrap()
        .text;
    assert_eq!(unix_lines(&out), "hdr=[] other=[kept] args=[--version]\n");
    assert!(
        output_of(
            &probe,
            &tool,
            &["--token=kn-ambient123456789"],
            SMALL_OUTPUT
        )
        .is_none(),
        "a probe with the key in an argument was run"
    );
}

#[test]
fn installer_commands_keep_the_filtered_environment() {
    let vars = strings(&[
        ("PATH", "/bin"),
        ("KENARI_API_KEY", "value"),
        ("KENARI_KEY_0123456789ABCDEF", "value"),
        ("HEADER", "Bearer kn-example1234"),
    ]);
    let probe = RealProbe::new("/h".into(), vars, Os::Linux).without_key("kn-example1234");
    let command = probe.command("npm");
    let mut vars = command.get_envs();
    assert_eq!(
        vars.next(),
        Some((OsStr::new("PATH"), Some(OsStr::new("/bin"))))
    );
    assert_eq!(vars.next(), None);
}

#[test]
fn a_probe_without_a_known_key_still_drops_the_named_variable() {
    let dir = tempfile::tempdir().unwrap();
    let tool = write_tool(
        dir.path(),
        "#!/bin/sh\necho \"named=[$KENARI_API_KEY]\"\n",
        "@echo off\r\necho named=[%KENARI_API_KEY%]\r\n",
    );
    let probe = RealProbe::new(
        "/home/test".into(),
        strings(&[
            ("PATH", dir.path().to_str().unwrap()),
            ("KENARI_API_KEY", "kn-ambient123456789"),
        ]),
        this_os(),
    );
    assert_eq!(
        unix_lines(&output_of(&probe, &tool, &[], SMALL_OUTPUT).unwrap().text),
        "named=[]\n"
    );
    // The snapshot itself is untouched: the lookup API still answers what was set.
    assert_eq!(
        probe.env("KENARI_API_KEY").as_deref(),
        Some("kn-ambient123456789")
    );
}

#[test]
fn without_key_drops_the_named_variable_and_every_copy_of_the_key() {
    let e = env(&[
        ("KENARI_API_KEY", "kn-aaaaaaaaaaaa"),
        ("A", "kn-aaaaaaaaaaaa"),
        ("B", "kn-aaaaaaaaaaaa-and-more"),
        ("C", "x"),
    ]);
    let with_key = without_key(&e, Some("kn-aaaaaaaaaaaa"), Os::Linux);
    let names: Vec<_> = with_key.keys().map(|k| k.to_str().unwrap()).collect();
    // R92: the key anywhere in a value makes it a copy, not only a value that is the key.
    assert_eq!(names, ["C"], "a value that holds the key is a copy");
    let no_key = without_key(&e, None, Os::Linux);
    let names: Vec<_> = no_key.keys().map(|k| k.to_str().unwrap()).collect();
    assert_eq!(names, ["A", "B", "C"]);
    // Windows names are case-insensitive.
    let win = env(&[("Kenari_Api_Key", "z"), ("PATH", "p")]);
    assert_eq!(without_key(&win, None, Os::Windows).len(), 1);
    assert_eq!(without_key(&win, None, Os::Linux).len(), 2);
    // An empty key never matches empty values.
    let empty = env(&[("E", "")]);
    assert_eq!(without_key(&empty, Some(""), Os::Linux).len(), 1);
}

// R92. A value that merely contains the key (a header line, a URL with a token, a quoted
// copy, a value that is not Unicode) is dropped like a whole copy, and the report names the
// variable and never what it held.
#[cfg(unix)]
#[test]
fn r92_without_key_drops_a_value_that_contains_the_key_anywhere_and_reports_the_name() {
    use std::os::unix::ffi::OsStringExt;
    let key = "kn-aaaaaaaaaaaa";
    let mut e = env(&[
        ("KENARI_API_KEY", key),
        ("HDR", "Authorization: Bearer kn-aaaaaaaaaaaa"),
        ("URL", "https://u:kn-aaaaaaaaaaaa@host/"),
        ("QUOTED", "'kn-aaaaaaaaaaaa'"),
        ("PARTIAL", "kn-aaaaaaaaaaa"),
        ("OTHER", "kn-bbbbbbbbbbbb"),
        ("PLAIN", "x"),
    ]);
    let mut bytes = vec![0xff, b'='];
    bytes.extend_from_slice(key.as_bytes());
    e.insert("BINARY".into(), std::ffi::OsString::from_vec(bytes));
    let (kept, dropped) = without_key_reporting(&e, Some(key), Os::Linux);
    let names: Vec<_> = kept.keys().map(|k| k.to_str().unwrap()).collect();
    assert_eq!(names, ["OTHER", "PARTIAL", "PLAIN"]);
    let mut dropped: Vec<_> = dropped.iter().map(|n| n.to_str().unwrap()).collect();
    dropped.sort();
    // The legacy name is dropped for its name and is not news.
    assert_eq!(dropped, ["BINARY", "HDR", "QUOTED", "URL"]);
    // Without a key (or with an empty one) nothing is looked for.
    assert!(without_key_reporting(&e, None, Os::Linux).1.is_empty());
    assert!(without_key_reporting(&e, Some(""), Os::Linux).1.is_empty());
}

// R81: a per-launch name is a key name too, so a stale one is never inherited.
#[test]
fn without_key_also_drops_names_shaped_like_a_launch_key() {
    let e = env(&[
        ("KENARI_KEY_0123456789ABCDEF", "z"),
        ("KENARI_KEY_short", "z"),
        ("kenari_key_0123456789abcdef", "z"),
        ("PATH", "p"),
    ]);
    let linux: Vec<_> = without_key(&e, None, Os::Linux)
        .keys()
        .map(|k| k.to_str().unwrap().to_string())
        .collect();
    assert_eq!(
        linux,
        ["KENARI_KEY_short", "PATH", "kenari_key_0123456789abcdef"]
    );
    let win: Vec<_> = without_key(&e, None, Os::Windows)
        .keys()
        .map(|k| k.to_str().unwrap().to_string())
        .collect();
    assert_eq!(win, ["KENARI_KEY_short", "PATH"]);
}

// R82: the probe says "absent" and "exists but not read" apart.
#[test]
fn read_file_tells_absent_from_every_way_a_file_goes_unread() {
    use kenari_plan::{FileState, UnreadReason};
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("small.env");
    std::fs::write(&small, "A=1\n").unwrap();
    let exact = dir.path().join("exact.env");
    std::fs::write(&exact, vec![b'x'; READ_LIMIT as usize]).unwrap();
    let big = dir.path().join("big.env");
    std::fs::write(&big, vec![b'x'; (READ_LIMIT + 1) as usize]).unwrap();
    let bin = dir.path().join("bin.env");
    std::fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
    let probe = RealProbe::new("/h".into(), BTreeMap::new(), Os::Linux).with_cwd(dir.path());

    assert_eq!(probe.read_file(&small), FileState::Text("A=1\n".into()));
    assert!(matches!(probe.read_file(&exact), FileState::Text(t) if t.len() as u64 == READ_LIMIT));
    assert_eq!(
        probe.read_file(&big),
        FileState::Unread(UnreadReason::TooLarge { limit: READ_LIMIT })
    );
    assert_eq!(
        probe.read_file(&bin),
        FileState::Unread(UnreadReason::NotUtf8)
    );
    assert_eq!(
        probe.read_file(&dir.path().join("missing")),
        FileState::Absent
    );
    assert_eq!(
        probe.read_file(&small.join("below-a-file")),
        FileState::Absent,
        "a path through a file is nothing"
    );
    assert_eq!(
        probe.read_file(dir.path()),
        FileState::Unread(UnreadReason::NotRegular)
    );
    // The old answer for every one of them was the same `None`.
    for path in [&big, &bin, &dir.path().join("missing")] {
        assert_eq!(probe.read_to_string(path), None);
    }
    assert_eq!(
        probe.read_project_file_state(Path::new("big.env")),
        FileState::Unread(UnreadReason::TooLarge { limit: READ_LIMIT })
    );
    assert_eq!(
        probe.read_project_file_state(Path::new("small.env")),
        FileState::Text("A=1\n".into())
    );
    assert_eq!(
        probe.read_project_file_state(Path::new("../small.env")),
        FileState::Absent
    );
}

#[cfg(unix)]
#[test]
fn read_file_never_opens_a_pipe_and_a_dangling_link_is_absent() {
    use kenari_plan::{FileState, UnreadReason};
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.env");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let probe = RealProbe::new("/h".into(), BTreeMap::new(), Os::Linux);
    assert_eq!(
        probe.read_file(&fifo),
        FileState::Unread(UnreadReason::NotRegular)
    );
    assert_eq!(
        probe.read_file(Path::new("/dev/zero")),
        FileState::Unread(UnreadReason::NotRegular)
    );
    let dangling = dir.path().join("dangling.env");
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).unwrap();
    assert_eq!(probe.read_file(&dangling), FileState::Absent);
    let real = dir.path().join("real.env");
    std::fs::write(&real, "B=2\n").unwrap();
    let link = dir.path().join("link.env");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(probe.read_file(&link), FileState::Text("B=2\n".into()));
}

#[test]
fn an_io_error_is_classified_without_the_path() {
    use kenari_plan::UnreadReason;
    use std::io::{Error, ErrorKind};
    assert_eq!(
        classify_unread(&Error::from(ErrorKind::PermissionDenied)),
        UnreadReason::PermissionDenied
    );
    let other = classify_unread(&Error::other("disk on fire"));
    assert!(
        matches!(&other, UnreadReason::Other(w) if w.contains("disk on fire")),
        "{other:?}"
    );
    assert_eq!(
        classify_unread(&Error::from(ErrorKind::InvalidData)),
        UnreadReason::NotUtf8
    );
}
