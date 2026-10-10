//! `kenari status --line`, and the quota warning before a launch.
//!
//! Both read the account's balance and quota through one cache, `<cache>/status-line.json`.
//! Only the line fetches; the launch warning reads what the line last cached and never waits
//! on the network. The line is for a shell prompt or the Claude Code `statusLine`
//! command: it must never fail and never hold the prompt up, so every failure here is an
//! empty line, and the only network call is bounded by [`FETCH_LIMIT`].

use std::path::Path;
use std::time::Duration;

use kenari_core::childkeys;
use kenari_core::credentials::ApiKey;
use kenari_core::fsx::{collecting_warnings, write_atomic, Mode};
use kenari_core::gateway::{
    micro_idr_to_rp, Balance, Client, Quota, QuotaWindow, DEFAULT_ALERT_PCT,
};
use kenari_core::Result;
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::ctx::{now, sayerr, Ctx};
use crate::fmt;
use crate::i18n::t;

/// How long a reading is shown as it is. One minute: a status bar redraws far more often
/// than the quota moves, and the gateway should not see a request per redraw.
const TTL_SECS: i64 = 60;

/// The whole fetch, both requests together. A prompt cannot wait longer than this for a
/// number, and a gateway that is down must cost one bounded wait, not ten seconds.
const FETCH_LIMIT: Duration = Duration::from_secs(3);

/// How old a reading can be and still be shown when the gateway cannot be asked. Past a day
/// the numbers say more about yesterday than about now, so an empty line is the honest answer.
const MAX_STALE_SECS: i64 = 24 * 60 * 60;

const CACHE_VERSION: u32 = 2;

/// Quota resets are shown in Jakarta time, the zone the plans are sold in.
const WIB_HOURS: i8 = 7;

/// What one reading of the account holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub balance: Balance,
    pub quota: Quota,
}

/// Whose reading a cache holds. A cache from another gateway or another key is somebody
/// else's balance, so it counts as no cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub gateway: String,
    pub key: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    gateway: String,
    /// The fingerprint of the key, never the key.
    key: String,
    /// When the reading was taken, epoch seconds. 0 when there is no reading.
    fetched_at: i64,
    /// When a fetch was last tried and failed. A gateway that is down is not asked again
    /// for a minute, with or without a reading to show meanwhile.
    last_attempt: i64,
    /// Set by the call that served this reading after it went stale. The next call fetches.
    refresh_due: bool,
    /// `None` after a failed first fetch: the file then only records the attempt.
    snapshot: Option<Snapshot>,
}

impl CacheFile {
    fn new(who: &Identity, fetched_at: i64, refresh_due: bool, snapshot: Snapshot) -> CacheFile {
        CacheFile {
            version: CACHE_VERSION,
            gateway: who.gateway.clone(),
            key: who.key.clone(),
            fetched_at,
            last_attempt: fetched_at,
            refresh_due,
            snapshot: Some(snapshot),
        }
    }

    /// The reading, when it is under [`MAX_STALE_SECS`] old. A reading dated in the future (a
    /// clock that was set back) counts as old enough to show, and as stale.
    fn usable(&self, now: i64) -> Option<&Snapshot> {
        self.snapshot
            .as_ref()
            .filter(|_| now - self.fetched_at < MAX_STALE_SECS)
    }
}

/// The cache, or `None` for everything wrong with one: missing, unreadable, corrupt JSON,
/// another version, another gateway or key. It is regenerable, so none of these is worth
/// an error.
fn read_cache(path: &Path, who: &Identity) -> Option<CacheFile> {
    let raw = std::fs::read(path).ok()?;
    let file: CacheFile = serde_json::from_slice(&raw).ok()?;
    (file.version == CACHE_VERSION && file.gateway == who.gateway && file.key == who.key)
        .then_some(file)
}

/// Best effort: a read-only home or a full disk leaves the cache as it was, and the next
/// call fetches again. This holds a display value, so nothing else depends on the write.
///
/// Silent too: a status bar is a new process on every redraw, so the once-per-process warning
/// about a cache directory that is a symlink to a directory that is not 0700 would land in the
/// prompt each time. The warnings are collected and dropped.
fn write_cache(path: &Path, file: &CacheFile) {
    if let Ok(bytes) = serde_json::to_vec(file) {
        let (_ignored, _warnings) =
            collecting_warnings(|| write_atomic(path, &bytes, Mode::Private));
    }
}

/// The reading to show, from the cache or from `fetch`.
///
/// A reading older than [`MAX_STALE_SECS`] is no reading at all.
///
/// - Fresh (taken, or a fetch tried, under a minute ago): the cache, no request.
/// - Stale: the cache at once, and no request. The call that serves a stale reading marks it
///   `refresh_due`, because a status bar must not wait on the network for its own number.
/// - Stale and marked, missing, corrupt or too old: one `fetch`. When it fails the attempt is
///   recorded and the reading under a day old, if there is one, is shown. The gateway is not
///   asked again for a minute, so one that is down costs one bounded wait a minute and not
///   one per prompt.
pub fn resolve(
    path: &Path,
    who: &Identity,
    now: i64,
    fetch: &dyn Fn() -> Result<Snapshot>,
) -> Option<Snapshot> {
    let cached = read_cache(path, who);
    if let Some(file) = &cached {
        // A reading dated in the future (a clock set back) says nothing about when the gateway
        // was last asked: only the attempt does, or a gateway that is down is retried, and
        // waited on for 3 s, on every second redraw.
        let checked_at = if file.fetched_at > now {
            file.last_attempt
        } else {
            file.fetched_at.max(file.last_attempt)
        };
        let since_check = now - checked_at;
        if (0..TTL_SECS).contains(&since_check) {
            return file.usable(now).cloned();
        }
        if let (false, Some(shown)) = (file.refresh_due, file.usable(now)) {
            let mut marked = CacheFile::new(who, file.fetched_at, true, shown.clone());
            marked.last_attempt = file.last_attempt;
            write_cache(path, &marked);
            return Some(shown.clone());
        }
    }
    match fetch() {
        Ok(snapshot) => {
            write_cache(path, &CacheFile::new(who, now, false, snapshot.clone()));
            Some(snapshot)
        }
        Err(_) => {
            let shown = cached.as_ref().and_then(|file| file.usable(now)).cloned();
            let failed = CacheFile {
                version: CACHE_VERSION,
                gateway: who.gateway.clone(),
                key: who.key.clone(),
                fetched_at: cached.as_ref().map_or(0, |file| file.fetched_at),
                last_attempt: now,
                refresh_due: false,
                snapshot: cached.and_then(|file| file.snapshot),
            };
            write_cache(path, &failed);
            shown
        }
    }
}

/// The reading in the cache, with no request and no write: for a launch, which must not
/// wait on the network (M4-30). `None` when there is none under [`MAX_STALE_SECS`] old.
pub fn peek(path: &Path, who: &Identity, now: i64) -> Option<Snapshot> {
    read_cache(path, who)?.usable(now).cloned()
}

/// Balance and quota, fetched together inside [`FETCH_LIMIT`].
fn fetch_snapshot(ctx: &Ctx, key: &ApiKey) -> Result<Snapshot> {
    let client = || {
        Client::with_timeouts(
            ctx.gateway.clone(),
            Some(key.clone()),
            FETCH_LIMIT,
            FETCH_LIMIT,
        )
    };
    let (balance_client, quota_client) = (client(), client());
    // Side by side, so the two requests share the limit instead of adding up to twice of it.
    std::thread::scope(|scope| {
        let balance = scope.spawn(|| balance_client.balance());
        let quota = quota_client.quota();
        // A panic in the other request is a bug, and stays one.
        let balance = balance
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        Ok(Snapshot {
            balance: balance?,
            quota: quota?,
        })
    })
}

/// The reading for `key` through the cache.
fn load(ctx: &Ctx, key: &ApiKey) -> Option<Snapshot> {
    resolve(
        &ctx.paths.status_line_cache(),
        &identity(ctx, key),
        now(),
        &|| fetch_snapshot(ctx, key),
    )
}

fn identity(ctx: &Ctx, key: &ApiKey) -> Identity {
    Identity {
        gateway: ctx.gateway.origin(),
        key: childkeys::fingerprint(key),
    }
}

/// The line `kenari status --line` prints, or `None` for an empty one: no key, an
/// unreadable key store, or a gateway that cannot be read.
pub fn line(ctx: &Ctx) -> Option<String> {
    let (key, _) = ctx.key().ok().flatten()?;
    load(ctx, &key).map(|snapshot| format_line(&snapshot))
}

/// Print the quota warning, when there is one, before a harness starts. It reads the cache
/// and nothing else: a launch never waits on the network (M4-30), so it warns from the last
/// reading that `status --line` or a status bar took, if that is under a day old, and says
/// nothing when there is none.
pub fn warn_before_launch(ctx: &Ctx, key: &ApiKey) {
    let who = identity(ctx, key);
    let snapshot = peek(&ctx.paths.status_line_cache(), &who, now());
    if let Some(text) = snapshot.and_then(|snapshot| warning(&snapshot)) {
        sayerr!("{text}");
    }
}

/// Windows that have a ceiling, shortest first, with their used share in basis points.
fn shares(quota: &Quota) -> Vec<(&'static str, u32)> {
    let Some(plan) = &quota.plan else {
        return Vec::new();
    };
    plan.windows
        .present()
        .into_iter()
        .filter_map(|(name, window)| window.used_bp().map(|bp| (name, bp)))
        .collect()
}

/// The percent shown for a share. Rounded down: 99.6% used is 99%, because 100% reads as
/// "out" and the person would stop work for a window that still has room.
fn percent(basis_points: u32) -> u32 {
    basis_points / 100
}

/// `quota wk 81% · mo 40% · balance Rp 12,400`. A plan-less account (or one whose plan has no
/// ceiling) has only the balance, and a coupon adds nothing here: it has no window.
pub fn format_line(snapshot: &Snapshot) -> String {
    let windows: Vec<String> = shares(&snapshot.quota)
        .into_iter()
        .map(|(name, bp)| format!("{} {}%", short_name(name), percent(bp)))
        .collect();
    let balance = t!(
        "status.line.balance",
        amount = fmt::rp_spaced(micro_idr_to_rp(snapshot.balance.available_micro_idr))
    );
    if windows.is_empty() {
        return balance;
    }
    let quota = t!("status.line.quota", windows = windows.join(" · "));
    format!("{quota} · {balance}")
}

fn short_name(window: &str) -> String {
    match window {
        "five_hour" => t!("status.window.short.five_hour"),
        "week" => t!("status.window.short.week"),
        _ => t!("status.window.short.month"),
    }
}

fn long_name(window: &str) -> String {
    match window {
        "five_hour" => t!("status.window.long.five_hour"),
        "week" => t!("status.window.long.week"),
        _ => t!("status.window.long.month"),
    }
}

/// The warning line for the window that is used the most, when any window is at or above
/// the account's `alert_pct` (80 when the gateway did not say). The comparison is on the
/// percent that is shown, so the line never says 79% and warns, or 80% and does not.
pub fn warning(snapshot: &Snapshot) -> Option<String> {
    let threshold = u32::from(snapshot.quota.alert_pct.unwrap_or(DEFAULT_ALERT_PCT));
    let (name, bp) = shares(&snapshot.quota)
        .into_iter()
        .filter(|(_, bp)| percent(*bp) >= threshold)
        .max_by_key(|(_, bp)| *bp)?;
    let window = long_name(name);
    let pct = percent(bp);
    let resets = snapshot
        .quota
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.windows
                .present()
                .into_iter()
                .find(|(n, _)| *n == name)
                .map(|(_, w)| w)
        })
        .and_then(reset_text);
    Some(match resets {
        Some(when) => t!("status.warn.quota", window = window, pct = pct, when = when),
        None => t!("status.warn.quota_no_reset", window = window, pct = pct),
    })
}

/// `14 Oct 09:00 WIB`, or `None` for a time the gateway wrote in a way we cannot read.
fn reset_text(window: &QuotaWindow) -> Option<String> {
    let at = OffsetDateTime::parse(&window.resets_at, &Rfc3339).ok()?;
    let wib = at.to_offset(UtcOffset::from_hms(WIB_HOURS, 0, 0).ok()?);
    let months = t!("status.months");
    let month = months
        .split_whitespace()
        .nth(usize::from(u8::from(wib.month())) - 1)?
        .to_string();
    let time = format!("{:02}:{:02}", wib.hour(), wib.minute());
    Some(t!(
        "status.warn.when",
        day = wib.day(),
        month = month,
        time = time
    ))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use kenari_core::gateway::{Coupon, Plan, Windows};
    use kenari_core::Error;

    use super::*;
    use crate::i18n::{with_lang, Lang};

    fn window(used_frac: f64, resets_at: &str) -> QuotaWindow {
        QuotaWindow {
            used_rp: 0,
            remaining_rp: 0,
            resets_at: resets_at.to_string(),
            budget_rp: Some(75_000),
            used_frac: Some(used_frac),
        }
    }

    fn snapshot(
        week: Option<f64>,
        month: Option<f64>,
        alert_pct: Option<u8>,
        coupon: bool,
    ) -> Snapshot {
        let plan = (week.is_some() || month.is_some()).then(|| Plan {
            name: "Indie".to_string(),
            windows: Windows {
                five_hour: None,
                week: week.map(|f| window(f, "2026-10-14T02:00:00Z")),
                month: month.map(|f| window(f, "2026-10-30T02:00:00Z")),
            },
        });
        Snapshot {
            balance: Balance {
                balance_micro_idr: 12_900_000_000,
                reserved_micro_idr: 500_000_000,
                available_micro_idr: 12_400_000_000,
                currency: "IDR".to_string(),
            },
            quota: Quota {
                plan,
                coupon: coupon.then(|| Coupon {
                    name: "Launch".to_string(),
                    used_rp: 10,
                    remaining_rp: None,
                    expires_at: "2026-12-01T00:00:00Z".to_string(),
                    scope_models: Vec::new(),
                }),
                alert_pct,
            },
        }
    }

    fn line_in(lang: Lang, snapshot: &Snapshot) -> String {
        with_lang(lang, || format_line(snapshot))
    }

    #[test]
    fn the_line_names_each_window_with_a_ceiling_and_then_the_balance() {
        let both = snapshot(Some(0.81), Some(0.4), None, false);
        assert_eq!(
            line_in(Lang::Id, &both),
            "kuota mgg 81% · bln 40% · saldo Rp 12.400"
        );
        assert_eq!(
            line_in(Lang::En, &both),
            "quota wk 81% · mo 40% · balance Rp 12,400"
        );

        let month_only = snapshot(None, Some(0.4), None, false);
        assert_eq!(
            line_in(Lang::Id, &month_only),
            "kuota bln 40% · saldo Rp 12.400"
        );
        assert_eq!(
            line_in(Lang::En, &month_only),
            "quota mo 40% · balance Rp 12,400"
        );

        // No plan, and a coupon alone (it has no window): the balance only.
        for no_windows in [
            snapshot(None, None, None, false),
            snapshot(None, None, None, true),
        ] {
            assert_eq!(line_in(Lang::Id, &no_windows), "saldo Rp 12.400");
            assert_eq!(line_in(Lang::En, &no_windows), "balance Rp 12,400");
        }
    }

    #[test]
    fn the_line_shows_the_percent_rounded_down_and_the_five_hour_window_first() {
        let mut s = snapshot(Some(0.996), Some(0.29), None, false);
        s.quota.plan.as_mut().unwrap().windows.five_hour =
            Some(window(0.05, "2026-10-10T05:00:00Z"));
        assert_eq!(
            line_in(Lang::En, &s),
            "quota 5h 5% · wk 99% · mo 29% · balance Rp 12,400"
        );
        assert_eq!(
            line_in(Lang::Id, &s),
            "kuota 5 jam 5% · mgg 99% · bln 29% · saldo Rp 12.400"
        );
    }

    #[test]
    fn a_negative_balance_keeps_its_sign() {
        let mut s = snapshot(None, None, None, false);
        s.balance.available_micro_idr = -1_500_000;
        // Rounded down: Rp -1.5 is below Rp -1.
        assert_eq!(line_in(Lang::En, &s), "balance Rp -2");
    }

    // ----- the cache -----

    const NOW: i64 = 1_791_000_000;

    fn who() -> Identity {
        Identity {
            gateway: "http://127.0.0.1:1".to_string(),
            key: "aabbccddeeff".to_string(),
        }
    }

    /// A cache file holding `s`, fetched `age` seconds before `NOW`.
    fn put_cache(path: &Path, s: &Snapshot, age: i64, refresh_due: bool) {
        write_cache(
            path,
            &CacheFile::new(&who(), NOW - age, refresh_due, s.clone()),
        );
    }

    fn old() -> Snapshot {
        snapshot(Some(0.5), Some(0.1), None, false)
    }

    fn new() -> Snapshot {
        snapshot(Some(0.9), Some(0.2), None, false)
    }

    #[test]
    fn a_fresh_cache_is_served_without_a_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache").join("status-line.json");
        put_cache(&path, &old(), 59, false);
        let calls = Cell::new(0);
        let got = resolve(&path, &who(), NOW, &|| {
            calls.set(calls.get() + 1);
            Ok(new())
        });
        assert_eq!((got, calls.get()), (Some(old()), 0));
        // Serving a fresh reading leaves it unmarked, however often it is read.
        for _ in 0..3 {
            assert_eq!(resolve(&path, &who(), NOW, &|| Ok(new())), Some(old()));
        }
        assert!(!read_cache(&path, &who()).unwrap().refresh_due);
    }

    #[test]
    fn a_stale_cache_is_served_at_once_and_the_next_call_fetches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        put_cache(&path, &old(), 61, false);
        let calls = Cell::new(0);
        let fetch = || {
            calls.set(calls.get() + 1);
            Ok(new())
        };
        // The call that finds it stale shows it as it is and does not wait on the network.
        assert_eq!(resolve(&path, &who(), NOW, &fetch), Some(old()));
        assert_eq!(calls.get(), 0);
        // The next call fetches, shows the new reading, and the one after it is fresh.
        assert_eq!(resolve(&path, &who(), NOW + 1, &fetch), Some(new()));
        assert_eq!(calls.get(), 1);
        assert_eq!(resolve(&path, &who(), NOW + 2, &fetch), Some(new()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_missing_or_corrupt_cache_fetches_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        let calls = Cell::new(0);
        let fetch = || {
            calls.set(calls.get() + 1);
            Ok(new())
        };
        assert_eq!(resolve(&path, &who(), NOW, &fetch), Some(new()));
        assert_eq!(calls.get(), 1);

        for junk in ["", "{", "[1,2]", "{\"version\":1}", "\u{0}\u{0}"] {
            std::fs::write(&path, junk).unwrap();
            assert_eq!(resolve(&path, &who(), NOW, &fetch), Some(new()), "{junk:?}");
        }
        assert_eq!(calls.get(), 6);
        // And what it wrote over the junk is a cache again.
        assert_eq!(resolve(&path, &who(), NOW + 5, &fetch), Some(new()));
        assert_eq!(calls.get(), 6);
    }

    #[test]
    fn a_cache_of_another_key_gateway_or_version_is_no_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        let calls = Cell::new(0);
        let fetch = || {
            calls.set(calls.get() + 1);
            Ok(new())
        };
        put_cache(&path, &old(), 1, false);
        let other_key = Identity {
            key: "000000000000".to_string(),
            ..who()
        };
        assert_eq!(resolve(&path, &other_key, NOW, &fetch), Some(new()));
        put_cache(&path, &old(), 1, false);
        let other_gateway = Identity {
            gateway: "https://kenari.id".to_string(),
            ..who()
        };
        assert_eq!(resolve(&path, &other_gateway, NOW, &fetch), Some(new()));
        let mut file = CacheFile::new(&who(), NOW - 1, false, old());
        file.version += 1;
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        assert_eq!(resolve(&path, &who(), NOW, &fetch), Some(new()));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn a_reading_from_the_future_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        put_cache(&path, &old(), -3600, false);
        let calls = Cell::new(0);
        let got = resolve(&path, &who(), NOW, &|| {
            calls.set(calls.get() + 1);
            Ok(new())
        });
        // Served as stale (and marked), not as fresh for an hour.
        assert_eq!((got, calls.get()), (Some(old()), 0));
        assert!(read_cache(&path, &who()).unwrap().refresh_due);
    }

    #[test]
    fn a_reading_from_the_future_does_not_defeat_the_throttle_while_the_gateway_is_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        put_cache(&path, &old(), -3600, false);
        let calls = Cell::new(0);
        let fetch = down(&calls);
        // The first call marks it, the second is the refresh that fails, and the two after it
        // are inside the minute that failure started: one fetch, and the reading shown throughout.
        for at in [NOW, NOW + 1, NOW + 2, NOW + 3] {
            assert_eq!(resolve(&path, &who(), at, &fetch), Some(old()), "at {at}");
        }
        assert_eq!(calls.get(), 1);
    }

    /// A fetch that fails and counts its calls.
    fn down(calls: &Cell<u32>) -> impl Fn() -> Result<Snapshot> + '_ {
        move || {
            calls.set(calls.get() + 1);
            Err(Error::msg("cannot reach the gateway"))
        }
    }

    const DAY: i64 = 24 * 60 * 60;

    #[test]
    fn a_failed_refresh_shows_the_stale_reading_and_waits_a_minute_to_try_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        let calls = Cell::new(0);
        let fetch = down(&calls);
        // Two minutes old and already marked: this call is the refresh, and it fails.
        put_cache(&path, &old(), 120, true);
        assert_eq!(resolve(&path, &who(), NOW, &fetch), Some(old()));
        assert_eq!(calls.get(), 1);
        // The calls right after it show the same reading and do not wait again.
        for later in [NOW + 1, NOW + 30, NOW + 59] {
            assert_eq!(resolve(&path, &who(), later, &fetch), Some(old()));
        }
        assert_eq!(calls.get(), 1);
        // A minute on it is stale again: shown once, then the next call tries.
        assert_eq!(resolve(&path, &who(), NOW + 60, &fetch), Some(old()));
        assert_eq!(calls.get(), 1);
        assert_eq!(resolve(&path, &who(), NOW + 61, &fetch), Some(old()));
        assert_eq!(calls.get(), 2);
        assert_eq!(resolve(&path, &who(), NOW + 62, &fetch), Some(old()));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_failed_fetch_with_no_reading_under_a_day_is_an_empty_line_and_is_not_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        let calls = Cell::new(0);
        let fetch = down(&calls);
        // Nothing cached.
        assert_eq!(resolve(&path, &who(), NOW, &fetch), None);
        assert_eq!(resolve(&path, &who(), NOW + 1, &fetch), None);
        assert_eq!(calls.get(), 1);
        assert_eq!(resolve(&path, &who(), NOW + 60, &fetch), None);
        assert_eq!(calls.get(), 2);

        // A reading a day old is no reading, in the stale path and in the refresh.
        for due in [false, true] {
            std::fs::remove_file(&path).unwrap();
            calls.set(0);
            put_cache(&path, &old(), DAY, due);
            assert_eq!(resolve(&path, &who(), NOW, &fetch), None, "due={due}");
            assert_eq!(resolve(&path, &who(), NOW + 1, &fetch), None, "due={due}");
            assert_eq!(calls.get(), 1, "due={due}");
        }
    }

    #[test]
    fn a_reading_just_under_a_day_old_is_still_shown_when_the_gateway_is_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        let calls = Cell::new(0);
        put_cache(&path, &old(), DAY - 1, true);
        assert_eq!(resolve(&path, &who(), NOW, &down(&calls)), Some(old()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_launch_reads_the_cache_and_never_fetches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status-line.json");
        // No cache.
        assert_eq!(peek(&path, &who(), NOW), None);
        assert!(!path.exists(), "peeking writes nothing");
        // Fresh, stale and marked for refresh, all shown as they are.
        for (age, due) in [(5, false), (300, false), (300, true), (DAY - 1, true)] {
            put_cache(&path, &old(), age, due);
            assert_eq!(peek(&path, &who(), NOW), Some(old()), "age={age}");
        }
        // A day old, another key, and an attempt that found nothing: nothing.
        put_cache(&path, &old(), DAY, false);
        assert_eq!(peek(&path, &who(), NOW), None);
        put_cache(&path, &old(), 5, false);
        let other = Identity {
            key: "000000000000".to_string(),
            ..who()
        };
        assert_eq!(peek(&path, &other, NOW), None);
        std::fs::remove_file(&path).unwrap();
        resolve(&path, &who(), NOW, &down(&Cell::new(0)));
        assert_eq!(peek(&path, &who(), NOW), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_cache_is_private_and_leaves_no_temporary_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache").join("status-line.json");
        put_cache(&path, &old(), 0, false);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["status-line.json"]);
        // The key is only ever there as its fingerprint, and the cache never holds a secret.
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("aabbccddeeff") && !text.contains("kn-"),
            "{text}"
        );
    }

    // ----- the warning -----

    fn warn_in(lang: Lang, s: &Snapshot) -> Option<String> {
        with_lang(lang, || warning(s))
    }

    #[test]
    fn the_warning_names_the_window_and_the_reset_in_jakarta_time() {
        let s = snapshot(Some(0.81), Some(0.4), None, false);
        assert_eq!(
            warn_in(Lang::Id, &s).as_deref(),
            Some("Peringatan: kuota mingguan 81% terpakai, berputar 14 Okt 09:00 WIB.")
        );
        assert_eq!(
            warn_in(Lang::En, &s).as_deref(),
            Some("Warning: weekly quota 81% used, resets 14 Oct 09:00 WIB.")
        );
    }

    #[test]
    fn the_warning_starts_at_the_accounts_threshold() {
        // Below, at and above the default 80 (the gateway sent no alert_pct).
        for (frac, warns) in [(0.7999, false), (0.80, true), (0.8001, true)] {
            let s = snapshot(Some(frac), None, None, false);
            assert_eq!(warning(&s).is_some(), warns, "{frac} with the default");
        }
        // A threshold the account chose: 90 and 50.
        for (frac, alert, warns) in [
            (0.89, 90, false),
            (0.90, 90, true),
            (0.49, 50, false),
            (0.50, 50, true),
            (0.85, 90, false),
        ] {
            let s = snapshot(Some(frac), None, Some(alert), false);
            assert_eq!(warning(&s).is_some(), warns, "{frac} with {alert}");
        }
    }

    #[test]
    fn the_warning_is_for_the_window_used_the_most_and_only_when_there_is_one() {
        let s = snapshot(Some(0.82), Some(0.95), None, false);
        let text = warn_in(Lang::En, &s).unwrap();
        assert!(
            text.starts_with("Warning: monthly quota 95% used"),
            "{text}"
        );
        // No plan, a coupon only, and a plan under the threshold: nothing to say.
        assert_eq!(warning(&snapshot(None, None, None, true)), None);
        assert_eq!(warning(&snapshot(Some(0.1), Some(0.2), None, false)), None);
    }

    #[test]
    fn a_reset_time_that_cannot_be_read_is_left_out_not_guessed() {
        let mut s = snapshot(Some(0.9), None, None, false);
        s.quota
            .plan
            .as_mut()
            .unwrap()
            .windows
            .week
            .as_mut()
            .unwrap()
            .resets_at = "soon".to_string();
        assert_eq!(
            warn_in(Lang::En, &s).as_deref(),
            Some("Warning: weekly quota 90% used.")
        );
    }

    #[test]
    fn every_month_has_a_name_in_both_languages() {
        for (lang, march, december) in [(Lang::En, "Mar", "Dec"), (Lang::Id, "Mar", "Des")] {
            for month in 1..=12 {
                let w = window(0.9, &format!("2026-{month:02}-15T00:00:00Z"));
                let text = with_lang(lang, || reset_text(&w)).unwrap();
                assert!(text.starts_with("15 "), "{text}");
                match month {
                    3 => assert!(text.contains(march), "{text}"),
                    12 => assert!(text.contains(december), "{text}"),
                    _ => {}
                }
            }
        }
        // 17:00 UTC is midnight in Jakarta: the next day.
        let w = window(0.9, "2026-10-31T17:00:00Z");
        assert_eq!(
            with_lang(Lang::En, || reset_text(&w)).as_deref(),
            Some("1 Nov 00:00 WIB")
        );
    }
}
