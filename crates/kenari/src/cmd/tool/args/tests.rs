//! The cases of kenari-connect's `src/args.rs`, against the fake gateway's copy of the live
//! tool list.

use super::*;
use serde_json::json;

fn tools() -> Vec<Value> {
    let v: Value = serde_json::from_str(kenari_fakegw::TOOLS_FIXTURE).unwrap();
    v["data"].as_array().unwrap().clone()
}

fn run(cmd: &str, rest: &[&str]) -> Result<Parsed, clap::Error> {
    run_in(cmd, rest, "")
}

fn run_in(cmd: &str, rest: &[&str], stdin: &str) -> Result<Parsed, clap::Error> {
    let tools = tools();
    let tool = find_tool(&tools, cmd).unwrap_or_else(|| panic!("no tool {cmd}"));
    let mut argv: Vec<OsString> = vec![cmd.into()];
    argv.extend(rest.iter().map(OsString::from));
    parse(tool, argv, stdin.as_bytes())
}

#[test]
fn names() {
    assert_eq!(command_name("kenari_web_search"), "web-search");
    assert_eq!(command_name("kenari_search_docs"), "search-docs");
    let tools = tools();
    assert!(find_tool(&tools, "usage-daily").is_some());
    // The full name works too, and finds the same tool.
    assert_eq!(
        find_tool(&tools, "kenari_web_search").unwrap()["name"],
        "kenari_web_search"
    );
    assert!(find_tool(&tools, "kenari-web-search").is_none());
    assert!(find_tool(&tools, "nope").is_none());
}

#[test]
fn every_saved_tool_builds_a_valid_command() {
    for t in tools() {
        command(&t).debug_assert();
    }
}

#[test]
fn string_and_integer() {
    let p = run("web-search", &["--query", "rust", "--max-results", "3"]).unwrap();
    assert_eq!(
        Value::Object(p.args),
        json!({"query": "rust", "max_results": 3})
    );
    assert!(!p.json);
}

#[test]
fn number_boolean_and_json_flag() {
    let p = run("speech", &["--text", "hi", "--speed", "1.5", "--json"]).unwrap();
    assert_eq!(p.args["speed"], json!(1.5));
    assert!(p.json);
    let p = run("image-generate", &["--prompt", "a cat", "--preview"]).unwrap();
    assert_eq!(p.args["preview"], json!(true));
    let p = run(
        "image-generate",
        &["--prompt", "a cat", "--preview", "false"],
    )
    .unwrap();
    assert_eq!(p.args["preview"], json!(false));
}

#[test]
fn objects_and_arrays_are_json() {
    let p = run("embed", &["--model", "m", "--input", r#"["a","b"]"#]).unwrap();
    assert_eq!(p.args["input"], json!(["a", "b"]));
    let p = run(
        "x-search",
        &[
            "--query",
            "q",
            "--x-search-filter",
            r#"{"allowed_x_handles":["kenari"]}"#,
        ],
    )
    .unwrap();
    assert_eq!(
        p.args["x_search_filter"],
        json!({"allowed_x_handles": ["kenari"]})
    );
    assert!(run("embed", &["--model", "m", "--input", "a"]).is_err());
    assert!(run("embed", &["--model", "m", "--input", r#"{"a":1}"#]).is_err());
}

#[test]
fn untyped_takes_json_or_text() {
    let tool = json!({"name": "kenari_t", "input_schema": {"properties": {"state": {}}}});
    let argv = |v: &str| vec!["t".into(), "--state".into(), OsString::from(v)];
    let p = parse(&tool, argv(r#"{"a":1}"#), &b""[..]).unwrap();
    assert_eq!(p.args["state"], json!({"a": 1}));
    let p = parse(&tool, argv("plain"), &b""[..]).unwrap();
    assert_eq!(p.args["state"], json!("plain"));
}

#[test]
fn bad_arguments() {
    let e = run("web-search", &["--max-results", "3"]).err().unwrap();
    assert_eq!(e.kind(), ErrorKind::MissingRequiredArgument);
    assert!(e.to_string().contains("--query"), "{e}");
    let e = run("web-search", &["--query", "q", "--max-results", "x"])
        .err()
        .unwrap();
    assert_eq!(e.kind(), ErrorKind::ValueValidation);
    let e = run("web-search", &["--query", "q", "--nope", "1"])
        .err()
        .unwrap();
    assert_eq!(e.kind(), ErrorKind::UnknownArgument);
    // Only a tool with a string `data` input takes --file.
    assert!(run("web-search", &["--query", "q", "--file", "x"]).is_err());
    assert!(run("ocr", &["--data", "x", "--file", "x"]).is_err());
    for n in ["NaN", "inf", "infinity"] {
        let e = run("speech", &["--text", "hi", "--speed", n])
            .err()
            .unwrap();
        assert_eq!(e.kind(), ErrorKind::ValueValidation, "{n}");
        assert!(e.to_string().contains("needs a finite number"), "{e}");
    }
    let e = run("speech", &["--text", "hi", "--format", "midi"])
        .err()
        .unwrap();
    assert_eq!(e.kind(), ErrorKind::InvalidValue);
    assert_eq!(
        run("speech", &["--text", "hi", "--format", "wav"])
            .unwrap()
            .args["format"],
        json!("wav")
    );
}

#[test]
fn help_marks_required_inputs_enums_keys_and_billing() {
    let tools = tools();
    let help = |cmd: &str| {
        command(find_tool(&tools, cmd).unwrap())
            .render_long_help()
            .to_string()
    };
    assert!(help("web-search").contains("(required)"));
    assert!(help("web-search").contains("Billing: per_call"));
    assert!(help("web-search").contains("kenari tool web-search"));
    assert!(help("speech").contains("wav"));
    assert!(help("x-search").contains("Keys: allowed_x_handles"));
    assert!(help("ocr").contains("--file <PATH>"));
    assert!(!help("web-search").contains("--file"));
}

#[test]
fn the_flags_kenari_owns_speak_the_language_of_the_process() {
    use crate::i18n::{with_lang, Lang};
    let tools = tools();
    let help = with_lang(Lang::Id, || {
        command(find_tool(&tools, "web-search").unwrap())
            .render_long_help()
            .to_string()
    });
    assert!(help.contains("(wajib)"), "{help}");
    assert!(help.contains("Biaya: per_call"), "{help}");
}

#[test]
fn type_arrays_with_null() {
    assert_eq!(kind(&json!({"type": ["string", "null"]})), "string");
    assert_eq!(kind(&json!({"type": ["string", "integer"]})), "");
    let tool = json!({"name": "kenari_t", "input_schema": {"properties": {
        "data": {"type": "object"}, "n": {"type": ["integer", "null"]}
    }}});
    let argv = vec!["t".into(), "--n".into(), "3".into()];
    assert_eq!(parse(&tool, argv, &b""[..]).unwrap().args["n"], json!(3));
    // --file is only for a string `data` input
    let argv = vec!["t".into(), "--file".into(), "x".into()];
    assert!(parse(&tool, argv, &b""[..]).is_err());
}

#[test]
fn args_is_the_base_and_flags_win() {
    let p = run(
        "web-search",
        &["--args", r#"{"query":"a","max_results":2}"#, "--query", "b"],
    )
    .unwrap();
    assert_eq!(
        Value::Object(p.args),
        json!({"query": "b", "max_results": 2})
    );
    let p = run_in("web-search", &["--args", "-"], r#"{"query":"from stdin"}"#).unwrap();
    assert_eq!(p.args["query"], json!("from stdin"));
    let e = run("web-search", &["--args", "{}"]).err().unwrap();
    assert_eq!(e.kind(), ErrorKind::MissingRequiredArgument);
    assert!(run("web-search", &["--args", "[1]"]).is_err());
    assert!(run("web-search", &["--args", "@/no/such/file"]).is_err());
}

#[test]
fn stdin_fills_one_input_the_way_it_takes_a_file() {
    let p = run_in("search-docs", &["--stdin", "query"], "long text\n").unwrap();
    assert_eq!(p.args["query"], json!("long text"));
    let p = run_in("ocr", &["--stdin", "data"], "hello").unwrap();
    assert_eq!(p.args["data"], json!("aGVsbG8="));
    let p = run_in(
        "image-edit",
        &["--prompt", "x", "--stdin", "images"],
        "hello",
    )
    .unwrap();
    assert_eq!(p.args["images"], json!([{"data": "aGVsbG8="}]));
    let p = run_in(
        "image-edit",
        &[
            "--prompt",
            "x",
            "--images",
            "https://e.test/a.png",
            "--stdin",
            "mask",
        ],
        "hello",
    )
    .unwrap();
    assert_eq!(p.args["mask"], json!({"data": "aGVsbG8="}));
    let p = run_in(
        "embed",
        &["--model", "m", "--stdin", "input"],
        r#"["a","b"]"#,
    )
    .unwrap();
    assert_eq!(p.args["input"], json!(["a", "b"]));
    let p = run_in(
        "web-search",
        &["--query", "q", "--stdin", "max-results"],
        "4",
    )
    .unwrap();
    assert_eq!(p.args["max_results"], json!(4));
    // [refusals] an unknown input, the same input as a flag, two readers of stdin
    for argv in [
        &["--stdin", "nope"][..],
        &["--stdin", "query", "--query", "q"],
        &["--stdin", "query", "--args", "-"],
    ] {
        let e = run_in("web-search", argv, "x").err().unwrap();
        assert_eq!(e.exit_code(), 2, "{argv:?}");
    }
    assert!(run_in("ocr", &["--stdin", "data", "--file", "x"], "x").is_err());
    let big = "x".repeat(MAX_INPUT as usize + 1);
    assert!(run_in("search-docs", &["--stdin", "query"], &big).is_err());
}

#[test]
fn out_defaults_to_kenari_media() {
    assert_eq!(
        run("balance", &[]).unwrap().out,
        PathBuf::from("kenari-media")
    );
    assert_eq!(
        run("balance", &["--out", "x"]).unwrap().out,
        PathBuf::from("x")
    );
}

#[test]
fn file_becomes_base64_data() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("scan.PDF");
    std::fs::write(&path, b"hello").unwrap();
    let p = run("ocr", &["--file", path.to_str().unwrap()]).unwrap();
    // The server reads the type from the bytes, so no mime_type is guessed.
    assert_eq!(Value::Object(p.args), json!({"data": "aGVsbG8="}));
    let missing = dir.path().join("missing");
    assert!(run("ocr", &["--file", missing.to_str().unwrap()]).is_err());
    let big = dir.path().join("big.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(MAX_INPUT + 1)
        .unwrap();
    let e = run("ocr", &["--file", big.to_str().unwrap()])
        .err()
        .unwrap();
    assert!(e.to_string().contains("past 10 MiB"), "{e}");
    let e = run("ocr", &["--file", dir.path().to_str().unwrap()])
        .err()
        .unwrap();
    assert!(e.to_string().contains("is not a file"), "{e}");
}

#[test]
fn nested_file_inputs_take_a_file_a_url_or_json() {
    let dir = tempfile::TempDir::new().unwrap();
    let a = dir.path().join("a.png");
    std::fs::write(&a, b"hello").unwrap();
    let at = format!("@{}", a.display());

    // [array] repeated flags, each a local file, a URL or JSON
    let p = run(
        "image-edit",
        &[
            "--prompt",
            "x",
            "--images",
            &at,
            "--images",
            "https://example.com/b.png",
            "--images",
            r#"[{"url":"https://example.com/c.png"}]"#,
        ],
    )
    .unwrap();
    assert_eq!(
        p.args["images"],
        json!([
            {"data": "aGVsbG8="},
            {"url": "https://example.com/b.png"},
            {"url": "https://example.com/c.png"}
        ])
    );

    // [object] one value
    let p = run(
        "image-edit",
        &["--prompt", "x", "--images", &at, "--mask", &at],
    )
    .unwrap();
    assert_eq!(p.args["mask"], json!({"data": "aGVsbG8="}));
    let p = run(
        "video-generate",
        &[
            "--prompt",
            "x",
            "--model",
            "m",
            "--image",
            &at,
            "--end-image",
            &at,
        ],
    )
    .unwrap();
    assert_eq!(p.args["image"], json!({"data": "aGVsbG8="}));
    assert_eq!(p.args["end_image"], json!({"data": "aGVsbG8="}));

    // [refusals] a missing file, a JSON array for an object, plain text
    let gone = format!("@{}", dir.path().join("gone.png").display());
    assert!(run("image-edit", &["--prompt", "x", "--images", &gone]).is_err());
    assert!(run(
        "image-edit",
        &["--prompt", "x", "--images", &at, "--mask", "[1]"]
    )
    .is_err());
    assert!(run("image-edit", &["--prompt", "x", "--images", "not json"]).is_err());
}

#[test]
fn text_can_start_with_a_dash() {
    let p = run("search-docs", &["--query", "-streaming"]).unwrap();
    assert_eq!(p.args["query"], json!("-streaming"));
    let p = run("image-generate", &["--prompt", "- a cat\n- a dog"]).unwrap();
    assert_eq!(p.args["prompt"], json!("- a cat\n- a dog"));
    let p = run("embed", &["--model", "m", "--input", r#"["-a"]"#]).unwrap();
    assert_eq!(p.args["input"], json!(["-a"]));
}

#[test]
fn the_10_mib_are_one_budget_for_all_the_local_input_of_a_call() {
    let dir = tempfile::TempDir::new().unwrap();
    let six = dir.path().join("six.png");
    std::fs::File::create(&six)
        .unwrap()
        .set_len(6 * 1024 * 1024)
        .unwrap();
    let at = format!("@{}", six.display());
    assert!(run("image-edit", &["--prompt", "x", "--images", &at]).is_ok());
    // Two files that each fit do not fit together.
    let e = run(
        "image-edit",
        &["--prompt", "x", "--images", &at, "--images", &at],
    )
    .err()
    .unwrap();
    assert_eq!(e.exit_code(), 2);
    assert!(e.to_string().contains("past 10 MiB"), "{e}");
    let e = run(
        "image-edit",
        &["--prompt", "x", "--images", &at, "--mask", &at],
    )
    .err()
    .unwrap();
    assert_eq!(e.exit_code(), 2);
    // stdin counts against the same budget as a file.
    let five = "x".repeat(5 * 1024 * 1024);
    let e = run_in(
        "image-edit",
        &["--prompt", "x", "--images", &at, "--stdin", "mask"],
        &five,
    )
    .err()
    .unwrap();
    assert_eq!(e.exit_code(), 2);
    let args = dir.path().join("args.json");
    std::fs::write(
        &args,
        format!(r#"{{"prompt":"{}"}}"#, "y".repeat(5 * 1024 * 1024)),
    )
    .unwrap();
    let e = run(
        "image-edit",
        &["--args", &format!("@{}", args.display()), "--images", &at],
    )
    .err()
    .unwrap();
    assert_eq!(e.exit_code(), 2);
}

#[test]
fn numbers_and_enums_are_checked_against_the_schema_whatever_gave_them() {
    assert_eq!(
        run("image-generate", &["--prompt", "x", "--n", "4"])
            .unwrap()
            .args["n"],
        json!(4)
    );
    for argv in [
        &["--prompt", "x", "--n", "5"][..],
        &["--prompt", "x", "--n", "0"],
        &["--args", r#"{"prompt":"x","n":9}"#],
    ] {
        let e = run("image-generate", argv).err().unwrap();
        assert_eq!(e.kind(), ErrorKind::ValueValidation, "{argv:?}");
    }
    let e = run("image-generate", &["--prompt", "x", "--n", "5"])
        .err()
        .unwrap();
    assert!(e.to_string().contains("--n must be at most 4"), "{e}");
    let e = run("speech", &["--text", "hi", "--speed", "0.1"])
        .err()
        .unwrap();
    assert!(
        e.to_string().contains("--speed must be at least 0.25"),
        "{e}"
    );
    let e = run("speech", &["--args", r#"{"text":"hi","format":"midi"}"#])
        .err()
        .unwrap();
    assert!(
        e.to_string().contains("--format must be one of: mp3, wav"),
        "{e}"
    );
    let e = run_in("speech", &["--text", "hi", "--stdin", "speed"], "9")
        .err()
        .unwrap();
    assert_eq!(e.exit_code(), 2);
}

#[test]
fn the_declared_type_is_checked_before_the_bounds_whatever_gave_the_value() {
    for argv in [
        &["--prompt", "x", "--n", "1.5"][..],
        &["--args", r#"{"prompt":"x","n":1.5}"#],
        &["--args", r#"{"prompt":"x","n":"2"}"#],
        &["--args", r#"{"prompt":"x","preview":"yes"}"#],
        &["--args", r#"{"prompt":3}"#],
    ] {
        let e = run("image-generate", argv).err().unwrap();
        assert_eq!(e.exit_code(), 2, "{argv:?}");
    }
    let e = run("image-generate", &["--args", r#"{"prompt":"x","n":1.5}"#])
        .err()
        .unwrap();
    assert!(e.to_string().contains("--n must be a whole number"), "{e}");
    let e = run("image-generate", &["--args", r#"{"prompt":3}"#])
        .err()
        .unwrap();
    assert!(
        e.to_string().contains("--prompt must be a JSON string"),
        "{e}"
    );
    // A whole number written as 2.0 is an integer.
    assert!(run("image-generate", &["--args", r#"{"prompt":"x","n":2.0}"#]).is_ok());
    let e = run_in("image-generate", &["--prompt", "x", "--stdin", "n"], "1.5")
        .err()
        .unwrap();
    assert_eq!(e.exit_code(), 2);
}
