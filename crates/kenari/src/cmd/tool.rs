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
/// The JSON-RPC code of an unknown tool or arguments it does not take.
const INVALID_PARAMS: i64 = -32602;
/// Not enough balance, or a spend cap was reached.
const EXIT_MONEY: i32 = 4;

/// How long the tool list is used without asking the gateway again.
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// The largest file a download writes.
const DOWNLOAD_LIMIT: u64 = 1024 * 1024 * 1024;

/// `kenari tools [QUERY] [--json] [--refresh]`.
pub fn tools(ctx: &Ctx, query: Option<&str>, json: bool, refresh: bool) -> Result<i32> {
    let client = ctx.client(None).with_attribution(attribution(ctx)?);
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

/// `kenari tool <name> [flags...]`: `words` is the name and everything after it (clap
/// requires the name, so there is one).
pub fn tool(ctx: &Ctx, words: &[String]) -> Result<i32> {
    if words.iter().any(|w| w == "--json") {
        // A `--json` document, and every error of a command that prints one, is English:
        // decided before anything is printed, an unknown tool or a bad flag included.
        crate::i18n::force_english();
    }
    let name = words.first().map_or("--help", String::as_str);
    if matches!(name, "--help" | "-h") {
        return Ok(help_of_tool_command());
    }
    // The list, the help and the arguments need no key, so the key is resolved after them:
    // a tool's help and a bad command line work with no login.
    let attribution = attribution(ctx)?;
    let lister = ctx.client(None).with_attribution(attribution.clone());
    let (mut tools, cached) = load_list(ctx, &lister, false)?;
    // A cached list can be older than a new tool: ask the gateway once more.
    if cached && args::find_tool(&tools, name).is_none() {
        tools = load_list(ctx, &lister, true)?.0;
    }
    let Some(tool) = args::find_tool(&tools, name) else {
        return Ok(fail(ctx, EXIT_USAGE, &t!("tool.unknown", name = name)));
    };
    let argv: Vec<OsString> = words.iter().map(OsString::from).collect();
    let parsed = match args::parse(tool, argv, std::io::stdin().lock()) {
        Ok(parsed) => parsed,
        Err(e) => return Ok(clap_error(&e)),
    };
    let key = ctx.key()?.map(|(key, _)| key);
    let key_text = key.as_ref().map(|k| k.expose().to_string());
    let client = ctx.client(key).with_attribution(attribution);
    let full_name = tool["name"].as_str().unwrap_or(name);
    let result = match client.call_tool(full_name, Value::Object(parsed.args)) {
        Ok(result) => result,
        Err(ToolError::Unauthorized) => {
            let text = if key_text.is_some() {
                t!("tool.key_rejected")
            } else {
                t!("tool.needs_key")
            };
            return Ok(fail(ctx, EXIT_KEY, &text));
        }
        // An unknown tool or arguments the tool does not take: the list in the cache may be
        // older than the server's, so it goes, and the next command reads a fresh one.
        Err(ToolError::Rpc {
            code: Some(INVALID_PARAMS),
            message,
        }) => {
            let _ = std::fs::remove_file(ctx.paths.tools_cache());
            return Ok(fail(ctx, EXIT_USAGE, &message));
        }
        Err(ToolError::Rpc { message, .. }) => return Ok(fail(ctx, 1, &message)),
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
        print_result(ctx, &client, key_text.as_deref(), &result, &parsed.out);
    }
    Ok(match failed {
        Some((code, text)) => fail(ctx, code, &text),
        None => 0,
    })
}

/// The `X-Kenari-Client` value of the tool requests, unless `[defaults] attribution = false`.
fn attribution(ctx: &Ctx) -> Result<Option<String>> {
    let on = ctx.load_config()?.defaults.attribution.unwrap_or(true);
    Ok(on.then(|| format!("kenari/{}", env!("CARGO_PKG_VERSION"))))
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
        ToolError::Rpc { message, .. } => message.clone(),
        ToolError::StreamEnded => t!("tool.why.stream_ended"),
        ToolError::NotMedia => t!(
            "tool.why.not_media",
            prefix = format!("{}/media/", client.gateway().origin())
        ),
        ToolError::KeyInLink => t!("tool.why.key_in_link"),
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
/// warning and never an error: an error exit could make a caller retry and pay twice. `key`
/// is the key of the call: a file name that holds it is not used.
fn print_result(ctx: &Ctx, client: &Client, key: Option<&str>, result: &Value, dir: &Path) {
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
    for (index, f) in files.iter().enumerate() {
        let url = f["url"].as_str().unwrap_or("");
        let mime = f["mime"].as_str().unwrap_or("");
        let file = FileName {
            name: f["name"].as_str().unwrap_or(""),
            ext: ext_for(mime),
            fallback: kind_of(mime),
            key,
        };
        // A link that holds the key is named by its place in the list, never by itself.
        let what = match client.media(url) {
            Err(ToolError::KeyInLink) => {
                Err(t!("tool.file_label", n = index + 1, kind = kind_of(mime)))
            }
            other => Ok(other),
        };
        let (what, saved) = match what {
            Err(label) => (label, Err(reason(&ToolError::KeyInLink, client))),
            Ok(body) => (
                url.to_string(),
                body.map_err(|e| reason(&e, client))
                    .and_then(|body| save(body, dir, file, DOWNLOAD_LIMIT)),
            ),
        };
        match saved {
            Ok(path) => say!("{}", t!("tool.saved", path = path.display())),
            Err(why) => {
                all_saved = false;
                warn(&what, why);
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

/// The neutral name of a file of type `mime`: `image`, `audio`, `video` or `media`.
fn kind_of(mime: &str) -> &'static str {
    match mime.split('/').next().unwrap_or("") {
        "image" => "image",
        "audio" => "audio",
        "video" => "video",
        _ => "media",
    }
}

/// How a saved file is named: after `name` (made safe), with `ext` when it has none. When the
/// name on disk would hold `key` (as sent, or as made safe), `fallback` is used instead.
#[derive(Clone, Copy)]
struct FileName<'a> {
    name: &'a str,
    ext: &'a str,
    fallback: &'a str,
    key: Option<&'a str>,
}

impl<'a> FileName<'a> {
    /// A name with no key to keep out of it.
    fn plain(name: &'a str, ext: &'a str) -> FileName<'a> {
        FileName {
            name,
            ext,
            fallback: "media",
            key: None,
        }
    }

    /// Whether the name `base` on disk holds the key.
    fn holds_key(&self, base: &str) -> bool {
        self.key
            .is_some_and(|key| base.contains(key) || base.contains(&sanitise(key)))
    }
}

/// Saves `r`, at most `limit` bytes, as a new file in `dir` named after `file` ([`publish`]).
/// The bytes go to a temporary file of this run first, made with `create_new`, so a failed or
/// oversized copy leaves only that behind, and it is removed. A file that has a final name is
/// never removed. A failure to read (the network) and one to write (the disk) are told apart.
fn save(
    mut r: impl Read,
    dir: &Path,
    file_name: FileName<'_>,
    limit: u64,
) -> std::result::Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| t!("tool.why.write", path = dir.display(), cause = e))?;
    let (temp, mut file) = create_temp(dir)?;
    let mut copied = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    let outcome = loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(t!("tool.why.download_read", cause = e)),
        };
        copied += n as u64;
        if copied > limit {
            break Err(t!("tool.why.too_large"));
        }
        if let Err(e) = file.write_all(&buf[..n]) {
            break Err(t!("tool.why.write", path = temp.display(), cause = e));
        }
    };
    drop(file);
    let published = outcome.and_then(|()| {
        publish(&temp, dir, file_name, &|from, to| {
            std::fs::hard_link(from, to)
        })
    });
    let _ = std::fs::remove_file(&temp);
    published
}

/// Saves an `image` or `audio` block of the result, whose data is base64.
fn save_block(dir: &Path, name: &str, b: &Value) -> std::result::Result<PathBuf, String> {
    use base64::Engine;
    let data = b["data"].as_str().unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| t!("tool.why.bad_data"))?;
    let ext = ext_for(b["mimeType"].as_str().unwrap_or(""));
    save(&bytes[..], dir, FileName::plain(name, ext), DOWNLOAD_LIMIT)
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

/// A new temporary file in `dir` for one download: `.kenari-<pid>-<n>.part`, made with
/// `create_new`, so it is this run's own. A saved name never starts with a dot.
fn create_temp(dir: &Path) -> std::result::Result<(PathBuf, std::fs::File), String> {
    for n in 0..10_000 {
        let path = dir.join(format!(".kenari-{}-{n}.part", std::process::id()));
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

/// The names a file named after `name` (made safe) may take in turn: `name`, then `-1`, `-2`
/// and so on before the extension. `ext` is added when `name` has none.
fn free_names(name: &str, ext: &str) -> impl Iterator<Item = String> {
    let (stem, ext) = safe_name(name, ext);
    (0..10_000).map(move |n| {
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
    })
}

/// `text` with every character but ASCII letters, digits, `.`, `_` and `-` made `_`.
fn sanitise(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// `name` as a file name on every system: only ASCII letters, digits, `.`, `_` and `-`, no
/// leading dot, and never a Windows device name (`CON`, `NUL`, `COM1`, `LPT9`, ..., in any
/// case, with or without an extension), which gets a `_` in front. `(stem, extension)`.
fn safe_name(name: &str, ext: &str) -> (String, String) {
    let clean = sanitise(name);
    let clean = clean.trim_start_matches('.');
    let clean = if clean.is_empty() { "media" } else { clean };
    let device = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((device.starts_with("COM") || device.starts_with("LPT"))
            && device.len() == 4
            && matches!(device.as_bytes()[3], b'1'..=b'9'));
    let clean = if reserved {
        format!("_{clean}")
    } else {
        clean.to_string()
    };
    match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s.to_string(), e.to_string()),
        _ => (clean, ext.to_string()),
    }
}

/// Gives the finished `temp` a name in `dir` without ever replacing a file: a hard link
/// (`link`) under the first free name, the next one when a name is taken (a file or a link of
/// any kind). Where the filesystem has no hard links (FAT32), the name is made with
/// `create_new` and `temp` copied into it, the same names in the same order. A name that would
/// hold the key is never used: the file takes `fallback` instead. The caller removes `temp`.
fn publish(
    temp: &Path,
    dir: &Path,
    file: FileName<'_>,
    link: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::result::Result<PathBuf, String> {
    let mut linking = true;
    for base in free_names(file.name, file.ext) {
        if file.holds_key(&base) {
            let fallback = FileName {
                name: file.fallback,
                key: None,
                ..file
            };
            return publish(temp, dir, fallback, link);
        }
        let path = dir.join(base);
        let write_err = |e: std::io::Error| t!("tool.why.write", path = path.display(), cause = e);
        if linking {
            match link(temp, &path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                // No hard links here: copy, from this same name on.
                Err(_) => linking = false,
            }
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut out) => {
                let mut from = std::fs::File::open(temp).map_err(write_err)?;
                std::io::copy(&mut from, &mut out).map_err(write_err)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(write_err(e)),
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

    const LIMIT: u64 = 1024;

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn safe_names_that_never_replace_a_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir = dir.path();
        let p = save(
            &b"y"[..],
            dir,
            FileName::plain("../../etc/passwd", ""),
            LIMIT,
        )
        .unwrap();
        assert_eq!(p.parent().unwrap(), dir);
        std::fs::write(dir.join("image.png"), b"x").unwrap();
        let p = save(&b"y"[..], dir, FileName::plain("image", "png"), LIMIT).unwrap();
        assert_eq!(p, dir.join("image-1.png"));
        assert_eq!(std::fs::read(dir.join("image.png")).unwrap(), b"x");
        assert_eq!(std::fs::read(&p).unwrap(), b"y");
        let p = save(&b"y"[..], dir, FileName::plain("", ""), LIMIT).unwrap();
        assert_eq!(p, dir.join("media"));
        // A planted link is never written through: the name counts as taken.
        #[cfg(unix)]
        {
            let target = dir.join("elsewhere");
            std::os::unix::fs::symlink(&target, dir.join("song.mp3")).unwrap();
            let p = save(&b"y"[..], dir, FileName::plain("song.mp3", ""), LIMIT).unwrap();
            assert_eq!(p, dir.join("song-1.mp3"));
            assert!(!target.exists());
        }
        // No temporary file is left behind.
        assert!(
            names(dir).iter().all(|n| !n.starts_with('.')),
            "{:?}",
            names(dir)
        );
    }

    #[test]
    fn windows_device_names_are_never_a_file_name() {
        for (name, stem, ext) in [
            ("con", "_con", ""),
            ("NUL.txt", "_NUL", "txt"),
            ("Aux.tar.gz", "_Aux.tar", "gz"),
            ("com1", "_com1", ""),
            ("LPT9.png", "_LPT9", "png"),
            ("prn", "_prn", ""),
            ("com0", "com0", ""),
            ("console", "console", ""),
            ("com10.png", "com10", "png"),
        ] {
            assert_eq!(
                safe_name(name, ""),
                (stem.to_string(), ext.to_string()),
                "{name}"
            );
        }
    }

    #[test]
    fn an_oversized_download_leaves_no_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let p = save(
            &b"12345678"[..],
            dir.path(),
            FileName::plain("a.bin", ""),
            8,
        )
        .unwrap();
        assert_eq!(std::fs::read(p).unwrap(), b"12345678");
        let err = save(
            &b"123456789"[..],
            dir.path(),
            FileName::plain("b.bin", ""),
            8,
        )
        .unwrap_err();
        assert!(err.contains("1 GiB"), "{err}");
        assert_eq!(names(dir.path()), ["a.bin"]);
    }

    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("connection reset"))
        }
    }

    #[test]
    fn a_download_that_breaks_off_and_a_disk_that_fails_are_told_apart() {
        let dir = tempfile::TempDir::new().unwrap();
        let err = save(Broken, dir.path(), FileName::plain("a.bin", ""), LIMIT).unwrap_err();
        assert!(err.starts_with("the download broke off: "), "{err}");
        assert!(names(dir.path()).is_empty());
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let err = save(
            &b"y"[..],
            &file.join("sub"),
            FileName::plain("a.bin", ""),
            LIMIT,
        )
        .unwrap_err();
        assert!(err.starts_with("cannot write "), "{err}");
    }

    #[test]
    fn without_hard_links_the_file_is_copied_under_the_first_free_name() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir = dir.path();
        let temp = dir.join(".kenari-test.part");
        std::fs::write(&temp, b"new").unwrap();
        std::fs::write(dir.join("song.mp3"), b"old").unwrap();
        let no_links =
            |_: &Path, _: &Path| Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
        let p = publish(&temp, dir, FileName::plain("song.mp3", ""), &no_links).unwrap();
        assert_eq!(p, dir.join("song-1.mp3"));
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("song.mp3")).unwrap(), b"old");
    }

    #[test]
    fn a_name_on_disk_that_would_hold_the_key_takes_the_neutral_name() {
        const KEY: &str = "kn-f4kef4kef4kef4kef4ke1234";
        let dir = tempfile::TempDir::new().unwrap();
        for name in [
            format!("{KEY}.mp3"),
            format!("a {KEY}!.mp3"),
            format!("../{KEY}"),
        ] {
            let file = FileName {
                name: &name,
                ext: "mp3",
                fallback: "audio",
                key: Some(KEY),
            };
            let p = save(&b"y"[..], dir.path(), file, LIMIT).unwrap();
            let base = p.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                base.starts_with("audio") && base.ends_with(".mp3"),
                "{base}"
            );
        }
        assert!(names(dir.path()).iter().all(|n| !n.contains(KEY)));
    }

    #[test]
    fn a_files_kind_is_its_neutral_name() {
        assert_eq!(kind_of("image/png"), "image");
        assert_eq!(kind_of("audio/mpeg"), "audio");
        assert_eq!(kind_of("video/mp4"), "video");
        assert_eq!(kind_of(""), "media");
    }

    #[test]
    fn escape_codes_stay_off_a_terminal() {
        let text = "ok\tline\n\u{1b}[2Jgone\u{1b}]52;c;AAAA\u{7}\rnext\u{9b}31m";
        assert_eq!(shown(text, true), "ok\tline\n[2Jgone]52;c;AAAAnext31m");
        assert_eq!(shown(text, false), text, "piped output is left as it came");
        assert_eq!(shown("plain é text", true), "plain é text");
    }
}
