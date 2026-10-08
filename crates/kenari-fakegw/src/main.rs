//! `kenari-fakegw`: the fake gateway as a process, for the canary.
//!
//! ```text
//! kenari-fakegw --fixture models.json [--port N] [--record out.jsonl]
//!               [--script echo | text:<reply> | tool:<name>:<json arguments>]
//!               [--login-key-kind cli|dashboard] [--child-key-cap N] [--mint-limit N]
//! ```
//!
//! Prints `listening on http://127.0.0.1:<port>` on stdout once it accepts connections
//! (the canary reads that line to learn the port when `--port` is 0 or omitted), then
//! serves until SIGINT or SIGTERM.

use std::path::PathBuf;
use std::process::ExitCode;

use kenari_fakegw::{FakeGateway, LoginKind, Options, Script};

const USAGE: &str =
    "usage: kenari-fakegw --fixture <models.json> [--port <n>] [--record <out.jsonl>] \
[--script echo|text:<reply>|tool:<name>:<json arguments>] \
[--login-key-kind cli|dashboard] [--child-key-cap <n>] [--mint-limit <n>]";

#[derive(Debug)]
struct Args {
    fixture: PathBuf,
    port: u16,
    record: Option<PathBuf>,
    script: Script,
    login_kind: LoginKind,
    child_cap: Option<usize>,
    mint_limit: Option<u32>,
}

fn parse_script(s: &str) -> Result<Script, String> {
    if s == "echo" {
        return Ok(Script::Echo);
    }
    if let Some(text) = s.strip_prefix("text:") {
        return Ok(Script::Text(text.to_owned()));
    }
    if let Some(rest) = s.strip_prefix("tool:") {
        let (name, args) = rest
            .split_once(':')
            .ok_or("--script tool: needs `tool:<name>:<json arguments>`")?;
        if name.is_empty() {
            return Err("--script tool: the tool name is empty".to_owned());
        }
        let arguments = serde_json::from_str(args)
            .map_err(|e| format!("--script tool: arguments are not valid JSON: {e}"))?;
        return Ok(Script::ToolCall {
            name: name.to_owned(),
            arguments,
        });
    }
    Err(format!(
        "unknown --script `{s}`; use echo, text:<reply> or tool:<name>:<json arguments>"
    ))
}

fn parse_args(argv: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut fixture = None;
    let mut port = 0u16;
    let mut record = None;
    let mut script = Script::Echo;
    let mut login_kind = LoginKind::CliLogin;
    let mut child_cap = None;
    let mut mint_limit = None;
    let mut argv = argv;
    while let Some(flag) = argv.next() {
        let mut value = |name: &str| argv.next().ok_or(format!("{name} needs a value"));
        match flag.as_str() {
            "--fixture" => fixture = Some(PathBuf::from(value("--fixture")?)),
            "--port" => {
                let v = value("--port")?;
                port = v
                    .parse()
                    .map_err(|_| format!("--port `{v}` is not a port number (0-65535)"))?;
            }
            "--record" => record = Some(PathBuf::from(value("--record")?)),
            "--script" => script = parse_script(&value("--script")?)?,
            "--login-key-kind" => {
                login_kind = match value("--login-key-kind")?.as_str() {
                    "cli" => LoginKind::CliLogin,
                    "dashboard" => LoginKind::Dashboard,
                    other => {
                        return Err(format!(
                            "--login-key-kind `{other}` is not cli or dashboard"
                        ))
                    }
                };
            }
            "--child-key-cap" => {
                let v = value("--child-key-cap")?;
                child_cap = Some(
                    v.parse()
                        .map_err(|_| format!("--child-key-cap `{v}` is not a number"))?,
                );
            }
            "--mint-limit" => {
                let v = value("--mint-limit")?;
                mint_limit = Some(
                    v.parse()
                        .map_err(|_| format!("--mint-limit `{v}` is not a number"))?,
                );
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(Args {
        fixture: fixture.ok_or("--fixture is required")?,
        port,
        record,
        script,
        login_kind,
        child_cap,
        mint_limit,
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("kenari-fakegw: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kenari-fakegw: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<(), String> {
    let raw = std::fs::read_to_string(&args.fixture)
        .map_err(|e| format!("cannot read fixture {}: {e}", args.fixture.display()))?;
    let models_fixture = serde_json::from_str(&raw)
        .map_err(|e| format!("fixture {} is not valid JSON: {e}", args.fixture.display()))?;

    let mut gw = FakeGateway::builder(Options {
        models_fixture,
        script: args.script,
    })
    .port(args.port)
    .login_key_kind(args.login_kind);
    if let Some(cap) = args.child_cap {
        gw = gw.child_key_cap(cap);
    }
    if let Some(limit) = args.mint_limit {
        gw = gw.mint_limit_per_minute(limit);
    }
    if let Some(path) = args.record {
        gw = gw.record_to(path);
    }
    let handle = gw
        .spawn()
        .map_err(|e| format!("cannot start on 127.0.0.1:{}: {e}", args.port))?;
    println!("listening on {}", handle.url());

    wait_for_signal().await;
    handle.shutdown();
    Ok(())
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let Ok(mut term) = signal(SignalKind::terminate()) else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Result<Args, String> {
        parse_args(s.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn parses_full_command_line() {
        let a = args(&[
            "--port",
            "4010",
            "--fixture",
            "m.json",
            "--record",
            "o.jsonl",
            "--script",
            "text:hi: there",
        ])
        .unwrap();
        assert_eq!(a.port, 4010);
        assert_eq!(a.fixture, PathBuf::from("m.json"));
        assert_eq!(a.record, Some(PathBuf::from("o.jsonl")));
        assert_eq!(a.script, Script::Text("hi: there".into()));
    }

    #[test]
    fn the_login_key_can_start_as_a_dashboard_key_and_the_limits_are_flags() {
        let a = args(&[
            "--fixture",
            "m.json",
            "--login-key-kind",
            "dashboard",
            "--child-key-cap",
            "2",
            "--mint-limit",
            "5",
        ])
        .unwrap();
        assert_eq!(a.login_kind, LoginKind::Dashboard);
        assert_eq!((a.child_cap, a.mint_limit), (Some(2), Some(5)));
        let d = args(&["--fixture", "m.json"]).unwrap();
        assert_eq!(
            (d.login_kind, d.child_cap, d.mint_limit),
            (LoginKind::CliLogin, None, None)
        );
        assert!(args(&["--fixture", "m", "--login-key-kind", "x"])
            .unwrap_err()
            .contains("cli or dashboard"));
        assert!(args(&["--fixture", "m", "--child-key-cap", "x"])
            .unwrap_err()
            .contains("not a number"));
    }

    #[test]
    fn defaults_to_echo_and_ephemeral_port() {
        let a = args(&["--fixture", "m.json"]).unwrap();
        assert_eq!((a.port, a.script), (0, Script::Echo));
    }

    #[test]
    fn tool_script_splits_name_from_json_arguments() {
        let s = parse_script(r#"tool:read_file:{"path":"a:b"}"#).unwrap();
        assert_eq!(
            s,
            Script::ToolCall {
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a:b"})
            }
        );
    }

    #[test]
    fn rejects_bad_input_with_a_message_that_says_what_to_fix() {
        assert!(args(&[]).unwrap_err().contains("--fixture is required"));
        assert!(args(&["--fixture"]).unwrap_err().contains("needs a value"));
        assert!(args(&["--fixture", "m", "--port", "99999"])
            .unwrap_err()
            .contains("not a port"));
        assert!(args(&["--fixture", "m", "--bogus"])
            .unwrap_err()
            .contains("unknown argument"));
        assert!(parse_script("nope")
            .unwrap_err()
            .contains("unknown --script"));
        assert!(parse_script("tool:x").unwrap_err().contains("tool:<name>"));
        assert!(parse_script("tool:x:{")
            .unwrap_err()
            .contains("not valid JSON"));
        assert!(parse_script("tool::{}").unwrap_err().contains("empty"));
    }
}
