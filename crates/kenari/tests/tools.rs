//! `kenari tools` and `kenari tool <name>` through the real binary and the fake gateway's
//! kenari Connect routes: the cases of the retired kenari-connect's `tests/cli.rs` that apply,
//! plus the cache, the namespace and the language. No test reaches the real gateway, so no
//! call is billed.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use kenari_fakegw::{Handle, Recorded, MEDIA_BYTES};
use serde_json::{json, Value};

fn requests_to(gw: &Handle, path: &str) -> Vec<Recorded> {
    gw.requests()
        .into_iter()
        .filter(|r| r.path == path)
        .collect()
}

/// The `arguments` of the only `tools/call` the gateway received.
fn the_call(gw: &Handle) -> Recorded {
    let calls = requests_to(gw, "/mcp");
    assert_eq!(calls.len(), 1, "{calls:?}");
    calls.into_iter().next().unwrap()
}

fn arguments(call: &Recorded) -> Value {
    call.body_json["params"]["arguments"].clone()
}

fn cache_file(home: &Home) -> PathBuf {
    home.path().join("cache").join("tools.json")
}

/// A fresh cache of `tools` for `gateway`, as `kenari tools` writes it.
fn write_cache(home: &Home, gateway: &str, tools: Value) {
    let path = cache_file(home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json!({"gateway": gateway, "data": tools}).to_string()).unwrap();
}

/// The names of the files in `dir`, sorted.
fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn logged_in(gw: &Handle) -> Home {
    let home = Home::with_gateway(&gw.url());
    home.login();
    home
}

#[test]
fn tools_lists_filters_prints_json_and_caches_the_list() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());

    let out = stdout(&home.kenari(&["tools", "SEARCH"]).assert().success());
    contains(&out, "web-search");
    contains(&out, "search-docs");
    contains(&out, "Search the web");
    contains(&out, "per_call");
    lacks(&out, "balance");
    // The command name matches too.
    let out = stdout(&home.kenari(&["tools", "web-search"]).assert().success());
    assert!(out.starts_with("web-search "), "{out}");

    let out = stdout(
        &home
            .kenari(&["tools", "--json", "usage-daily"])
            .assert()
            .success(),
    );
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["name"], "kenari_usage_daily");
    assert!(v[0]["input_schema"]["properties"].is_object());

    let err = stderr(
        &home
            .kenari(&["tools", "nothing-like-this"])
            .assert()
            .code(1),
    );
    contains(&err, "no tool matches \"nothing-like-this\"");

    // Four commands, one fetch: the list is cached. --refresh asks again.
    assert_eq!(requests_to(&gw, "/v1/tools").len(), 1);
    home.kenari(&["tools", "--refresh"]).assert().success();
    assert_eq!(requests_to(&gw, "/v1/tools").len(), 2);
    let cached: Value = serde_json::from_slice(&std::fs::read(cache_file(&home)).unwrap()).unwrap();
    assert_eq!(cached["gateway"], gw.url());
    assert!(cached["data"].as_array().unwrap().len() > 20);
}

#[test]
fn a_stale_list_is_used_with_a_warning_when_the_gateway_is_gone() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());
    home.kenari(&["tools"]).assert().success();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    std::fs::File::options()
        .write(true)
        .open(cache_file(&home))
        .unwrap()
        .set_modified(old)
        .unwrap();
    gw.shutdown();
    let assert = home.kenari(&["tools", "balance"]).assert().success();
    contains(&stdout(&assert), "balance");
    contains(&stderr(&assert), "cannot refresh the tool list");

    // A cache of another gateway is no cache.
    let home = Home::with_gateway(&dead_origin());
    write_cache(
        &home,
        "http://127.0.0.1:1",
        json!([{"name": "kenari_balance"}]),
    );
    let err = stderr(&home.kenari(&["tools"]).assert().code(1));
    contains(&err, "cannot read the tool list from");
}

#[test]
fn a_tool_missing_from_a_fresh_cache_is_looked_up_once_more() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    write_cache(&home, &gw.url(), json!([]));
    let out = stdout(&home.kenari(&["tool", "balance"]).assert().success());
    assert_eq!(out.trim(), "Balance: Rp 50.000");
    assert_eq!(requests_to(&gw, "/v1/tools").len(), 1);
    // The fresh list replaced the cache, with no temp file left behind.
    assert_eq!(
        files_in(cache_file(&home).parent().unwrap()),
        ["tools.json"]
    );
    let cached: Value = serde_json::from_slice(&std::fs::read(cache_file(&home)).unwrap()).unwrap();
    assert!(cached["data"].as_array().unwrap().len() > 10);

    // A name that is in neither list is a usage error, after one more look.
    write_cache(&home, &gw.url(), json!([]));
    let err = stderr(&home.kenari(&["tool", "no-such-tool"]).assert().code(2));
    contains(&err, "unknown tool `no-such-tool`");
    contains(&err, "kenari tools");
    assert_eq!(requests_to(&gw, "/v1/tools").len(), 2);
    assert!(requests_to(&gw, "/mcp").len() == 1);
}

#[test]
fn a_text_result_is_printed_and_the_call_carries_the_key_the_headers_and_the_arguments() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    let assert = home
        .kenari(&[
            "tool",
            "web-search",
            "--query",
            "rust",
            "--max-results",
            "3",
        ])
        .assert()
        .success();
    let out = stdout(&assert);
    contains(&out, "kenari_web_search");
    lacks(&out, KEY);
    lacks(&stderr(&assert), KEY);

    let call = the_call(&gw);
    assert_eq!((call.method.as_str(), call.status), ("POST", 200));
    // The fake gateway masks the key in its log; 200 says it was sent and accepted.
    assert_eq!(call.header("authorization"), Some("kn-****"));
    assert_eq!(
        call.header("accept"),
        Some("application/json, text/event-stream")
    );
    assert_eq!(
        call.header("x-kenari-client"),
        Some(concat!("kenari/", env!("CARGO_PKG_VERSION")))
    );
    assert!(call.header("user-agent").unwrap().starts_with("kenari/"));
    assert_eq!(call.body_json["method"], "tools/call");
    assert_eq!(call.body_json["params"]["name"], "kenari_web_search");
    assert_eq!(arguments(&call), json!({"query": "rust", "max_results": 3}));
}

#[test]
fn the_full_name_works_and_attribution_can_be_turned_off() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    std::fs::write(
        home.config_file(),
        "version = 3\n[defaults]\nattribution = false\n",
    )
    .unwrap();
    home.kenari(&["tool", "kenari_search_docs", "--query", "streaming"])
        .assert()
        .success();
    let call = the_call(&gw);
    assert_eq!(call.body_json["params"]["name"], "kenari_search_docs");
    assert_eq!(call.header("x-kenari-client"), None);
}

#[test]
fn public_tools_need_no_key_and_the_others_exit_3() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());
    let out = stdout(
        &home
            .kenari(&["tool", "search-docs", "--query", "streaming"])
            .assert()
            .success(),
    );
    contains(&out, "kenari_search_docs");
    assert_eq!(the_call(&gw).header("authorization"), None);

    let err = stderr(&home.kenari(&["tool", "balance"]).assert().code(3));
    contains(&err, "this tool needs a Kenari API key");
    contains(&err, "kenari login");

    // A `kn-` key the gateway does not accept is the coded refusal `invalid_api_key`, as the
    // real server answers it.
    home.login();
    gw.revoke_login_key(KEY);
    let err = stderr(&home.kenari(&["tool", "balance"]).assert().code(3));
    contains(&err, "the API key sent was not accepted");
    contains(&err, "Run: kenari login to sign in again");

    // A transport 401 with a key (a gateway in front that refuses it).
    let url = canned_server(|_| (401, "{}".to_string()));
    let mut home = logged_in(&gw);
    home.set_gateway(&url);
    write_cache(&home, &url, json!([{"name": "kenari_balance"}]));
    let err = stderr(&home.kenari(&["tool", "balance"]).assert().code(3));
    contains(&err, "did not accept the API key (HTTP 401)");
}

#[test]
fn a_refusal_exits_with_the_code_its_error_code_names() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    for code in [
        "insufficient_balance",
        "payg_limit_reached",
        "member_spend_cap_reached",
        "key_spend_cap_reached",
    ] {
        gw.refuse_tools_with(Some(code));
        let err = stderr(&home.kenari(&["tool", "balance"]).assert().code(4));
        contains(&err, &format!("the call was refused ({code})"));
    }
    gw.refuse_tools_with(Some("invalid_api_key"));
    let err = stderr(&home.kenari(&["tool", "balance"]).assert().code(3));
    contains(&err, "Run: kenari login to sign in again");
    gw.refuse_tools_with(Some("model_not_found"));
    home.kenari(&["tool", "balance"]).assert().code(1);
    gw.refuse_tools_with(None);

    // Only the error code counts: words that read like a balance error are 1.
    gw.set_tool_result(Some(json!({
        "content": [{"type": "text", "text": "insufficient balance (insufficient_balance)"}],
        "isError": true,
    })));
    home.kenari(&["tool", "balance"]).assert().code(1);
}

#[test]
fn an_unknown_tool_on_the_server_exits_2_and_drops_the_cache_and_a_server_error_exits_1() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    // A tool the cached list has and the server does not know: JSON-RPC -32602.
    write_cache(
        &home,
        &gw.url(),
        json!([{"name": "kenari_ghost", "input_schema": {"type": "object"}}]),
    );
    let err = stderr(&home.kenari(&["tool", "ghost"]).assert().code(2));
    contains(&err, "unknown tool: kenari_ghost");
    assert!(!cache_file(&home).exists());
    // The next command reads a fresh list, which has no ghost.
    home.kenari(&["tool", "ghost"]).assert().code(2);
    assert_eq!(requests_to(&gw, "/v1/tools").len(), 1);
    assert_eq!(requests_to(&gw, "/mcp").len(), 1);

    let url = canned_server(|_| (500, "boom".to_string()));
    let mut home = logged_in(&gw);
    home.set_gateway(&url);
    write_cache(&home, &url, json!([{"name": "kenari_balance"}]));
    let err = stderr(&home.kenari(&["tool", "balance"]).assert().code(1));
    contains(&err, "HTTP 500: boom");
}

#[test]
fn bad_arguments_exit_2_and_call_nothing() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    for args in [
        &["tool"][..],
        &["tool", "web-search"],
        &[
            "tool",
            "web-search",
            "--query",
            "q",
            "--max-results",
            "many",
        ],
        &["tool", "embed", "--model", "m", "--input", "not json"],
        &["tool", "no-such-tool"],
        &["tool", "ocr", "--file", "missing.pdf"],
        &["tool", "speech", "--text", "hi", "--speed", "NaN"],
        &["tool", "speech", "--text", "hi", "--format", "midi"],
        &["tool", "web-search", "--stdin", "nope"],
        &["tool", "web-search", "--args", "[]"],
        &["tool", "web-search", "--nope"],
    ] {
        let assert = home.kenari(args).assert().code(2);
        assert!(!stderr(&assert).is_empty(), "{args:?}");
    }
    assert!(requests_to(&gw, "/mcp").is_empty());
}

#[test]
fn a_value_that_holds_a_key_is_redacted_in_the_error_that_echoes_it() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    let err = stderr(
        &home
            .kenari(&["tool", "web-search", "--query", "q", "--max-results", KEY])
            .assert()
            .code(2),
    );
    lacks(&err, KEY);
    contains(&err, "kn-****");
}

#[test]
fn an_sse_result_saves_the_listed_files_and_skips_a_foreign_link() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    let origin = gw.url();
    gw.answer_tools_as_sse(Some(true));
    gw.set_tool_result(Some(json!({
        "content": [
            // A link in the text is not a file to save.
            {"type": "text", "text": format!("Your song: {origin}/media/song.mp3")},
            {"type": "image", "mimeType": "image/png", "data": "UE5H"},
        ],
        "_meta": {"kenari.id/files": [
            {"url": format!("{origin}/media/tok/abc"), "name": "song.mp3", "mime": "audio/mpeg"},
            {"url": "http://other.invalid/media/x.mp3", "name": "x.mp3", "mime": "audio/mpeg"},
        ]},
    })));
    let assert = home
        .kenari(&["tool", "music", "--prompt", "a tune", "--instrumental"])
        .assert()
        .success();
    let (out, err) = (stdout(&assert), stderr(&assert));
    contains(&out, "Your song:");
    contains(&out, "saved: ");
    contains(&err, "could not save http://other.invalid/media/x.mp3");
    let media = home.path().join("kenari-media");
    assert_eq!(
        std::fs::read_to_string(media.join("song.mp3")).unwrap(),
        format!("{MEDIA_BYTES}/media/tok/abc")
    );
    // The foreign file was skipped, so the image block is saved as a preview beside the one.
    assert_eq!(files_in(&media), ["preview.png", "song.mp3"]);
    lacks(&out, KEY);

    assert_eq!(
        arguments(&the_call(&gw)),
        json!({"prompt": "a tune", "instrumental": true})
    );
    let download = requests_to(&gw, "/media/tok/abc");
    assert_eq!(download.len(), 1);
    assert_eq!(download[0].header("authorization"), None);
    assert!(requests_to(&gw, "/media/song.mp3").is_empty());
}

#[test]
fn out_picks_the_directory_and_an_existing_file_is_never_replaced() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    for _ in 0..2 {
        home.kenari(&[
            "tool",
            "image-generate",
            "--prompt",
            "a bird",
            "--out",
            "pics",
        ])
        .assert()
        .success();
    }
    // The full image was saved each time, so the small preview beside it was not.
    let pics = home.path().join("pics");
    assert_eq!(files_in(&pics), ["image-1-1.png", "image-1.png"]);
    assert!(std::fs::read_to_string(pics.join("image-1.png"))
        .unwrap()
        .starts_with(MEDIA_BYTES));
    assert!(!home.path().join("kenari-media").exists());
}

#[test]
fn json_prints_the_raw_result_saves_nothing_and_keeps_the_exit_code() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    gw.refuse_tools_with(Some("insufficient_balance"));
    let out = stdout(&home.kenari(&["tool", "balance", "--json"]).assert().code(4));
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["isError"], true);
    gw.refuse_tools_with(None);

    let out = stdout(
        &home
            .kenari(&["tool", "music", "--prompt", "x", "--json"])
            .assert()
            .success(),
    );
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(v["_meta"]["kenari.id/files"].is_array());
    assert!(!home.path().join("kenari-media").exists());
    assert!(gw.requests().iter().all(|r| !r.path.starts_with("/media/")));
}

#[test]
fn args_stdin_a_file_and_an_at_path_reach_the_call() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    home.kenari(&[
        "tool",
        "web-search",
        "--args",
        r#"{"query":"a","max_results":2}"#,
        "--stdin",
        "query",
    ])
    .write_stdin("from stdin\n")
    .assert()
    .success();
    assert_eq!(
        arguments(&requests_to(&gw, "/mcp")[0]),
        json!({"query": "from stdin", "max_results": 2})
    );

    std::fs::write(home.path().join("scan.pdf"), b"hello").unwrap();
    home.kenari(&["tool", "ocr", "--file", "scan.pdf"])
        .assert()
        .success();
    assert_eq!(
        arguments(&requests_to(&gw, "/mcp")[1]),
        json!({"data": "aGVsbG8="})
    );

    std::fs::write(home.path().join("in.png"), vec![7u8; 300_000]).unwrap();
    home.kenari(&[
        "tool",
        "image-edit",
        "--prompt",
        "brighter",
        "--images",
        "@in.png",
    ])
    .assert()
    .success();
    let images = arguments(&requests_to(&gw, "/mcp")[2])["images"].clone();
    assert_eq!(images.as_array().unwrap().len(), 1);
    // 300,000 bytes are 400,000 base64 characters: far past what one command-line argument
    // can hold, which is why the file is read here.
    assert_eq!(images[0]["data"].as_str().unwrap().len(), 400_000);
}

#[test]
fn a_failed_download_warns_keeps_the_preview_and_still_exits_0() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    gw.fail_media_with(Some(500));
    let assert = home
        .kenari(&["tool", "image-generate", "--prompt", "a bird"])
        .assert()
        .success();
    let err = stderr(&assert);
    contains(&err, "warning: could not save http://");
    contains(&err, "/image-1.png: HTTP 500");
    let media = home.path().join("kenari-media");
    assert_eq!(files_in(&media), ["preview.jpg"]);
    assert_eq!(requests_to(&gw, "/mcp").len(), 1);
}

#[test]
fn help_shows_a_tools_flags_and_the_commands_own_help() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());
    let out = stdout(
        &home
            .kenari(&["tool", "web-search", "--help"])
            .assert()
            .success(),
    );
    contains(&out, "kenari tool web-search");
    contains(&out, "--max-results <INT>");
    contains(&out, "(required)");
    contains(&out, "Billing: per_call");
    contains(&out, "--args <-|@FILE|JSON>");
    let out = stdout(&home.kenari(&["tool", "--help"]).assert().success());
    contains(&out, "Usage: kenari tool [OPTIONS] <NAME>...");
    contains(&out, "Exit codes: 0 ok");
    let out = stdout(&home.kenari(&["--help"]).assert().success());
    contains(&out, "tools");
    contains(&out, "kenari Connect");
    assert!(requests_to(&gw, "/mcp").is_empty());
}

#[test]
fn indonesian_is_spoken_and_json_errors_stay_english() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());
    let err = stderr(
        &home
            .kenari(&["tool", "no-such-tool"])
            .env("KENARI_LANG", "id")
            .assert()
            .code(2),
    );
    contains(&err, "tidak dikenal");
    let out = stdout(
        &home
            .kenari(&["tool", "web-search", "--help"])
            .env("KENARI_LANG", "id")
            .assert()
            .success(),
    );
    contains(&out, "(wajib)");
    let err = stderr(
        &home
            .kenari(&["tool", "balance", "--json"])
            .env("KENARI_LANG", "id")
            .assert()
            .code(3),
    );
    contains(&err, "this tool needs a Kenari API key");
}

#[test]
fn help_and_bad_arguments_need_no_key_and_never_read_one() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());
    // A KENARI_API_KEY that is not a key fails any command that resolves the key.
    let bad = |args: &[&str]| {
        let mut cmd = home.kenari(args);
        cmd.env("KENARI_API_KEY", "not-a-key");
        cmd
    };
    let out = stdout(&bad(&["tool", "web-search", "--help"]).assert().success());
    contains(&out, "--max-results");
    bad(&["tool", "web-search", "--nope"]).assert().code(2);
    bad(&["tool", "no-such-tool"]).assert().code(2);
    let err = stderr(
        &bad(&["tool", "web-search", "--query", "q"])
            .assert()
            .code(1),
    );
    contains(
        &err,
        "KENARI_API_KEY is set but does not look like a Kenari key",
    );
    assert!(requests_to(&gw, "/mcp").is_empty());
}

#[test]
fn json_makes_every_error_english_from_the_start() {
    let gw = fake_gateway();
    let home = Home::with_gateway(&gw.url());
    for args in [
        &["tool", "no-such-tool", "--json"][..],
        &["tool", "web-search", "--json", "--max-results", "x"],
        &[
            "tool",
            "image-generate",
            "--prompt",
            "x",
            "--n",
            "9",
            "--json",
        ],
    ] {
        let err = stderr(&home.kenari(args).env("KENARI_LANG", "id").assert().code(2));
        lacks(&err, "tidak");
        lacks(&err, "galat");
    }
    let err = stderr(
        &home
            .kenari(&["tool", "no-such-tool", "--json"])
            .env("KENARI_LANG", "id")
            .assert()
            .code(2),
    );
    contains(&err, "unknown tool `no-such-tool`");
}

#[test]
fn a_bound_the_schema_gives_is_checked_before_the_call() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    let err = stderr(
        &home
            .kenari(&["tool", "image-generate", "--prompt", "x", "--n", "5"])
            .assert()
            .code(2),
    );
    contains(&err, "--n must be at most 4");
    assert!(requests_to(&gw, "/mcp").is_empty());
}

#[test]
fn the_local_input_of_a_call_is_one_10_mib_budget() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    std::fs::write(home.path().join("six.png"), vec![1u8; 6 * 1024 * 1024]).unwrap();
    let err = stderr(
        &home
            .kenari(&[
                "tool",
                "image-edit",
                "--prompt",
                "x",
                "--images",
                "@six.png",
                "--mask",
                "@six.png",
            ])
            .assert()
            .code(2),
    );
    contains(&err, "past 10 MiB");
    assert!(requests_to(&gw, "/mcp").is_empty());
}

#[test]
fn a_link_or_a_file_name_that_holds_the_key_is_not_used() {
    let gw = fake_gateway();
    let home = logged_in(&gw);
    let origin = gw.url();
    gw.set_tool_result(Some(json!({
        "content": [{"type": "text", "text": "two files"}],
        "_meta": {"kenari.id/files": [
            {"url": format!("{origin}/media/{KEY}/a.mp3"), "name": "a.mp3", "mime": "audio/mpeg"},
            {"url": format!("{origin}/media/tok/b"), "name": format!("{KEY}.mp3"), "mime": "audio/mpeg"},
        ]},
    })));
    let assert = home
        .kenari(&["tool", "music", "--prompt", "x"])
        .assert()
        .success();
    let (out, err) = (stdout(&assert), stderr(&assert));
    // The warning names the file by its place and kind, never by the link that holds the key.
    contains(
        &err,
        "could not save file 1 (audio): the link holds the API key, so it is not fetched",
    );
    lacks(&err, "/media/");
    lacks(&err, KEY);
    lacks(&out, KEY);
    let media = home.path().join("kenari-media");
    assert_eq!(files_in(&media), ["audio.mp3"]);
    let fetched: Vec<String> = gw
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/media/"))
        .map(|r| r.path)
        .collect();
    assert_eq!(fetched, ["/media/tok/b"]);
}
