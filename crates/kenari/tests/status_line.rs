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
    for field in ["fetched_at", "last_attempt"] {
        let at = file[field].as_i64().unwrap();
        file[field] = (at - secs).into();
    }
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
fn a_gateway_that_goes_down_leaves_the_last_reading_for_a_day_and_then_an_empty_line() {
    let (gateway, home) = with_windows();
    let reading = line(&home, "en");
    assert_eq!(reading, "quota wk 81% · mo 40% · balance Rp 50,000\n");
    drop(gateway);

    // Two minutes old: the first call shows it, the second is the refresh that fails and
    // shows it too, and the ones after it keep showing it.
    age_cache(&home, 120);
    for _ in 0..4 {
        assert_eq!(line(&home, "en"), reading);
    }

    // More than a day old, it is no reading.
    age_cache(&home, 24 * 60 * 60);
    assert_eq!(line(&home, "en"), "\n");
    assert_eq!(line(&home, "en"), "\n");
}

#[cfg(unix)]
#[test]
fn a_cache_directory_that_is_a_symlink_to_an_open_directory_leaves_stderr_empty() {
    use std::os::unix::fs::PermissionsExt;
    let (_gateway, home) = with_windows();
    // `ensure_private_dir` warns, once per process, about a symlink to a directory that is not
    // 0700. A status bar is a new process on every redraw: that line would land in the prompt.
    let target = home.path().join("shared-cache");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cache = home.path().join("cache");
    let _ = std::fs::remove_dir_all(&cache);
    std::os::unix::fs::symlink(&target, &cache).unwrap();

    let out = home
        .kenari(&["status", "--line"])
        .env("KENARI_LANG", "en")
        .assert()
        .success();
    assert_eq!(stdout(&out), "quota wk 81% · mo 40% · balance Rp 50,000\n");
    assert_eq!(stderr(&out), "");
    assert!(
        target.join("status-line.json").exists(),
        "the cache was written"
    );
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

    fn warnings(out: &assert_cmd::assert::Assert) -> Vec<String> {
        stderr(out)
            .lines()
            .filter(|l| l.starts_with("Warning: ") || l.starts_with("Peringatan: "))
            .map(str::to_string)
            .collect()
    }

    const EN: &str = "Warning: weekly quota 81% used, resets 14 Oct 09:00 WIB.";
    const ID: &str = "Peringatan: kuota mingguan 81% terpakai, berputar 14 Okt 09:00 WIB.";

    #[test]
    fn a_launch_warns_from_a_fresh_or_a_stale_cache_and_asks_the_gateway_for_nothing() {
        let (gateway, home) = with_windows();
        line(&home, "en");
        let taken = gateway.requests().len();

        let out = launch(&home, "en", &[]);
        assert_eq!(warnings(&out), [EN]);
        assert_eq!(stdout(&out), "");
        // Indonesian from the same numbers.
        assert_eq!(warnings(&launch(&home, "id", &[])), [ID]);

        // Two minutes old and marked for a refresh: still shown, still no request.
        age_cache(&home, 120);
        assert_eq!(warnings(&launch(&home, "en", &[])), [EN]);
        assert_eq!(
            gateway
                .requests()
                .iter()
                .filter(|r| r.path != "/v1/models")
                .count(),
            taken
        );
        assert_eq!(
            gateway
                .requests()
                .iter()
                .filter(|r| r.path.starts_with("/v1/account/"))
                .count(),
            2
        );
    }

    #[test]
    fn a_launch_with_no_cache_makes_no_account_request_and_prints_nothing() {
        let (gateway, home) = with_windows();
        let out = launch(&home, "en", &[]);
        assert_eq!(warnings(&out), Vec::<String>::new());
        assert_eq!(account_requests(&gateway), 0);
        assert!(
            !home.path().join("cache").join("status-line.json").exists(),
            "a launch writes no cache"
        );
    }

    #[test]
    fn a_launch_does_not_warn_from_a_reading_over_a_day_old() {
        let (_gateway, home) = with_windows();
        line(&home, "en");
        age_cache(&home, 24 * 60 * 60);
        assert_eq!(warnings(&launch(&home, "en", &[])), Vec::<String>::new());
    }

    #[test]
    fn the_account_threshold_decides_and_an_account_under_it_hears_nothing() {
        let (gateway, home) = with_windows();
        let mut ninety = quota_with_windows();
        ninety["alert_pct"] = 90.into();
        gateway.set_quota(ninety);
        line(&home, "en");
        assert_eq!(warnings(&launch(&home, "en", &[])), Vec::<String>::new());
    }

    #[test]
    fn a_launch_that_never_reaches_kenari_prints_no_warning() {
        let (_gateway, home) = with_windows();
        line(&home, "en");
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
        assert_eq!(warnings_of(&stderr(&out)), Vec::<String>::new());
    }

    fn warnings_of(text: &str) -> Vec<&str> {
        text.lines().filter(|l| l.contains("quota")).collect()
    }

    #[test]
    fn a_preview_prints_no_warning() {
        let (_gateway, home) = with_windows();
        line(&home, "en");
        let out = launch(&home, "en", &["--dry-run"]);
        assert_eq!(warnings(&out), Vec::<String>::new());
    }
}
