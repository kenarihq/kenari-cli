//! `kenari tools` and `kenari tool <name>`: the tools of kenari Connect, the MCP server, run
//! from the shell (DESIGN.md §7). Ported from the retired `kenari-connect` binary, whose
//! behaviour this keeps: the list from `GET /v1/tools`, cached for 5 minutes; a call as
//! JSON-RPC `tools/call` to `POST /mcp`; the result's text on stdout and its files saved under
//! `--out`.
//!
//! Exit codes: 0 ok, 1 any other error, 2 bad arguments or an unknown tool, 3 no key or a
//! rejected one, 4 out of balance or over a spend cap. A tool's refusal says which through
//! `_meta["kenari.id/error"].code`; the words of the result alone decide nothing.

mod args;

use std::borrow::Cow;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kenari_core::credentials::ApiKey;
use kenari_core::fsx::{self, Mode};
use kenari_core::gateway::{Client, ToolError};
use kenari_core::{Error, Result};
use serde_json::{json, Value};

use crate::ctx::{say, sayerr, stdout_is_tty, Ctx};
use crate::fmt;
use crate::i18n::t;

/// Bad arguments or an unknown tool (clap's usage errors exit 2 too).
const EXIT_USAGE: i32 = 2;
/// No key, or a key the gateway did not accept.
const EXIT_KEY: i32 = 3;
/// Not enough balance, or a spend cap was reached.
const EXIT_MONEY: i32 = 4;

/// How long the tool list is used without asking the gateway again.
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// The largest file a download writes.
const DOWNLOAD_LIMIT: u64 = 1024 * 1024 * 1024;

/// `kenari tools [QUERY] [--json] [--refresh]`.
pub fn tools(ctx: &Ctx, query: Option<&str>, json: bool, refresh: bool) -> Result<i32> {
    let client = tool_client(ctx, None)?;
    let (tools, _) = load_list(ctx, &client, refresh)?;
    let q = query.map(str::to_lowercase);
    let found: Vec<&Value> = tools
        .iter()
        .filter(|t| match &q {
            None => true,
            Some(q) => {
                let command = args::command_name(t["name"].as_str().unwrap_or(""));
                let hit = ["name", "title", "description"]
                    .iter()
                    .filter_map(|f| t[*f].as_str())
                    .chain([command.as_str()])
                    .any(|s| s.to_lowercase().contains(q.as_str()));
                hit
            }
        })
        .collect();
    if found.is_empty() {
        return Err(Error::msg(match query {
            Some(query) => t!("tool.no_match", query = query),
            None => t!("tool.none", gateway = ctx.gateway.origin()),
        }));
    }
    if json {
        say!("{}", fmt::json(&found));
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = found
        .iter()
        .map(|t| {
            vec![
                args::command_name(t["name"].as_str().unwrap_or("")),
                t["title"].as_str().unwrap_or("").to_string(),
                t["billing"].as_str().unwrap_or("").to_string(),
            ]
        })
        .collect();
    let table = fmt::table(&rows, &[]);
    say!("{}", shown(table.trim_end(), stdout_is_tty()));
    Ok(0)
}

/// `kenari tool <name> [flags...]`: `words` is the name and everything after it.
pub fn tool(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let Some(name) = words.first() else {
        return Ok(help_of_tool_command());
    };
    if matches!(name.as_str(), "--help" | "-h") {
        return Ok(help_of_tool_command());
    }
    let key = ctx.key()?.map(|(key, _)| key);
    let has_key = key.is_some();
    let client = tool_client(ctx, key)?;
    let (mut tools, cached) = load_list(ctx, &client, false)?;
    // A cached list can be older than a new tool: ask the gateway once more.
    if cached && args::find_tool(&tools, name).is_none() {
        tools = load_list(ctx, &client, true)?.0;
    }
    let Some(tool) = args::find_tool(&tools, name) else {
        return Ok(fail(ctx, EXIT_USAGE, &t!("tool.unknown", name = name)));
    };
    let argv: Vec<OsString> = words.iter().map(OsString::from).collect();
    let parsed = match args::parse(tool, argv, std::io::stdin().lock()) {
        Ok(parsed) => parsed,
        Err(e) => return Ok(clap_error(&e)),
    };
    if parsed.json {
        // A `--json` document, and the error of a command that prints one, is English.
        crate::i18n::force_english();
    }
    let full_name = tool["name"].as_str().unwrap_or(name);
    let result = match client.call_tool(full_name, Value::Object(parsed.args)) {
        Ok(result) => result,
        Err(ToolError::Unauthorized) => {
            let text = if has_key {
                t!("tool.key_rejected")
            } else {
                t!("tool.needs_key")
            };
            return Ok(fail(ctx, EXIT_KEY, &text));
        }
        Err(ToolError::Rpc(message)) => return Ok(fail(ctx, 1, &message)),
        Err(e) => {
            let text = t!(
                "tool.call_failed",
                gateway = ctx.gateway.origin(),
                why = reason(&e, &client)
            );
            return Ok(fail(ctx, 1, &text));
        }
    };
    let failed = failure(&result);
    if parsed.json {
        say!("{}", fmt::json(&result));
    } else if failed.is_none() {
        print_result(ctx, &client, &result, &parsed.out);
    }
    Ok(match failed {
        Some((code, text)) => fail(ctx, code, &text),
        None => 0,
    })
}

/// The client of the tool requests: the login key when there is one, and the attribution
/// header unless `[defaults] attribution = false`.
fn tool_client(ctx: &Ctx, key: Option<ApiKey>) -> Result<Client> {
    let attribution = ctx.load_config()?.defaults.attribution.unwrap_or(true);
    let value = attribution.then(|| format!("kenari/{}", env!("CARGO_PKG_VERSION")));
    Ok(ctx.client(key).with_attribution(value))
}

/// `error: <text>` on stderr, and the exit code to return.
fn fail(ctx: &Ctx, code: i32, text: &str) -> i32 {
    let text = shown(text, stderr_is_tty());
    sayerr!("{} {text}", ctx.out.error_label());
    code
}

fn stderr_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal()
}

/// What clap says about a command line it refused, or the help it was asked for, printed
/// through the redaction of every line (a value on the command line can be a key); the exit
/// code clap gives it.
fn clap_error(e: &clap::Error) -> i32 {
    let text = e.render().to_string();
    if e.use_stderr() {
        sayerr!("{}", text.trim_end());
    } else {
        say!("{}", text.trim_end());
    }
    e.exit_code()
}

/// `kenari tool --help`: the help of the command itself, in the language of the process.
fn help_of_tool_command() -> i32 {
    match crate::cli::command().try_get_matches_from(["kenari", "help", "tool"]) {
        Err(e) => clap_error(&e),
        Ok(_) => 0,
    }
}

/// A tool error as a reason inside a sentence.
fn reason(error: &ToolError, client: &Client) -> String {
    match error {
        ToolError::Unreachable(cause) => t!("tool.why.unreachable", cause = cause),
        ToolError::Unauthorized => t!("tool.why.status", status = 401),
        ToolError::Status { status, detail } if detail.is_empty() => {
            t!("tool.why.status", status = status)
        }
        ToolError::Status { status, detail } => {
            t!("tool.why.status_detail", status = status, detail = detail)
        }
        ToolError::BadReply(detail) => t!("tool.why.bad_reply", detail = detail),
        ToolError::Rpc(message) => message.clone(),
        ToolError::StreamEnded => t!("tool.why.stream_ended"),
        ToolError::NotMedia => t!(
            "tool.why.not_media",
            prefix = format!("{}/media/", client.gateway().origin())
        ),
    }
}

/// The tool list and whether it is a fresh cache the gateway was not asked for (so asking
/// could find a newer tool). `refresh` skips the cache. When the gateway cannot give the list,
/// a stale cache is used with a warning: the gateway was just tried, so that is not a cache
/// hit.
fn load_list(ctx: &Ctx, client: &Client, refresh: bool) -> Result<(Vec<Value>, bool)> {
    let path = ctx.paths.tools_cache();
    let origin = ctx.gateway.origin();
    let cached = read_cache(&path, &origin);
    if let Some((tools, age)) = &cached {
        if *age < CACHE_TTL && !refresh {
            return Ok((tools.clone(), true));
        }
    }
    match client.tools() {
        Ok(tools) => {
            let body = json!({"gateway": origin, "data": tools});
            // A cache that cannot be written only costs the next command a fetch.
            let _ = fsx::write_atomic(&path, body.to_string().as_bytes(), Mode::Private);
            Ok((tools, false))
        }
        Err(e) => {
            let why = reason(&e, client);
            match cached {
                Some((tools, _)) => {
                    ctx.warn_once(&t!("tool.using_cached_list", why = why));
                    Ok((tools, false))
                }
                None => Err(Error::msg(t!(
                    "tool.list_failed",
                    gateway = origin,
                    why = why
                ))),
            }
        }
    }
}

/// The cached list for `origin` and its age. A cache of another gateway is no cache.
fn read_cache(path: &Path, origin: &str) -> Option<(Vec<Value>, Duration)> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let age = SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default();
    let value: Value = serde_json::from_slice(&fsx::read(path).ok()?).ok()?;
    if value["gateway"].as_str() != Some(origin) {
        return None;
    }
    Some((value["data"].as_array()?.clone(), age))
}

/// The exit code and the words of a result that is a failed call (`isError`). The code is
/// the server's `kenari.id/error` code: 3 for a rejected key, 4 when out of money, else 1.
fn failure(result: &Value) -> Option<(i32, String)> {
    if !result["isError"].as_bool().unwrap_or(false) {
        return None;
    }
    let code = match result["_meta"]["kenari.id/error"]["code"].as_str() {
        Some("invalid_api_key") => EXIT_KEY,
        Some(
            "insufficient_balance"
            | "payg_limit_reached"
            | "member_spend_cap_reached"
            | "key_spend_cap_reached",
        ) => EXIT_MONEY,
        _ => 1,
    };
    let mut text = blocks(result)
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        text = t!("tool.failed");
    }
    if code == EXIT_KEY {
        text = format!("{text}\n{}", t!("tool.key_refused_hint"));
    }
    Some((code, text))
}

fn blocks(result: &Value) -> impl Iterator<Item = &Value> {
    result["content"].as_array().into_iter().flatten()
}

/// Text as it is safe to show on a terminal: control characters other than newline and tab
/// are dropped, so a fetched page cannot send escape codes to the terminal. Piped output is
/// left as it came.
fn shown(text: &str, terminal: bool) -> Cow<'_, str> {
    let unsafe_char = |c: char| c.is_control() && c != '\n' && c != '\t';
    if !terminal || !text.chars().any(unsafe_char) {
        return text.into();
    }
    text.chars()
        .filter(|c| !unsafe_char(*c))
        .collect::<String>()
        .into()
}

/// Prints the text blocks and saves the result's files in `dir`, printing each saved path.
/// The tool has already run (and may have been charged) by now, so a failed save is a
/// warning and never an error: an error exit could make a caller retry and pay twice.
fn print_result(ctx: &Ctx, client: &Client, result: &Value, dir: &Path) {
    let terminal = stdout_is_tty();
    let warn = |what: &str, why: String| {
        let message = t!("tool.save_failed", what = what, why = why);
        ctx.out.warn(&shown(&message, stderr_is_tty()));
    };
    for b in blocks(result) {
        if b["type"] == "text" {
            say!("{}", shown(b["text"].as_str().unwrap_or(""), terminal));
        }
    }
    // The files the server kept for this call. Only kenari's own media links are fetched.
    let files = result["_meta"]["kenari.id/files"].as_array();
    let files = files.map(Vec::as_slice).unwrap_or_default();
    let mut all_saved = true;
    for f in files {
        let url = f["url"].as_str().unwrap_or("");
        let ext = ext_for(f["mime"].as_str().unwrap_or(""));
        let name = f["name"].as_str().unwrap_or("");
        let saved = client
            .media(url)
            .map_err(|e| reason(&e, client))
            .and_then(|body| save(body, dir, name, ext, DOWNLOAD_LIMIT));
        match saved {
            Ok(path) => say!("{}", t!("tool.saved", path = path.display())),
            Err(why) => {
                all_saved = false;
                warn(url, why);
            }
        }
    }
    // Beside a listed file, an image block is only its small preview. It is saved when it is
    // all there is: no file was listed, or a download failed.
    if !files.is_empty() && all_saved {
        return;
    }
    for b in blocks(result) {
        if let kind @ ("image" | "audio") = b["type"].as_str().unwrap_or("") {
            let name = if files.is_empty() { kind } else { "preview" };
            match save_block(dir, name, b) {
                Ok(path) => say!("{}", t!("tool.saved", path = path.display())),
                Err(why) => warn(kind, why),
            }
        }
    }
}

/// Writes `r` to a new file in `dir`, at most `limit` bytes. A failed or oversized copy
/// leaves no file behind.
fn save(
    r: impl Read,
    dir: &Path,
    name: &str,
    ext: &str,
    limit: u64,
) -> std::result::Result<PathBuf, String> {
    let (path, mut f) = create_free(dir, name, ext)?;
    let err = match std::io::copy(&mut r.take(limit + 1), &mut f) {
        Ok(n) if n > limit => t!("tool.why.too_large"),
        Ok(_) => return Ok(path),
        Err(e) => t!("tool.why.write", path = path.display(), cause = e),
    };
    drop(f);
    let _ = std::fs::remove_file(&path);
    Err(err)
}

/// Saves an `image` or `audio` block of the result, whose data is base64.
fn save_block(dir: &Path, name: &str, b: &Value) -> std::result::Result<PathBuf, String> {
    use base64::Engine;
    let data = b["data"].as_str().unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| t!("tool.why.bad_data"))?;
    let ext = ext_for(b["mimeType"].as_str().unwrap_or(""));
    let (path, mut f) = create_free(dir, name, ext)?;
    if let Err(e) = f.write_all(&bytes) {
        drop(f);
        let _ = std::fs::remove_file(&path);
        return Err(t!("tool.why.write", path = path.display(), cause = e));
    }
    Ok(path)
}

fn ext_for(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or("").trim() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/aac" => "aac",
        "audio/mp4" => "m4a",
        "audio/opus" => "opus",
        "video/mp4" => "mp4",
        "application/json" => "json",
        _ => "bin",
    }
}

/// Creates a new file in `dir` named after `name` (made safe). It never replaces or follows
/// a file that is already there: a taken name gets `-1`, `-2` and so on, which also keeps two
/// runs at once from sharing a file. `ext` is added when `name` has none.
fn create_free(
    dir: &Path,
    name: &str,
    ext: &str,
) -> std::result::Result<(PathBuf, std::fs::File), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| t!("tool.why.write", path = dir.display(), cause = e))?;
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_start_matches('.');
    let clean = if clean.is_empty() { "media" } else { clean };
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s.to_string(), e.to_string()),
        _ => (clean.to_string(), ext.to_string()),
    };
    let file = |n: usize| {
        let s = if n == 0 {
            stem.clone()
        } else {
            format!("{stem}-{n}")
        };
        if ext.is_empty() {
            s
        } else {
            format!("{s}.{ext}")
        }
    };
    for n in 0..10_000 {
        let path = dir.join(file(n));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(t!("tool.why.write", path = path.display(), cause = e)),
        }
    }
    Err(t!("tool.why.too_many", dir = dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_come_from_the_error_code() {
        let r = |code: &str| {
            json!({
                "isError": true,
                "content": [{"type": "text", "text": "insufficient balance (insufficient_balance)"}],
                "_meta": {"kenari.id/error": {"code": code}},
            })
        };
        for code in [
            "insufficient_balance",
            "payg_limit_reached",
            "member_spend_cap_reached",
            "key_spend_cap_reached",
        ] {
            assert_eq!(failure(&r(code)).unwrap().0, 4, "{code}");
        }
        let (code, text) = failure(&r("invalid_api_key")).unwrap();
        assert_eq!(code, 3);
        assert!(text.contains("kenari login"), "{text}");
        assert_eq!(failure(&r("model_not_found")).unwrap().0, 1);
        // The words alone decide nothing.
        let mut no_code = r("");
        no_code["_meta"] = json!({});
        assert_eq!(failure(&no_code).unwrap().0, 1);
        assert!(failure(&json!({"content": []})).is_none());
        let empty = json!({"isError": true, "content": []});
        assert_eq!(failure(&empty).unwrap().1, "the tool failed");
    }

    #[test]
    fn safe_names_that_never_replace_a_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir = dir.path();
        let (p, _) = create_free(dir, "../../etc/passwd", "").unwrap();
        assert_eq!(p.parent().unwrap(), dir);
        std::fs::write(dir.join("image.png"), b"x").unwrap();
        let (p, _) = create_free(dir, "image", "png").unwrap();
        assert_eq!(p, dir.join("image-1.png"));
        assert_eq!(std::fs::read(dir.join("image.png")).unwrap(), b"x");
        let (p, _) = create_free(dir, "", "").unwrap();
        assert_eq!(p, dir.join("media"));
        // A planted link is never written through: the name counts as taken.
        #[cfg(unix)]
        {
            let target = dir.join("elsewhere");
            std::os::unix::fs::symlink(&target, dir.join("song.mp3")).unwrap();
            let (p, _) = create_free(dir, "song.mp3", "").unwrap();
            assert_eq!(p, dir.join("song-1.mp3"));
            assert!(!target.exists());
        }
    }

    #[test]
    fn an_oversized_download_leaves_no_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let p = save(&b"12345678"[..], dir.path(), "a.bin", "", 8).unwrap();
        assert_eq!(std::fs::read(p).unwrap(), b"12345678");
        assert!(save(&b"123456789"[..], dir.path(), "b.bin", "", 8).is_err());
        assert!(!dir.path().join("b.bin").exists());
    }

    #[test]
    fn escape_codes_stay_off_a_terminal() {
        let text = "ok\tline\n\u{1b}[2Jgone\u{1b}]52;c;AAAA\u{7}\rnext\u{9b}31m";
        assert_eq!(shown(text, true), "ok\tline\n[2Jgone]52;c;AAAAnext31m");
        assert_eq!(shown(text, false), text, "piped output is left as it came");
        assert_eq!(shown("plain é text", true), "plain é text");
    }
}
