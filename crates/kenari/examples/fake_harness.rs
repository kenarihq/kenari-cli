//! A stand-in for Claude Code and Codex, for the end-to-end tests. Not shipped: it is an
//! example, built by `cargo test`, and run by `tests/e2e.rs` through small wrapper
//! scripts named `claude` and `codex`.
//!
//! It does what the real harnesses do that matters to `kenari`, and nothing else:
//!
//! - answers `--version` (and, for Codex, `login status` and `debug models`) so that
//!   detection works;
//! - reads its configuration from the same places the real one does (`ANTHROPIC_BASE_URL`
//!   and friends for Claude; the `-c key=value` overrides and the generated model
//!   catalog for Codex), and makes real HTTP requests to the address it finds there;
//! - writes a report of what it saw (its whole environment, its arguments, the catalog
//!   file's contents, every response) to `FAKE_HARNESS_REPORT`, for the test to assert on.
//!
//! What it requests comes from the JSON scenario in `FAKE_HARNESS_SCENARIO`:
//!
//! ```json
//! { "requests": [
//!   { "name": "sonnet", "model_env": "ANTHROPIC_DEFAULT_SONNET_MODEL",
//!     "model": "claude-sonnet-4-5", "auth": "env", "capability": true },
//!   { "name": "opus", "model": "claude-opus-4-1", "auth": "native", "capability": true } ] }
//! ```
//!
//! `model_env` names the variable that selects the model when kenari set it, else `model`
//! is used, which is what Claude Code does for a slot kenari left alone. For Codex,
//! `model_override` names the `-c` key that does the same. `headers` adds request
//! headers (Claude Code's request-class hints, for example). `auth` is `env`
//! (the credential kenari put in the environment: Claude's `ANTHROPIC_AUTH_TOKEN` or
//! `ANTHROPIC_API_KEY`), `native` (the user's own login, from `FAKE_NATIVE_TOKEN`) or
//! `none`. `capability` sends the header lines of `ANTHROPIC_CUSTOM_HEADERS`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{json, Value};

fn main() {
    let mut args = std::env::args().skip(1);
    let kind = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    let is_session = !matches!(
        (kind.as_str(), rest.first().map(String::as_str)),
        ("claude" | "codex", Some("--version"))
            | ("codex", Some("login"))
            | ("codex", Some("debug"))
    );
    if !is_session {
        record_probe_env(&kind, &rest);
    }
    match (kind.as_str(), rest.first().map(String::as_str)) {
        ("claude", Some("--version")) => println!("2.1.290 (Claude Code)"),
        ("codex", Some("--version")) => println!("codex-cli 0.144.1"),
        ("codex", Some("login")) => println!("Logged in using ChatGPT"),
        ("codex", Some("debug")) => println!("{}", native_catalog()),
        ("claude" | "codex", _) => session(&kind, &rest),
        _ => {
            eprintln!("fake_harness: unknown kind `{kind}`");
            std::process::exit(64);
        }
    }
}

/// A detection command (`--version`, `login status`, `debug models`) appends the
/// environment it was run with to `FAKE_HARNESS_PROBE_REPORT`, one JSON line each, so a
/// test can assert on what kenari hands the commands it runs before the session.
fn record_probe_env(kind: &str, args: &[String]) {
    let Ok(path) = std::env::var("FAKE_HARNESS_PROBE_REPORT") else {
        return;
    };
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let line = json!({"kind": kind, "args": args, "env": env});
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Codex's own model list, as `codex debug models` prints it: one entry the generated
/// catalog's Kenari entries are cloned from.
fn native_catalog() -> Value {
    json!({ "models": [{
        "slug": "gpt-5",
        "display_name": "GPT-5",
        "description": "native",
        "supported_reasoning_levels": [{"effort": "medium", "description": "medium"}],
        "default_reasoning_level": "medium",
        "visibility": "list",
        "supported_in_api": true,
        "priority": 1,
        "base_instructions": "native instructions",
    }]})
}

fn session(kind: &str, args: &[String]) {
    let scenario: Value = std::env::var("FAKE_HARNESS_SCENARIO")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({"requests": []}));
    let env: BTreeMap<String, String> = std::env::vars().collect();

    let overrides = if kind == "codex" {
        codex_overrides(args)
    } else {
        BTreeMap::new()
    };
    let (base, catalog_path) = match kind {
        "claude" => (env.get("ANTHROPIC_BASE_URL").cloned(), None),
        _ => (
            overrides
                .get("model_providers.kenari_router.base_url")
                .cloned(),
            overrides.get("model_catalog_json").cloned(),
        ),
    };
    // Read while the session runs: the file is gone once kenari has exited.
    let catalog = catalog_path.as_ref().map(|path| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mode = file_mode(path);
        json!({
            "path": path,
            "mode": mode,
            "contents": serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
        })
    });

    let mut responses = Vec::new();
    for request in scenario["requests"].as_array().into_iter().flatten() {
        let Some(base) = &base else {
            responses
                .push(json!({"name": request["name"], "error": "no base url in the environment"}));
            continue;
        };
        responses.push(send(kind, base, request, &env, &overrides));
    }

    let report = json!({
        "kind": kind,
        "args": args,
        "env": env,
        "base_url": base,
        "catalog": catalog,
        "responses": responses,
    });
    if let Ok(path) = std::env::var("FAKE_HARNESS_REPORT") {
        let _ = std::fs::write(
            path,
            serde_json::to_string_pretty(&report).unwrap_or_default(),
        );
    }
    // A session may be told to stop with a chosen code, as a real one is by the user.
    let code: i32 = env
        .get("FAKE_HARNESS_EXIT")
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}

#[cfg(unix)]
fn file_mode(path: &str) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn file_mode(_: &str) -> Option<u32> {
    None
}

/// `-c key=value` pairs, `--config key=value` and `-ckey=value`, with TOML string values
/// unquoted.
fn codex_overrides(args: &[String]) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let pair = match args[i].as_str() {
            "-c" | "--config" => {
                i += 1;
                args.get(i).map(String::as_str)
            }
            other => other.strip_prefix("-c").filter(|r| !r.is_empty()),
        };
        if let Some((key, value)) = pair.and_then(|p| p.split_once('=')) {
            let value = serde_json::from_str::<String>(value).unwrap_or_else(|_| value.to_string());
            found.insert(key.trim().to_string(), value);
        }
        i += 1;
    }
    found
}

fn send(
    kind: &str,
    base: &str,
    request: &Value,
    env: &BTreeMap<String, String>,
    overrides: &BTreeMap<String, String>,
) -> Value {
    let name = request["name"].clone();
    let model = request["model_env"]
        .as_str()
        .and_then(|var| env.get(var))
        .cloned()
        .or_else(|| {
            request["model_override"]
                .as_str()
                .and_then(|key| overrides.get(key))
                .cloned()
        })
        .or_else(|| request["model"].as_str().map(str::to_string))
        .unwrap_or_default();
    let (path, mut body) = match kind {
        "claude" => (
            "/v1/messages",
            json!({"model": model, "max_tokens": 16, "messages": [{"role": "user", "content": "hi"}]}),
        ),
        _ => ("/responses", json!({"model": model, "input": "hi"})),
    };
    if let Some(effort) = request.get("effort") {
        body["output_config"] = json!({ "effort": effort });
    }
    let path = request["path"].as_str().unwrap_or(path);

    let mut headers: Vec<(String, String)> = vec![
        ("content-type".into(), "application/json".into()),
        ("anthropic-version".into(), "2023-06-01".into()),
    ];
    match request["auth"].as_str().unwrap_or("none") {
        "env" => {
            if let Some(token) = env.get("ANTHROPIC_AUTH_TOKEN") {
                headers.push(("authorization".into(), format!("Bearer {token}")));
            }
            if let Some(key) = env.get("ANTHROPIC_API_KEY") {
                headers.push(("x-api-key".into(), key.clone()));
            }
        }
        "native" => {
            if let Some(token) = env.get("FAKE_NATIVE_TOKEN") {
                headers.push(("authorization".into(), format!("Bearer {token}")));
            }
        }
        _ => {}
    }
    for (name, value) in request["headers"].as_object().into_iter().flatten() {
        headers.push((name.clone(), value.as_str().unwrap_or_default().to_string()));
    }
    if request["capability"].as_bool().unwrap_or(false) {
        for line in env
            .get("ANTHROPIC_CUSTOM_HEADERS")
            .map(String::as_str)
            .unwrap_or("")
            .lines()
        {
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
    }
    let url = format!("{}{path}", base.trim_end_matches('/'));
    match http_post(&url, &headers, &body.to_string()) {
        Ok((status, text)) => json!({
            "name": name,
            "model": model,
            "status": status,
            "body": serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
        }),
        Err(error) => json!({"name": name, "model": model, "error": error}),
    }
}

/// One `POST` over a plain socket, `connection: close`, the body decoded.
fn http_post(url: &str, headers: &[(String, String)], body: &str) -> Result<(u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("only http is supported")?;
    let (authority, path) = rest
        .split_once('/')
        .map_or((rest, String::new()), |(a, p)| (a, format!("/{p}")));
    let mut stream =
        TcpStream::connect(authority).map_err(|e| format!("connect {authority}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .map_err(|e| e.to_string())?;
    let mut text = format!("POST {path} HTTP/1.1\r\nhost: {authority}\r\nconnection: close\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!("content-length: {}\r\n\r\n{body}", body.len()));
    stream
        .write_all(text.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no response head")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("no status line")?;
    let payload = &raw[split + 4..];
    let payload = if head.contains("transfer-encoding: chunked") {
        dechunk(payload)
    } else {
        payload.to_vec()
    };
    Ok((status, String::from_utf8_lossy(&payload).into_owned()))
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line_end) = data.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&data[..line_end])
            .ok()
            .and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok())
            .unwrap_or(0);
        data = &data[line_end + 2..];
        if size == 0 || data.len() < size {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = data.get(size + 2..).unwrap_or(&[]);
    }
    out
}
