//! The real [`Probe`], and the binary resolution the launcher shares with it.
//!
//! Ported from `supervisor.js` of the v2 Node CLI (`binaryCandidates`,
//! `resolveBinary`, `spawnTarget`). Every function takes the platform and the
//! environment as arguments instead of reading them, so the Windows behaviour is
//! covered by tests that run on any machine.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use kenari_core::paths::Os;
use kenari_core::{Error, Result};
use kenari_plan::Probe;

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// `Probe::output` gives a harness this long to print its version.
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(5);
/// `Probe::read_to_string` is for config files, not for logs or databases.
const READ_LIMIT: u64 = 1024 * 1024;

/// The OS this binary was built for.
pub(crate) fn host_os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::MacOs
    } else {
        Os::Linux
    }
}

/// Environment lookup that follows the platform's rules. Windows variable names are
/// case-insensitive and PATH is routinely spelled `Path`; an exact match wins so a
/// map with both spellings stays deterministic. Empty counts as unset.
pub(crate) fn env_get<'a>(
    env: &'a BTreeMap<String, String>,
    name: &str,
    os: Os,
) -> Option<&'a str> {
    let exact = env.get(name).map(String::as_str);
    let found = match (exact, os) {
        (Some(v), _) => Some(v),
        (None, Os::Windows) => env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str()),
        (None, _) => None,
    };
    found.filter(|v| !v.is_empty())
}

// Windows cannot execute a file whose extension it does not recognise. npm installs
// three shims side by side, `claude` for a Unix-like shell, `claude.cmd` for cmd and
// PowerShell, and `claude.ps1`. Joining the directory and the bare name found the
// first one, so CreateProcess answered "not found" for a file that plainly exists.
// The bare name stays as the last candidate rather than being dropped, because an
// extensionless file that is a real executable image does run on Windows.
// PATHEXT is conventionally uppercase while npm writes `claude.cmd` in lowercase, so
// each extension is tried in both cases. A normal Windows filesystem is case
// insensitive and would match either, but a directory can be marked case sensitive
// through WSL interop, and there the case has to be right.
pub fn binary_candidates(name: &str, env: &BTreeMap<String, String>, os: Os) -> Vec<String> {
    if os != Os::Windows || Path::new(name).extension().is_some() {
        return vec![name.to_string()];
    }
    let pathext = env_get(env, "PATHEXT", os).unwrap_or(DEFAULT_PATHEXT);
    let mut names: Vec<String> = Vec::new();
    for raw in pathext.split(';') {
        let ext = raw.trim();
        if ext.is_empty() {
            continue;
        }
        for cased in [ext.to_string(), ext.to_lowercase()] {
            let candidate = format!("{name}{cased}");
            if !names.contains(&candidate) {
                names.push(candidate);
            }
        }
    }
    names.push(name.to_string());
    names
}

/// What to run, after the Windows script rules have been applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnTarget {
    pub file: PathBuf,
    pub args: Vec<OsString>,
}

// A .cmd or .bat is a script for the command interpreter, not an image CreateProcess
// can load, so it goes through cmd.exe with the file as an argument.
pub fn spawn_target(
    binary: &Path,
    args: &[OsString],
    env: &BTreeMap<String, String>,
    os: Os,
) -> SpawnTarget {
    let script = binary
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if os == Os::Windows && script {
        let comspec = env_get(env, "ComSpec", os).unwrap_or("cmd.exe");
        let mut full: Vec<OsString> = vec!["/d".into(), "/c".into(), binary.as_os_str().to_owned()];
        full.extend(args.iter().cloned());
        return SpawnTarget {
            file: PathBuf::from(comspec),
            args: full,
        };
    }
    SpawnTarget {
        file: binary.to_path_buf(),
        args: args.to_vec(),
    }
}

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_runnable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Look `name` up on `env`'s PATH. `exclude` lists files (compared by real path) and
/// directories (anything found directly inside them) that must never be returned:
/// kenari's own executable and its shim directory, so `kenari opencode` cannot find
/// the shim that points back at itself. Returns the real path, as the v2 CLI did.
pub fn resolve_binary(
    name: &str,
    env: &BTreeMap<String, String>,
    os: Os,
    exclude: &[PathBuf],
) -> Result<PathBuf> {
    if name.is_empty() || name.chars().any(std::path::is_separator) {
        if !name.is_empty() && Path::new(name).exists() {
            return Ok(PathBuf::from(name));
        }
        return Err(Error::msg(format!(
            "{} was not found",
            if name.is_empty() {
                "(missing name)"
            } else {
                name
            }
        )));
    }
    let excluded: Vec<PathBuf> = exclude.iter().map(|p| canonical(p)).collect();
    let path_var = env_get(env, "PATH", os).unwrap_or("");
    let mut searched: Vec<String> = Vec::new();
    for dir in std::env::split_paths(path_var).filter(|d| !d.as_os_str().is_empty()) {
        let dir_real = canonical(&dir);
        let dir_excluded = excluded.contains(&dir_real);
        for candidate_name in binary_candidates(name, env, os) {
            let candidate = dir.join(&candidate_name);
            searched.push(candidate.display().to_string());
            if dir_excluded {
                continue;
            }
            let Ok(real) = dunce::canonicalize(&candidate) else {
                continue;
            };
            if excluded.contains(&real) || !is_runnable(&real) {
                continue;
            }
            return Ok(real);
        }
    }
    Err(Error::msg(format!(
        "{name} was not found on PATH (searched {}). Install it, then run: kenari doctor",
        if searched.is_empty() {
            "an empty PATH".to_string()
        } else {
            searched.join(", ")
        }
    )))
}

/// The paths kenari must never resolve a harness to: its own executable and the
/// shim directory.
pub fn own_exclusions(shim_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = shim_dirs.to_vec();
    if let Ok(exe) = std::env::current_exe() {
        out.push(exe);
    }
    out
}

/// A snapshot of the machine as the launcher will see it.
#[derive(Debug, Clone)]
pub struct RealProbe {
    home: PathBuf,
    env: BTreeMap<String, String>,
    os: Os,
    exclude: Vec<PathBuf>,
}

impl RealProbe {
    pub fn new(home: PathBuf, env: BTreeMap<String, String>, os: Os) -> RealProbe {
        RealProbe {
            home,
            env,
            os,
            exclude: Vec::new(),
        }
    }

    /// The running process: its environment, this OS, and kenari's own executable
    /// plus `shim_dirs` excluded from `which`.
    pub fn from_process(home: PathBuf, shim_dirs: &[PathBuf]) -> RealProbe {
        let env = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        RealProbe {
            home,
            env,
            os: host_os(),
            exclude: own_exclusions(shim_dirs),
        }
    }

    pub fn exclude(mut self, path: impl Into<PathBuf>) -> RealProbe {
        self.exclude.push(path.into());
        self
    }
}

impl Probe for RealProbe {
    fn which(&self, name: &str) -> Option<PathBuf> {
        resolve_binary(name, &self.env, self.os, &self.exclude).ok()
    }

    /// stdout then stderr (version banners go to either), whatever the exit status:
    /// `codex login status` exits 1 and says why. None when the program cannot start
    /// or does not finish in 5 s.
    fn output(&self, binary: &Path, args: &[&str]) -> Option<String> {
        let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let target = spawn_target(binary, &os_args, &self.env, self.os);
        let mut child = Command::new(&target.file)
            .args(&target.args)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let out_rx = drain(child.stdout.take()?);
        let err_rx = drain(child.stderr.take()?);
        let deadline = Instant::now() + OUTPUT_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        // A grandchild that inherited the pipes can keep them open after the harness
        // exits, so the readers get a short grace period rather than a join.
        let grace = Duration::from_millis(500);
        let mut text = out_rx.recv_timeout(grace).unwrap_or_default();
        text.push_str(&err_rx.recv_timeout(grace).unwrap_or_default());
        Some(text)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        let file = std::fs::File::open(path).ok()?;
        let mut text = String::new();
        file.take(READ_LIMIT + 1).read_to_string(&mut text).ok()?;
        (text.len() as u64 <= READ_LIMIT).then_some(text)
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn env(&self, name: &str) -> Option<String> {
        env_get(&self.env, name, self.os).map(str::to_string)
    }

    fn os(&self) -> Os {
        self.os
    }
}

fn drain<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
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
            .to_string();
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

    #[test]
    fn spawn_target_routes_a_script_through_the_interpreter_and_everything_else_directly() {
        let e = env(&[("ComSpec", "C:\\Windows\\System32\\cmd.exe")]);
        for script in [
            "C:\\npm\\claude.cmd",
            "C:\\npm\\claude.CMD",
            "C:\\npm\\claude.bat",
        ] {
            let target = spawn_target(
                Path::new(script),
                &["-p".into(), "hello".into()],
                &e,
                Os::Windows,
            );
            assert_eq!(target.file, PathBuf::from("C:\\Windows\\System32\\cmd.exe"));
            let expected: Vec<OsString> = ["/d", "/c", script, "-p", "hello"]
                .into_iter()
                .map(Into::into)
                .collect();
            assert_eq!(target.args, expected);
        }
        // A real executable needs no interpreter, and neither does anything on POSIX.
        assert_eq!(
            spawn_target(
                Path::new("C:\\Program Files\\claude.exe"),
                &["-p".into()],
                &e,
                Os::Windows
            ),
            SpawnTarget {
                file: "C:\\Program Files\\claude.exe".into(),
                args: vec!["-p".into()]
            }
        );
        assert_eq!(
            spawn_target(
                Path::new("/usr/local/bin/claude"),
                &["-p".into()],
                &env(&[]),
                Os::MacOs
            ),
            SpawnTarget {
                file: "/usr/local/bin/claude".into(),
                args: vec!["-p".into()]
            }
        );
        // A .cmd on POSIX is just a file.
        assert_eq!(
            spawn_target(Path::new("a.cmd"), &[], &env(&[]), Os::Linux).file,
            PathBuf::from("a.cmd")
        );
        // Falls back to cmd.exe when ComSpec is absent.
        assert_eq!(
            spawn_target(Path::new("a.cmd"), &[], &env(&[]), Os::Windows).file,
            PathBuf::from("cmd.exe")
        );
        // Windows names the variable case-insensitively.
        assert_eq!(
            spawn_target(
                Path::new("a.cmd"),
                &[],
                &env(&[("COMSPEC", "X:\\cmd.exe")]),
                Os::Windows
            )
            .file,
            PathBuf::from("X:\\cmd.exe")
        );
    }

    // The cells above prove the decision. This one proves the decision is the right
    // one, and it can only run where it matters. Without it the suite stayed green on
    // the Windows runner while the CLI could not launch a single session there.
    #[cfg(windows)]
    #[test]
    fn a_real_cmd_shim_runs_keeps_its_arguments_and_returns_its_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("probe.cmd");
        std::fs::write(&script, "@echo off\r\necho GOT %1\r\nexit /b 7\r\n").unwrap();
        let target = spawn_target(&script, &["a & b".into()], &BTreeMap::new(), Os::Windows);
        let out = Command::new(&target.file)
            .args(&target.args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(7));
        assert!(String::from_utf8_lossy(&out.stdout).contains("GOT \"a & b\""));
    }

    #[cfg(unix)]
    fn probe_with_path(dir: &Path) -> RealProbe {
        let mut e = env(&[("PATH", dir.to_str().unwrap()), ("KENARI_TEST_VAR", "yes")]);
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
            probe.output(&tool, &["--version"]).as_deref(),
            Some("out---version\nerr\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn probe_output_has_no_stdin_and_only_the_snapshot_environment() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("tool");
        // `cat` would block forever on an inherited terminal; /dev/null ends it.
        write_exec(&tool, "#!/bin/sh\nread line; echo \"stdin=[$line]\"; echo \"var=$KENARI_TEST_VAR home=$HOME\"\n");
        let probe = probe_with_path(dir.path());
        let out = probe.output(&tool, &[]).unwrap();
        // HOME is whatever the snapshot says, not the test runner's.
        assert_eq!(out, "stdin=[]\nvar=yes home=/home/test\n");
    }

    #[cfg(unix)]
    #[test]
    fn probe_output_is_none_when_the_program_cannot_start() {
        let probe = RealProbe::new("/".into(), BTreeMap::new(), Os::Linux);
        assert_eq!(probe.output(Path::new("/definitely/not/here"), &[]), None);
    }

    // A hung `--version` must not hang `kenari doctor`.
    #[cfg(unix)]
    #[test]
    fn probe_output_gives_up_after_five_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("tool");
        write_exec(&tool, "#!/bin/sh\nexec /bin/sleep 30\n");
        let probe = probe_with_path(dir.path());
        let started = Instant::now();
        assert_eq!(probe.output(&tool, &[]), None);
        let took = started.elapsed();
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
        let probe = RealProbe::new("/h".into(), env(&[("A", "1"), ("EMPTY", "")]), Os::MacOs);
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
            env(&[("PATH", path.to_str().unwrap())]),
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
}
