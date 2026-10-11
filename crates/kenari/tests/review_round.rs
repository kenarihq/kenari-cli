//! The R90 review round, through the real binary: kenari's own directory is not in a Goose
//! mirror (R91), a variable holding the key is not passed (R92), the shell's proxy does not
//! catch the router's loopback traffic (R94), a placeholder in the person's own arguments is
//! their mistake (R99), and what `kenari env` says (R100). The tool is a shell script.

#![cfg(unix)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;

/// Where kenari keeps its config when it is not told otherwise, and so the directory it sits
/// in: `~/.config` on Linux, `~/Library/Application Support` on macOS.
fn config_parent(home: &Home) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.path().join("Library/Application Support")
    } else {
        home.path().join(".config")
    }
}

/// `kenari <args>` in the normal layout: no `KENARI_HOME`, so kenari's config is `kenari` in
/// the directory the tools keep theirs in. On Linux that is `~/.config` for both. macOS puts
/// kenari's config in `~/Library/Application Support` while Goose reads `~/.config`, so there
/// `XDG_CONFIG_HOME` points Goose at the same directory kenari is in: the situation the test
/// is about (a mirror of a directory that holds kenari's own).
fn xdg_kenari(home: &Home, bin: &Path, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = home.std_command(args);
    cmd.env_remove("KENARI_HOME").env("PATH", path_with(bin));
    if cfg!(target_os = "macos") {
        cmd.env("XDG_CONFIG_HOME", config_parent(home));
    }
    assert_cmd::Command::from_std(cmd)
}

/// `bin` first, then the system's own directories (the scripts use `ls`, `curl` and `touch`).
fn path_with(bin: &Path) -> PathBuf {
    PathBuf::from(std::env::join_paths([bin, Path::new("/usr/bin"), Path::new("/bin")]).unwrap())
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn a_goose_launch_in_the_normal_layout_mirrors_the_config_without_kenaris_directory() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let report = home.path().join("listing.txt");
    let bin = home.bin_with_script(
        "goose",
        r#"
if [ "$1" = "--version" ]; then echo 1.53.0; exit 0; fi
{
  ls -A "$XDG_CONFIG_HOME"
  echo "== kenari"
  ls -A "$XDG_CONFIG_HOME/kenari" 2>&1
  echo "== credentials"
  cat "$XDG_CONFIG_HOME/kenari/credentials" 2>&1
} > "$REPORT"
exit 0
"#,
    );
    xdg_kenari(&home, &bin, &["login", "--api-key"])
        .write_stdin(format!("{KEY}\n"))
        .assert()
        .success();
    let credentials = config_parent(&home).join("kenari/credentials");
    assert!(credentials.exists(), "the key is in the normal layout");
    fs::create_dir_all(config_parent(&home).join("other")).unwrap();
    fs::write(config_parent(&home).join("other/a"), "a").unwrap();
    xdg_kenari(
        &home,
        &bin,
        &["run", "goose", "--model", "glm-5-2", "--", "session"],
    )
    .env("REPORT", &report)
    .assert()
    .success();
    let text = fs::read_to_string(&report).unwrap();
    let (listing, rest) = text.split_once("== kenari").unwrap();
    assert!(listing.lines().any(|l| l == "other"), "{text}");
    assert!(
        !listing.lines().any(|l| l == "kenari"),
        "kenari's directory is in the mirror: {text}"
    );
    assert!(rest.contains("No such file or directory"), "{text}");
    assert!(!text.contains(KEY), "the harness read the key: {text}");
    // The real credentials are as they were.
    assert!(fs::read_to_string(&credentials).unwrap().contains(KEY));
}

#[test]
fn a_placeholder_in_an_argument_the_person_typed_is_their_mistake_and_the_tool_never_starts() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    let marker = home.path().join("started");
    let bin = home.bin_with_script(
        "aider",
        &format!(
            "if [ \"$1\" = \"--version\" ]; then echo 0.86.2; exit 0; fi\ntouch {}",
            marker.display()
        ),
    );
    for placeholder in [
        "{{kenari:api-key}}",
        "{{kenari:stand-in}}",
        "{{kenari:router-url}}",
    ] {
        let message = format!("what does {placeholder} mean");
        let out = home
            .kenari_with_path(
                &path_with(&bin),
                &[
                    "run",
                    "aider",
                    "--model",
                    "glm-5-2",
                    "--",
                    "--message",
                    &message,
                ],
            )
            .assert()
            .failure();
        let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
        assert!(stderr.contains("argument"), "{stderr}");
        assert!(stderr.to_lowercase().contains("remove"), "{stderr}");
        assert!(!stderr.contains("bug in kenari"), "{stderr}");
        assert!(!stderr.contains(KEY), "{stderr}");
        assert!(!marker.exists(), "the tool started");
    }
}

#[test]
fn a_variable_that_holds_the_key_is_not_passed_and_the_note_names_the_variable_only() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    let report = home.path().join("env.txt");
    let bin = home.bin_with_script(
        "aider",
        r#"
if [ "$1" = "--version" ]; then echo 0.86.2; exit 0; fi
{ echo "headers=[${MY_AUTH_HEADERS-unset}]"; echo "keep=[${KEEP_ME-unset}]"; } > "$REPORT"
"#,
    );
    let out = home
        .kenari_with_path(&path_with(&bin), &["run", "aider", "--model", "glm-5-2"])
        .env("REPORT", &report)
        .env("MY_AUTH_HEADERS", format!("Authorization: Bearer {KEY}"))
        .env("KEEP_ME", "kept")
        .assert()
        .success();
    assert_eq!(lines(&report), ["headers=[unset]", "keep=[kept]"]);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(stderr.contains("MY_AUTH_HEADERS"), "{stderr}");
    assert!(
        !stderr.contains(KEY) && !stderr.contains("Bearer"),
        "{stderr}"
    );
}

/// The harness talks to the router with `curl`, which honours `HTTP_PROXY`. A shell that
/// proxies everything would send the router's loopback address to the proxy.
#[test]
fn a_harness_reaches_the_router_although_the_shell_sends_everything_through_a_proxy() {
    if !Path::new("/usr/bin/curl").exists() {
        eprintln!("skipped: no curl");
        return;
    }
    let gateway = fake_gateway();
    // By name, so `NO_PROXY=localhost` lets kenari itself (and the router's upstream) reach
    // it while the shell still sends every other address, the router's included, to the
    // proxy.
    let home = Home::with_gateway(&gateway.url().replace("127.0.0.1", "localhost"));
    home.login();
    let report = home.path().join("curl.txt");
    // Port 1 refuses connections: a request that is sent to the proxy fails at once.
    let bin = home.bin_with_script(
        "aider",
        r#"
if [ "$1" = "--version" ]; then echo 0.86.2; exit 0; fi
body='{"model":"glm-5-2","messages":[{"role":"user","content":"hi"}]}'
call() {
  "$@" curl -s -o /dev/null -w '%{http_code}' --max-time 10 \
    -H "Authorization: Bearer $OPENAI_API_KEY" -H 'Content-Type: application/json' \
    -d "$body" "$OPENAI_API_BASE/chat/completions"
}
{
  echo "no_proxy=[$NO_PROXY]"
  # The control: without the exemption the proxy variables do catch the request.
  echo "control=$(call env -u NO_PROXY -u no_proxy)"
  echo "direct=$(call env)"
} > "$REPORT"
"#,
    );
    home.kenari_with_path(&path_with(&bin), &["run", "aider", "--model", "glm-5-2"])
        .env("REPORT", &report)
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "localhost")
        .assert()
        .success();
    let seen = lines(&report);
    // The person's entry first, then loopback.
    assert_eq!(seen[0], "no_proxy=[localhost,127.0.0.1,::1]", "{seen:?}");
    assert_eq!(
        seen[1], "control=000",
        "the proxy variables had no effect: {seen:?}"
    );
    assert_eq!(seen[2], "direct=200", "{seen:?}");
    let chats: Vec<_> = gateway
        .requests()
        .into_iter()
        .filter(|r| r.path == "/v1/chat/completions")
        .collect();
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert_eq!(chats[0].header("authorization"), Some("kn-****"));
}

#[test]
fn kenari_env_describes_the_stand_in_and_the_router_not_a_key_variable() {
    let home = Home::new();
    let out = home.kenari(&["env", "--shell", "sh"]).assert().success();
    let text = stdout(&out);
    contains(&text, "stand-in");
    contains(&text, "router");
    lacks(&text, "KENARI_API_KEY");
    lacks(&text, "kn-");
    // Only comments say anything about keys; the rest are exports of the gateway's address.
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        assert!(line.starts_with("export KENARI_"), "{line}");
    }
}
