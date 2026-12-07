//! One-line session cost summary printed to stderr after a launched harness exits.
//!
//! Queries `GET /v1/usage?start=<unix>&end=<unix>&api_key_id=<id>` with the login key when
//! kenari knows the `api_key_id` the session ran on. Usage settles a moment after the last
//! response, so this waits briefly, queries once, and retries once when `total.requests == 0`,
//! bounded by a hard 5 s total cap. Every error, non-200, timeout or zero-request answer is
//! silent, and the harness's exit code is never changed.

use std::time::{Duration, Instant};

use kenari_core::credentials::ApiKey;
use kenari_core::endpoint::Gateway;
use kenari_core::gateway::{Client, UsageTotal};

use crate::ctx::{now, stderr_is_tty, Ctx};
use crate::fmt;
use crate::i18n::{lang, t, tn, Lang};

/// Setting this to `1` turns off the post-session cost summary.
pub const NO_SESSION_COST_ENV: &str = "KENARI_NO_SESSION_COST";

const WINDOW_PAD_SECS: i64 = 60;
const CONNECT_CAP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    pub initial_wait: Duration,
    pub retry_wait: Duration,
    pub hard_cap: Duration,
}

impl Timing {
    pub const DEFAULT: Timing = Timing {
        initial_wait: Duration::from_millis(1_500),
        retry_wait: Duration::from_millis(2_000),
        hard_cap: Duration::from_secs(5),
    };
}

/// Print the session cost line to stderr when all preconditions hold:
/// - the session ran on a key whose server `api_key_id` is known,
/// - the user is logged in (login key available to query `/v1/usage`),
/// - `-q`/`--quiet` is not set,
/// - stderr is a terminal,
/// - `KENARI_NO_SESSION_COST=1` is not set.
pub fn maybe_print(
    ctx: &Ctx,
    login_key: Option<&ApiKey>,
    api_key_id: Option<&str>,
    launched_at: i64,
) {
    let opted_out = ctx.var(NO_SESSION_COST_ENV).as_deref() == Some("1");
    let Some(line) = fetch_line(
        &ctx.gateway,
        login_key,
        api_key_id,
        launched_at,
        !ctx.out.quiet,
        stderr_is_tty(),
        opted_out,
        Timing::DEFAULT,
        now,
    ) else {
        return;
    };
    ctx.out.note(&line);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_line(
    gateway: &Gateway,
    login_key: Option<&ApiKey>,
    api_key_id: Option<&str>,
    launched_at: i64,
    not_quiet: bool,
    stderr_tty: bool,
    opted_out: bool,
    timing: Timing,
    clock: fn() -> i64,
) -> Option<String> {
    if !not_quiet || !stderr_tty || opted_out {
        return None;
    }
    let login_key = login_key?;
    let api_key_id = api_key_id.filter(|id| !id.is_empty());
    let total = fetch_with_retry(gateway, login_key, api_key_id, launched_at, timing, clock)?;
    Some(format_line(&total))
}

/// Query `/v1/usage` after `timing.initial_wait`, retrying once after `timing.retry_wait`
/// when `total.requests == 0`, strictly capped by `timing.hard_cap`. Without a key id, the
/// gateway is asked which key the login key is (`GET /v1/account/keys`), within the same cap.
pub(crate) fn fetch_with_retry(
    gateway: &Gateway,
    login_key: &ApiKey,
    api_key_id: Option<&str>,
    launched_at: i64,
    timing: Timing,
    clock: fn() -> i64,
) -> Option<UsageTotal> {
    let deadline = Instant::now() + timing.hard_cap;
    let start = launched_at.saturating_sub(WINDOW_PAD_SECS);
    let looked_up;
    let api_key_id = match api_key_id {
        Some(id) => id,
        None => {
            looked_up = caller_id(gateway, login_key, deadline)?;
            looked_up.as_str()
        }
    };

    sleep_capped(timing.initial_wait, deadline)?;
    let first = query_once(gateway, login_key, start, clock(), api_key_id, deadline)?;
    if first.requests > 0 {
        return Some(first);
    }

    sleep_capped(timing.retry_wait, deadline)?;
    let second = query_once(gateway, login_key, start, clock(), api_key_id, deadline)?;
    (second.requests > 0).then_some(second)
}

fn remaining(deadline: Instant) -> Option<Duration> {
    let rem = deadline.saturating_duration_since(Instant::now());
    (!rem.is_zero()).then_some(rem)
}

fn sleep_capped(wait: Duration, deadline: Instant) -> Option<()> {
    let rem = remaining(deadline)?;
    let actual = wait.min(rem);
    if !actual.is_zero() {
        std::thread::sleep(actual);
    }
    remaining(deadline).map(|_| ())
}

fn caller_id(gateway: &Gateway, login_key: &ApiKey, deadline: Instant) -> Option<String> {
    let rem = remaining(deadline)?;
    let client = Client::with_timeouts(
        gateway.clone(),
        Some(login_key.clone()),
        rem.min(CONNECT_CAP),
        rem,
    );
    kenari_core::childkeys::caller_id(&client)
}

fn query_once(
    gateway: &Gateway,
    login_key: &ApiKey,
    start: i64,
    now_secs: i64,
    api_key_id: &str,
    deadline: Instant,
) -> Option<UsageTotal> {
    let rem = remaining(deadline)?;
    let end = now_secs.saturating_add(WINDOW_PAD_SECS);
    let client = Client::with_timeouts(
        gateway.clone(),
        Some(login_key.clone()),
        rem.min(CONNECT_CAP),
        rem,
    );
    let total = client.usage(start, end, api_key_id).ok()?;
    // An answer that lands after the cap is dropped, so the line is never late.
    remaining(deadline).map(|_| total)
}

/// Micro-rupiah divided by 1,000,000, rounded half away from zero to whole rupiah.
pub fn round_micro_idr_to_rp(micro: i64) -> i64 {
    let m = i128::from(micro);
    let rounded = if m >= 0 {
        (m + 500_000) / 1_000_000
    } else {
        -(((-m) + 500_000) / 1_000_000)
    };
    rounded as i64
}

/// Compact token count for the current locale (`210k` / `1.5k` / `1.2M` in English,
/// `210 rb` / `1,5 rb` / `1,2 jt` in Indonesian).
pub fn format_tokens(tokens: u64) -> String {
    let dec = match lang() {
        Lang::En => '.',
        Lang::Id => ',',
    };
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 999_500 {
        if tokens < 10_000 {
            let tenths = (tokens + 50) / 100;
            let whole = tenths / 10;
            let frac = tenths % 10;
            let num = if frac == 0 {
                whole.to_string()
            } else {
                format!("{whole}{dec}{frac}")
            };
            return t!("run.session_cost.thousands", n = num);
        }
        let thousands = (tokens + 500) / 1_000;
        return t!("run.session_cost.thousands", n = thousands);
    }
    if tokens < 10_000_000 {
        let tenths = (tokens + 50_000) / 100_000;
        let whole = tenths / 10;
        let frac = tenths % 10;
        let num = if frac == 0 {
            whole.to_string()
        } else {
            format!("{whole}{dec}{frac}")
        };
        return t!("run.session_cost.millions", n = num);
    }
    let millions = tokens.saturating_add(500_000) / 1_000_000;
    t!("run.session_cost.millions", n = millions)
}

/// Format one session cost line in the active language.
pub fn format_line(total: &UsageTotal) -> String {
    let cost = fmt::rp_spaced(round_micro_idr_to_rp(total.cost_micro_idr));
    let total_tokens = total.prompt_tokens.saturating_add(total.completion_tokens);
    let token_plural = if total_tokens == 1 { 1 } else { 2 };
    let tokens = tn!(
        "run.session_cost.tokens",
        token_plural,
        count = format_tokens(total_tokens)
    );
    let requests = usize::try_from(total.requests).unwrap_or(usize::MAX);
    tn!(
        "run.session_cost.line",
        requests,
        cost = cost,
        tokens = tokens
    )
}

#[cfg(test)]
mod tests {
    use kenari_fakegw::{FakeGateway, Options, Script};
    use serde_json::json;

    use super::*;
    use crate::i18n::{with_lang, Lang};

    const LOGIN_KEY: &str = "kn-testkey1234abcdWXYZ";

    fn fake_gw() -> kenari_fakegw::Handle {
        FakeGateway::start(Options {
            models_fixture: json!({"object": "list", "data": []}),
            script: Script::Text("ok".into()),
        })
    }

    fn fast_timing() -> Timing {
        Timing {
            initial_wait: Duration::from_millis(15),
            retry_wait: Duration::from_millis(20),
            hard_cap: Duration::from_millis(500),
        }
    }

    fn fixed_now() -> i64 {
        1_700_000_120
    }

    #[test]
    fn formats_session_cost_in_english_and_indonesian() {
        let total = UsageTotal {
            requests: 14,
            prompt_tokens: 150_000,
            completion_tokens: 60_000,
            cost_micro_idr: 3_420_000_000,
        };
        assert_eq!(
            with_lang(Lang::En, || format_line(&total)),
            "kenari: this session Rp 3,420 \u{b7} 210k tokens \u{b7} 14 requests"
        );
        assert_eq!(
            with_lang(Lang::Id, || format_line(&total)),
            "kenari: sesi ini Rp 3.420 \u{b7} 210 rb token \u{b7} 14 permintaan"
        );
    }

    #[test]
    fn formats_singular_free_byok_and_rounding() {
        let free = UsageTotal {
            requests: 1,
            prompt_tokens: 800,
            completion_tokens: 700,
            cost_micro_idr: 0,
        };
        assert_eq!(
            with_lang(Lang::En, || format_line(&free)),
            "kenari: this session Rp 0 \u{b7} 1.5k tokens \u{b7} 1 request"
        );
        assert_eq!(
            with_lang(Lang::Id, || format_line(&free)),
            "kenari: sesi ini Rp 0 \u{b7} 1,5 rb token \u{b7} 1 permintaan"
        );

        let one_token = UsageTotal {
            requests: 1,
            prompt_tokens: 1,
            completion_tokens: 0,
            cost_micro_idr: 500_000,
        };
        assert_eq!(
            with_lang(Lang::En, || format_line(&one_token)),
            "kenari: this session Rp 1 \u{b7} 1 token \u{b7} 1 request"
        );

        let millions = UsageTotal {
            requests: 5,
            prompt_tokens: 1_200_000,
            completion_tokens: 0,
            cost_micro_idr: 1_499_999,
        };
        assert_eq!(
            with_lang(Lang::En, || format_line(&millions)),
            "kenari: this session Rp 1 \u{b7} 1.2M tokens \u{b7} 5 requests"
        );
        assert_eq!(
            with_lang(Lang::Id, || format_line(&millions)),
            "kenari: sesi ini Rp 1 \u{b7} 1,2 jt token \u{b7} 5 permintaan"
        );
    }

    #[test]
    fn retries_once_when_first_usage_answer_has_zero_requests() {
        let gw = fake_gw();
        gw.set_usage_sequence(vec![
            (
                200,
                json!({"total": {"requests": 0, "prompt_tokens": 0, "completion_tokens": 0, "cost_micro_idr": 0}}),
            ),
            (
                200,
                json!({"total": {"requests": 14, "prompt_tokens": 150_000, "completion_tokens": 60_000, "cost_micro_idr": 3_420_000_000_i64}}),
            ),
        ]);
        let gateway = Gateway::parse(&gw.url(), true).unwrap();
        let key = ApiKey::parse(LOGIN_KEY).unwrap();
        let line = fetch_line(
            &gateway,
            Some(&key),
            Some("key_00000001"),
            1_700_000_100,
            true,
            true,
            false,
            fast_timing(),
            fixed_now,
        );
        assert_eq!(
            line.as_deref(),
            Some("kenari: this session Rp 3,420 \u{b7} 210k tokens \u{b7} 14 requests")
        );
        let queries = gw.usage_queries();
        assert_eq!(queries.len(), 2);
        assert_eq!(
            queries[0],
            "start=1700000040&end=1700000180&api_key_id=key_00000001"
        );
    }

    #[test]
    fn silent_on_zero_after_retry_non_200_timeout_and_preconditions() {
        let gw = fake_gw();
        let gateway = Gateway::parse(&gw.url(), true).unwrap();
        let key = ApiKey::parse(LOGIN_KEY).unwrap();

        // Still 0 requests after retry -> silent, queried twice.
        assert_eq!(
            fetch_line(
                &gateway,
                Some(&key),
                Some("key_1"),
                1_700_000_100,
                true,
                true,
                false,
                fast_timing(),
                fixed_now,
            ),
            None
        );
        assert_eq!(gw.usage_queries().len(), 2);

        // Non-200 -> silent without retrying.
        gw.set_usage_sequence(vec![(500, json!({"error": {"message": "boom"}}))]);
        let before = gw.usage_queries().len();
        assert_eq!(
            fetch_line(
                &gateway,
                Some(&key),
                Some("key_1"),
                1_700_000_100,
                true,
                true,
                false,
                fast_timing(),
                fixed_now,
            ),
            None
        );
        assert_eq!(gw.usage_queries().len(), before + 1);

        // Preconditions that suppress querying altogether (0 additional HTTP calls):
        // logged out, quiet, non-tty stderr, KENARI_NO_SESSION_COST=1.
        gw.set_usage(json!({
            "total": {
                "requests": 2,
                "prompt_tokens": 100,
                "completion_tokens": 50,
                "cost_micro_idr": 1_000_000,
            }
        }));
        let before = gw.usage_queries().len();
        for (login, kid, not_quiet, tty, opted_out) in [
            (None, Some("key_1"), true, true, false),
            (Some(&key), Some("key_1"), false, true, false),
            (Some(&key), Some("key_1"), true, false, false),
            (Some(&key), Some("key_1"), true, true, true),
        ] {
            assert_eq!(
                fetch_line(
                    &gateway,
                    login,
                    kid,
                    1_700_000_100,
                    not_quiet,
                    tty,
                    opted_out,
                    fast_timing(),
                    fixed_now,
                ),
                None
            );
        }
        assert_eq!(
            gw.usage_queries().len(),
            before,
            "suppressed calls must never contact the gateway"
        );

        // No key id known (a launch on the login key): the gateway names the login key's id
        // and the usage query filters by it.
        for kid in [None, Some("")] {
            assert!(fetch_line(
                &gateway,
                Some(&key),
                kid,
                1_700_000_100,
                true,
                true,
                false,
                fast_timing(),
                fixed_now,
            )
            .is_some());
            let last = gw.usage_queries().pop().unwrap();
            let id = kenari_fakegw::caller_key_id(key.expose());
            assert!(last.ends_with(&format!("&api_key_id={id}")), "{last}");
        }

        // Timeout beyond hard cap -> silent and bounded.
        gw.delay_usage(600);
        let started = Instant::now();
        let capped = Timing {
            initial_wait: Duration::from_millis(10),
            retry_wait: Duration::from_millis(10),
            hard_cap: Duration::from_millis(150),
        };
        assert_eq!(
            fetch_line(
                &gateway,
                Some(&key),
                Some("key_1"),
                1_700_000_100,
                true,
                true,
                false,
                capped,
                fixed_now,
            ),
            None
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "elapsed {:?}",
            started.elapsed()
        );
    }
}
