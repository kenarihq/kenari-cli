//! `kenari configure`, `kenari reset`, and what `kenari claude|codex|grok` print and do
//! around a launch: the CLI half of the Node CLI's `test/cli.test.js` (its plan half is in
//! `kenari-harnesses`, see `docs/retired-tests.md`). Names are the JS case names in
//! snake_case, with their lesson comments.
//!
//! The harness is a shell script that exits 0 (or with a chosen code), so these tests
//! look at what `kenari` does and prints, not at what a harness does with the router;
//! `e2e.rs` does that.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use common::*;
use serde_json::{json, Value};

fn glm() -> Value {
    json!({
        "id": "glm-5-2",
        "endpoints": ["chat"],
        "pricing": {"input": 13_600_000_000u64, "output": 40_800_000_000u64,
                    "currency": "IDR", "unit": "micro_idr_per_1m_tokens"},
        "context_length": 200_000,
        "output_limit": 32_000,
        "reasoning_options": ["high", "xhigh"],
    })
}

/// A model entry the way the gateway words it.
fn entry(id: &str, options: Option<Value>) -> Value {
    let mut model = json!({"id": id, "endpoints": ["chat"], "pricing": {}});
    if let Some(options) = options {
        model["reasoning_options"] = options;
    }
    model
}

/// A logged-in home whose gateway serves `models`.
fn setup(models: Value) -> (Home, kenari_fakegw::Handle) {
    let gateway = gateway_with_models(models);
    let home = Home::with_gateway(&gateway.url());
    home.login();
    (home, gateway)
}

fn config(home: &Home) -> toml::Table {
    std::fs::read_to_string(home.config_file())
        .unwrap()
        .parse()
        .unwrap()
}

/// All six Claude slots, with `overrides` as `(slot, value)`.
fn claude_flags(overrides: &[(&str, &str)]) -> Vec<String> {
    ["main", "opus", "sonnet", "haiku", "fable", "subagents"]
        .iter()
        .flat_map(|slot| {
            let value = overrides
                .iter()
                .find(|(s, _)| s == slot)
                .map_or("native", |(_, v)| v);
            [format!("--{slot}"), value.to_string()]
        })
        .collect()
}

fn configure_claude(
    home: &Home,
    overrides: &[(&str, &str)],
    extra: &[&str],
) -> assert_cmd::assert::Assert {
    let flags = claude_flags(overrides);
    let mut args = vec!["configure", "claude", "--yes"];
    args.extend(flags.iter().map(String::as_str));
    args.extend_from_slice(extra);
    home.kenari(&args).assert()
}

/// A PATH directory with a harness that does nothing and exits with `code`.
fn tool(home: &Home, name: &str, code: i32) -> PathBuf {
    home.bin_with_script(name, &format!("exit {code}"))
}

fn launch(home: &Home, bin: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    home.kenari_with_path(bin, args).assert()
}

// ---- help, configure automation ----

#[test]
fn help_exposes_v2_surface_and_removed_commands_stay_unknown() {
    let home = Home::new();
    let out = home.kenari(&["help"]).assert().success();
    let text = stdout(&out);
    for command in [
        "configure",
        "reset",
        "run",
        "update",
        "status",
        "models",
        "login",
    ] {
        assert!(
            text.lines().any(|l| l.trim_start().starts_with(command)),
            "`{command}` is not listed in:\n{text}"
        );
    }
    contains(&text, "kenari <harness>");
    assert!(
        !text.lines().any(|l| l.trim_start().starts_with("use ")),
        "{text}"
    );
    // A command that used to exist is not a harness either, and the error says so.
    for old in [["use", "claude"], ["key", "show"]] {
        let out = home.kenari(&old).assert().failure().code(1);
        contains(
            &stderr(&out),
            &format!("unknown command or harness `{}`", old[0]),
        );
    }
}

#[test]
fn native_only_automation_needs_no_login_or_catalog() {
    // No login, and a gateway that is not there at all.
    let home = Home::with_gateway(&dead_origin());
    let out = configure_claude(&home, &[], &[]).success();
    contains(&stdout(&out), "ok: routing configuration saved");
    let table = config(&home);
    assert_eq!(table["version"].as_integer(), Some(3));
    assert_eq!(
        table["harness"]["claude"]["roles"]["main"].as_str(),
        Some("native")
    );
    assert!(!home.credentials_file().exists());
}

#[test]
fn non_interactive_automation_rejects_partial_roles() {
    let home = Home::new();
    let out = home
        .kenari(&["configure", "codex", "--main", "native", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "missing --review, --subagents");
    let out = home
        .kenari(&["configure", "grok", "--yes"])
        .assert()
        .failure()
        .code(1);
    let err = stderr(&out);
    contains(&err, "missing --main");
    lacks(&err, "subagents");
    assert!(
        !home.config_file().exists(),
        "a refused configure writes nothing"
    );
}

#[test]
fn non_interactive_configure_requires_an_explicit_tool() {
    let home = Home::new();
    let out = home
        .kenari(&["configure", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "--yes requires an explicit tool");
    // Without --yes and without a terminal there is nobody to ask either.
    let out = home.kenari(&["configure"]).assert().failure().code(1);
    contains(
        &stderr(&out),
        "non-interactive configuration requires an explicit tool",
    );
    let out = home
        .kenari(&["configure", "claude"])
        .assert()
        .failure()
        .code(1);
    contains(
        &stderr(&out),
        "non-interactive configuration requires --yes and every role",
    );
    let out = home
        .kenari(&["configure", "nope", "--yes"])
        .assert()
        .failure()
        .code(1);
    contains(
        &stderr(&out),
        "unknown tool \"nope\". Known tools: claude, codex, grok",
    );
}

#[test]
fn fixed_route_validates_catalog_and_writes_namespaced_config() {
    let (home, _gateway) = setup(json!([glm()]));
    let out = home
        .kenari(&[
            "configure",
            "codex",
            "--main",
            "picker",
            "--review",
            "inherit",
            "--subagents",
            "kenari/glm-5-2",
            "--yes",
        ])
        .assert()
        .success();
    contains(&stdout(&out), "subagents    kenari/glm-5-2");
    let table = config(&home);
    let roles = &table["harness"]["codex"]["roles"];
    assert_eq!(roles["main"].as_str(), Some("picker"));
    assert_eq!(roles["review"].as_str(), Some("inherit"));
    assert_eq!(roles["subagents"]["model"].as_str(), Some("glm-5-2"));
    assert!(roles["subagents"].get("effort").is_none());
    // The catalog was fetched to check the model, and is cached for the launch.
    let cache: Value = serde_json::from_str(
        &std::fs::read_to_string(home.path().join("cache").join("catalog.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cache["models"][0]["id"], "glm-5-2");
}

#[test]
fn unknown_fixed_model_fails_closed() {
    let (home, _gateway) = setup(json!([glm()]));
    let out = home
        .kenari(&[
            "configure",
            "codex",
            "--main",
            "kenari/missing",
            "--review",
            "inherit",
            "--subagents",
            "inherit",
            "--yes",
        ])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "kenari/missing");
    assert!(!home.config_file().exists());
}

#[test]
fn a_fixed_model_needs_a_login() {
    let gateway = gateway_with_models(json!([glm()]));
    let home = Home::with_gateway(&gateway.url());
    let out = configure_claude(&home, &[("sonnet", "kenari/glm-5-2")], &[])
        .failure()
        .code(1);
    contains(&stderr(&out), "kenari login");
    assert!(!home.config_file().exists());
}

// The Node CLI ignored a role flag when --yes was missing, which made a typo in a script
// look like it had been honoured.
#[test]
fn role_flags_without_yes_are_refused_not_ignored() {
    let home = Home::new();
    let out = home
        .kenari(&["configure", "claude", "--main", "native"])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "role flags need --yes");
}

#[test]
fn configure_pins_effort_per_slot_and_refuses_it_on_a_native_slot() {
    let (home, _gateway) = setup(json!([glm()]));
    configure_claude(
        &home,
        &[("sonnet", "kenari/glm-5-2")],
        &["--sonnet-effort", "xhigh"],
    )
    .success();
    let table = config(&home);
    let sonnet = &table["harness"]["claude"]["roles"]["sonnet"];
    assert_eq!(sonnet["model"].as_str(), Some("glm-5-2"));
    assert_eq!(sonnet["effort"].as_str(), Some("xhigh"));
    // A native slot never reaches the gateway, so pinning one is a mistake worth naming.
    let out = configure_claude(&home, &[], &["--sonnet-effort", "max"])
        .failure()
        .code(1);
    contains(
        &stderr(&out),
        "--sonnet-effort needs --sonnet set to a kenari/",
    );
}

#[test]
fn grok_automation_copies_matching_slots_and_rejects_a_mismatch() {
    let (home, _gateway) = setup(json!([glm()]));
    let out = home
        .kenari(&["configure", "grok", "--main", "kenari/glm-5-2", "--yes"])
        .assert()
        .success();
    let table = config(&home);
    let roles = table["harness"]["grok"]["roles"].as_table().unwrap();
    // Subagents follow main, so the config holds main only.
    assert_eq!(roles.keys().collect::<Vec<_>>(), ["main"]);
    assert_eq!(roles["main"]["model"].as_str(), Some("glm-5-2"));
    let said = stdout(&out);
    contains(&said, "main         kenari/glm-5-2");
    lacks(&said, "subagents");

    let status = stdout(
        &home
            .kenari_with_path(&home.empty_bin(), &["status"])
            .assert()
            .success(),
    );
    contains(&status, "main         kenari/glm-5-2");
    lacks(&status, "subagents");

    // A command line written for the Node CLI names both slots; a mismatch is refused.
    home.kenari(&[
        "configure",
        "grok",
        "--main",
        "kenari/glm-5-2",
        "--subagents",
        "kenari/glm-5-2",
        "--yes",
    ])
    .assert()
    .success();
    let out = home
        .kenari(&[
            "configure",
            "grok",
            "--main",
            "native",
            "--subagents",
            "kenari/glm-5-2",
            "--yes",
        ])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "inherit the parent model");
}

// R41: Grok's subagents inherit main's model and its effort, so `--subagents-effort` is
// not a setting of its own. It used to be accepted and dropped without a word. It now
// sets main's effort when main has none, and is refused when it would disagree.
#[test]
fn grok_subagents_effort_applies_to_main_when_main_has_none() {
    let (home, _gateway) = setup(json!([glm()]));
    for extra in [
        vec!["--subagents-effort", "high"],
        vec![
            "--subagents",
            "kenari/glm-5-2",
            "--subagents-effort",
            "high",
        ],
        // R57: an equal duplicate is accepted; only a conflicting one is refused (below).
        vec!["--main-effort", "high", "--subagents-effort", "high"],
    ] {
        let mut args = vec!["configure", "grok", "--main", "kenari/glm-5-2", "--yes"];
        args.extend_from_slice(&extra);
        let out = home.kenari(&args).assert().success();
        let table = config(&home);
        let roles = table["harness"]["grok"]["roles"].as_table().unwrap();
        assert_eq!(roles["main"]["effort"].as_str(), Some("high"), "{extra:?}");
        assert!(roles.get("subagents").is_none(), "{extra:?}");
        contains(&stdout(&out), "main         kenari/glm-5-2");
    }
}

#[test]
fn grok_subagents_effort_that_disagrees_with_main_is_refused_and_nothing_is_written() {
    let (home, _gateway) = setup(json!([glm()]));
    let out = home
        .kenari(&[
            "configure",
            "grok",
            "--main",
            "kenari/glm-5-2",
            "--main-effort",
            "xhigh",
            "--subagents-effort",
            "high",
            "--yes",
        ])
        .assert()
        .failure()
        .code(1);
    let err = stderr(&out);
    contains(&err, "--subagents-effort");
    contains(&err, "inherit");
    contains(&err, "--main-effort");
    assert!(!home.config_file().exists());

    // Nothing to apply it to: main is not a Kenari model.
    let out = home
        .kenari(&[
            "configure",
            "grok",
            "--main",
            "native",
            "--subagents-effort",
            "high",
            "--yes",
        ])
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "--subagents-effort");
    assert!(!home.config_file().exists());
}

// R49 / F7: `configure` chooses a model from the list it loaded. When that list is a stale
// cache (the refresh failed), it says so before the choice is saved, as `run` does.
#[test]
fn configure_says_when_the_model_list_is_a_stale_cache() {
    let (home, gateway) = setup(json!([glm()]));
    home.kenari(&["models"]).assert().success();
    let cache = home.path().join("cache").join("catalog.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
    doc["fetched_at"] = json!(1);
    std::fs::write(&cache, doc.to_string()).unwrap();
    drop(gateway);

    let out = home
        .kenari(&["configure", "grok", "--main", "kenari/glm-5-2", "--yes"])
        .assert()
        .success();
    let err = stderr(&out);
    contains(&err, "warning: using a stale model list (refresh failed:");
    assert_eq!(err.matches("stale model list").count(), 1, "{err}");
}

// ---- status ----

#[test]
fn status_json_is_offline_and_never_prints_credential() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    let before = gateway.requests().len();
    let out = home
        .kenari_with_path(&home.empty_bin(), &["status", "--json"])
        .assert()
        .success();
    let text = stdout(&out);
    lacks(&text, KEY);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["login"]["logged_in"], true);
    assert_eq!(
        gateway.requests().len(),
        before,
        "status without --check is a local view"
    );
}

fn write_effort(
    home: &Home,
    model: &str,
    requested: Value,
    gated: Value,
    pinned: bool,
    at_ms: i64,
) {
    let dir = home.path().join("state");
    std::fs::create_dir_all(&dir).unwrap();
    let record = json!({"model": model, "requested": requested, "gated": gated,
                        "status": 200, "pinned": pinned, "at": at_ms});
    let file = json!({"version": 1, "records": { model: record }});
    std::fs::write(dir.join("effort.json"), file.to_string()).unwrap();
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn status_text(home: &Home) -> String {
    stdout(
        &home
            .kenari_with_path(&home.empty_bin(), &["status"])
            .assert()
            .success(),
    )
}

fn effort_line(text: &str) -> Option<String> {
    text.lines()
        .find(|l| l.starts_with("effort"))
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[test]
fn status_renders_effort_record_and_distinguishes_unreported_from_none() {
    let home = Home::new();
    write_effort(
        &home,
        "gpt-5-6-luna",
        Value::Null,
        Value::Null,
        false,
        now_ms() - 240_000,
    );
    let text = status_text(&home);
    assert_eq!(
        effort_line(&text).as_deref(),
        Some("effort kenari/gpt-5-6-luna requested=unset gated=unreported 200 4m ago"),
        "{text}"
    );
    let out = home
        .kenari_with_path(&home.empty_bin(), &["status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let record = &v["effort"][0];
    assert_eq!(record["model"], "gpt-5-6-luna");
    assert_eq!(record["requested"], Value::Null);
    assert_eq!(record["gated"], Value::Null);
    assert_eq!(record["status"], 200);
    assert_eq!(record["pinned"], false);

    // A time in the future reads as 0s, so the line does not depend on the clock ticking.
    write_effort(
        &home,
        "gpt-5-6-luna",
        json!("max"),
        json!("none"),
        false,
        now_ms() + 60_000,
    );
    assert_eq!(
        effort_line(&status_text(&home)).as_deref(),
        Some("effort kenari/gpt-5-6-luna requested=max gated=none 200 0s ago")
    );

    // A client that picked the none level must not read the same as one that picked
    // nothing at all. This is the pair the previous wording collapsed.
    write_effort(
        &home,
        "gpt-5-6-luna",
        json!("none"),
        json!("none"),
        false,
        now_ms(),
    );
    let line = effort_line(&status_text(&home)).unwrap();
    contains(&line, "requested=none gated=none");
    lacks(&line, "requested=unset");
}

#[test]
fn status_omits_effort_when_no_record_exists() {
    let home = Home::new();
    let text = status_text(&home);
    assert!(effort_line(&text).is_none(), "{text}");
    // An unreadable record file is no record, not an error.
    std::fs::create_dir_all(home.path().join("state")).unwrap();
    std::fs::write(home.path().join("state").join("effort.json"), "{ nope").unwrap();
    assert!(effort_line(&status_text(&home)).is_none());
}

#[test]
fn status_marks_a_pinned_level_so_it_never_silently_disagrees_with_the_session() {
    let home = Home::new();
    write_effort(
        &home,
        "glm-5-2",
        json!("max"),
        json!("xhigh"),
        true,
        now_ms(),
    );
    let line = effort_line(&status_text(&home)).unwrap();
    contains(
        &line,
        "kenari/glm-5-2 requested=max (pinned) gated=xhigh 200",
    );
}

// ---- models ----

#[test]
fn models_json_uses_reasoning_options_and_limits() {
    let (home, _gateway) = setup(json!([glm()]));
    let out = home.kenari(&["models", "--json"]).assert().success();
    let text = stdout(&out);
    let v: Value = serde_json::from_str(&text).unwrap();
    let model = &v["models"][0];
    assert_eq!(model["id"], "glm-5-2");
    assert_eq!(model["max_output"], 32_000);
    assert_eq!(model["context"], 200_000);
    assert_eq!(model["reasoning"]["efforts"], json!(["high", "xhigh"]));
    lacks(&text, "reasoning_efforts");
}

fn models_rows(home: &Home) -> Vec<String> {
    stdout(&home.kenari(&["models"]).assert().success())
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

fn row_of(rows: &[String], id: &str) -> String {
    rows.iter()
        .find(|r| r.starts_with(&format!("{id} ")))
        .unwrap_or_else(|| panic!("no row for {id} in {rows:?}"))
        .clone()
}

#[test]
fn models_table_renders_unknown_unsupported_and_advertised_effort_states() {
    let (home, _gateway) = setup(json!([
        entry("unknown", None),
        entry("unsupported", Some(json!([]))),
        entry("listed", Some(json!(["high", "xhigh"]))),
    ]));
    let rows = models_rows(&home);
    // Anchored to the row, so a stray match elsewhere in the table cannot pass these.
    contains(&row_of(&rows, "unknown"), " unknown ");
    contains(&row_of(&rows, "unsupported"), " unsupported ");
    contains(&row_of(&rows, "listed"), " high,xhigh ");
    // "none" is a level, not the empty set. A model advertising it must render it, and
    // a model with no levels must not borrow the word.
    lacks(&row_of(&rows, "unsupported"), "none");
}

#[test]
fn models_table_renders_none_as_the_level_it_is_not_as_the_empty_set() {
    let (home, _gateway) = setup(json!([
        entry(
            "full",
            Some(json!(["none", "low", "medium", "high", "xhigh", "max"]))
        ),
        entry(
            "minimalist",
            Some(json!(["minimal", "low", "medium", "high"]))
        ),
    ]));
    let rows = models_rows(&home);
    contains(&row_of(&rows, "full"), " none,low,medium,high,xhigh,max ");
    // minimal is a real level on 5 production models and is outside the set the rest of
    // this codebase assumes. It must survive to the display verbatim.
    contains(&row_of(&rows, "minimalist"), " minimal,low,medium,high ");
}

// ---- reset, logout ----

#[test]
fn reset_leaves_login_but_removes_unused_shared_cache() {
    let (home, _gateway) = setup(json!([glm()]));
    home.kenari(&[
        "configure",
        "codex",
        "--main",
        "picker",
        "--review",
        "inherit",
        "--subagents",
        "inherit",
        "--yes",
    ])
    .assert()
    .success();
    let cache = home.path().join("cache").join("catalog.json");
    assert!(cache.exists(), "configure fetched the catalog");
    let out = home.kenari(&["reset", "codex"]).assert().success();
    contains(&stdout(&out), "ok: reset codex");
    assert!(home.credentials_file().exists(), "login stays");
    assert!(!cache.exists(), "nothing routes to Kenari any more");
    assert!(config(&home).get("harness").is_none());
}

#[test]
fn reset_keeps_the_cache_while_another_harness_still_routes_to_kenari() {
    let (home, _gateway) = setup(json!([glm()]));
    home.kenari(&["configure", "grok", "--main", "kenari/glm-5-2", "--yes"])
        .assert()
        .success();
    home.kenari(&[
        "configure",
        "codex",
        "--main",
        "native",
        "--review",
        "inherit",
        "--subagents",
        "inherit",
        "--yes",
    ])
    .assert()
    .success();
    let cache = home.path().join("cache").join("catalog.json");
    home.kenari(&["reset", "codex"]).assert().success();
    assert!(cache.exists());
    let table = config(&home);
    assert!(table["harness"].get("codex").is_none());
    assert!(table["harness"].get("grok").is_some());
    // And without a name, every harness with routing goes.
    let out = home.kenari(&["reset"]).assert().success();
    contains(&stdout(&out), "ok: reset grok");
    assert!(!cache.exists());
}

#[test]
fn reset_with_nothing_configured_says_so() {
    let home = Home::new();
    let out = home.kenari(&["reset"]).assert().success();
    contains(&stdout(&out), "nothing to reset");
    assert!(!home.config_file().exists());
}

#[test]
fn logout_deletes_only_the_kenari_credential() {
    let (home, _gateway) = setup(json!([glm()]));
    configure_claude(&home, &[], &[]).success();
    home.kenari(&["logout"]).assert().success();
    assert!(!home.credentials_file().exists());
    assert!(home.config_file().exists(), "routing configuration stays");
}

// The whole point of --api-key is a headless machine, so every cell of the flag matrix is
// asserted, not just the happy path: a removed flag that still silently ran the loopback
// flow would hang a VPS for five minutes.
#[test]
fn login_flag_matrix_every_removed_flag_is_rejected_and_stores_nothing() {
    let home = Home::new();
    let cases: [(&[&str], i32, &str); 5] = [
        (&["login", "--stdin"], 1, "--stdin was removed"),
        (&["login", "--paste"], 1, "--paste was removed"),
        (&["login", "--no-browser"], 1, "--no-browser was removed"),
        // A positional is a usage error: clap says so, and exits 2.
        (&["login", "extra"], 2, "unexpected argument"),
        (&["login", "--api-key", KEY], 1, "history"),
    ];
    for (argv, code, message) in cases {
        let out = home.kenari(argv).assert().failure().code(code);
        let err = stderr(&out);
        assert!(err.contains(message), "{argv:?}: {err}");
        if argv.last() != Some(&KEY) {
            lacks(&err, KEY);
        }
        assert!(
            !home.credentials_file().exists(),
            "{argv:?} must not store a key"
        );
    }
    // The removal notice has to point at the replacement, or a VPS user is stuck.
    let out = home.kenari(&["login", "--paste"]).assert().failure();
    contains(&stderr(&out), "kenari login --api-key");
}

// ---- launching: what is printed, and what is not ----

#[test]
fn wrapper_requires_configuration_outside_a_tty() {
    let home = Home::new();
    let bin = tool(&home, "claude", 0);
    let out = launch(&home, &bin, &["claude", "--version"])
        .failure()
        .code(1);
    contains(&stderr(&out), "run: kenari configure claude");
}

#[test]
fn fixed_slots_print_advertised_effort_capabilities_and_narrowing_warning_on_stderr() {
    // (id, reasoning_options, the line, whether Claude Code's five levels get a warning)
    let cases: [(&str, Option<Value>, &str, bool); 5] = [
        (
            "unknown",
            None,
            "effort unknown (gateway reports no capability)",
            false,
        ),
        ("unsupported", Some(json!([])), "effort unsupported", false),
        (
            "narrow",
            Some(json!(["high", "xhigh"])),
            "effort high, xhigh",
            true,
        ),
        (
            "full",
            Some(json!(["low", "medium", "high", "xhigh", "max"])),
            "effort low, medium, high, xhigh, max",
            false,
        ),
        (
            "minimal",
            Some(json!(["minimal", "low", "medium", "high", "xhigh", "max"])),
            "effort minimal, low, medium, high, xhigh, max",
            false,
        ),
    ];
    for (id, options, line, warning) in cases {
        let (home, _gateway) = setup(json!([entry(id, options)]));
        let bin = tool(&home, "claude", 0);
        configure_claude(&home, &[("sonnet", &format!("kenari/{id}"))], &[]).success();
        let out = launch(&home, &bin, &["claude", "--version"]).success();
        let err = stderr(&out);
        contains(&err, &format!("sonnet -> kenari/{id}  {line}"));
        assert_eq!(
            stdout(&out),
            "",
            "capability output must not corrupt stdout"
        );
        assert_eq!(err.contains("warning:"), warning, "{id}: {err}");
        if warning {
            contains(&err, "high, xhigh, so the gateway adjusts the rest");
        }
    }
}

#[test]
fn native_only_wrapper_prints_no_capability_output() {
    let home = Home::new();
    let bin = tool(&home, "claude", 0);
    configure_claude(&home, &[], &[]).success();
    let out = launch(&home, &bin, &["claude", "--version"]).success();
    let err = stderr(&out);
    lacks(&err, "effort");
    lacks(&err, "capability");
    assert_eq!(stdout(&out), "");
}

#[test]
fn native_wrapper_preserves_original_child_exit_code() {
    let home = Home::new();
    let bin = tool(&home, "claude", 7);
    configure_claude(&home, &[], &[]).success();
    launch(&home, &bin, &["claude", "--version"]).code(7);
}

#[test]
fn the_narrowing_warning_is_per_model_not_per_slot_and_names_the_right_tool() {
    let (home, _gateway) = setup(json!([entry("narrow", Some(json!(["high", "xhigh"])))]));
    let bin = tool(&home, "claude", 0);
    // The real shape: a user routing every slot at one model, not the one-slot mockup.
    let all: Vec<(&str, &str)> = ["main", "opus", "sonnet", "haiku", "fable", "subagents"]
        .iter()
        .map(|s| (*s, "kenari/narrow"))
        .collect();
    configure_claude(&home, &all, &[]).success();
    let err = stderr(&launch(&home, &bin, &["claude", "--version"]).success());
    let warnings = err
        .lines()
        .filter(|l| l.contains("warning: Claude Code offers"))
        .count();
    assert_eq!(
        warnings, 1,
        "one warning for the model, not one per slot:\n{err}"
    );
    // Every slot still gets its own capability line: that part is per slot by design.
    let lines = err
        .lines()
        .filter(|l| l.contains("effort high, xhigh"))
        .count();
    assert_eq!(lines, 6, "{err}");
}

#[test]
fn the_narrowing_warning_names_codex_when_codex_is_what_is_launching() {
    let (home, _gateway) = setup(json!([entry("narrow", Some(json!(["high", "xhigh"])))]));
    // The banner prints just before spawn, so the fixture has to survive the whole codex
    // launch path: login status for the native base, then debug models for the catalog.
    let bin = home.bin_with_fakes(&["codex"]);
    home.kenari(&[
        "configure",
        "codex",
        "--main",
        "kenari/narrow",
        "--review",
        "inherit",
        "--subagents",
        "inherit",
        "--yes",
    ])
    .assert()
    .success();
    let out = launch(&home, &bin, &["codex", "--version"]).success();
    let err = stderr(&out);
    // The launcher serves both tools. Telling a Codex user what Claude Code offers is
    // describing a control they are not looking at.
    lacks(&err, "Claude Code offers");
    contains(&err, "effort high, xhigh");
}

#[test]
fn two_slots_on_different_models_each_report_their_own_capability_aligned() {
    let (home, _gateway) = setup(json!([
        entry("aa", Some(json!(["high", "xhigh"]))),
        entry(
            "bbbbbbbbbbbb",
            Some(json!(["low", "medium", "high", "xhigh", "max"]))
        ),
    ]));
    let bin = tool(&home, "claude", 0);
    configure_claude(
        &home,
        &[("opus", "kenari/aa"), ("sonnet", "kenari/bbbbbbbbbbbb")],
        &[],
    )
    .success();
    let err = stderr(&launch(&home, &bin, &["claude", "--version"]).success());
    let rows: Vec<&str> = err.lines().filter(|l| l.contains(" -> kenari/")).collect();
    assert_eq!(rows.len(), 2, "{err}");
    // Each slot reports ITS OWN model. Indexing the catalog instead of matching by id
    // gives both rows the first model's levels, which a single-slot test cannot see.
    let opus = rows.iter().find(|l| l.contains("kenari/aa ")).unwrap();
    let sonnet = rows
        .iter()
        .find(|l| l.contains("kenari/bbbbbbbbbbbb"))
        .unwrap();
    assert!(opus.ends_with("effort high, xhigh"), "{opus}");
    assert!(
        sonnet.ends_with("effort low, medium, high, xhigh, max"),
        "{sonnet}"
    );
    // The model column is padded to the widest id, so "effort" starts at one column.
    assert_eq!(opus.find("effort"), sonnet.find("effort"));
    // Only the narrow model warns. The other advertises all five.
    let warnings: Vec<&str> = err
        .lines()
        .filter(|l| l.contains("warning: Claude Code offers"))
        .collect();
    assert_eq!(warnings.len(), 1, "{err}");
    contains(warnings[0], "aa advertises only");
}

// buildClaudeLaunch refuses this, so the launch never happens. Printing capability advice
// first made a real run read as though the advice caused the error.
#[test]
fn a_launch_that_dies_on_a_bad_environment_prints_no_capability_advice_first() {
    let (home, _gateway) = setup(json!([entry("narrow", Some(json!(["high", "xhigh"])))]));
    let bin = tool(&home, "claude", 0);
    configure_claude(&home, &[("sonnet", "kenari/narrow")], &[]).success();
    let out = launch(&home, &bin, &["claude", "--fallback-model", "sonnet"])
        .failure()
        .code(1);
    let err = stderr(&out);
    contains(&err, "fallback models are disabled");
    lacks(&err, "effort high, xhigh");
    lacks(&err, "warning: Claude Code offers");
}

// The manual setup in /docs/tools exports these, and the CLI used to refuse to launch on
// them, which left anyone who had followed the docs unable to run the CLI at all.
#[test]
fn the_documented_manual_environment_is_reported_and_taken_over_not_fatal() {
    let (home, _gateway) = setup(json!([entry(
        "narrow",
        Some(json!(["low", "medium", "high", "xhigh", "max"]))
    )]));
    let bin = tool(&home, "claude", 0);
    configure_claude(&home, &[("sonnet", "kenari/narrow")], &[]).success();
    let out = home
        .kenari_with_path(&bin, &["claude", "--version"])
        .env("ANTHROPIC_BASE_URL", "https://kenari.id")
        .env("ANTHROPIC_AUTH_TOKEN", "kn-manual")
        .assert()
        .success();
    let err = stderr(&out);
    contains(&err, "ignoring ANTHROPIC_BASE_URL and ANTHROPIC_AUTH_TOKEN");
    contains(&err, "this session routes through kenari");
    lacks(&err, "ambiguous");
}

#[test]
fn claude_settings_env_and_api_key_helper_are_reported_and_left_untouched() {
    let (home, _gateway) = setup(json!([entry(
        "narrow",
        Some(json!(["low", "medium", "high", "xhigh", "max"]))
    )]));
    let bin = tool(&home, "claude", 0);
    let dir = home.path().join(".claude");
    std::fs::create_dir_all(&dir).unwrap();
    let settings = dir.join("settings.json");
    let text = json!({"env": {"ANTHROPIC_API_KEY": "sk-settings"}, "apiKeyHelper": "/bin/get-key"})
        .to_string();
    std::fs::write(&settings, &text).unwrap();
    configure_claude(&home, &[("sonnet", "kenari/narrow")], &[]).success();
    let out = launch(&home, &bin, &["claude", "--version"]).success();
    let err = stderr(&out);
    contains(
        &err,
        "ignoring settings.env.ANTHROPIC_API_KEY and settings.apiKeyHelper",
    );
    contains(&err, "from Claude settings");
    assert_eq!(
        std::fs::read_to_string(&settings).unwrap(),
        text,
        "never edited"
    );
}

#[test]
fn the_launch_banner_shows_a_pinned_slot_and_warns_only_when_the_model_cannot_honor_it() {
    let (home, _gateway) = setup(json!([entry("narrow", Some(json!(["high", "xhigh"])))]));
    let bin = tool(&home, "claude", 0);
    // xhigh is advertised, so the pin is honored and there is nothing to warn about.
    configure_claude(
        &home,
        &[("sonnet", "kenari/narrow")],
        &["--sonnet-effort", "xhigh"],
    )
    .success();
    let err = stderr(&launch(&home, &bin, &["claude", "--version"]).success());
    contains(
        &err,
        "sonnet -> kenari/narrow  effort xhigh (pinned; model offers high, xhigh)",
    );
    // The five-level session mismatch is moot once a slot is pinned.
    lacks(&err, "Claude Code offers low through max");

    // max is not advertised, so the gateway will adjust it and the user should know.
    configure_claude(
        &home,
        &[("sonnet", "kenari/narrow")],
        &["--sonnet-effort", "max"],
    )
    .success();
    let err = stderr(&launch(&home, &bin, &["claude", "--version"]).success());
    contains(&err, "narrow does not advertise max, only high, xhigh");
}

// ---- Grok ----

#[test]
fn all_kenari_grok_launches_with_only_a_kenari_login() {
    let (home, _gateway) = setup(json!([glm()]));
    let bin = tool(&home, "grok", 0);
    home.kenari(&["configure", "grok", "--main", "kenari/glm-5-2", "--yes"])
        .assert()
        .success();
    let out = launch(&home, &bin, &["grok", "--version"]).success();
    let err = stderr(&out);
    contains(&err, "main -> kenari/glm-5-2");
    lacks(&err, "subagents");
    lacks(&err, "grok login");
}

#[test]
fn native_grok_still_needs_a_grok_login() {
    let home = Home::new();
    let bin = tool(&home, "grok", 0);
    home.kenari(&["configure", "grok", "--main", "native", "--yes"])
        .assert()
        .success();
    let out = launch(&home, &bin, &["grok", "--version"])
        .failure()
        .code(1);
    contains(&stderr(&out), "grok login");
    home.kenari_with_path(&bin, &["grok", "--version"])
        .env("XAI_API_KEY", "xai-test")
        .assert()
        .success();
}

#[test]
fn grok_launch_reports_overridden_grok_environment_variables() {
    let (home, _gateway) = setup(json!([glm()]));
    let bin = tool(&home, "grok", 0);
    home.kenari(&["configure", "grok", "--main", "kenari/glm-5-2", "--yes"])
        .assert()
        .success();
    let out = home
        .kenari_with_path(&bin, &["grok", "--version"])
        .env(
            "GROK_CLI_CHAT_PROXY_BASE_URL",
            "https://cli-chat-proxy.grok.com/v1",
        )
        .assert()
        .success();
    contains(&stderr(&out), "ignoring GROK_CLI_CHAT_PROXY_BASE_URL");
}

// ---- --model and friends do not apply to a harness with slots ----

#[test]
fn the_model_flags_do_not_apply_to_a_harness_with_a_model_per_slot() {
    let home = Home::new();
    let bin = tool(&home, "claude", 0);
    configure_claude(&home, &[], &[]).success();
    let out = home
        .kenari_with_path(&bin, &["run", "claude", "--model", "glm-5-2"])
        .assert()
        .failure()
        .code(1);
    let err = stderr(&out);
    contains(&err, "--model does not apply to claude");
    contains(&err, "kenari configure claude");
}

#[test]
fn a_dry_run_of_an_unconfigured_harness_asks_nothing_and_writes_nothing() {
    let home = Home::new();
    let bin = tool(&home, "claude", 0);
    let out = home
        .kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "router: claude hooks");
    contains(&text, "ANTHROPIC_BASE_URL=<router url>");
    assert!(!home.config_file().exists());
}

// ---- the interactive flows, under a terminal ----

/// The terminal tests need `script(1)`; without it they do nothing rather than fail.
macro_rules! need_a_terminal {
    () => {
        if !have_a_terminal_tool() {
            eprintln!("skipped: script(1) is not installed");
            return;
        }
    };
}

fn system_bin() -> PathBuf {
    // `script` runs the command through /bin/sh, which finds nothing else it needs.
    PathBuf::from("/usr/bin:/bin")
}

#[test]
fn configure_asks_the_claude_roles_then_a_model_and_a_level_for_each_and_saves_them() {
    need_a_terminal!();
    let (home, _gateway) = setup(json!([
        entry("narrow", Some(json!(["high", "xhigh"]))),
        entry("plain", None),
    ]));
    // advanced? no | roles | sonnet: model 1, effort max | haiku: model 2, effort: Enter
    let term = home.in_terminal(
        &system_bin(),
        &["configure", "claude"],
        "n\nsonnet,haiku\n1\nmax\n2\n\n",
    );
    assert_eq!(term.code, Some(0), "{}", term.output);
    let out = &term.output;
    contains(out, "Use advanced claude role configuration? [y/N]:");
    contains(
        out,
        "Claude roles to use Kenari (main, opus, sonnet, haiku, fable, subagents) [Enter = none]:",
    );
    contains(
        out,
        "claude: sonnet effort [Enter = let the session decide; high, xhigh]:",
    );
    contains(
        out,
        "claude: haiku effort [Enter = let the session decide; gateway reports no capability]:",
    );
    contains(out, "ok: routing configuration saved");
    let table = config(&home);
    let roles = &table["harness"]["claude"]["roles"];
    assert_eq!(roles["sonnet"]["model"].as_str(), Some("narrow"));
    assert_eq!(roles["sonnet"]["effort"].as_str(), Some("max"));
    assert_eq!(roles["haiku"]["model"].as_str(), Some("plain"));
    assert!(roles["haiku"].get("effort").is_none());
    assert_eq!(roles["main"].as_str(), Some("native"));
}

#[test]
fn configure_without_a_tool_asks_which_one_unless_only_one_is_installed() {
    need_a_terminal!();
    let (home, _gateway) = setup(json!([entry("narrow", None)]));
    // One tool installed: no question, straight to its own.
    let one = home.bin_with_script("claude", "exit 0");
    let term = home.in_terminal(&one, &["configure"], "n\nnone\n");
    assert_eq!(term.code, Some(0), "{}", term.output);
    lacks(&term.output, "Configure which tool?");
    contains(&term.output, "Claude roles to use Kenari");
    assert!(config(&home)["harness"].get("claude").is_some());

    // Two installed: the question about those two, with both as the default. A tool that
    // is not installed is not offered, so the list stays short as harnesses are added.
    let both = home.bin_with_fakes(&["claude", "codex"]);
    let term = home.in_terminal(
        &both,
        &["configure"],
        // Both | claude: not advanced, no roles | codex: not advanced, picker, not
        // independent
        "\nn\nnone\nn\n\nn\n",
    );
    assert_eq!(term.code, Some(0), "{}", term.output);
    contains(&term.output, "Configure which tool?");
    contains(&term.output, "3) Both");
    lacks(&term.output, "Grok Build");
    contains(&term.output, "pick [Enter = 3]");
    let table = config(&home);
    assert_eq!(
        table["harness"]["codex"]["roles"]["main"].as_str(),
        Some("picker")
    );
    assert_eq!(
        table["harness"]["codex"]["roles"]["review"].as_str(),
        Some("inherit")
    );
}

#[test]
fn an_abandoned_prompt_fails_loudly_and_saves_nothing() {
    need_a_terminal!();
    let (home, _gateway) = setup(json!([entry("narrow", None)]));
    let bin = home.bin_with_script("claude", "exit 0");
    // The input ends after the first answer.
    let term = home.in_terminal(&bin, &["configure", "claude"], "n\n");
    assert_eq!(term.code, Some(1), "{}", term.output);
    contains(&term.output, "no answer: the input was closed");
    assert!(!home.config_file().exists());
}

#[test]
fn a_launch_of_an_unconfigured_harness_in_a_terminal_configures_it_first_and_then_runs() {
    need_a_terminal!();
    let (home, _gateway) = setup(json!([entry("narrow", None)]));
    let marker = home.path().join("ran");
    let bin = home.bin_with_script("claude", &format!(": > {}\nexit 3", marker.display()));
    let term = home.in_terminal(&bin, &["claude"], "n\nnone\n");
    // The harness's own exit code, after the questions.
    assert_eq!(term.code, Some(3), "{}", term.output);
    contains(&term.output, "ok: routing configuration saved");
    assert!(marker.exists(), "the harness ran after the questions");
    assert_eq!(
        config(&home)["harness"]["claude"]["roles"]["main"].as_str(),
        Some("native")
    );
}

// R50: the interactive tests drive `script -qec <command> /dev/null`, which is util-linux's
// spelling. macOS ships a BSD `script` at the same path, and the tests must skip there
// instead of failing on the wrapper.
#[test]
fn only_util_linux_script_counts_as_a_terminal_tool() {
    assert!(script_is_util_linux("script from util-linux 2.41.5\n"));
    assert!(script_is_util_linux("script from util-linux 2.39\n"));
    // What BSD `script --version` prints: its usage line.
    assert!(!script_is_util_linux(
        "script: illegal option -- -\nusage: script [-aeFkqr] [-t time] [file [command ...]]\n"
    ));
    assert!(!script_is_util_linux(""));
}

// R50: an example binary that exists is not necessarily current.
#[test]
fn the_fake_harness_is_rebuilt_when_its_source_is_newer_than_the_binary() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let (binary, source) = (
        dir.path().join("fake_harness"),
        dir.path().join("fake_harness.rs"),
    );
    assert!(fake_harness_is_stale(&binary, &source), "no binary yet");
    std::fs::write(&binary, "").unwrap();
    std::fs::write(&source, "").unwrap();
    let now = SystemTime::now();
    let set = |path: &Path, at: SystemTime| {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    set(&binary, now);
    set(&source, now - Duration::from_secs(60));
    assert!(
        !fake_harness_is_stale(&binary, &source),
        "built after the last edit"
    );
    set(&source, now + Duration::from_secs(60));
    assert!(
        fake_harness_is_stale(&binary, &source),
        "edited after the build"
    );
}
