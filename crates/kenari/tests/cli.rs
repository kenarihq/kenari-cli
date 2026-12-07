//! End-to-end tests of the command layer: the real binary, an isolated home, and the
//! fake gateway.

mod common;

use std::time::{Duration, Instant};

use common::*;

// ---- login

#[test]
fn login_api_key_from_stdin_stores_the_key_and_masks_it() {
    let home = Home::new();
    let out = home
        .kenari(&["login", "--api-key"])
        .write_stdin(format!("{KEY}\n"))
        .assert()
        .success();
    contains(&stdout(&out), &format!("ok: logged in ({KEY_MASKED})"));
    lacks(&stdout(&out), KEY);
    lacks(&stderr(&out), KEY);
    contains(&stderr(&out), "stored in");
    contains(&stderr(&out), "credentials");

    let stored = std::fs::read_to_string(home.credentials_file()).unwrap();
    contains(&stored, KEY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.credentials_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn login_api_key_rejects_a_key_that_is_not_a_kenari_key() {
    let home = Home::new();
    let out = home
        .kenari(&["login", "--api-key"])
        .write_stdin("sk-not-a-kenari-key-1234\n")
        .assert()
        .code(1);
    contains(&stderr(&out), "error: ");
    contains(&stderr(&out), "does not look like a Kenari key");
    assert!(!home.credentials_file().exists());
}

#[test]
fn login_api_key_with_empty_stdin_says_no_key_was_entered() {
    let home = Home::new();
    let out = home
        .kenari(&["login", "--api-key"])
        .write_stdin("")
        .assert()
        .code(1);
    contains(&stderr(&out), "no API key entered");
}

#[test]
fn a_key_on_the_command_line_is_rejected_and_never_stored_or_echoed() {
    for args in [
        vec!["login", "--api-key", KEY],
        vec!["login", "--api-key", KEY, "--quiet"],
    ] {
        let home = Home::new();
        let out = home.kenari(&args).assert().code(1);
        contains(&stderr(&out), "error: --api-key takes no value");
        lacks(&stderr(&out), KEY);
        lacks(&stdout(&out), KEY);
        assert!(!home.credentials_file().exists());
    }

    // The `=` form is refused too, and the key is not written anywhere.
    let home = Home::new();
    let arg = format!("--api-key={KEY}");
    let out = home.kenari(&["login", &arg]).assert().code(1);
    contains(&stderr(&out), "error: --api-key takes no value");
    lacks(&stderr(&out), KEY);
    assert!(!home.credentials_file().exists());
}

#[test]
fn quiet_login_prints_nothing_on_success() {
    let home = Home::new();
    let out = home
        .kenari(&["--quiet", "login", "--api-key"])
        .write_stdin(format!("{KEY}\n"))
        .assert()
        .success();
    assert_eq!(stdout(&out), "");
    assert_eq!(stderr(&out), "");
}

#[test]
fn login_warns_when_the_environment_key_will_win() {
    let home = Home::new();
    let out = home
        .kenari(&["login", "--api-key"])
        .env("KENARI_API_KEY", "kn-envkey1234567890")
        .write_stdin(format!("{KEY}\n"))
        .assert()
        .success();
    contains(&stderr(&out), "warning: KENARI_API_KEY is set");
}

// ---- logout

#[test]
fn logout_removes_the_stored_key_and_says_what_it_removed() {
    let home = Home::new();
    home.login();
    assert!(home.credentials_file().exists());

    let out = home.kenari(&["logout"]).assert().success();
    contains(&stdout(&out), "ok: logged out (removed the key from");
    contains(&stdout(&out), "credentials");
    assert!(!home.credentials_file().exists());

    let again = home.kenari(&["logout"]).assert().success();
    contains(&stdout(&again), "no stored key was found");
}

#[test]
fn logout_warns_when_the_environment_still_holds_a_key() {
    let home = Home::new();
    let out = home
        .kenari(&["logout"])
        .env("KENARI_API_KEY", KEY)
        .assert()
        .success();
    contains(&stderr(&out), "KENARI_API_KEY is still set");
}

/// A manifest that records a plain-text key copy and a backup that held the key.
fn write_manifest_with_backup(home: &Home) -> (std::path::PathBuf, std::path::PathBuf) {
    let live = home.path().join("cline-providers.json");
    let backup = home
        .path()
        .join("state/backups/providers-1234abcd/0000000000000001.bak");
    std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
    std::fs::write(&live, format!("{{\"apiKey\": \"{KEY}\"}}")).unwrap();
    std::fs::write(&backup, format!("{{\"apiKey\": \"{KEY}\"}}")).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "harnesses": {"cline": {
            "installed_at": 1, "updated_at": 2, "ops": [],
            "secret_copies": [
                {"path": live, "description": "Cline reads it from here"},
                {"path": backup, "description": "a backup taken while the file held your key", "kind": "backup"},
            ],
        }},
    });
    std::fs::write(
        home.path().join("state/manifest.json"),
        manifest.to_string(),
    )
    .unwrap();
    (live, backup)
}

// R2: kenari's own backups of files that held the key go with the key. The file a
// harness reads the key from is the user's, so it is listed, not deleted.
#[test]
fn logout_deletes_the_backups_that_held_the_key_and_lists_the_live_copies() {
    let home = Home::new();
    home.login();
    let (live, backup) = write_manifest_with_backup(&home);

    let out = home.kenari(&["logout"]).assert().success();
    assert!(!backup.exists(), "the backup that held the key is gone");
    assert!(live.exists(), "a live copy is the user's to clear");
    let err = stderr(&out);
    contains(&err, "removed 1 backup of config files that held your key");
    contains(&err, "plain-text copies of your key");
    contains(&err, &live.display().to_string());
    assert!(!err.contains(&backup.display().to_string()), "{err}");

    // Recorded once: the second logout has nothing left to purge.
    let again = home.kenari(&["logout"]).assert().success();
    assert!(!stdout(&again).contains("removed 1 backup"));
}

#[test]
fn logout_on_a_machine_that_never_ran_a_setup_creates_no_state_directory() {
    let home = Home::new();
    home.kenari(&["logout"]).assert().success();
    assert!(!home.path().join("state").exists());
}

#[test]
fn logout_does_not_stop_at_a_corrupt_or_missing_file() {
    let home = Home::new();
    home.kenari(&["logout"]).assert().success();
}

// ---- status

#[test]
fn status_when_logged_out_points_at_login() {
    let home = Home::new();
    let out = home
        .kenari_with_path(&home.empty_bin(), &["status"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "not logged in. Run: kenari login");
    contains(&text, "https://kenari.id");
    contains(
        &text,
        &format!(
            "{} supported, none installed",
            // The tools kenari knows by name and cannot route are not "supported".
            kenari_harnesses::all()
                .iter()
                .filter(|h| h.meta().tier != kenari_plan::Tier::Unsupported)
                .count()
        ),
    );
    contains(&text, "config.toml (not created yet)");
}

#[test]
fn status_when_logged_in_shows_the_masked_key_and_where_it_lives() {
    let home = Home::new();
    home.login();
    let out = home.kenari(&["status"]).assert().success();
    let text = stdout(&out);
    contains(&text, &format!("logged in, {KEY_MASKED} via"));
    contains(&text, "credentials");
    lacks(&text, KEY);
}

#[test]
fn status_reports_a_key_from_the_environment_as_such() {
    let home = Home::new();
    let out = home
        .kenari(&["status"])
        .env("KENARI_API_KEY", KEY)
        .assert()
        .success();
    contains(&stdout(&out), "KENARI_API_KEY in the environment");
}

#[test]
fn status_json_has_a_stable_shape() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    let out = home
        .kenari_with_path(&home.empty_bin(), &["status", "--json"])
        .assert()
        .success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["login"]["logged_in"], true);
    assert_eq!(v["login"]["source"], "file");
    assert_eq!(v["login"]["key"], KEY_MASKED);
    assert_eq!(v["gateway"], gateway.url());
    assert_eq!(v["config"]["exists"], false);
    assert!(v["config"]["path"]
        .as_str()
        .unwrap()
        .ends_with("config.toml"));
    let ids: Vec<&str> = v["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    let registry: Vec<&str> = kenari_harnesses::all()
        .iter()
        .map(|h| h.meta().id)
        .collect();
    assert_eq!(ids, registry);
    assert_eq!(&ids[..3], ["claude", "codex", "grok"]);
    assert!(v["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["installed"] == false));
    assert!(v.get("check").is_none(), "no probe without --check");
    lacks(&stdout(&out), KEY);

    let out = home
        .kenari(&["--quiet", "status", "--json"])
        .assert()
        .success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        v["login"]["logged_in"], true,
        "--quiet must not change --json"
    );
}

#[test]
fn status_json_when_logged_out() {
    let home = Home::new();
    let out = home.kenari(&["status", "--json"]).assert().success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["login"], serde_json::json!({"logged_in": false}));
}

#[test]
fn status_check_probes_the_gateway_and_honors_kenari_base_url() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let out = home.kenari(&["status", "--check"]).assert().success();
    contains(&stdout(&out), "gateway reachable (HTTP 200");
    contains(&stdout(&out), &gateway.url());
    assert!(
        gateway.requests().iter().any(|r| r.path == "/v1/models"),
        "the probe must reach the configured gateway"
    );
}

#[test]
fn status_check_fails_with_exit_1_when_the_gateway_is_down() {
    let home = Home::with_gateway(&dead_origin());
    let out = home.kenari(&["status", "--check"]).assert().code(1);
    contains(&stdout(&out), "gateway not reachable");

    let json = home
        .kenari(&["status", "--check", "--json"])
        .assert()
        .code(1);
    let v: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(v["check"]["ok"], false);
}

#[test]
fn status_check_gives_up_on_a_silent_gateway_after_about_three_seconds() {
    let home = Home::with_gateway(&silent_server());
    // The bound is on the probe, not on harness detection: on the machine's own PATH,
    // `status` looks up and runs every installed harness first, which took 4.6 s to 10.6 s
    // of the run on one Windows PC before the probe even started.
    let started = Instant::now();
    let out = home
        .kenari_with_path(&home.empty_bin(), &["status", "--check"])
        .assert()
        .code(1);
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(2),
        "returned too early: {took:?}"
    );
    assert!(
        took < Duration::from_secs(8),
        "the probe is not bounded: {took:?}"
    );
    contains(&stdout(&out), "timed out after 3 s");
}

#[test]
fn a_bare_invocation_without_a_terminal_is_status() {
    let home = Home::new();
    let out = home.kenari(&[]).assert().success();
    contains(&stdout(&out), "not logged in. Run: kenari login");
}

// ---- whoami

#[test]
fn whoami_without_a_key_asks_for_login() {
    let home = Home::new();
    let out = home.kenari(&["whoami"]).assert().code(1);
    contains(
        &stderr(&out),
        "error: Kenari login required. Run: kenari login",
    );
}

fn account_server() -> String {
    canned_server(|path| {
        match path {
        "/v1/account/balance" => (
            200,
            r#"{"balance_micro_idr":12500000000,"reserved_micro_idr":500000000,"available_micro_idr":12000000000,"currency":"IDR"}"#.into(),
        ),
        "/v1/account/quota" => (
            200,
            r#"{"plan":{"name":"Pro","windows":{"five_hour":{"used_rp":1000,"remaining_rp":9000,"resets_at":"2026-10-07T12:00:00Z"}}},"coupon":null}"#.into(),
        ),
        _ => (404, "{}".into()),
    }
    })
}

#[test]
fn whoami_shows_plan_balance_and_the_masked_key() {
    let home = Home::with_gateway(&account_server());
    home.login();
    let out = home.kenari(&["whoami"]).assert().success();
    let text = stdout(&out);
    contains(&text, KEY_MASKED);
    contains(
        &text,
        "Rp12.000 available (Rp12.500 balance, Rp500 reserved)",
    );
    contains(&text, "Pro");
    contains(&text, "Rp9.000 left");
    lacks(&text, KEY);

    let json = home.kenari(&["whoami", "--json"]).assert().success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(v["key"], KEY_MASKED);
    assert_eq!(v["balance"]["available_micro_idr"], 12_000_000_000i64);
    assert_eq!(v["plan"]["name"], "Pro");
}

#[test]
fn whoami_explains_restricted_keys_instead_of_asking_to_log_in_again() {
    let url = canned_server(|_| {
        (
            403,
            r#"{"error":{"code":"restricted_key_not_allowed","message":"no"}}"#.into(),
        )
    });
    let home = Home::with_gateway(&url);
    home.login();
    let out = home.kenari(&["whoami"]).assert().code(1);
    contains(&stderr(&out), "this is a restricted key");
    lacks(&stderr(&out), "Run: kenari login");
}

#[test]
fn a_gateway_error_that_echoes_the_key_is_redacted_on_stderr() {
    // Astra core I3: server diagnostics are text we did not write.
    let url = canned_server(|_| {
        (
            500,
            format!(r#"{{"error":{{"message":"upstream failed for Bearer {KEY}"}}}}"#),
        )
    });
    let home = Home::with_gateway(&url);
    home.login();
    let out = home.kenari(&["whoami"]).assert().code(1);
    lacks(&stderr(&out), KEY);
    lacks(&stderr(&out), &KEY[3..20]);
    contains(&stderr(&out), "error: Kenari account error (HTTP 500)");
    contains(&stderr(&out), "Bearer kn-****");
}

#[test]
fn whoami_with_a_rejected_key_says_to_log_in() {
    let url = canned_server(|_| (401, "invalid key".into()));
    let home = Home::with_gateway(&url);
    home.login();
    let out = home.kenari(&["whoami"]).assert().code(1);
    contains(
        &stderr(&out),
        "rejected the credential (HTTP 401). Run: kenari login",
    );
}

// ---- models

#[test]
fn models_fetches_live_then_serves_the_cache_when_the_gateway_is_gone() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());

    let live = home.kenari(&["models"]).assert().success();
    let table = stdout(&live);
    contains(&table, "ID");
    contains(&table, "CONTEXT");
    contains(&table, "IN RP/1M");
    contains(&table, "agnes-2-0-flash:free");
    contains(&table, "Rp0");
    contains(&stderr(&live), "catalog: live from");

    drop(gateway);
    let cached = home.kenari(&["models"]).assert().success();
    contains(&stdout(&cached), "agnes-2-0-flash:free");
    contains(&stderr(&cached), "catalog: cache, ");
    contains(&stderr(&cached), " old");

    // --refresh with the gateway down still answers, from the cache, and says so.
    let refreshed = home.kenari(&["models", "--refresh"]).assert().success();
    contains(&stderr(&refreshed), "catalog: cache");
}

#[test]
fn models_says_what_the_catalog_parse_dropped_or_cleaned() {
    let gateway = gateway_with_models(serde_json::json!([
        { "id": "good-one", "name": "{env:KENARI_API_KEY}", "endpoints": ["chat"],
          "reasoning_options": ["low", "$(id)"] },
        { "id": "../../etc/passwd", "endpoints": ["chat"] },
        { "id": "fine-two", "endpoints": ["chat"] },
    ]));
    let home = Home::with_gateway(&gateway.url());
    let out = home
        .kenari(&["models", "--preset", "all"])
        .assert()
        .success();
    let (table, err) = (stdout(&out), stderr(&out));
    contains(&table, "good-one");
    contains(&table, "fine-two");
    assert!(
        !table.contains("passwd") && !table.contains("{env:"),
        "{table}"
    );
    contains(
        &err,
        "warning: ignored a catalog entry: model id \"../../etc/passwd\"",
    );
    contains(
        &err,
        "model `good-one`: its display name had characters kenari does not pass on",
    );
    contains(&err, "model `good-one`: 1 reasoning level(s) outside");
}

#[test]
fn models_json_carries_every_field_and_the_source() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let out = home
        .kenari(&["models", "--json", "--preset", "all"])
        .assert()
        .success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["source"]["kind"], "live");
    assert_eq!(v["preset"], "all");
    assert_eq!(v["gateway"], gateway.url());
    let models = v["models"].as_array().unwrap();
    assert!(!models.is_empty());
    let first = &models[0];
    assert!(first["id"].is_string());
    assert!(first.get("reasoning").is_some());
    assert!(first.get("price").is_some());
    assert!(first.get("input").is_some());
}

#[test]
fn model_presets_narrow_the_list() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let count = |preset: &str| -> usize {
        let out = home
            .kenari(&["models", "--json", "--preset", preset])
            .assert()
            .success();
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        v["models"].as_array().unwrap().len()
    };
    let (all, agentic, free) = (count("all"), count("agentic"), count("free"));
    assert!(
        free > 0 && free < agentic && agentic <= all,
        "{free} {agentic} {all}"
    );

    let out = home
        .kenari(&["models", "--preset", "free"])
        .assert()
        .success();
    for line in stdout(&out).lines().skip(1) {
        assert!(line.contains("Rp0"), "a free model must show Rp0: {line}");
    }
}

#[test]
fn models_without_a_cache_or_gateway_names_the_problem() {
    let home = Home::with_gateway(&dead_origin());
    let out = home.kenari(&["models"]).assert().code(1);
    contains(
        &stderr(&out),
        "error: Kenari model catalog unavailable from",
    );
}

#[test]
fn an_unknown_preset_is_a_usage_error() {
    let home = Home::new();
    home.kenari(&["models", "--preset", "bogus"])
        .assert()
        .code(2);
}

// ---- env, harnesses, completions

#[test]
fn env_prints_only_non_secret_exports() {
    let home = Home::with_gateway("http://127.0.0.1:9");
    let out = home
        .kenari(&["env", "--shell", "sh"])
        .env("KENARI_API_KEY", KEY)
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "export KENARI_BASE_URL='http://127.0.0.1:9'");
    contains(&text, "kenari login");
    lacks(&text, KEY);
    lacks(&text, "export KENARI_API_KEY");

    let fish = home.kenari(&["env", "--shell", "fish"]).assert().success();
    contains(
        &stdout(&fish),
        "set -gx KENARI_BASE_URL 'http://127.0.0.1:9'",
    );
    let pwsh = home.kenari(&["env", "--shell", "pwsh"]).assert().success();
    contains(
        &stdout(&pwsh),
        "$env:KENARI_BASE_URL = 'http://127.0.0.1:9'",
    );
}

#[test]
fn harnesses_lists_the_registry() {
    let home = Home::new();
    let bin = home.empty_bin();
    let out = home
        .kenari_with_path(&bin, &["harnesses"])
        .assert()
        .success();
    let text = stdout(&out);
    // The columns are as wide as the longest id, so the rows are checked by their cells.
    for harness in kenari_harnesses::all() {
        let meta = harness.meta();
        assert!(
            text.lines()
                .any(|l| l.starts_with(meta.id) && l.contains(meta.name)),
            "no row for {}:\n{text}",
            meta.id
        );
    }
    contains(&text, "not installed");
    let json = home
        .kenari_with_path(&bin, &["harnesses", "--json"])
        .assert()
        .success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), kenari_harnesses::all().len());
    assert_eq!(rows[0]["id"], "claude");
    assert_eq!(rows[0]["installed"], false);
    // The path is written as the system writes it (backslashes on Windows).
    assert!(rows[0]["config_paths"][0]
        .as_str()
        .unwrap()
        .replace('\\', "/")
        .ends_with(".claude/settings.json"));
}

// Detection runs `<tool> --version` through the probe and compares it with the range
// the harness module was tested with.
#[test]
fn harnesses_shows_the_installed_version_and_whether_it_was_tested() {
    let home = Home::new();
    let bin = home.bin_with_tool("claude", "2.1.290 (Claude Code)");
    let out = home
        .kenari_with_path(&bin, &["harnesses"])
        .assert()
        .success();
    contains(&stdout(&out), "installed 2.1.290");
    let json = home
        .kenari_with_path(&bin, &["harnesses", "--json"])
        .assert()
        .success();
    let v: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(v[0]["version"], "2.1.290");
    assert_eq!(v[0]["tested"], true);

    let old = Home::new();
    let bin = old.bin_with_tool("claude", "2.0.1 (Claude Code)");
    let out = old
        .kenari_with_path(&bin, &["harnesses"])
        .assert()
        .success();
    contains(&stdout(&out), "installed 2.0.1 (outside the tested range)");
}

#[test]
fn an_unknown_harness_is_an_error_that_points_at_the_list() {
    let home = Home::new();
    for args in [
        vec!["nosuchharness"],
        vec!["run", "nosuchharness"],
        vec!["nosuchharness", "--flag", "x"],
    ] {
        let out = home.kenari(&args).assert().code(1);
        let err = stderr(&out);
        contains(&err, "error: unknown command or harness `nosuchharness`");
        contains(&err, "kenari harnesses");
    }
}

#[test]
fn a_mistyped_command_suggests_the_real_one() {
    let home = Home::new();
    let out = home.kenari(&["modles"]).assert().code(1);
    contains(&stderr(&out), "Did you mean `kenari models`?");
}

#[test]
fn completions_print_a_script_for_every_shell() {
    let home = Home::new();
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let out = home.kenari(&["completions", shell]).assert().success();
        let text = stdout(&out);
        assert!(!text.trim().is_empty(), "{shell}: empty");
        contains(&text, "kenari");
    }
    home.kenari(&["completions", "nosh"]).assert().code(2);
}

#[test]
fn completions_work_without_a_home_directory() {
    let mut cmd = assert_cmd::Command::new(env!("CARGO_BIN_EXE_kenari"));
    cmd.env_clear()
        .args(["completions", "bash"])
        .assert()
        .success();
}

#[test]
fn usage_errors_exit_with_2_and_help_exits_with_0() {
    let home = Home::new();
    home.kenari(&["--no-such-flag"]).assert().code(2);
    home.kenari(&["status", "--bogus"]).assert().code(2);
    home.kenari(&["--help"]).assert().success();
    home.kenari(&["--version"]).assert().success();
}

// ---- migration

const V2_KEY: &str = "kn-legacykey1234567890";

fn plant_v2(home: &Home) {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../kenari-core/fixtures/legacy-v2/config.json");
    std::fs::copy(fixture, home.path().join("config.json")).unwrap();
    std::fs::write(
        home.path().join("credentials.json"),
        format!("{{\"api_key\":\"{V2_KEY}\"}}\n"),
    )
    .unwrap();
}

fn archive_dirs(home: &Home) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(home.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("migrated-"))
        })
        .collect()
}

#[test]
fn a_v2_home_is_migrated_once_and_the_originals_are_archived() {
    let home = Home::new();
    plant_v2(&home);

    let first = home.kenari(&["status"]).assert().success();
    let note = stderr(&first);
    contains(&note, "migrated from the previous kenari: config.json to");
    contains(&note, "credentials.json to");
    contains(&note, "The originals were moved to");
    lacks(&note, V2_KEY);
    // The migrated key is now the logged-in key.
    contains(&stdout(&first), "logged in, kn-lega…7890");

    assert!(home.config_file().exists(), "config.toml was not written");
    let config = std::fs::read_to_string(home.config_file()).unwrap();
    contains(&config, "version = 3");
    contains(
        &std::fs::read_to_string(home.credentials_file()).unwrap(),
        V2_KEY,
    );

    assert!(!home.path().join("config.json").exists());
    assert!(!home.path().join("credentials.json").exists());
    let archives = archive_dirs(&home);
    assert_eq!(archives.len(), 1, "{archives:?}");
    assert!(archives[0].join("config.json").exists());
    assert!(archives[0].join("credentials.json").exists());

    // Idempotent: nothing more to say, nothing more to move.
    let second = home.kenari(&["status"]).assert().success();
    lacks(&stderr(&second), "migrated");
    assert_eq!(archive_dirs(&home).len(), 1);
}

#[test]
fn migration_keeps_a_key_that_is_already_stored() {
    let home = Home::new();
    home.login();
    plant_v2(&home);
    let out = home.kenari(&["status"]).assert().success();
    contains(&stderr(&out), "a key was already stored, so it was kept");
    contains(&stdout(&out), KEY_MASKED);
    contains(
        &std::fs::read_to_string(home.credentials_file()).unwrap(),
        KEY,
    );
    assert!(archive_dirs(&home)[0].join("credentials.json").exists());
}

#[test]
fn migration_only_of_credentials_still_logs_the_user_in() {
    let home = Home::new();
    std::fs::write(
        home.path().join("credentials.json"),
        format!("{{\"api_key\":\"{V2_KEY}\"}}\n"),
    )
    .unwrap();
    let out = home.kenari(&["status"]).assert().success();
    contains(&stdout(&out), "logged in, kn-lega…7890");
    assert!(!home.path().join("credentials.json").exists());
}

#[test]
fn migration_can_be_turned_off() {
    let home = Home::new();
    plant_v2(&home);
    let out = home
        .kenari(&["status"])
        .env("KENARI_NO_MIGRATE", "1")
        .assert()
        .success();
    lacks(&stderr(&out), "migrated");
    assert!(home.path().join("config.json").exists());
    assert!(home.path().join("credentials.json").exists());
    assert!(!home.config_file().exists());
}

/// A dangling link where kenari wants to write: the safe writer refuses to replace it, so
/// the write fails without any other setup, and a read finds nothing there, as with no file.
fn block(path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let nowhere = path.with_extension("nowhere");
    #[cfg(unix)]
    std::os::unix::fs::symlink(nowhere, path).unwrap();
    // A file symlink needs a privilege on Windows that a plain account (no Developer Mode,
    // not elevated) does not hold. A junction needs none, and is a link all the same.
    #[cfg(windows)]
    junction::create(nowhere, path).unwrap();
}

/// Take away what [`block`] put there.
fn unblock(path: &std::path::Path) {
    #[cfg(unix)]
    std::fs::remove_file(path).unwrap();
    // A junction is a directory entry.
    #[cfg(windows)]
    std::fs::remove_dir(path).unwrap();
}

#[test]
fn a_failing_config_save_never_archives_config_json() {
    // Astra core A3, R17: archival must never precede persistence. The save fails
    // (config.toml is a dangling symlink), so config.json has to stay where it is.
    let home = Home::new();
    plant_v2(&home);
    block(&home.config_file());

    let out = home.kenari(&["status"]).assert().success();
    contains(
        &stderr(&out),
        "warning: could not migrate config.json (left in place)",
    );
    assert!(
        home.path().join("config.json").exists(),
        "config.json was archived although the save failed"
    );
    for archive in archive_dirs(&home) {
        assert!(
            !archive.join("config.json").exists(),
            "config.json was archived although the save failed"
        );
    }
    // The key import is independent and still happened.
    assert!(!home.path().join("credentials.json").exists());
    contains(
        &std::fs::read_to_string(home.credentials_file()).unwrap(),
        V2_KEY,
    );
}

#[test]
fn a_failed_key_import_is_retried_on_the_next_run_even_though_config_toml_exists() {
    // Astra core A3, R17: config imported, key import failed. The next launch used to
    // return early because config.toml existed, so the key was never retried.
    let home = Home::new();
    plant_v2(&home);
    block(&home.credentials_file());

    let first = home.kenari(&["status"]).assert().success();
    contains(
        &stderr(&first),
        "warning: could not migrate credentials.json (left in place)",
    );
    assert!(home.config_file().exists(), "the config import succeeded");
    assert!(
        home.path().join("credentials.json").exists(),
        "the key source stays until it is stored"
    );

    unblock(&home.credentials_file());
    let second = home.kenari(&["status"]).assert().success();
    contains(&stderr(&second), "credentials.json to");
    contains(&stdout(&second), "logged in, kn-lega…7890");
    assert!(!home.path().join("credentials.json").exists());
    let archives = archive_dirs(&home);
    assert!(
        archives.iter().any(|a| a.join("credentials.json").exists()),
        "{archives:?}"
    );

    let third = home.kenari(&["status"]).assert().success();
    lacks(&stderr(&third), "migrated");
}

#[test]
fn a_leftover_credentials_json_is_imported_when_config_toml_already_exists() {
    let home = Home::new();
    std::fs::create_dir_all(home.config_file().parent().unwrap()).unwrap();
    std::fs::write(home.config_file(), "version = 3\n").unwrap();
    std::fs::write(
        home.path().join("credentials.json"),
        format!("{{\"api_key\":\"{V2_KEY}\"}}\n"),
    )
    .unwrap();
    let out = home.kenari(&["status"]).assert().success();
    contains(&stdout(&out), "logged in, kn-lega…7890");
    assert!(!home.path().join("credentials.json").exists());
}

#[test]
fn a_broken_v2_config_warns_but_does_not_block_the_command() {
    let home = Home::new();
    std::fs::write(home.path().join("config.json"), "{ not json").unwrap();
    let out = home.kenari(&["status"]).assert().success();
    contains(
        &stderr(&out),
        "warning: could not migrate config.json (left in place)",
    );
    assert!(home.path().join("config.json").exists());
}

#[test]
fn quiet_hides_the_migration_note() {
    let home = Home::new();
    plant_v2(&home);
    let out = home.kenari(&["--quiet", "status"]).assert().success();
    lacks(&stderr(&out), "migrated from");
    assert!(home.config_file().exists());
}

// ---- update

/// A release list with one stable release, shaped like GitHub's `/releases`.
fn release(tag: &str) -> String {
    canned_server({
        let body = format!("[{{\"tag_name\":\"{tag}\",\"prerelease\":false,\"draft\":false}}]");
        move |_| (200, body.clone())
    })
}

#[test]
fn update_check_reports_a_newer_release_without_changing_anything() {
    let home = Home::new();
    let out = home
        .kenari(&["update", "--check"])
        .env("KENARI_UPDATE_URL", release("v99.0.0"))
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, &format!("current  {}", env!("CARGO_PKG_VERSION")));
    contains(&text, "latest   99.0.0");
    contains(&text, "update available");
}

#[test]
fn update_check_says_when_there_is_nothing_newer() {
    let home = Home::new();
    let out = home
        .kenari(&["update", "--check"])
        .env("KENARI_UPDATE_URL", release("v0.0.1"))
        .assert()
        .success();
    contains(&stdout(&out), "ok: already up to date");
}

/// M5-11: the `ok:` of `kenari update` goes through `Out::ok` like every other, so `--quiet`
/// silences it and the label is the language's.
#[test]
fn the_ok_line_of_update_follows_quiet_and_the_label_of_the_language() {
    let home = Home::new();
    let url = release("v0.0.1");
    let out = home
        .kenari(&["--quiet", "update", "--check"])
        .env("KENARI_UPDATE_URL", &url)
        .assert()
        .success();
    lacks(&stdout(&out), "up to date");
    let out = home
        .kenari(&["update", "--check"])
        .env("KENARI_UPDATE_URL", &url)
        .env("KENARI_LANG", "id")
        .assert()
        .success();
    contains(&stdout(&out), "ok: sudah versi terbaru");
}

#[test]
fn update_check_reports_a_release_list_that_cannot_be_read() {
    let home = Home::new();
    let url = canned_server(|_| (500, "{}".into()));
    let out = home
        .kenari(&["update", "--check"])
        .env("KENARI_UPDATE_URL", url)
        .assert()
        .code(1);
    contains(&stderr(&out), "cannot read the release list (HTTP 500");

    let out = home
        .kenari(&["update", "--check"])
        .env("KENARI_UPDATE_URL", dead_origin())
        .assert()
        .code(1);
    contains(&stderr(&out), "cannot reach the release list");
}

#[test]
fn update_never_replaces_a_source_build() {
    // The test binary lives in target/debug, which is a build directory: kenari must
    // refuse before it even asks for the release list, and say how to update.
    let home = Home::new();
    let out = home
        .kenari(&["update"])
        .env("KENARI_UPDATE_URL", dead_origin())
        .assert()
        .code(1);
    let err = stderr(&out);
    contains(&err, "will not replace it");
    // kenari.id pins the current release: GitHub's `releases/latest` skips prereleases.
    contains(&err, "https://kenari.id/install.");
    lacks(&err, "cannot reach");
}

// ---- browser login (loopback) ----
//
// Unix only: on Windows the launcher is `rundll32.exe`, which Windows finds in its own system
// directory whatever PATH says, and there is no switch that keeps the binary from starting the
// machine's default browser. The callback server, the state check and the code exchange are
// covered on every system by `login::tests` in `kenari-core`.

#[cfg(unix)]
mod loopback {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::process::{Child, Stdio};

    use super::*;

    /// Start `kenari login` with no browser launcher on PATH, and read the approval URL
    /// it prints.
    fn start(home: &Home) -> (Child, String, BufReader<std::process::ChildStdout>) {
        let empty = tempfile::TempDir::new().unwrap();
        let mut cmd = home.std_command(&["login"]);
        cmd.env("PATH", empty.path())
            .env("HOSTNAME", "test-box")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let url = loop {
            let mut line = String::new();
            assert!(
                stdout.read_line(&mut line).unwrap() > 0,
                "no URL was printed"
            );
            if line.starts_with("http") {
                break line.trim().to_string();
            }
        };
        (child, url, stdout)
    }

    fn query(url: &str, name: &str) -> String {
        url.split(['?', '&'])
            .find_map(|part| part.strip_prefix(&format!("{name}=")))
            .unwrap_or_else(|| panic!("no {name} in {url}"))
            .to_string()
    }

    #[test]
    fn browser_login_completes_when_the_callback_arrives() {
        let token_server = canned_server(|path| {
            if path == "/api/cli-auth/token" {
                (200, format!("{{\"key\":\"{KEY}\",\"prefix\":\"test\"}}"))
            } else {
                (404, "{}".into())
            }
        });
        let home = Home::with_gateway(&token_server);
        let (mut child, url, mut stdout) = start(&home);
        assert!(
            url.starts_with(&format!("{token_server}/cli-auth?")),
            "{url}"
        );
        assert_eq!(query(&url, "host"), "test-box");

        let (port, state) = (query(&url, "port"), query(&url, "state"));
        let mut conn = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        write!(
            conn,
            "GET /callback?code=abc123&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        let _ = conn.read_to_string(&mut reply);
        contains(&reply, "200");

        let status = child.wait().unwrap();
        let mut rest = String::new();
        stdout.read_to_string(&mut rest).unwrap();
        let mut err = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        assert!(status.success(), "{rest}\n{err}");
        contains(&rest, &format!("ok: logged in ({KEY_MASKED})"));
        contains(
            &std::fs::read_to_string(home.credentials_file()).unwrap(),
            KEY,
        );
    }

    #[test]
    fn a_callback_with_the_wrong_state_does_not_log_anyone_in() {
        let home = Home::with_gateway(&dead_origin());
        let (mut child, url, _stdout) = start(&home);
        let port = query(&url, "port");
        let mut conn = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        write!(
            conn,
            "GET /callback?code=abc123&state=forged HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        let _ = conn.read_to_string(&mut reply);
        contains(&reply, "400");
        contains(&reply, "state mismatch");
        let _ = child.kill();
        let _ = child.wait();
        assert!(!home.credentials_file().exists());
    }

    #[test]
    fn ctrl_c_cancels_a_login_in_progress() {
        let home = Home::with_gateway(&dead_origin());
        let (mut child, _url, _stdout) = start(&home);
        let signalled = std::process::Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(signalled.success());
        let status = child.wait().unwrap();
        let mut err = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        assert_eq!(status.code(), Some(1), "{err}");
        contains(&err, "error: login cancelled");
        assert!(!home.credentials_file().exists());
    }
}

// R44: a harness whose module has no verified range says so at launch instead of
// claiming the version was tested, and a release past the initial range is outside it.
#[test]
fn a_launch_warns_when_the_version_is_outside_the_range_or_not_yet_verified() {
    let home = Home::new();
    let bin = home.bin_with_tool("grok", "grok v0.9.2");
    let out = home
        .kenari_with_path(&bin, &["run", "grok", "--dry-run"])
        .env("XAI_API_KEY", "xai-test")
        .assert()
        .success();
    contains(
        &stderr(&out),
        "Grok Build 0.9.2 is not yet verified by the canary; continuing",
    );

    let home = Home::new();
    let bin = home.bin_with_tool("codex", "codex-cli 0.163.0");
    let out = home
        .kenari_with_path(&bin, &["run", "codex", "--dry-run"])
        .env("OPENAI_API_KEY", "sk-test")
        .assert()
        .success();
    contains(
        &stderr(&out),
        "Codex CLI 0.163.0 is outside the tested range (>=0.144.1, <0.163.0); continuing",
    );
}

// R36 / F2: the dry-run description copies the user's own `ANTHROPIC_CUSTOM_HEADERS`
// into a literal. A key in there (a debug header pasted once and forgotten) must not
// be echoed by `run --dry-run`, in either rendering.
#[test]
fn dry_run_never_prints_a_key_that_the_users_own_header_variable_holds() {
    let home = Home::new();
    let bin = home.bin_with_tool("claude", "2.1.206 (Claude Code)");
    let out = home
        .kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .env("ANTHROPIC_CUSTOM_HEADERS", format!("X-Debug: {KEY}"))
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "X-Debug: kn-****");
    lacks(&text, KEY);
    lacks(&stderr(&out), KEY);
}

// R36: `status` shows effort records the router wrote. The gateway's gated-effort header
// is text we did not write, so a key in it is redacted on display, human and JSON.
#[test]
fn status_redacts_key_shaped_effort_records() {
    let home = Home::new();
    let dir = home.path().join("state");
    std::fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({"model": "glm-5-2", "requested": KEY, "gated": KEY,
        "status": 200, "pinned": false, "at": 1});
    let file = serde_json::json!({"version": 1, "records": {"glm-5-2": record}});
    std::fs::write(dir.join("effort.json"), file.to_string()).unwrap();

    let human = stdout(
        &home
            .kenari_with_path(&home.empty_bin(), &["status"])
            .assert()
            .success(),
    );
    lacks(&human, KEY);
    contains(&human, "requested=kn-****");
    let json = stdout(
        &home
            .kenari_with_path(&home.empty_bin(), &["status", "--json"])
            .assert()
            .success(),
    );
    lacks(&json, KEY);
    contains(&json, "kn-****");
}

// R43 / F6: a misspelled key in `[harness.<id>]` used to run a different route without a
// word (`role` for `roles` left every slot native). The table is checked against what
// the harness declares before any plan is built, in `run` and in `configure`.
#[test]
fn an_unknown_harness_key_is_refused_by_run_and_configure() {
    let home = Home::new();
    std::fs::create_dir_all(home.config_file().parent().unwrap()).unwrap();
    let text = "version = 3\n[harness.claude.role]\nsonnet = \"native\"\n";
    std::fs::write(home.config_file(), text).unwrap();
    let bin = home.bin_with_tool("claude", "2.1.206 (Claude Code)");

    let out = home
        .kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .assert()
        .failure()
        .code(1);
    let err = stderr(&out);
    contains(&err, "unknown key \"harness.claude.role\"");
    contains(&err, "accepted keys: roles.main");

    let out = home
        .kenari_with_path(
            &bin,
            &[
                "configure",
                "claude",
                "--yes",
                "--main",
                "native",
                "--opus",
                "native",
                "--sonnet",
                "native",
                "--haiku",
                "native",
                "--fable",
                "native",
                "--subagents",
                "native",
            ],
        )
        .assert()
        .failure()
        .code(1);
    contains(&stderr(&out), "unknown key \"harness.claude.role\"");
    assert_eq!(
        std::fs::read_to_string(home.config_file()).unwrap(),
        text,
        "a refused configure leaves the file as it was"
    );

    // Another harness's table is not this one's business.
    std::fs::write(
        home.config_file(),
        "version = 3\n[harness.codex]\npreset = \"all\"\n",
    )
    .unwrap();
    home.kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .assert()
        .success();
}

// R47 / F4: `[defaults] model` is the model of harnesses that take one default. Claude,
// Codex and Grok have a model per slot and never read it, so a default the catalog does
// not list (another harness's, or one retired since) must not stop their launch, whether
// all their slots are native or some go to Kenari.
#[test]
fn a_default_model_the_catalog_lacks_does_not_block_a_slot_routed_harness() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    let bin = home.bin_with_tool("claude", "2.1.206 (Claude Code)");
    let slots = ["main", "opus", "sonnet", "haiku", "fable", "subagents"];
    let configure = |sonnet: &str| {
        let mut args: Vec<String> = vec!["configure".into(), "claude".into(), "--yes".into()];
        for slot in slots {
            args.push(format!("--{slot}"));
            args.push(if slot == "sonnet" { sonnet } else { "native" }.to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        home.kenari(&args).assert().success();
        let mut text = std::fs::read_to_string(home.config_file()).unwrap();
        if !text.contains("[defaults]") {
            text.push_str(
                "\n[defaults]\nmodel = \"retired-model-9\"\nsmall_model = \"gone-model-1\"\n",
            );
            std::fs::write(home.config_file(), text).unwrap();
        }
    };

    // Nothing routes to Kenari: no catalog is even loaded.
    configure("native");
    home.kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .assert()
        .success();

    // One slot routes to Kenari: the catalog is loaded for it, the unused default is not
    // held against it.
    std::fs::remove_file(home.config_file()).unwrap();
    configure("kenari/glm-5-2");
    home.kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .assert()
        .success();
}

// R49 / F6: `status --check` is the one place that answers "will a launch work from here".
// Besides the gateway it self-tests the router (it starts, answers and stops) and, for each
// harness with a native slot configured, asks whether that provider is reachable, 3 s each.
// A harness with no native slot has nothing to reach, so no line for its provider.
mod status_check {
    use super::*;

    /// Claude with every slot native, so Anthropic is the one provider in play.
    fn configured_home() -> (Home, kenari_fakegw::Handle) {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        home.configure(
            "claude",
            &[
                "--main",
                "native",
                "--opus",
                "native",
                "--sonnet",
                "native",
                "--haiku",
                "native",
                "--fable",
                "native",
                "--subagents",
                "native",
            ],
        );
        (home, gateway)
    }

    fn check(home: &Home, native: &str, json: bool) -> assert_cmd::assert::Assert {
        let mut args = vec!["status", "--check"];
        if json {
            args.push("--json");
        }
        let mut cmd = home.kenari_with_path(&home.empty_bin(), &args);
        cmd.env("KENARI_CLAUDE_NATIVE_BASE_URL", native);
        cmd.assert()
    }

    #[test]
    fn it_self_tests_the_router_and_probes_only_the_provider_of_a_native_slot() {
        let native = canned_server(|_| (404, "{}".into()));
        let (home, _gateway) = configured_home();
        let out = check(&home, &native, false).success();
        let text = stdout(&out);
        contains(&text, "check router");
        contains(&text, "check native_anthropic");
        lacks(&text, "native_openai");
        lacks(&text, "native_xai");
        for line in text.lines().filter(|l| l.starts_with("check ")) {
            assert!(
                line.contains("ok") || line.contains("gateway reachable"),
                "{line}"
            );
        }

        let out = check(&home, &native, true).success();
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["checks"]["router"]["ok"], true, "{v}");
        assert_eq!(v["checks"]["native_anthropic"]["ok"], true, "{v}");
        assert!(v["checks"].get("native_openai").is_none(), "{v}");
        assert!(v["checks"].get("native_xai").is_none(), "{v}");
        assert_eq!(v["check"]["ok"], true, "the gateway probe stays: {v}");
    }

    #[test]
    fn an_unreachable_native_provider_fails_the_check_and_names_it() {
        let dead = dead_origin();
        let (home, _gateway) = configured_home();
        let out = check(&home, &dead, false).code(1);
        let text = stdout(&out);
        contains(&text, "check native_anthropic");
        contains(&text, "failed");
        let out = check(&home, &dead, true).code(1);
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["checks"]["native_anthropic"]["ok"], false, "{v}");
        assert_eq!(v["checks"]["router"]["ok"], true, "{v}");
    }

    /// A server that records the request line target of everything it is asked.
    fn recording_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let url = canned_server(move |path| {
            record.lock().unwrap().push(path.to_string());
            (404, "{}".into())
        });
        (url, seen)
    }

    // R53 / N3: only the origin is probed. A path is not sent, and a URL that carries a
    // query or userinfo is never requested at all (it may hold a credential).
    #[test]
    fn the_native_check_asks_the_origin_only_and_never_requests_a_credential_bearing_url() {
        let (origin, seen) = recording_server();
        let (home, _gateway) = configured_home();

        let with_path = format!("{origin}/v1/some/path");
        check(&home, &with_path, false).success();
        assert_eq!(*seen.lock().unwrap(), ["/"], "no path is sent");
        seen.lock().unwrap().clear();

        let key = "kn-testkey1234abcdWXYZ";
        let host = origin.trim_start_matches("http://");
        for url in [
            format!("{origin}/v1?api_key={key}"),
            format!("http://user:{key}@{host}/v1"),
            format!("http://{key}@{host}"),
        ] {
            let out = check(&home, &url, false).success();
            let text = stdout(&out);
            contains(&text, "skipped: the URL carries credentials");
            lacks(&text, "testkey1234");
            lacks(&stderr(&out), "testkey1234");
            let out = check(&home, &url, true).success();
            let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
            assert_eq!(
                v["checks"]["native_anthropic"]["skipped"], "the URL carries credentials",
                "{v}"
            );
            assert!(!stdout(&out).contains("testkey1234"));
        }
        assert!(
            seen.lock().unwrap().is_empty(),
            "nothing was requested: {:?}",
            seen.lock().unwrap()
        );
    }

    #[test]
    fn a_home_with_no_native_slot_has_no_provider_to_probe() {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let out = check(&home, &dead_origin(), true).success();
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["checks"]["router"]["ok"], true, "{v}");
        let names: Vec<_> = v["checks"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["router"], "{v}");
    }
}

// R54 / AH2 + AW1: every probe, Quick detection included, gets the resolved key to filter
// with. A variable that merely holds a copy of the key is not passed to the harness's
// version command; and with no key at all, `KENARI_API_KEY` is still dropped by name.
mod detection_never_leaks_the_key {
    use super::*;

    /// Reports a clean version only when neither variable reaches it.
    fn tool(home: &Home) -> std::path::PathBuf {
        home.bin_with_leak_check("claude", "2.1.290 (Claude Code)")
    }

    #[test]
    fn a_copy_of_the_key_in_another_variable_does_not_reach_the_version_command() {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        home.login();
        let bin = tool(&home);
        for args in [
            vec!["harnesses", "--json"],
            vec!["status", "--json"],
            vec!["status"],
        ] {
            let mut cmd = home.kenari_with_path(&bin, &args);
            cmd.env("MY_COPY", KEY);
            let out = cmd.assert().success();
            let text = stdout(&out);
            contains(&text, "2.1.290");
            lacks(&text, "leaked");
            lacks(&text, "testkey1234");
        }
    }

    #[test]
    fn without_a_usable_key_the_named_variable_is_still_dropped() {
        let gateway = fake_gateway();
        let home = Home::with_gateway(&gateway.url());
        let bin = tool(&home);
        let mut cmd = home.kenari_with_path(&bin, &["harnesses", "--json"]);
        cmd.env("KENARI_API_KEY", "not-a-kenari-key");
        let out = cmd.assert().success();
        let text = stdout(&out);
        contains(&text, "2.1.290");
        lacks(&text, "leaked");
        lacks(&text, "not-a-kenari-key");
    }
}

// R49 / Fable wire: a config warning (an unknown key under `[defaults]` loads in an older
// binary on purpose) was printed once per load, and `configure` and a first `run` load the
// file up to four times. It is printed once per command.
#[test]
fn a_config_warning_is_printed_once_per_command() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    std::fs::create_dir_all(home.config_file().parent().unwrap()).unwrap();
    std::fs::write(
        home.config_file(),
        "version = 3\n[defaults]\nfuture_setting = 1\n",
    )
    .unwrap();
    let out = home
        .kenari(&[
            "configure",
            "claude",
            "--yes",
            "--main",
            "native",
            "--opus",
            "native",
            "--sonnet",
            "native",
            "--haiku",
            "native",
            "--fable",
            "native",
            "--subagents",
            "native",
        ])
        .assert()
        .success();
    let err = stderr(&out);
    assert_eq!(err.matches("future_setting").count(), 1, "{err}");

    // `configure` saved the file without the setting it does not know; put it back.
    std::fs::write(
        home.config_file(),
        "version = 3\n[defaults]\nfuture_setting = 1\n",
    )
    .unwrap();
    let bin = home.bin_with_tool("claude", "2.1.206 (Claude Code)");
    let out = home
        .kenari_with_path(&bin, &["run", "claude", "--dry-run"])
        .assert()
        .success();
    let err = stderr(&out);
    assert_eq!(err.matches("future_setting").count(), 1, "{err}");
}

// ---- missing harness install offer and hints

#[test]
fn missing_harness_non_interactive_and_quiet_show_install_hint() {
    let home = Home::new();
    let empty = home.empty_bin();

    // Known install command -> error includes the official command as a hint.
    let out = home.kenari_with_path(&empty, &["codex"]).assert().code(1);
    let err = stderr(&out);
    contains(&err, "Codex CLI is not installed");
    contains(&err, "npm install -g @openai/codex");
    assert_eq!(stdout(&out), "");

    // Quiet mode still reports the error with its hint and never prompts.
    let out = home
        .kenari_with_path(&empty, &["-q", "run", "codex"])
        .assert()
        .code(1);
    let err = stderr(&out);
    contains(&err, "Codex CLI is not installed");
    contains(&err, "npm install -g @openai/codex");

    // Harness with no one-line install command -> error points at its homepage URL.
    let out = home.kenari_with_path(&empty, &["omp"]).assert().code(1);
    let err = stderr(&out);
    contains(&err, "oh-my-pi is not installed");
    contains(&err, "https://omp.sh");

    // Indonesian locale translates the sentence while keeping the command intact.
    let mut cmd = home.kenari_with_path(&empty, &["codex"]);
    cmd.env("KENARI_LANG", "id");
    let out = cmd.assert().code(1);
    let err = stderr(&out);
    contains(&err, "Codex CLI belum terpasang");
    contains(&err, "npm install -g @openai/codex");
}

#[cfg(unix)]
#[test]
fn missing_harness_in_terminal_offers_install_and_respects_no_and_yes() {
    use std::os::unix::fs::PermissionsExt;

    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();

    let bin = home.path().join("pty-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = home.path().join("npm-called.txt");
    let staged = home.path().join("staged-opencode");
    std::fs::write(
        &staged,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 1.18.35; else echo launched-opencode; fi\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Stub `npm` records its args and moves the staged `opencode` onto PATH.
    let npm = bin.join("npm");
    std::fs::write(
        &npm,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" > \"{}\"\nPATH=/usr/bin:/bin mv \"{}\" \"{}\"\nexit 0\n",
            marker.display(),
            staged.display(),
            bin.join("opencode").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Answering `n` does not run npm and exits 1 with the hint.
    let mut no_cmd = home.std_command(&["opencode"]);
    no_cmd.env("PATH", &bin).env("NO_COLOR", "1");
    let declined = common::pty::run(no_cmd, &[("[Y/n]:", "n")]);
    assert_eq!(declined.status.code(), Some(1), "{}", declined.output);
    contains(
        &declined.output,
        "OpenCode is not installed. Install it now with: npm install -g opencode-ai",
    );
    assert!(!marker.exists(), "npm must never run without yes");

    // Answering `y` runs the shown command and launches the installed harness.
    let mut yes_cmd = home.std_command(&["opencode"]);
    yes_cmd.env("PATH", &bin).env("NO_COLOR", "1");
    let accepted = common::pty::run(yes_cmd, &[("[Y/n]:", "y")]);
    assert_eq!(accepted.status.code(), Some(0), "{}", accepted.output);
    contains(
        &accepted.output,
        "kenari: running npm install -g opencode-ai",
    );
    contains(&accepted.output, "launched-opencode");
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        "install -g opencode-ai"
    );
}

// ---- near-miss model id correction

#[test]
fn near_miss_model_is_corrected_from_cached_catalog_without_network() {
    let gateway = gateway_with_models(serde_json::json!([
        {"id": "glm-5.4", "endpoints": ["chat"], "modalities": {"input": ["text"], "output": ["text"]}},
        {"id": "claude-sonnet-4-5", "endpoints": ["chat"], "modalities": {"input": ["text"], "output": ["text"]}}
    ]));
    let home = Home::with_gateway(&gateway.url());
    home.login();
    // Populate the cache once, then shut down the gateway so no network fetch can happen.
    home.kenari(&["models"]).assert().success();
    gateway.shutdown();

    let bin = home.bin_with_tool("opencode", "1.18.35");

    // `kenari run opencode --model glm5.4` corrects the flag and prints the note to stderr.
    let out = home
        .kenari_with_path(&bin, &["run", "opencode", "--dry-run", "--model", "glm5.4"])
        .assert()
        .success();
    contains(&stderr(&out), "kenari: using glm-5.4 (you typed glm5.4)");
    contains(&stdout(&out), "kenari/glm-5.4");

    // `-q` suppresses the informational line while still applying the correction.
    let out = home
        .kenari_with_path(
            &bin,
            &["-q", "run", "opencode", "--dry-run", "--model", "glm5.4"],
        )
        .assert()
        .success();
    assert_eq!(stderr(&out), "");
    contains(&stdout(&out), "kenari/glm-5.4");

    // Harness's own `-m` flag in `kenari opencode -m glm5.4` is corrected too.
    let out = home
        .kenari_with_path(
            &bin,
            &["run", "opencode", "--dry-run", "--", "-m", "glm5.4"],
        )
        .assert()
        .success();
    contains(&stderr(&out), "kenari: using glm-5.4 (you typed glm5.4)");
    contains(&stdout(&out), "glm-5.4");
    lacks(&stdout(&out), "glm5.4");

    // Exact match prints nothing.
    let out = home
        .kenari_with_path(
            &bin,
            &["run", "opencode", "--dry-run", "--model", "glm-5.4"],
        )
        .assert()
        .success();
    lacks(&stderr(&out), "kenari: using");

    // No cache at all: passes through unchanged and never touches the network.
    let uncached = Home::with_gateway(&dead_origin());
    uncached.configure(
        "claude",
        &[
            "--main",
            "native",
            "--opus",
            "native",
            "--sonnet",
            "native",
            "--haiku",
            "native",
            "--fable",
            "native",
            "--subagents",
            "native",
        ],
    );
    let cbin = uncached.bin_with_tool("claude", "2.1.206 (Claude Code)");
    let out = uncached
        .kenari_with_path(
            &cbin,
            &["run", "claude", "--dry-run", "--", "--model", "glm5.4"],
        )
        .assert()
        .success();
    lacks(&stderr(&out), "kenari: using");
    contains(&stdout(&out), "glm5.4");
}
