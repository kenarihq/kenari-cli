//! `kenari status --line` and the quota warning before a launch, against the fake gateway.
//!
//! What only the whole assembly can get wrong: the line never failing a prompt (no key, a
//! gateway that is down, an unusable base URL), the cache saving the second request, and the
//! warning reaching stderr before the harness starts and not on a preview.

mod common;

use common::*;
use kenari_fakegw::quota_with_windows;

fn account_requests(gateway: &kenari_fakegw::Handle) -> usize {
    gateway
        .requests()
        .iter()
        .filter(|r| r.path.starts_with("/v1/account/"))
        .count()
}

fn with_windows() -> (kenari_fakegw::Handle, Home) {
    let gateway = fake_gateway();
    gateway.set_quota(quota_with_windows());
    let home = Home::with_gateway(&gateway.url());
    home.login();
    (gateway, home)
}

fn line(home: &Home, lang: &str) -> String {
    let out = home
        .kenari(&["status", "--line"])
        .env("KENARI_LANG", lang)
        .assert()
        .success();
    stdout(&out)
}

#[test]
fn the_line_is_the_used_percent_per_window_then_the_balance_in_each_language() {
    let (gateway, home) = with_windows();
    assert_eq!(
        line(&home, "en"),
        "quota wk 81% · mo 40% · balance Rp 50,000\n"
    );
    // The cache holds numbers, not words: the other language reads the same reading.
    assert_eq!(
        line(&home, "id"),
        "kuota mgg 81% · bln 40% · saldo Rp 50.000\n"
    );
    assert_eq!(account_requests(&gateway), 2, "one balance and one quota");
}

#[test]
fn an_account_without_a_plan_gets_the_balance_only() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    assert_eq!(line(&home, "en"), "balance Rp 50,000\n");
}

#[test]
fn the_second_call_within_a_minute_makes_no_request() {
    let (gateway, home) = with_windows();
    let first = line(&home, "en");
    let after_first = gateway.requests().len();
    assert_eq!(account_requests(&gateway), 2);

    // A fresh reading stays fresh however often it is read: serving it must not mark it
    // for a refresh, or the third call inside the minute would fetch.
    for _ in 0..3 {
        assert_eq!(line(&home, "en"), first);
    }
    assert_eq!(
        gateway.requests().len(),
        after_first,
        "a fresh cache must be served without the network"
    );
}

/// The cache file with its reading made `secs` older.
fn age_cache(home: &Home, secs: i64) {
    let path = home.path().join("cache").join("status-line.json");
    let mut file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let at = file["fetched_at"].as_i64().unwrap();
    file["fetched_at"] = (at - secs).into();
    std::fs::write(&path, file.to_string()).unwrap();
}

#[test]
fn a_stale_reading_is_printed_at_once_and_the_call_after_it_refreshes() {
    let (gateway, home) = with_windows();
    line(&home, "en");
    assert_eq!(account_requests(&gateway), 2);

    // The quota moved on, and the cache is two minutes old.
    let mut moved = quota_with_windows();
    moved["plan"]["windows"]["week"]["used_frac"] = 0.9.into();
    gateway.set_quota(moved);
    age_cache(&home, 120);

    assert_eq!(
        line(&home, "en"),
        "quota wk 81% · mo 40% · balance Rp 50,000\n",
        "the stale reading is shown, not waited for"
    );
    assert_eq!(account_requests(&gateway), 2);
    assert_eq!(
        line(&home, "en"),
        "quota wk 90% · mo 40% · balance Rp 50,000\n"
    );
    assert_eq!(account_requests(&gateway), 4);
}

#[test]
fn a_corrupt_cache_is_fetched_over_and_never_an_error() {
    let (gateway, home) = with_windows();
    line(&home, "en");
    std::fs::write(
        home.path().join("cache").join("status-line.json"),
        "{not json",
    )
    .unwrap();
    assert_eq!(
        line(&home, "en"),
        "quota wk 81% · mo 40% · balance Rp 50,000\n"
    );
    assert_eq!(account_requests(&gateway), 4);
}

#[cfg(unix)]
#[test]
fn the_cache_file_is_private_and_holds_no_key() {
    use std::os::unix::fs::PermissionsExt;
    let (_gateway, home) = with_windows();
    line(&home, "en");
    let path = home.path().join("cache").join("status-line.json");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    lacks(&std::fs::read_to_string(&path).unwrap(), KEY);
}

#[test]
fn with_no_key_the_line_is_empty_and_nothing_is_asked_of_the_gateway() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    let out = home.kenari(&["status", "--line"]).assert().success();
    assert_eq!(stdout(&out), "\n");
    assert_eq!(stderr(&out), "");
    assert!(gateway.requests().is_empty());
}

#[test]
fn a_gateway_that_is_down_or_a_bad_base_url_is_an_empty_line_with_exit_0() {
    let (gateway, home) = with_windows();
    drop(gateway);
    let out = home.kenari(&["status", "--line"]).assert().success();
    assert_eq!((stdout(&out).as_str(), stderr(&out).as_str()), ("\n", ""));

    let out = home
        .kenari(&["status", "--line"])
        .env("KENARI_BASE_URL", "not a url")
        .assert()
        .success();
    assert_eq!((stdout(&out).as_str(), stderr(&out).as_str()), ("\n", ""));
}

#[test]
fn a_rejected_key_is_an_empty_line_too() {
    let gateway = fake_gateway();
    let home = Home::with_gateway(&gateway.url());
    home.login();
    gateway.revoke_login_key(KEY);
    let out = home.kenari(&["status", "--line"]).assert().success();
    assert_eq!((stdout(&out).as_str(), stderr(&out).as_str()), ("\n", ""));
}

#[test]
fn line_does_not_combine_with_json_or_check() {
    let home = Home::new();
    for other in ["--json", "--check"] {
        home.kenari(&["status", "--line", other])
            .assert()
            .failure()
            .code(2);
    }
}

#[cfg(unix)]
mod launch {
    use super::*;

    const STAND_IN: &str = r#"[ "$1" = "--version" ] && echo "0.5.0"; exit 0"#;

    fn launch(home: &Home, lang: &str, extra: &[&str]) -> assert_cmd::assert::Assert {
        let bin = home.bin_with_script("qwen", STAND_IN);
        let path = std::env::join_paths([bin.as_path(), std::path::Path::new("/usr/bin")]).unwrap();
        let mut argv = vec!["run", "qwen", "--model", "glm-5-2"];
        argv.extend_from_slice(extra);
        home.kenari_with_path(std::path::Path::new(&path), &argv)
            .env("KENARI_LANG", lang)
            .assert()
            .success()
    }

    #[test]
    fn a_launch_over_the_threshold_warns_once_on_stderr_before_the_harness_starts() {
        let (gateway, home) = with_windows();
        let out = launch(&home, "en", &[]);
        assert_eq!(
            stderr(&out)
                .lines()
                .filter(|l| l.starts_with("Warning: weekly quota"))
                .collect::<Vec<_>>(),
            ["Warning: weekly quota 81% used, resets 14 Oct 09:00 WIB."]
        );
        assert_eq!(stdout(&out), "");

        // The second launch reads the cache the first one wrote, and speaks Indonesian.
        let before = gateway
            .requests()
            .iter()
            .filter(|r| r.path.starts_with("/v1/account/"))
            .count();
        let out = launch(&home, "id", &[]);
        contains(
            &stderr(&out),
            "Peringatan: kuota mingguan 81% terpakai, berputar 14 Okt 09:00 WIB.",
        );
        assert_eq!(account_requests(&gateway), before);
    }

    #[test]
    fn the_account_threshold_decides_and_an_account_under_it_hears_nothing() {
        let (gateway, home) = with_windows();
        let mut ninety = quota_with_windows();
        ninety["alert_pct"] = 90.into();
        gateway.set_quota(ninety);
        let out = launch(&home, "en", &[]);
        lacks(&stderr(&out), "quota");
    }

    #[test]
    fn a_launch_that_never_reaches_kenari_prints_no_warning() {
        let (_gateway, home) = with_windows();
        // Every Claude Code slot on the native provider: nothing is spent on Kenari.
        let mut args = vec!["configure".to_string(), "claude".into(), "--yes".into()];
        for slot in ["main", "opus", "sonnet", "haiku", "fable", "subagents"] {
            args.push(format!("--{slot}"));
            args.push("native".into());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        home.kenari(&args).assert().success();

        let bin = home.bin_with_script("claude", "exit 0");
        let out = home
            .kenari_with_path(&bin, &["claude"])
            .env("KENARI_LANG", "en")
            .assert()
            .success();
        lacks(&stderr(&out), "quota");
        assert!(
            !home.path().join("cache").join("status-line.json").exists(),
            "a native-only launch must not even ask for the quota"
        );
    }

    #[test]
    fn a_preview_prints_no_warning() {
        let (_gateway, home) = with_windows();
        let out = launch(&home, "en", &["--dry-run"]);
        lacks(&stderr(&out), "quota");
    }

    #[test]
    fn a_failed_fetch_prints_no_warning_and_the_launch_goes_on() {
        let (gateway, home) = with_windows();
        // The catalog must be cached before the gateway goes away.
        home.kenari(&["models"]).assert().success();
        drop(gateway);
        let out = launch(&home, "en", &[]);
        lacks(&stderr(&out), "Warning: weekly");
    }
}
