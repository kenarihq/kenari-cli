//! `kenari trace` through the real binary and the fake gateway (docs/m5-spec.md D2): the
//! command, the trace files (name, mode, rotation, where the path is printed), the support
//! bundle, and what no trace or bundle may hold (R90: no key, no stand-in).

// Unix only: the stand-in client is a shell script that finds the router in its own process
// image and calls it with `curl`. The trace and the bundle themselves are exercised on every
// system by `e2e.rs` (`trace_writes_one_redacted_line...`), `bundle_readonly.rs` and the bundle
// test in `i18n.rs`, none of which needs a script.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command as Std;

use common::*;
use serde_json::Value;

/// The gateway-mode harnesses: each is launched with a stand-in and a router (R90).
const GATEWAY_HARNESSES: [&str; 12] = [
    "opencode", "kilo", "crush", "pi", "kimi", "vibe", "droid", "qwen", "goose", "aider", "hermes",
    "cline",
];

/// A stand-in program that finds the router's address and the launch's stand-in wherever the
/// harness module put them (its environment, its arguments, a file of the run directory), makes
/// two requests through the router with `curl`, one of them with the stand-in in the path, the
/// query and the model name (what a hostile or confused client does), and says when it is done.
/// `$OUT` receives the stand-in so the test knows what must not be in the trace.
const CLIENT: &str = r#"
if [ "$1" = "--version" ]; then echo 1.0.0; exit 0; fi
if [ -n "$ARGS_FILE" ]; then printf '%s\n' "$@" > "$ARGS_FILE"; fi
ARGS_SEEN="$(printf '%s\n' "$0" "$@")"
# /proc on Linux; elsewhere what the program was given, recorded by itself (`ps -E` shows no
# environment on macOS 26).
image() {
  if [ -r "/proc/$$/environ" ]; then tr '\0' '\n' < "/proc/$$/$1"; elif [ "$1" = environ ]; then env; else printf '%s\n' "$ARGS_SEEN"; fi
}
ALL="$( { image environ; image cmdline; find -L "$KENARI_HOME/run" -type f -exec cat {} + 2>/dev/null; } )"
URL="$(printf '%s' "$ALL" | grep -o 'http://127\.0\.0\.1:[0-9]*' | grep -vxF "$KENARI_BASE_URL" | head -1)"
SI="$(printf '%s' "$ALL" | grep -o 'kenari-router-[0-9a-f]\{48\}' | head -1)"
printf '%s' "$SI" > "$OUT"
curl -s -m 10 -o /dev/null -X POST "$URL/v1/chat/completions" \
  -H "Authorization: Bearer $SI" -H 'content-type: application/json' \
  -d '{"model":"glm-5-2","messages":[{"role":"user","content":"hi"}]}'
curl -s -m 10 -o /dev/null -X POST "$URL/v1/chat/completions/$SI?api_key=$SI" \
  -H "Authorization: Bearer $SI" -H 'content-type: application/json' \
  -d "{\"model\":\"$SI\",\"messages\":[]}"
echo HARNESS-DONE >&2
"#;

struct Rig {
    home: Home,
    gateway: kenari_fakegw::Handle,
}

impl Rig {
    fn new() -> Rig {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        Rig { home, gateway }
    }

    fn state(&self) -> PathBuf {
        self.home.path().join("state")
    }

    fn traces(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(self.state().join("traces"))
            .map(|read| read.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        files
    }

    /// PATH with the stand-in client as `id`, and the system's own programs it needs.
    fn path_with(&self, id: &str, body: &str) -> std::ffi::OsString {
        let bin = self.home.bin_with_script(id, body);
        std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap()
    }

    fn kenari(&self, id: &str, body: &str, args: &[&str]) -> assert_cmd::Command {
        let path = self.path_with(id, body);
        self.home.kenari_with_path(Path::new(&path), args)
    }
}

fn have_curl() -> bool {
    Std::new("curl")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Nothing in `text` is shaped like a key, a stand-in or a capability token.
fn assert_no_secret(who: &str, text: &str, stand_in: &str) {
    assert!(!text.contains(KEY), "{who}: the key is in it:\n{text}");
    if !stand_in.is_empty() {
        assert!(
            !text.contains(stand_in),
            "{who}: the stand-in is in it:\n{text}"
        );
    }
    // Nothing the redaction would still change: no key, no stand-in, no capability token.
    assert_eq!(
        kenari_core::redact::redact_secrets(text),
        text,
        "{who}: something key-shaped is in it:\n{text}"
    );
}

#[test]
fn every_gateway_harness_traced_leaves_a_private_redacted_file_and_says_where_at_the_end() {
    if !have_curl() {
        eprintln!("curl is not installed: skipped");
        return;
    }
    for id in GATEWAY_HARNESSES {
        let rig = Rig::new();
        rig.home.configure(id, &["--model", "glm-5-2"]);
        let out = rig.home.path().join("stand-in");
        let assert = rig
            .kenari(id, CLIENT, &["trace", id])
            .env("OUT", &out)
            .assert()
            .success();
        let stand_in = fs::read_to_string(&out).unwrap();
        assert!(
            stand_in.starts_with("kenari-router-"),
            "{id}: the client found no stand-in ({stand_in:?})"
        );

        let files = rig.traces();
        assert_eq!(files.len(), 1, "{id}: {files:?}");
        let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.ends_with(&format!("Z-{id}.jsonl")) && name.len() == 20 + 1 + id.len() + 6,
            "{id}: {name}"
        );
        assert_eq!(
            fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
            0o600,
            "{id}"
        );
        assert_eq!(
            fs::metadata(rig.state().join("traces"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "{id}"
        );
        let text = fs::read_to_string(&files[0]).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{id}: {l}: {e}")))
            .collect();
        assert_eq!(lines.len(), 2, "{id}: {text}");
        assert_no_secret(id, &text, &stand_in);

        // The path is said when the session ends: after the program's last word.
        let stderr = stderr(&assert);
        let done = stderr
            .find("HARNESS-DONE")
            .unwrap_or_else(|| panic!("{id}: {stderr}"));
        let said = stderr
            .find(&files[0].display().to_string())
            .unwrap_or_else(|| panic!("{id}: the path is not printed: {stderr}"));
        assert!(
            said > done,
            "{id}: the path is printed before the session ends:\n{stderr}"
        );
        assert!(
            !stderr.contains(KEY) && !stderr.contains(&stand_in),
            "{id}: {stderr}"
        );
    }
}

#[test]
fn trace_is_run_with_the_trace_flag_and_the_arguments_after_the_harness_go_to_it() {
    if !have_curl() {
        return;
    }
    let rig = Rig::new();
    rig.home.configure("pi", &["--model", "glm-5-2"]);
    let out = rig.home.path().join("stand-in");
    let args_file = rig.home.path().join("args");
    rig.kenari(
        "pi",
        CLIENT,
        &["trace", "pi", "-p", "hello there", "--flag=x"],
    )
    .env("OUT", &out)
    .env("ARGS_FILE", &args_file)
    .assert()
    .success();
    let args = fs::read_to_string(&args_file).unwrap();
    // The harness got what the person typed, after what its module puts first.
    assert!(
        args.ends_with("-p\nhello there\n--flag=x\n"),
        "arguments reached the program changed: {args:?}"
    );
    assert_eq!(rig.traces().len(), 1);

    // The longhand does the same.
    rig.kenari(
        "pi",
        CLIENT,
        &[
            "run",
            "pi",
            "--trace",
            "--",
            "-p",
            "hello there",
            "--flag=x",
        ],
    )
    .env("OUT", &out)
    .env("ARGS_FILE", &args_file)
    .assert()
    .success();
    assert_eq!(fs::read_to_string(&args_file).unwrap(), args);
    assert_eq!(rig.traces().len(), 2);
}

#[test]
fn a_trace_removes_the_old_ones_and_keeps_twenty() {
    let rig = Rig::new();
    rig.home.configure("pi", &["--model", "glm-5-2"]);
    let dir = rig.state().join("traces");
    fs::create_dir_all(&dir).unwrap();
    for minute in 0..25 {
        fs::write(
            dir.join(format!("2999-01-01T00-{minute:02}-00Z-pi.jsonl")),
            "{}\n",
        )
        .unwrap();
    }
    fs::write(dir.join("2020-01-01T00-00-00Z-pi.jsonl"), "{}\n").unwrap();
    fs::write(dir.join("notes.txt"), "mine").unwrap();
    rig.kenari("pi", "exit 0", &["trace", "pi"])
        .assert()
        .success();
    let names: Vec<String> = rig
        .traces()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    // 2999 is in the future (never "old"), the new trace is among the 20 newest or not, and
    // the 2020 one is old whatever the count: gone. The note is not a trace.
    assert!(
        !names.contains(&"2020-01-01T00-00-00Z-pi.jsonl".to_string()),
        "{names:?}"
    );
    assert!(dir.join("notes.txt").exists());
    let traces = names.iter().filter(|n| n.ends_with(".jsonl")).count();
    assert_eq!(traces, 20, "{names:?}");
}

#[test]
fn trace_needs_a_harness_or_a_bundle_and_not_both() {
    let rig = Rig::new();
    let out = rig.home.kenari(&["trace"]).assert().failure();
    contains(&stderr(&out), "kenari trace");
    rig.home
        .kenari(&["trace", "--bundle", "--out", "out.tar.gz", "pi"])
        .assert()
        .failure();
    let out = rig.home.kenari(&["trace", "nope"]).assert().failure();
    contains(&stderr(&out), "unknown command or harness `nope`");
}

// ---- the bundle ----

fn tar_names(bundle: &Path) -> Vec<String> {
    let out = Std::new("tar").arg("-tzf").arg(bundle).output().unwrap();
    assert!(
        out.status.success(),
        "tar: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn tar_file(bundle: &Path, name: &str) -> String {
    let out = Std::new("tar")
        .arg("-xzOf")
        .arg(bundle)
        .arg(name)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_bundle_holds_the_newest_trace_doctor_harnesses_and_the_version_at_mode_0600() {
    if !have_curl() {
        return;
    }
    let rig = Rig::new();
    rig.home.configure("pi", &["--model", "glm-5-2"]);
    let out = rig.home.path().join("stand-in");
    rig.kenari("pi", CLIENT, &["trace", "pi"])
        .env("OUT", &out)
        .assert()
        .success();
    let older = rig.state().join("traces/2020-01-01T00-00-00Z-pi.jsonl");
    fs::write(&older, "{\"old\":true}\n").unwrap();
    let stand_in = fs::read_to_string(&out).unwrap();

    let bundle = rig.home.path().join("support.tar.gz");
    let assert = rig
        .home
        .kenari(&["trace", "--bundle", "--out", bundle.to_str().unwrap()])
        .assert()
        .success();
    let said = stdout(&assert);
    assert_eq!(
        fs::metadata(&bundle).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let names = tar_names(&bundle);
    let trace_name = names
        .iter()
        .find(|n| n.contains("trace"))
        .unwrap_or_else(|| panic!("no trace in {names:?}"))
        .clone();
    for expected in ["doctor.json", "harnesses.json", "about.txt"] {
        assert!(
            names.iter().any(|n| n.ends_with(expected)),
            "{expected} in {names:?}"
        );
    }
    assert_eq!(names.len(), 4, "{names:?}");
    // The newest trace, not the old one, and it says what it is.
    assert!(!tar_file(&bundle, &trace_name).contains("\"old\""));
    assert_no_secret("bundle trace", &tar_file(&bundle, &trace_name), &stand_in);

    let doctor: Value =
        serde_json::from_str(&tar_file(&bundle, "kenari-support/doctor.json")).unwrap();
    assert!(doctor["checks"].as_array().is_some_and(|c| !c.is_empty()));
    let harnesses: Value =
        serde_json::from_str(&tar_file(&bundle, "kenari-support/harnesses.json")).unwrap();
    assert!(harnesses
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["id"] == "pi"));
    let about = tar_file(&bundle, "kenari-support/about.txt");
    contains(&about, &format!("kenari {}", env!("CARGO_PKG_VERSION")));
    contains(&about, std::env::consts::OS);
    for name in &names {
        assert_no_secret(name, &tar_file(&bundle, name), &stand_in);
    }

    // It says what it contains, where it is, and that nothing was sent.
    contains(&said, &bundle.display().to_string());
    for expected in ["doctor.json", "harnesses.json", "about.txt", "trace"] {
        contains(&said, expected);
    }
    contains(&said, "Nothing was uploaded");
    // The only requests the gateway saw are the reads of the doctor and the session's own.
    assert!(
        rig.gateway
            .requests()
            .iter()
            .all(|r| r.method == "GET" || r.path.starts_with("/v1/chat/completions")),
        "{:?}",
        rig.gateway
            .requests()
            .iter()
            .map(|r| (&r.method, &r.path))
            .collect::<Vec<_>>()
    );
}

#[test]
fn the_bundle_redacts_again_what_a_trace_file_holds() {
    let rig = Rig::new();
    let dir = rig.state().join("traces");
    fs::create_dir_all(&dir).unwrap();
    let stand_in = format!("kenari-router-{}", "ab".repeat(24));
    // A file written by an older kenari, or by hand: it holds a key and a stand-in.
    fs::write(
        dir.join("2999-01-01T00-00-00Z-pi.jsonl"),
        format!("{{\"path\":\"/v1/{stand_in}\",\"error\":\"bad {KEY}\",\"model\":\"{KEY}\"}}\n"),
    )
    .unwrap();
    let bundle = rig.home.path().join("b.tar.gz");
    rig.home
        .kenari(&["trace", "--bundle", "--out", bundle.to_str().unwrap()])
        .assert()
        .success();
    for name in tar_names(&bundle) {
        assert_no_secret(&name, &tar_file(&bundle, &name), &stand_in);
    }
    let trace = tar_file(
        &bundle,
        "kenari-support/trace-2999-01-01T00-00-00Z-pi.jsonl",
    );
    contains(&trace, "kn-****");
    contains(&trace, "kenari-router-****");
}

#[test]
fn a_bundle_without_any_trace_still_works_and_says_how_to_make_one() {
    let rig = Rig::new();
    let bundle = rig.home.path().join("b.tar.gz");
    let assert = rig
        .home
        .kenari(&["trace", "--bundle", "--out", bundle.to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(tar_names(&bundle).len(), 3);
    contains(&stdout(&assert), "no trace yet");
    contains(&stdout(&assert), "kenari trace <harness>");
}

/// M5-9: `--bundle` takes no positional. The file is `--out`, and a harness id after `--bundle`
/// is refused with the right form instead of becoming a file name.
#[test]
fn a_word_after_bundle_is_refused_with_the_form_and_no_file_is_written() {
    let rig = Rig::new();
    let out = rig
        .home
        .kenari(&["trace", "--bundle", "pi"])
        .assert()
        .failure();
    let said = stderr(&out);
    contains(&said, "kenari trace --bundle --out <file>");
    contains(&said, "`pi`");
    assert!(!rig.home.path().join("pi").exists());
    let made: Vec<String> = fs::read_dir(rig.home.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tar.gz") || n == "pi")
        .collect();
    assert!(made.is_empty(), "{made:?}");
    // The file name, with or without a second word, gets the same answer.
    let out = rig
        .home
        .kenari(&["trace", "--bundle", "support.tar.gz"])
        .assert()
        .failure();
    contains(&stderr(&out), "kenari trace --bundle --out <file>");
    assert!(!rig.home.path().join("support.tar.gz").exists());
}

#[test]
fn out_names_the_bundle_and_means_nothing_without_bundle() {
    let rig = Rig::new();
    let path = rig.home.path().join("named.tar.gz");
    rig.home
        .kenari(&["trace", "--bundle", "--out", path.to_str().unwrap()])
        .assert()
        .success();
    assert_eq!(tar_names(&path).len(), 3);
    // `--out=<file>` and `--out` before `--bundle` are the same thing.
    let second = rig.home.path().join("second.tar.gz");
    rig.home
        .kenari(&["trace", "--out", second.to_str().unwrap(), "--bundle"])
        .assert()
        .success();
    assert!(second.exists());
    rig.home
        .kenari(&["trace", "--out", "x.tar.gz", "pi"])
        .assert()
        .failure();
    assert!(!rig.home.path().join("x.tar.gz").exists());
}

#[test]
fn the_bundle_never_replaces_a_file_and_defaults_to_a_name_in_the_working_directory() {
    let rig = Rig::new();
    let existing = rig.home.path().join("mine.tar.gz");
    fs::write(&existing, "precious").unwrap();
    let out = rig
        .home
        .kenari(&["trace", "--bundle", "--out", existing.to_str().unwrap()])
        .assert()
        .failure();
    contains(&stderr(&out), "already exists");
    assert_eq!(fs::read_to_string(&existing).unwrap(), "precious");

    let assert = rig.home.kenari(&["trace", "--bundle"]).assert().success();
    let made: Vec<String> = fs::read_dir(rig.home.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("kenari-support-") && n.ends_with(".tar.gz"))
        .collect();
    assert_eq!(made.len(), 1, "{made:?} / {}", stdout(&assert));
    assert_eq!(tar_names(&rig.home.path().join(&made[0])).len(), 3);
}
