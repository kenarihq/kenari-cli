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
//! Four more kinds stand in for one harness of each launch strategy family that is not the
//! router. Each reads what the real one reads and reports it, so a test can see what the
//! plan put where the harness looks:
//!
//! - `opencode` (Env): `OPENCODE_CONFIG_CONTENT` and the key variable its `env` list names
//!   (a name made for the launch, R81);
//! - `qwen` (Overlay): the temp file `QWEN_CODE_SYSTEM_SETTINGS_PATH` names, read while the
//!   session runs, with its mode;
//! - `aider` (Flags): `--model`, `--openai-api-base` and the three files its flags name
//!   (`--model-metadata-file`, `--env-file`, `--model-settings-file`);
//! - `pi` (ShadowHome): the directory `PI_CODING_AGENT_DIR` names: a listing of what is
//!   linked and what is a file of its own, the Kenari `models.json`, and the user's
//!   `settings.json` read through the link. The scenario's `actions` make it save files
//!   the way real programs do: `atomic_save` (write a temporary beside the file and rename
//!   it over, which replaces the link), `create` (a new file), `append_linked` (write
//!   through a linked directory), `edit_owned` (write into the file the plan owns).
//!
//! A seventh kind, `gateway`, stands in for a harness under the R90 key boundary: it reads
//! the router's address from `GW_URL` and its credential from the variable `GW_TOKEN_VAR`
//! names (holding the launch's stand-in), and sends the scenario's `requests`, each of
//! which may override the credential (`"key": "<text>"`) or send none (`"no_key": true`).
//!
//! These kinds send one chat request to the base URL they find, with the key they were
//! given and the attribution header the plan configured, unless the scenario lists
//! `requests` of its own.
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
//! `none`. `capability` sends the header lines of `ANTHROPIC_CUSTOM_HEADERS`. For Codex it
//! is on unless the request says `false`: Codex builds the headers of its provider's
//! `env_http_headers` (a `-c` override naming `header = "VARIABLE"` pairs) from the
//! environment on every request, native ones included (R93).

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
        (
            "claude" | "codex" | "opencode" | "qwen" | "aider" | "pi" | "gateway",
            Some("--version")
        ) | ("codex", Some("login"))
            | ("codex", Some("debug"))
    );
    if !is_session {
        record_probe_env(&kind, &rest);
    }
    match (kind.as_str(), rest.first().map(String::as_str)) {
        ("claude", Some("--version")) => println!("2.1.290 (Claude Code)"),
        ("codex", Some("--version")) => println!("codex-cli 0.144.1"),
        ("opencode", Some("--version")) => println!("1.18.35"),
        ("qwen", Some("--version")) => println!("0.25.0"),
        ("aider", Some("--version")) => println!("aider 0.86.2"),
        ("pi", Some("--version")) => println!("1.0.4"),
        ("gateway", Some("--version")) => println!("1.0.0"),
        ("opencode" | "qwen" | "aider" | "pi" | "gateway", _) => family_session(&kind, &rest),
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

    let mut report = json!({
        "kind": kind,
        "args": args,
        "env": env,
        "base_url": base,
        "catalog": catalog,
        "responses": responses,
    });
    boundary_probe(&mut report);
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
    if kind == "codex" && request["capability"].as_bool() != Some(false) {
        let table = overrides
            .get("model_providers.kenari_router.env_http_headers")
            .map(String::as_str)
            .unwrap_or("");
        for pair in table
            .trim_matches(|c| c == '{' || c == '}' || c == ' ')
            .split(',')
        {
            // `"x-kenari-capability" = "VARIABLE"`
            let quoted: Vec<&str> = pair.split('"').skip(1).step_by(2).collect();
            if let [header, variable] = quoted[..] {
                if let Some(value) = env.get(variable).filter(|v| !v.is_empty()) {
                    headers.push((header.to_string(), value.clone()));
                }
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

// ---- one stand-in per strategy family ----

/// What a file looked like to the session: where it was, its mode, its text.
fn file_report(path: &str) -> Value {
    json!({
        "path": path,
        "mode": file_mode(path),
        "contents": std::fs::read_to_string(path).ok(),
    })
}

/// The chat request a harness sends once it has found its endpoint: the model, the key,
/// and the headers its configuration names.
fn chat_request(
    base: &str,
    model: &str,
    key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Value {
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let mut all: Vec<(String, String)> = vec![("content-type".into(), "application/json".into())];
    if let Some(key) = key {
        all.push(("authorization".into(), format!("Bearer {key}")));
    }
    all.extend(headers.iter().map(|(k, v)| (k.clone(), v.clone())));
    let body = json!({"model": model, "messages": [{"role": "user", "content": "hi"}]});
    match http_post(&url, &all, &body.to_string()) {
        Ok((status, text)) => json!({
            "name": "chat", "model": model, "url": url, "status": status,
            "body": serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
        }),
        Err(error) => json!({"name": "chat", "model": model, "url": url, "error": error}),
    }
}

/// Base URL, model id, key and headers of the one request a family session makes.
type Target = (String, String, Option<String>, BTreeMap<String, String>);

fn family_session(kind: &str, args: &[String]) {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let scenario: Value = env
        .get("FAKE_HARNESS_SCENARIO")
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}));
    let mut report = json!({ "kind": kind, "args": args, "env": env });
    // (base url, model id, key, headers) the one request is made with.
    let mut target: Option<Target> = None;

    match kind {
        "opencode" => {
            let config: Value = env
                .get("OPENCODE_CONFIG_CONTENT")
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(Value::Null);
            report["config"] = config.clone();
            let model = config["model"].as_str().unwrap_or_default();
            let model = model.strip_prefix("kenari/").unwrap_or(model).to_string();
            let provider = &config["provider"]["kenari"];
            let headers = string_map(&provider["options"]["headers"]);
            // The key is in the variable the provider's `env` list names, as OpenCode
            // finds it.
            let key_var = provider["env"][0].as_str().unwrap_or_default().to_string();
            report["key_var"] = json!(key_var);
            if let Some(base) = provider["api"].as_str() {
                target = Some((base.to_string(), model, env.get(&key_var).cloned(), headers));
            }
        }
        "qwen" => {
            let path = env
                .get("QWEN_CODE_SYSTEM_SETTINGS_PATH")
                .cloned()
                .unwrap_or_default();
            let file = file_report(&path);
            let settings: Value = file["contents"]
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(Value::Null);
            report["settings_file"] = file;
            let model = settings["model"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let entry = ["openai", "anthropic"]
                .iter()
                .flat_map(|g| {
                    settings["modelProviders"][g]
                        .as_array()
                        .into_iter()
                        .flatten()
                })
                .find(|m| m["id"] == model.as_str())
                .cloned()
                .unwrap_or(Value::Null);
            report["key_var"] = entry["envKey"].clone();
            if let Some(base) = entry["baseUrl"].as_str() {
                let key = entry["envKey"]
                    .as_str()
                    .and_then(|name| env.get(name))
                    .cloned();
                let headers = string_map(&entry["generationConfig"]["customHeaders"]);
                target = Some((base.to_string(), model, key, headers));
            }
        }
        "aider" => {
            let flag = |name: &str| {
                args.iter()
                    .position(|a| a == name)
                    .and_then(|i| args.get(i + 1))
                    .cloned()
            };
            for (name, field) in [
                ("--model-metadata-file", "metadata_file"),
                ("--env-file", "env_file"),
                ("--model-settings-file", "settings_file"),
            ] {
                if let Some(path) = flag(name) {
                    report[field] = file_report(&path);
                }
            }
            let model = flag("--model").unwrap_or_default();
            let model = model.strip_prefix("openai/").unwrap_or(&model).to_string();
            // The settings file is a list of model settings; `extra_headers` is what Aider
            // hands to the client.
            let settings: Value = report["settings_file"]["contents"]
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(Value::Null);
            let headers = string_map(&settings[0]["extra_params"]["extra_headers"]);
            // Aider loads the env file over the environment, so its key is the one used.
            let env_file_key = report["env_file"]["contents"]
                .as_str()
                .and_then(|text| text.lines().find_map(|l| l.strip_prefix("OPENAI_API_KEY=")))
                .map(str::to_string);
            if let Some(base) = flag("--openai-api-base") {
                target = Some((
                    base,
                    model,
                    env_file_key.or_else(|| env.get("OPENAI_API_KEY").cloned()),
                    headers,
                ));
            }
        }
        "pi" => {
            let dir = env.get("PI_CODING_AGENT_DIR").cloned().unwrap_or_default();
            report["dir"] = json!(dir);
            report["listing"] = listing(&dir);
            report["models_file"] = file_report(&format!("{dir}/models.json"));
            // `apiKey` is a reference to a variable (`$NAME`), resolved here as Pi
            // resolves it. No file of the session's own may hold the key: it is in the
            // environment only.
            let reference = report["models_file"]["contents"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .and_then(|doc| {
                    doc["providers"]["kenari"]["apiKey"]
                        .as_str()
                        .map(str::to_string)
                });
            let key_var = reference
                .as_deref()
                .and_then(|r| r.strip_prefix('$'))
                .unwrap_or_default()
                .to_string();
            report["key_var"] = json!(key_var);
            report["files_with_the_key"] = json!(env
                .get(&key_var)
                .map(|key| files_containing(std::path::Path::new(&dir), key))
                .unwrap_or_default());
            // The user's own file, read through the link the plan left in place.
            report["settings_before"] =
                json!(std::fs::read_to_string(format!("{dir}/settings.json")).ok());
            let models: Value = report["models_file"]["contents"]
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(Value::Null);
            let provider = &models["providers"]["kenari"];
            let flag = |name: &str| {
                args.iter()
                    .position(|a| a == name)
                    .and_then(|i| args.get(i + 1))
                    .cloned()
            };
            // `apiKey` is a reference to a variable, resolved here as Pi resolves it.
            let key = provider["apiKey"]
                .as_str()
                .and_then(|r| r.strip_prefix('$'))
                .and_then(|name| env.get(name))
                .cloned();
            if let (Some(base), Some(model)) = (provider["baseUrl"].as_str(), flag("--model")) {
                target = Some((
                    base.to_string(),
                    model,
                    key,
                    string_map(&provider["headers"]),
                ));
            }
            let mut done = Vec::new();
            for action in scenario["actions"].as_array().into_iter().flatten() {
                done.push(pi_action(&dir, action));
            }
            report["actions"] = json!(done);
        }
        "gateway" => {
            let token_var = env.get("GW_TOKEN_VAR").cloned().unwrap_or_default();
            report["token_var"] = json!(token_var);
            if let Some(base) = env.get("GW_URL") {
                target = Some((
                    base.clone(),
                    "glm-5-2".to_string(),
                    env.get(&token_var).cloned(),
                    BTreeMap::new(),
                ));
            }
        }
        _ => {}
    }

    let mut responses = Vec::new();
    for request in scenario["requests"].as_array().into_iter().flatten() {
        if let Some((base, model, key, headers)) = &target {
            let model = request["model"].as_str().unwrap_or(model);
            let key = if request["no_key"].as_bool().unwrap_or(false) {
                None
            } else {
                request["key"].as_str().map(str::to_string).or(key.clone())
            };
            let mut response = chat_request(base, model, key.as_deref(), headers);
            if let Some(name) = request.get("name") {
                response["name"] = name.clone();
            }
            responses.push(response);
        }
    }
    if scenario["requests"].is_null() {
        responses.push(match &target {
            Some((base, model, key, headers)) => chat_request(base, model, key.as_deref(), headers),
            None => json!({"name": "chat", "error": "no endpoint found in the configuration"}),
        });
    }
    report["responses"] = json!(responses);
    boundary_probe(&mut report);
    if let Ok(path) = std::env::var("FAKE_HARNESS_REPORT") {
        let _ = std::fs::write(
            path,
            serde_json::to_string_pretty(&report).unwrap_or_default(),
        );
    }
    let code: i32 = env
        .get("FAKE_HARNESS_EXIT")
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}

/// R90: what the session could read of the Kenari key. With `FAKE_HARNESS_NEEDLE_FILE` naming
/// a file that holds the key (a path, not the key, so the key is not in the environment the
/// session is checked for), the report says which files under `$KENARI_HOME/run` hold it
/// (links not followed: a mirrored entry is the user's own file) and whether it is in this
/// process's own environment or command line as the system holds them (`process_image`).
fn boundary_probe(report: &mut Value) {
    let Some(needle) = std::env::var("FAKE_HARNESS_NEEDLE_FILE")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
    else {
        return;
    };
    let run_dir = std::env::var("KENARI_HOME")
        .map(|home| std::path::PathBuf::from(home).join("run"))
        .unwrap_or_default();
    let hit = |image: Option<Vec<u8>>| {
        image.map(|raw| raw.windows(needle.len()).any(|w| w == needle.as_bytes()))
    };
    report["boundary"] = json!({
        "run_dir_hits": files_containing(&run_dir, &needle),
        "environ_hit": hit(process_image(Image::Environment)),
        "cmdline_hit": hit(process_image(Image::CommandLine)),
    });
}

/// The two halves of what a process can read about itself.
#[derive(Clone, Copy)]
enum Image {
    Environment,
    CommandLine,
}

/// This process's environment or command line as the system holds it, the way a harness's own
/// shell tool or a `{file:/proc/self/environ}` substitution would read it. `None` when the
/// system gives no way to read it, which the tests treat as a failure rather than as "no hit".
///
/// - Linux: `/proc/self/environ` and `/proc/self/cmdline`.
/// - macOS: there is no `/proc`; `ps -E` is what any process of the same user uses to see
///   another's environment after its command line.
/// - Windows: the environment block and the command line live in the process's own memory;
///   the standard library reads exactly those two.
#[cfg(not(any(target_os = "macos", windows)))]
fn process_image(which: Image) -> Option<Vec<u8>> {
    let name = match which {
        Image::Environment => "environ",
        Image::CommandLine => "cmdline",
    };
    std::fs::read(format!("/proc/self/{name}")).ok()
}

#[cfg(target_os = "macos")]
fn process_image(which: Image) -> Option<Vec<u8>> {
    let mut ps = std::process::Command::new("/bin/ps");
    ps.args(["-ww"]);
    if matches!(which, Image::Environment) {
        ps.arg("-E");
    }
    ps.args(["-o", "command=", "-p", &std::process::id().to_string()]);
    let out = ps.output().ok().filter(|o| o.status.success())?;
    (!out.stdout.is_empty()).then_some(out.stdout)
}

#[cfg(windows)]
fn process_image(which: Image) -> Option<Vec<u8>> {
    let mut raw = Vec::new();
    match which {
        Image::Environment => {
            for (name, value) in std::env::vars_os() {
                raw.extend_from_slice(name.to_string_lossy().as_bytes());
                raw.push(b'=');
                raw.extend_from_slice(value.to_string_lossy().as_bytes());
                raw.push(0);
            }
        }
        Image::CommandLine => {
            for arg in std::env::args_os() {
                raw.extend_from_slice(arg.to_string_lossy().as_bytes());
                raw.push(0);
            }
        }
    }
    Some(raw)
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect()
}

/// Each entry of `dir`: `link` when it is a symlink (a mirrored entry of the real home),
/// `dir` or `file` otherwise (something the plan wrote or the session made itself).
fn listing(dir: &str) -> Value {
    let mut out = serde_json::Map::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let kind = match entry.file_type() {
            Ok(t) if t.is_symlink() => "link",
            Ok(t) if t.is_dir() => "dir",
            _ => "file",
        };
        out.insert(
            entry.file_name().to_string_lossy().into_owned(),
            json!(kind),
        );
    }
    Value::Object(out)
}

/// One thing a real program does to its home while it runs.
fn pi_action(dir: &str, action: &Value) -> Value {
    let name = action["file"].as_str().unwrap_or_default();
    let text = action["text"].as_str().unwrap_or_default();
    let path = format!("{dir}/{name}");
    let result: std::io::Result<()> = match action["do"].as_str().unwrap_or_default() {
        // Write-temp-then-rename: the file is a plain file in the shadow afterwards.
        "atomic_save" => {
            let temp = format!("{path}.tmp-{}", std::process::id());
            std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, &path))
        }
        "create" => std::fs::write(&path, text),
        // Through a linked directory: lands in the real one.
        "append_linked" => std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(text.as_bytes())),
        // In place, in a file the plan wrote.
        "edit_owned" => std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(text.as_bytes())),
        other => Err(std::io::Error::other(format!("unknown action {other}"))),
    };
    json!({"do": action["do"], "file": name, "error": result.err().map(|e| e.to_string())})
}

/// The files under `dir` (links not followed) whose text contains `needle`.
fn files_containing(dir: &std::path::Path, needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            found.extend(files_containing(&entry.path(), needle));
        } else if kind.is_file()
            && std::fs::read_to_string(entry.path()).is_ok_and(|text| text.contains(needle))
        {
            found.push(entry.path().to_string_lossy().into_owned());
        }
    }
    found
}
