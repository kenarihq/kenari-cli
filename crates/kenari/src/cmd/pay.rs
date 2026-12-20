//! `kenari topup` (QRIS, the crypto deposit address and the crypto invoice), `kenari plan`,
//! `kenari pack` and `kenari payment`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::time::Duration;

use kenari_core::gateway::{
    micro_idr_to_rp, uuid_v4, Client, Deposit, DepositFamily, DepositNetwork, DepositPanel,
    Invoice, Pack, PackExpected, PackReceipt, PayError, Payment, PaymentStatus, PlanOffer,
};
use kenari_core::{Error, Result};
use qrcode::{Color, QrCode};
use time::{OffsetDateTime, UtcOffset};

use crate::cli::{
    PackArgs, PackCommand, PaymentArgs, PlanArgs, PlanBuyArgs, PlanCommand, TopupArgs,
};
use crate::ctx::{say, sayerr, stdin_is_tty, stdout_is_tty, Ctx};
use crate::fmt;
use crate::i18n::t;
use crate::prompt::{Prompt, Stdio};

/// Minimum top-up amount in whole Rupiah.
pub const MIN_TOPUP_IDR: i64 = 1_000;
/// Maximum top-up amount in whole Rupiah.
pub const MAX_TOPUP_IDR: i64 = 9_900_000;
/// Maximum crypto invoice amount in whole Rupiah (the server enforces its own minimum).
pub const MAX_CRYPTO_TOPUP_IDR: i64 = 100_000_000;
/// How many past deposits `kenari topup --crypto` lists.
pub const RECENT_DEPOSITS: usize = 5;
/// Quiet zone around the QR code, in modules.
pub const QR_QUIET_ZONE: usize = 4;

const POLL_INTERVAL: Duration = Duration::from_secs(3);
const SLEEP_SLICE: Duration = Duration::from_millis(100);
const MAX_RETRY_AFTER_SECS: u64 = 60;
const EXIT_NO_TERMINAL: i32 = 2;

static WAIT_CANCEL: AtomicBool = AtomicBool::new(false);
static WAIT_HANDLER: Once = Once::new();

fn install_wait_interrupt_handler() {
    WAIT_HANDLER.call_once(|| {
        let _ = ctrlc::set_handler(|| {
            WAIT_CANCEL.store(true, Ordering::SeqCst);
            kenari_core::login::cancel_login();
        });
    });
}

/// Pure guard for saldo spending: both stdin and stdout must be a terminal.
/// There is deliberately no `--yes` flag or environment override.
pub fn may_ask_saldo(stdin_is_terminal: bool, stdout_is_terminal: bool) -> bool {
    stdin_is_terminal && stdout_is_terminal
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountError {
    Invalid,
    BelowMinimum,
    AboveMaximum,
}

/// Parse a whole-Rupiah top-up amount with optional `.` or `,` thousands separators,
/// checked locally against [`MIN_TOPUP_IDR`]..=`max` ([`MAX_TOPUP_IDR`] for QRIS,
/// [`MAX_CRYPTO_TOPUP_IDR`] for a crypto invoice).
pub fn parse_amount_idr(raw: &str, max: i64) -> std::result::Result<i64, AmountError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(AmountError::Invalid);
    }
    let has_dot = s.contains('.');
    let has_comma = s.contains(',');
    if has_dot && has_comma {
        return Err(AmountError::Invalid);
    }
    let digits = if has_dot || has_comma {
        let sep = if has_dot { '.' } else { ',' };
        let parts: Vec<&str> = s.split(sep).collect();
        let Some((first, rest)) = parts.split_first() else {
            return Err(AmountError::Invalid);
        };
        if first.is_empty()
            || first.len() > 3
            || !first.bytes().all(|b| b.is_ascii_digit())
            || rest.is_empty()
            || !rest
                .iter()
                .all(|part| part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(AmountError::Invalid);
        }
        parts.concat()
    } else {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AmountError::Invalid);
        }
        s.to_string()
    };

    let amount = match digits.parse::<i64>() {
        Ok(v) => v,
        Err(_) => return Err(AmountError::AboveMaximum),
    };
    if amount < MIN_TOPUP_IDR {
        return Err(AmountError::BelowMinimum);
    }
    if amount > max {
        return Err(AmountError::AboveMaximum);
    }
    Ok(amount)
}

/// Render `payload` as a QR code using Unicode half blocks (`▀`, `▄`, `█`, ` `), drawing
/// dark modules on the terminal's background with a quiet zone of [`QR_QUIET_ZONE`] modules.
pub fn render_qr_half_blocks(payload: &str) -> Option<String> {
    let code = QrCode::new(payload.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let total = width + 2 * QR_QUIET_ZONE;

    let is_dark = |row: usize, col: usize| -> bool {
        if row < QR_QUIET_ZONE
            || row >= QR_QUIET_ZONE + width
            || col < QR_QUIET_ZONE
            || col >= QR_QUIET_ZONE + width
        {
            return false;
        }
        colors[(row - QR_QUIET_ZONE) * width + (col - QR_QUIET_ZONE)] == Color::Dark
    };

    let rows = total.div_ceil(2);
    let mut out = String::with_capacity(rows * (total * 3 + 1));
    for r in (0..total).step_by(2) {
        if r > 0 {
            out.push('\n');
        }
        for c in 0..total {
            let top = is_dark(r, c);
            let bottom = r + 1 < total && is_dark(r + 1, c);
            let ch = match (top, bottom) {
                (false, false) => ' ',
                (true, false) => '\u{2580}',
                (false, true) => '\u{2584}',
                (true, true) => '\u{2588}',
            };
            out.push(ch);
        }
    }
    Some(out)
}

/// Format unix seconds in the caller's local offset (or UTC when unavailable).
pub fn format_local_time(unix: i64, offset: Option<UtcOffset>) -> String {
    let Ok(parsed) = OffsetDateTime::from_unix_timestamp(unix) else {
        return unix.to_string();
    };
    let off = offset.unwrap_or(UtcOffset::UTC);
    let local = parsed.to_offset(off);
    let tz = if off == UtcOffset::UTC {
        "UTC".to_string()
    } else {
        let (h, m, _) = off.as_hms();
        let sign = if off.is_negative() { '-' } else { '+' };
        format!("{sign}{:02}:{:02}", h.unsigned_abs(), m.unsigned_abs())
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} {tz}",
        local.year(),
        u8::from(local.month()),
        local.day(),
        local.hour(),
        local.minute(),
    )
}

/// Map a [`PayError`] to a catalog-worded CLI [`Error`]. Never includes the server's message.
pub fn pay_error_message(error: &PayError, gateway: &str) -> Error {
    match error {
        PayError::NoKey => Error::LoginRequired,
        PayError::Unauthorized => Error::Unauthorized { status: 401 },
        PayError::Unreachable(cause) => {
            Error::msg(t!("pay.err.unreachable", gateway = gateway, cause = cause))
        }
        PayError::BadReply(detail) => Error::msg(t!("pay.err.bad_reply", detail = detail)),
        PayError::Api {
            status,
            code,
            retry_after_secs,
            ..
        } => {
            let text = match code.as_deref() {
                Some("invalid_amount") => t!("pay.err.invalid_amount"),
                Some("insufficient_balance") => t!("pay.err.insufficient_saldo"),
                Some("balance_needs_login_key") => t!("pay.err.saldo_needs_login_key"),
                Some("role_required") => t!("pay.err.role_required"),
                Some("key_not_allowed") => t!("pay.err.key_not_allowed"),
                Some("not_found") => t!("pay.err.not_found"),
                Some("not_on_sale") => t!("pay.err.not_on_sale"),
                Some("below_minimum") => t!("pay.err.below_minimum"),
                Some("terms_changed") => t!("pay.err.terms_changed"),
                Some("sold_out") => t!("pay.err.sold_out"),
                Some("pack_limit_reached") => t!("pay.err.pack_limit_reached"),
                Some("seat_mode") => t!("pay.err.seat_mode"),
                Some("downgrade_refused") => t!("pay.err.downgrade_refused"),
                Some("account_inactive") => t!("pay.err.account_inactive"),
                Some("duplicate") => t!("pay.err.duplicate"),
                Some("invalid_request") => t!("pay.err.invalid_request"),
                Some("rate_limited") => rate_limited_text(*retry_after_secs),
                Some("unavailable") => t!("pay.err.unavailable"),
                _ if *status == 429 => rate_limited_text(*retry_after_secs),
                _ if *status == 503 => t!("pay.err.unavailable"),
                _ => t!("pay.err.http", status = status),
            };
            Error::msg(text)
        }
    }
}

fn rate_limited_text(retry_after_secs: Option<u64>) -> String {
    match retry_after_secs {
        Some(secs) => t!("pay.err.rate_limited_after", secs = secs),
        None => t!("pay.err.rate_limited"),
    }
}

fn status_word(status: PaymentStatus) -> String {
    match status {
        PaymentStatus::Pending => t!("pay.status.pending"),
        PaymentStatus::Paid => t!("pay.status.paid"),
        PaymentStatus::Expired => t!("pay.status.expired"),
        PaymentStatus::Failed => t!("pay.status.failed"),
        PaymentStatus::Unknown => t!("pay.status.unknown"),
    }
}

fn login_client(ctx: &Ctx) -> Result<Client> {
    let (key, _) = ctx.key()?.ok_or(Error::LoginRequired)?;
    Ok(ctx.client(Some(key)))
}

/// Show what is being bought, the price, the current balance and the balance after,
/// then require the person to type `yes`. Anything else cancels.
pub fn confirm_saldo(
    prompt: &mut dyn Prompt,
    item: &str,
    price_idr: i64,
    current_balance_rp: i64,
) -> bool {
    let after_rp = current_balance_rp - price_idr;
    prompt.say(&t!("pay.saldo.item", item = item));
    prompt.say(&t!("pay.saldo.price", price = fmt::rp_locale(price_idr)));
    prompt.say(&t!(
        "pay.saldo.current_balance",
        balance = fmt::rp_locale(current_balance_rp)
    ));
    prompt.say(&t!(
        "pay.saldo.balance_after",
        balance = fmt::rp_locale(after_rp)
    ));
    match prompt.ask(&format!("{} ", t!("pay.saldo.confirm_prompt"))) {
        Ok(answer) => answer == "yes",
        Err(_) => false,
    }
}

/// An amount that failed [`parse_amount_idr`], worded.
fn amount_error(err: AmountError, raw: &str, max: i64) -> Error {
    match err {
        AmountError::Invalid => Error::msg(t!("pay.amount.invalid", raw = raw)),
        AmountError::BelowMinimum => Error::msg(t!(
            "pay.amount.below_minimum",
            min = fmt::rp_locale(MIN_TOPUP_IDR)
        )),
        AmountError::AboveMaximum => {
            Error::msg(t!("pay.amount.above_maximum", max = fmt::rp_locale(max)))
        }
    }
}

/// `kenari topup <amount> [--json]`, `kenari topup --crypto [--network <name>] [--json]` and
/// `kenari topup <amount> --crypto --other-coin [--json]`.
pub fn topup(ctx: &Ctx, args: &TopupArgs) -> Result<i32> {
    if args.crypto && !args.other_coin {
        // `cli::parse` refuses an amount here as a usage error; this is the same rule for a
        // caller that built the arguments some other way.
        if args.amount.is_some() {
            return Err(Error::msg(t!("pay.crypto.amount_needs_other_coin")));
        }
        return crypto_deposit(ctx, args);
    }
    let raw = args.amount.as_deref().unwrap_or_default();
    let max = if args.crypto {
        MAX_CRYPTO_TOPUP_IDR
    } else {
        MAX_TOPUP_IDR
    };
    let amount = parse_amount_idr(raw, max).map_err(|e| amount_error(e, raw, max))?;
    if args.crypto {
        return crypto_invoice(ctx, amount, args.json);
    }
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    // Read local offset before installing the Ctrl-C handler (which spawns a signal thread).
    let local_offset = UtcOffset::current_local_offset().ok();
    let invoice = client
        .topup(amount)
        .map_err(|e| pay_error_message(&e, &origin))?;
    if args.json {
        say!("{}", fmt::json(&invoice));
        return Ok(0);
    }
    print_invoice(&invoice, local_offset)?;
    wait_for_payment(ctx, &client, &invoice.id, false)
}

/// A crypto invoice error, worded: `below_minimum` shows the server's message (it names the
/// minimum) and `invalid_amount` names the crypto range. Every other code as
/// [`pay_error_message`].
pub fn crypto_invoice_error(error: &PayError, gateway: &str) -> Error {
    match error {
        PayError::Api {
            code: Some(code),
            detail,
            ..
        } if code == "below_minimum" => match detail {
            Some(detail) => Error::msg(t!("pay.err.crypto_below_minimum_detail", detail = detail)),
            None => Error::msg(t!("pay.err.crypto_below_minimum")),
        },
        PayError::Api {
            code: Some(code), ..
        } if code == "invalid_amount" => Error::msg(t!(
            "pay.err.crypto_invalid_amount",
            min = fmt::rp_locale(MIN_TOPUP_IDR),
            max = fmt::rp_locale(MAX_CRYPTO_TOPUP_IDR)
        )),
        other => pay_error_message(other, gateway),
    }
}

/// `kenari topup <amount> --crypto --other-coin`: an invoice paid on the `pay_url` page, then
/// the same wait as QRIS.
fn crypto_invoice(ctx: &Ctx, amount: i64, json: bool) -> Result<i32> {
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    // Read local offset before installing the Ctrl-C handler (which spawns a signal thread).
    let local_offset = UtcOffset::current_local_offset().ok();
    let invoice = client
        .topup_crypto(amount)
        .map_err(|e| crypto_invoice_error(&e, &origin))?;
    if json {
        say!("{}", fmt::json(&invoice));
        return Ok(0);
    }
    print_crypto_invoice(&invoice, local_offset);
    wait_for_payment(ctx, &client, &invoice.id, false)
}

fn print_crypto_invoice(invoice: &Invoice, local_offset: Option<UtcOffset>) {
    let idr = fmt::rp_locale(invoice.payable_idr());
    match &invoice.amount_usd {
        Some(usd) => say!("{}", t!("pay.crypto.invoice.amount", idr = idr, usd = usd)),
        None => say!("{}", t!("pay.invoice.amount", amount = idr)),
    }
    if let Some(expires_at) = invoice.expires_at {
        say!(
            "{}",
            t!(
                "pay.invoice.expires",
                expires = format_local_time(expires_at, local_offset)
            )
        );
    }
    say!("{}", t!("pay.invoice.pay_url", url = invoice.pay_url));
    say!("{}", t!("pay.crypto.invoice.open"));
}

/// The network `query` names, by `name` or `chain` case-insensitively, or the first one.
/// An unknown name is an error that lists the names on offer.
pub fn pick_network(networks: &[DepositNetwork], query: Option<&str>) -> Result<usize> {
    if networks.is_empty() {
        return Err(Error::msg(t!("pay.crypto.no_networks")));
    }
    let Some(query) = query else {
        return Ok(0);
    };
    let query = query.trim();
    networks
        .iter()
        .position(|n| n.name.eq_ignore_ascii_case(query) || n.chain.eq_ignore_ascii_case(query))
        .ok_or_else(|| {
            let names: Vec<&str> = networks.iter().map(|n| n.name.as_str()).collect();
            Error::msg(t!(
                "pay.crypto.unknown_network",
                name = query,
                names = names.join(", ")
            ))
        })
}

/// `kenari topup --crypto [--network <name>]`: the deposit address, allocated for the network's
/// family the first time. No waiting: a deposit is credited when the chain confirms it.
fn crypto_deposit(ctx: &Ctx, args: &TopupArgs) -> Result<i32> {
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    let local_offset = UtcOffset::current_local_offset().ok();
    let mut panel = client
        .crypto_deposit()
        .map_err(|e| pay_error_message(&e, &origin))?;
    let mut index = pick_network(&panel.networks, args.network.as_deref())?;
    if panel.networks[index].address.is_none() {
        let network = &panel.networks[index];
        let family = DepositFamily::parse(&network.family).ok_or_else(|| {
            Error::msg(t!(
                "pay.crypto.unknown_family",
                family = network.family,
                network = network.name
            ))
        })?;
        let chain = network.chain.clone();
        panel = client
            .crypto_deposit_allocate(family)
            .map_err(|e| pay_error_message(&e, &origin))?;
        index = panel
            .networks
            .iter()
            .position(|n| n.chain == chain)
            .ok_or_else(|| Error::msg(t!("pay.crypto.network_gone", network = chain)))?;
    }
    let network = &panel.networks[index];
    let Some(address) = network.address.as_deref().filter(|a| !a.is_empty()) else {
        return Err(Error::msg(t!(
            "pay.crypto.no_address",
            network = network.name
        )));
    };
    if args.json {
        say!("{}", fmt::json(&panel));
        return Ok(0);
    }
    print_deposit_panel(&panel, network, address, local_offset)?;
    Ok(0)
}

/// The token symbols joined with the language's "or": `USDC or USDT`.
fn token_list(network: &DepositNetwork) -> String {
    let symbols: Vec<&str> = network.tokens.iter().map(|t| t.symbol.as_str()).collect();
    crate::i18n::join_or(&symbols)
}

fn print_deposit_panel(
    panel: &DepositPanel,
    network: &DepositNetwork,
    address: &str,
    local_offset: Option<UtcOffset>,
) -> Result<()> {
    let qr =
        render_qr_half_blocks(address).ok_or_else(|| Error::msg(t!("pay.crypto.qr_encode")))?;
    say!("{}", t!("pay.crypto.heading", network = network.name));
    say!("{qr}");
    say!("{address}");
    if !network.tokens.is_empty() {
        say!(
            "{}",
            t!(
                "pay.crypto.send_only",
                tokens = token_list(network),
                network = network.name
            )
        );
        let minimums: Vec<String> = network
            .tokens
            .iter()
            .filter_map(|t| {
                let min = t.min_amount.as_ref()?;
                Some(format!("{min} {}", t.symbol))
            })
            .collect();
        if !minimums.is_empty() {
            say!("{}", t!("pay.crypto.minimum", list = minimums.join(", ")));
        }
    }
    if let Some(rate) = panel.rate_idr() {
        say!("{}", t!("pay.crypto.rate", rate = fmt::rp_locale(rate)));
    }
    if panel.acting_in_team {
        say!("{}", t!("pay.crypto.personal"));
    }
    let recent = recent_deposits(&panel.deposits);
    if recent.is_empty() {
        return Ok(());
    }
    say!();
    say!("{}", t!("pay.crypto.recent"));
    let mut rows = vec![vec![
        t!("pay.header.network"),
        t!("pay.header.token"),
        t!("pay.header.amount"),
        t!("pay.header.idr"),
        t!("pay.header.state"),
        t!("pay.header.time"),
    ]];
    for d in recent {
        let network_name = panel
            .networks
            .iter()
            .find(|n| n.chain.eq_ignore_ascii_case(&d.network))
            .map_or_else(|| d.network.clone(), |n| n.name.clone());
        rows.push(vec![
            network_name,
            d.token.clone(),
            d.amount
                .as_ref()
                .map_or_else(|| "-".to_string(), ToString::to_string),
            d.amount_idr.map_or_else(|| "-".to_string(), fmt::rp_locale),
            d.state.clone(),
            d.detected_at
                .map_or_else(|| "-".to_string(), |at| format_local_time(at, local_offset)),
        ]);
    }
    let right = [false, false, true, true, false, false];
    say!("{}", fmt::table(&rows, &right).trim_end());
    Ok(())
}

/// The newest [`RECENT_DEPOSITS`] deposits, newest first by `detected_at` (undated last,
/// otherwise in the server's order).
pub fn recent_deposits(deposits: &[Deposit]) -> Vec<&Deposit> {
    let mut sorted: Vec<&Deposit> = deposits.iter().collect();
    sorted.sort_by_key(|d| std::cmp::Reverse(d.detected_at));
    sorted.truncate(RECENT_DEPOSITS);
    sorted
}

/// `kenari plan [--json]` and `kenari plan buy <plan> [--from-balance] [--json]`.
pub fn plan(ctx: &Ctx, args: &PlanArgs) -> Result<i32> {
    match &args.command {
        None => list_plans(ctx, args.json),
        Some(PlanCommand::Buy(buy)) => buy_plan(ctx, buy),
    }
}

fn list_plans(ctx: &Ctx, json: bool) -> Result<i32> {
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    let response = client.plans().map_err(|e| pay_error_message(&e, &origin))?;
    if json {
        say!("{}", fmt::json(&response));
        return Ok(0);
    }
    if response.plans.is_empty() {
        say!("{}", t!("pay.plan.none"));
        return Ok(0);
    }
    let show_net = response.plans.iter().any(|p| p.net_idr != p.price_idr);
    let mut rows = Vec::with_capacity(response.plans.len() + 1);
    if show_net {
        rows.push(vec![
            t!("pay.header.id"),
            t!("pay.header.name"),
            t!("pay.header.price"),
            t!("pay.header.net"),
            t!("pay.header.current"),
        ]);
    } else {
        rows.push(vec![
            t!("pay.header.id"),
            t!("pay.header.name"),
            t!("pay.header.price"),
            t!("pay.header.current"),
        ]);
    }
    for p in &response.plans {
        let mark = if p.current {
            t!("pay.plan.current")
        } else {
            String::new()
        };
        if show_net {
            let net = if p.net_idr != p.price_idr {
                fmt::rp_locale(p.net_idr)
            } else {
                "-".to_string()
            };
            rows.push(vec![
                p.id.clone(),
                p.name.clone(),
                fmt::rp_locale(p.price_idr),
                net,
                mark,
            ]);
        } else {
            rows.push(vec![
                p.id.clone(),
                p.name.clone(),
                fmt::rp_locale(p.price_idr),
                mark,
            ]);
        }
    }
    let right: &[bool] = if show_net {
        &[false, false, true, true, false]
    } else {
        &[false, false, true, false]
    };
    say!("{}", fmt::table(&rows, right).trim_end());
    Ok(0)
}

fn find_plan<'a>(plans: &'a [PlanOffer], query: &str) -> Option<&'a PlanOffer> {
    plans
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(query))
        .or_else(|| plans.iter().find(|p| p.name.eq_ignore_ascii_case(query)))
}

fn buy_plan(ctx: &Ctx, args: &PlanBuyArgs) -> Result<i32> {
    if args.from_balance {
        if !may_ask_saldo(stdin_is_tty(), stdout_is_tty()) {
            sayerr!(
                "{} {}",
                ctx.out.error_label(),
                t!("pay.saldo.needs_terminal")
            );
            return Ok(EXIT_NO_TERMINAL);
        }
        let client = login_client(ctx)?;
        let origin = ctx.gateway.origin();
        let listed = client.plans().map_err(|e| pay_error_message(&e, &origin))?;
        let plan = find_plan(&listed.plans, &args.plan)
            .ok_or_else(|| Error::msg(t!("pay.plan.not_found", name = args.plan)))?;
        let balance = client.balance()?;
        let current_rp = micro_idr_to_rp(balance.available_micro_idr);
        let mut prompt = Stdio;
        if !confirm_saldo(&mut prompt, &plan.name, plan.saldo_price_idr(), current_rp) {
            ctx.out.note(&t!("pay.saldo.cancelled"));
            return Ok(1);
        }
        return finish_plan_saldo(ctx, &client, plan);
    }

    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    let local_offset = UtcOffset::current_local_offset().ok();
    let listed = client.plans().map_err(|e| pay_error_message(&e, &origin))?;
    let plan = find_plan(&listed.plans, &args.plan)
        .ok_or_else(|| Error::msg(t!("pay.plan.not_found", name = args.plan)))?;
    let invoice = client
        .buy_plan_qris(&plan.id)
        .map_err(|e| pay_error_message(&e, &origin))?;
    if args.json {
        say!("{}", fmt::json(&invoice));
        return Ok(0);
    }
    print_invoice(&invoice, local_offset)?;
    wait_for_payment(ctx, &client, &invoice.id, false)
}

/// Send a saldo plan purchase. After a network error or timeout, never retry the POST;
/// instead read `GET /v1/account/plans` and report whether the plan is now current.
fn finish_plan_saldo(ctx: &Ctx, client: &Client, plan: &PlanOffer) -> Result<i32> {
    let origin = ctx.gateway.origin();
    match client.buy_plan_saldo(&plan.id) {
        Ok(_receipt) => {
            let price = fmt::rp_locale(plan.saldo_price_idr());
            match client.balance() {
                Ok(balance) => {
                    let new_bal = fmt::rp_locale(micro_idr_to_rp(balance.available_micro_idr));
                    ctx.out.ok(&t!(
                        "pay.plan.bought_saldo",
                        plan = plan.name,
                        price = price,
                        balance = new_bal
                    ));
                }
                Err(_) => {
                    ctx.out.ok(&t!(
                        "pay.plan.bought_saldo_no_balance",
                        plan = plan.name,
                        price = price
                    ));
                }
            }
            Ok(0)
        }
        Err(PayError::Unreachable(cause)) => match client.plans() {
            Ok(updated) => {
                let is_current = updated.plans.iter().any(|p| p.id == plan.id && p.current);
                if is_current {
                    ctx.out.ok(&t!(
                        "pay.plan.saldo_timeout_active",
                        cause = cause,
                        plan = plan.name
                    ));
                    Ok(0)
                } else {
                    Err(Error::msg(t!(
                        "pay.plan.saldo_timeout_inactive",
                        cause = cause,
                        plan = plan.name
                    )))
                }
            }
            Err(_) => Err(Error::msg(t!(
                "pay.plan.saldo_timeout_unknown",
                cause = cause
            ))),
        },
        Err(other) => Err(pay_error_message(&other, &origin)),
    }
}

/// `kenari pack [--json]` and `kenari pack buy <pack> [--count <1-5>]`.
pub fn pack(ctx: &Ctx, args: &PackArgs) -> Result<i32> {
    match &args.command {
        None => list_packs(ctx, args.json),
        Some(PackCommand::Buy(buy)) => buy_pack(ctx, &buy.pack, buy.count),
    }
}

fn list_packs(ctx: &Ctx, json: bool) -> Result<i32> {
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    let response = client.packs().map_err(|e| pay_error_message(&e, &origin))?;
    if json {
        say!("{}", fmt::json(&response));
        return Ok(0);
    }
    if response.packs.is_empty() {
        say!("{}", t!("pay.pack.none"));
        return Ok(0);
    }
    let mut rows = vec![vec![
        t!("pay.header.id"),
        t!("pay.header.name"),
        t!("pay.header.models"),
        t!("pay.header.tokens"),
        t!("pay.header.duration"),
        t!("pay.header.price"),
    ]];
    for p in &response.packs {
        let models = if p.models.is_empty() {
            "-".to_string()
        } else {
            p.models
                .iter()
                .map(|m| m.model.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let tokens = fmt::compact_count(p.tokens);
        let duration = p.duration_secs.map_or_else(|| "-".to_string(), fmt::age);
        rows.push(vec![
            p.id.clone(),
            p.name.clone(),
            models,
            tokens,
            duration,
            fmt::rp_locale(p.price_idr),
        ]);
    }
    let right = [false, false, false, true, true, true];
    say!("{}", fmt::table(&rows, &right).trim_end());
    Ok(0)
}

fn find_pack<'a>(packs: &'a [Pack], query: &str) -> Option<&'a Pack> {
    packs
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(query))
        .or_else(|| packs.iter().find(|p| p.name.eq_ignore_ascii_case(query)))
}

fn pack_label(name: &str, count: u8) -> String {
    if count > 1 {
        t!("pay.pack.item_count", count = count, pack = name)
    } else {
        name.to_string()
    }
}

fn pack_limit_message(pack: &Pack, count: u8, left: u8, local_offset: Option<UtcOffset>) -> String {
    let when = pack
        .can_buy_again_at
        .map(|at| format_local_time(at, local_offset));
    match (left, when) {
        (0, Some(at)) => t!("pay.pack.limit_zero_after", pack = pack.name, at = at),
        (0, None) => t!("pay.pack.limit_zero", pack = pack.name),
        (_, Some(at)) => t!(
            "pay.pack.limit_left_after",
            left = left,
            pack = pack.name,
            count = count,
            at = at
        ),
        (_, None) => t!(
            "pay.pack.limit_left",
            left = left,
            pack = pack.name,
            count = count
        ),
    }
}

fn pack_bought_message(
    label: &str,
    receipt: &PackReceipt,
    local_offset: Option<UtcOffset>,
) -> String {
    let tokens = fmt::compact_count(receipt.tokens);
    let balance = fmt::rp_locale(micro_idr_to_rp(receipt.balance_micro_idr));
    let expires = receipt
        .expires_at
        .map(|at| format_local_time(at, local_offset));
    match (receipt.replayed, expires) {
        (false, Some(expires)) => t!(
            "pay.pack.bought_expires",
            pack = label,
            tokens = tokens,
            expires = expires,
            claim = receipt.claim_id,
            balance = balance
        ),
        (false, None) => t!(
            "pay.pack.bought",
            pack = label,
            tokens = tokens,
            claim = receipt.claim_id,
            balance = balance
        ),
        (true, Some(expires)) => t!(
            "pay.pack.bought_replayed_expires",
            pack = label,
            tokens = tokens,
            expires = expires,
            claim = receipt.claim_id,
            balance = balance
        ),
        (true, None) => t!(
            "pay.pack.bought_replayed",
            pack = label,
            tokens = tokens,
            claim = receipt.claim_id,
            balance = balance
        ),
    }
}

fn buy_pack(ctx: &Ctx, query: &str, count: u8) -> Result<i32> {
    if !may_ask_saldo(stdin_is_tty(), stdout_is_tty()) {
        sayerr!(
            "{} {}",
            ctx.out.error_label(),
            t!("pay.saldo.needs_terminal")
        );
        return Ok(EXIT_NO_TERMINAL);
    }
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    let local_offset = UtcOffset::current_local_offset().ok();
    let listed = client.packs().map_err(|e| pay_error_message(&e, &origin))?;
    let pack = find_pack(&listed.packs, query)
        .ok_or_else(|| Error::msg(t!("pay.pack.not_found", name = query)))?;
    if let Some(left) = pack.can_buy {
        if left == 0 || left < count {
            return Err(Error::msg(pack_limit_message(
                pack,
                count,
                left,
                local_offset,
            )));
        }
    }
    let balance = client.balance()?;
    let current_rp = micro_idr_to_rp(balance.available_micro_idr);
    let total_price = pack.price_idr.saturating_mul(i64::from(count));
    let item = pack_label(&pack.name, count);
    let mut prompt = Stdio;
    if !confirm_saldo(&mut prompt, &item, total_price, current_rp) {
        ctx.out.note(&t!("pay.saldo.cancelled"));
        return Ok(1);
    }
    let idempotency_key = uuid_v4()?;
    let expected = PackExpected::from(pack);
    let receipt = client
        .buy_pack(&pack.id, &idempotency_key, count, &expected)
        .map_err(|e| pay_error_message(&e, &origin))?;
    let bought_label = pack_label(&pack.name, receipt.quantity);
    ctx.out
        .ok(&pack_bought_message(&bought_label, &receipt, local_offset));
    Ok(0)
}

/// `kenari payment <id> [--wait] [--json]`.
pub fn payment(ctx: &Ctx, args: &PaymentArgs) -> Result<i32> {
    let client = login_client(ctx)?;
    let origin = ctx.gateway.origin();
    let local_offset = UtcOffset::current_local_offset().ok();
    if args.wait {
        return wait_for_payment(ctx, &client, &args.id, true);
    }
    let p = client
        .payment(&args.id)
        .map_err(|e| pay_error_message(&e, &origin))?;
    if args.json {
        say!("{}", fmt::json(&p));
        return Ok(0);
    }
    print_payment(&p, local_offset);
    Ok(0)
}

fn print_invoice(invoice: &Invoice, local_offset: Option<UtcOffset>) -> Result<()> {
    if let Some(qris) = invoice.qris.as_deref() {
        let qr = render_qr_half_blocks(qris).ok_or_else(|| Error::msg(t!("pay.err.qr_encode")))?;
        say!("{}", t!("pay.invoice.scan"));
        say!("{qr}");
    }
    say!(
        "{}",
        t!(
            "pay.invoice.amount",
            amount = fmt::rp_locale(invoice.payable_idr())
        )
    );
    if let Some(expires_at) = invoice.expires_at {
        say!(
            "{}",
            t!(
                "pay.invoice.expires",
                expires = format_local_time(expires_at, local_offset)
            )
        );
    }
    say!("{}", t!("pay.invoice.pay_url", url = invoice.pay_url));
    Ok(())
}

fn print_payment(p: &Payment, local_offset: Option<UtcOffset>) {
    say!("{}", t!("pay.payment.id", id = p.id));
    say!(
        "{}",
        t!("pay.payment.status", status = status_word(p.status))
    );
    say!(
        "{}",
        t!("pay.payment.amount", amount = fmt::rp_locale(p.amount_idr))
    );
    if let Some(plan) = &p.plan_name {
        say!("{}", t!("pay.payment.plan", plan = plan));
    }
    if let Some(paid_at) = p.paid_at {
        say!(
            "{}",
            t!(
                "pay.payment.paid_at",
                at = format_local_time(paid_at, local_offset)
            )
        );
    }
    if let Some(expires_at) = p.expires_at {
        say!(
            "{}",
            t!(
                "pay.payment.expires",
                expires = format_local_time(expires_at, local_offset)
            )
        );
    }
}

fn sleep_interruptible(duration: Duration) -> bool {
    let mut remaining = duration;
    while !remaining.is_zero() {
        if WAIT_CANCEL.load(Ordering::SeqCst) {
            return false;
        }
        let step = remaining.min(SLEEP_SLICE);
        std::thread::sleep(step);
        remaining = remaining.saturating_sub(step);
    }
    !WAIT_CANCEL.load(Ordering::SeqCst)
}

fn wait_for_payment(ctx: &Ctx, client: &Client, id: &str, poll_immediately: bool) -> Result<i32> {
    install_wait_interrupt_handler();
    WAIT_CANCEL.store(false, Ordering::SeqCst);
    ctx.out.note(&t!("pay.wait.polling", id = id));

    let origin = ctx.gateway.origin();
    let mut first = poll_immediately;
    loop {
        if !first && !sleep_interruptible(POLL_INTERVAL) {
            say!("{}", t!("pay.wait.interrupted", id = id));
            return Ok(0);
        }
        first = false;
        if WAIT_CANCEL.load(Ordering::SeqCst) {
            say!("{}", t!("pay.wait.interrupted", id = id));
            return Ok(0);
        }
        match client.payment(id) {
            Ok(payment) => match payment.status {
                PaymentStatus::Paid => {
                    match client.balance() {
                        Ok(balance) => {
                            let amount =
                                fmt::rp_locale(micro_idr_to_rp(balance.available_micro_idr));
                            ctx.out
                                .ok(&t!("pay.wait.paid_balance", id = id, balance = amount));
                        }
                        Err(_) => {
                            ctx.out.ok(&t!("pay.wait.paid", id = id));
                        }
                    }
                    return Ok(0);
                }
                PaymentStatus::Expired => {
                    return Err(Error::msg(t!("pay.wait.expired", id = id)));
                }
                PaymentStatus::Failed => {
                    return Err(Error::msg(t!("pay.wait.failed", id = id)));
                }
                PaymentStatus::Pending | PaymentStatus::Unknown => {}
            },
            Err(PayError::Api {
                status: 429,
                retry_after_secs,
                ..
            }) => {
                let wait_secs = retry_after_secs
                    .unwrap_or(POLL_INTERVAL.as_secs())
                    .clamp(1, MAX_RETRY_AFTER_SECS);
                if !sleep_interruptible(Duration::from_secs(wait_secs)) {
                    say!("{}", t!("pay.wait.interrupted", id = id));
                    return Ok(0);
                }
                first = true;
            }
            Err(err) => return Err(pay_error_message(&err, &origin)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{with_lang, Lang};
    use crate::prompt::Scripted;

    #[test]
    fn may_ask_saldo_requires_both_stdin_and_stdout_terminals() {
        assert!(may_ask_saldo(true, true));
        assert!(!may_ask_saldo(true, false));
        assert!(!may_ask_saldo(false, true));
        assert!(!may_ask_saldo(false, false));
    }

    #[test]
    fn parse_amount_accepts_plain_and_grouped_rupiah_within_bounds() {
        assert_eq!(parse_amount_idr("1000", MAX_TOPUP_IDR), Ok(1_000));
        assert_eq!(parse_amount_idr("50000", MAX_TOPUP_IDR), Ok(50_000));
        assert_eq!(parse_amount_idr("50.000", MAX_TOPUP_IDR), Ok(50_000));
        assert_eq!(parse_amount_idr("50,000", MAX_TOPUP_IDR), Ok(50_000));
        assert_eq!(parse_amount_idr("1.500.000", MAX_TOPUP_IDR), Ok(1_500_000));
        assert_eq!(parse_amount_idr("9,900,000", MAX_TOPUP_IDR), Ok(9_900_000));
        assert_eq!(parse_amount_idr("9.900.000", MAX_TOPUP_IDR), Ok(9_900_000));
    }

    #[test]
    fn parse_amount_rejects_out_of_bounds_and_malformed_input() {
        assert_eq!(
            parse_amount_idr("0", MAX_TOPUP_IDR),
            Err(AmountError::BelowMinimum)
        );
        assert_eq!(
            parse_amount_idr("999", MAX_TOPUP_IDR),
            Err(AmountError::BelowMinimum)
        );
        assert_eq!(
            parse_amount_idr("9.900.001", MAX_TOPUP_IDR),
            Err(AmountError::AboveMaximum)
        );
        assert_eq!(
            parse_amount_idr("10000000", MAX_TOPUP_IDR),
            Err(AmountError::AboveMaximum)
        );
        assert_eq!(
            parse_amount_idr("999999999999999999999", MAX_TOPUP_IDR),
            Err(AmountError::AboveMaximum)
        );
        for bad in ["", "abc", "-50000", "50.00", "50.000,00", ".500", "50..000"] {
            assert_eq!(
                parse_amount_idr(bad, MAX_TOPUP_IDR),
                Err(AmountError::Invalid),
                "{bad}"
            );
        }
    }

    #[test]
    fn qr_half_blocks_match_matrix_dimensions_and_four_module_quiet_zone() {
        let payload = "KENARI";
        let code = QrCode::new(payload.as_bytes()).unwrap();
        let matrix_width = code.width();
        let expected_cols = matrix_width + 2 * QR_QUIET_ZONE;
        let expected_lines = expected_cols.div_ceil(2);

        let rendered = render_qr_half_blocks(payload).unwrap();
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), expected_lines);
        for line in &lines {
            assert_eq!(line.chars().count(), expected_cols);
            // Left and right 4-module quiet zones are terminal background spaces.
            assert!(line.starts_with("    "), "{line:?}");
            assert!(line.ends_with("    "), "{line:?}");
        }
        // Top 2 lines cover quiet-zone rows 0..4 (all spaces).
        let blank = " ".repeat(expected_cols);
        assert_eq!(lines[0], blank);
        assert_eq!(lines[1], blank);
        // Bottom 2 lines cover quiet-zone rows at the end, and the bottom half of the
        // preceding line is the first row of the bottom quiet zone (never bottom-dark).
        assert_eq!(lines[expected_lines - 1], blank);
        assert_eq!(lines[expected_lines - 2], blank);
        assert!(!lines[expected_lines - 3]
            .chars()
            .any(|c| matches!(c, '\u{2584}' | '\u{2588}')));
        // And the body contains actual half-block / full-block modules.
        assert!(rendered
            .chars()
            .any(|c| matches!(c, '\u{2580}' | '\u{2584}' | '\u{2588}')));
    }

    #[test]
    fn confirm_saldo_requires_exact_yes_and_shows_balances() {
        let mut yes_prompt = Scripted::new(&["yes"]);
        assert!(confirm_saldo(&mut yes_prompt, "Indie", 101_000, 150_000));
        let shown = yes_prompt.transcript.join("\n");
        assert!(shown.contains("Indie"), "{shown}");
        assert!(shown.contains("Rp101,000"), "{shown}");
        assert!(shown.contains("Rp150,000"), "{shown}");
        assert!(shown.contains("Rp49,000"), "{shown}");

        for decline in ["y", "YES", "ya", "no", ""] {
            let mut p = Scripted::new(&[decline]);
            assert!(
                !confirm_saldo(&mut p, "Indie", 101_000, 150_000),
                "{decline}"
            );
        }
        let mut closed = Scripted::new(&[]);
        assert!(!confirm_saldo(&mut closed, "Indie", 101_000, 150_000));
    }

    #[test]
    fn format_local_time_applies_offset_and_keeps_out_of_range_numbers() {
        let wib = UtcOffset::from_hms(7, 0, 0).unwrap();
        assert_eq!(
            format_local_time(1_796_812_200, Some(wib)),
            "2026-12-09 17:30 +07:00"
        );
        assert_eq!(
            format_local_time(1_796_812_200, None),
            "2026-12-09 10:30 UTC"
        );
        assert_eq!(format_local_time(i64::MAX, Some(wib)), i64::MAX.to_string());
    }

    #[test]
    fn every_documented_error_code_maps_to_catalog_message() {
        let cases = [
            (400, "invalid_amount", "Rp1,000"),
            (402, "insufficient_balance", "kenari topup"),
            (403, "balance_needs_login_key", "login key"),
            (403, "role_required", "role"),
            (403, "key_not_allowed", "not allowed"),
            (404, "not_found", "not found"),
            (400, "not_on_sale", "not currently on sale"),
            (400, "below_minimum", "--from-balance"),
            (409, "terms_changed", "changed"),
            (409, "sold_out", "sold out"),
            (409, "pack_limit_reached", "once one ends"),
            (409, "seat_mode", "seat mode"),
            (400, "downgrade_refused", "cheaper than your current"),
            (403, "account_inactive", "not active"),
            (409, "duplicate", "duplicate"),
            (429, "rate_limited", "Try again"),
            (503, "unavailable", "unavailable"),
        ];
        for (status, code, needle) in cases {
            let err = PayError::Api {
                status,
                code: Some(code.to_string()),
                retry_after_secs: None,
                detail: None,
            };
            let en = with_lang(Lang::En, || {
                pay_error_message(&err, "https://kenari.id").to_string()
            });
            assert!(en.contains(needle), "{code}: {en}");
            let id = with_lang(Lang::Id, || {
                pay_error_message(&err, "https://kenari.id").to_string()
            });
            assert!(!id.is_empty() && id != en, "{code}: id={id}, en={en}");
        }
        let retry = PayError::Api {
            status: 429,
            code: Some("rate_limited".to_string()),
            retry_after_secs: Some(15),
            detail: None,
        };
        let msg = pay_error_message(&retry, "https://kenari.id").to_string();
        assert!(msg.contains("15 seconds"), "{msg}");
    }

    #[test]
    fn crypto_amounts_reach_one_hundred_million() {
        assert_eq!(
            parse_amount_idr("100.000.000", MAX_CRYPTO_TOPUP_IDR),
            Ok(100_000_000)
        );
        assert_eq!(
            parse_amount_idr("100.000.001", MAX_CRYPTO_TOPUP_IDR),
            Err(AmountError::AboveMaximum)
        );
        assert_eq!(
            parse_amount_idr("999", MAX_CRYPTO_TOPUP_IDR),
            Err(AmountError::BelowMinimum)
        );
        assert_eq!(
            parse_amount_idr("10.000.000", MAX_TOPUP_IDR),
            Err(AmountError::AboveMaximum)
        );
    }

    fn network(chain: &str, name: &str) -> DepositNetwork {
        DepositNetwork {
            chain: chain.to_string(),
            family: "evm".to_string(),
            name: name.to_string(),
            tokens: Vec::new(),
            confirm_hint_secs: None,
            address: None,
        }
    }

    #[test]
    fn pick_network_matches_name_or_chain_and_lists_the_names_on_a_miss() {
        let networks = [network("base", "Base"), network("polygon", "Polygon")];
        assert_eq!(pick_network(&networks, None).unwrap(), 0);
        assert_eq!(pick_network(&networks, Some("POLYGON")).unwrap(), 1);
        assert_eq!(pick_network(&networks, Some("base")).unwrap(), 0);
        let mut by_chain = network("matic", "Polygon PoS");
        by_chain.chain = "matic".to_string();
        assert_eq!(pick_network(&[by_chain], Some("Matic")).unwrap(), 0);

        let miss = with_lang(Lang::En, || {
            pick_network(&networks, Some("btc"))
                .unwrap_err()
                .to_string()
        });
        assert!(miss.contains("`btc`"), "{miss}");
        assert!(miss.contains("Base, Polygon"), "{miss}");
        let none = with_lang(Lang::En, || {
            pick_network(&[], None).unwrap_err().to_string()
        });
        assert!(none.contains("no crypto deposit network"), "{none}");
    }

    fn deposit(at: Option<i64>, token: &str) -> Deposit {
        Deposit {
            payment_id: None,
            network: "base".to_string(),
            token: token.to_string(),
            amount: None,
            amount_idr: None,
            state: "credited".to_string(),
            tx_hash: None,
            explorer_url: None,
            detected_at: at,
        }
    }

    #[test]
    fn recent_deposits_are_the_newest_five_with_undated_last() {
        let all = vec![
            deposit(Some(1_796_100_000), "a"),
            deposit(None, "undated"),
            deposit(Some(1_796_600_000), "f"),
            deposit(Some(1_796_300_000), "c"),
            deposit(Some(1_796_500_000), "e"),
            deposit(Some(1_796_400_000), "d"),
            deposit(Some(1_796_200_000), "b"),
        ];
        let tokens: Vec<&str> = recent_deposits(&all)
            .iter()
            .map(|d| d.token.as_str())
            .collect();
        assert_eq!(tokens, ["f", "e", "d", "c", "b"]);
        let few = vec![deposit(None, "undated"), deposit(Some(1_796_100_000), "a")];
        let tokens: Vec<&str> = recent_deposits(&few)
            .iter()
            .map(|d| d.token.as_str())
            .collect();
        assert_eq!(tokens, ["a", "undated"]);
    }

    #[test]
    fn crypto_invoice_errors_name_the_server_minimum_and_the_crypto_range() {
        let below = PayError::Api {
            status: 400,
            code: Some("below_minimum".to_string()),
            retry_after_secs: None,
            detail: Some("The minimum crypto top-up is Rp20,000".to_string()),
        };
        let en = with_lang(Lang::En, || {
            crypto_invoice_error(&below, "https://kenari.id").to_string()
        });
        assert!(en.contains("crypto top-up minimum"), "{en}");
        assert!(en.contains("Rp20,000"), "{en}");
        let id = with_lang(Lang::Id, || {
            crypto_invoice_error(&below, "https://kenari.id").to_string()
        });
        assert!(id.contains("minimum top-up kripto"), "{id}");

        let bare = PayError::Api {
            status: 400,
            code: Some("below_minimum".to_string()),
            retry_after_secs: None,
            detail: None,
        };
        let en = with_lang(Lang::En, || {
            crypto_invoice_error(&bare, "https://kenari.id").to_string()
        });
        assert_eq!(en, "the amount is below the crypto top-up minimum");

        let invalid = PayError::Api {
            status: 400,
            code: Some("invalid_amount".to_string()),
            retry_after_secs: None,
            detail: None,
        };
        let en = with_lang(Lang::En, || {
            crypto_invoice_error(&invalid, "https://kenari.id").to_string()
        });
        assert!(en.contains("Rp100,000,000"), "{en}");

        let request = PayError::Api {
            status: 400,
            code: Some("invalid_request".to_string()),
            retry_after_secs: None,
            detail: None,
        };
        for err in [
            crypto_invoice_error(&request, "https://kenari.id"),
            pay_error_message(&request, "https://kenari.id"),
        ] {
            let en = with_lang(Lang::En, || err.to_string());
            assert!(
                en.contains("refused the payment request as invalid"),
                "{en}"
            );
        }
        let id = with_lang(Lang::Id, || {
            pay_error_message(&request, "https://kenari.id").to_string()
        });
        assert!(id.contains("tidak valid"), "{id}");
    }

    #[test]
    fn the_plan_below_minimum_still_points_at_from_balance_and_hides_any_detail() {
        let below = PayError::Api {
            status: 400,
            code: Some("below_minimum".to_string()),
            retry_after_secs: None,
            detail: Some("server words".to_string()),
        };
        let en = with_lang(Lang::En, || {
            pay_error_message(&below, "https://kenari.id").to_string()
        });
        assert!(en.contains("--from-balance"), "{en}");
        assert!(!en.contains("server words"), "{en}");
    }

    fn sample_pack(can_buy: Option<u8>, can_buy_again_at: Option<i64>) -> Pack {
        Pack {
            id: "pack-glm-1m".to_string(),
            name: "GLM 1M".to_string(),
            models: vec![kenari_core::gateway::PackModel {
                model: "glm-5-2".to_string(),
                display_name: None,
            }],
            tokens: 1_000_000,
            duration_secs: Some(2_592_000),
            price_idr: 25_000,
            can_buy,
            can_buy_again_at,
        }
    }

    #[test]
    fn find_pack_matches_id_or_name_case_insensitively() {
        let packs = [sample_pack(Some(5), None)];
        assert_eq!(find_pack(&packs, "PACK-GLM-1M").unwrap().id, "pack-glm-1m");
        assert_eq!(find_pack(&packs, "glm 1m").unwrap().id, "pack-glm-1m");
        assert!(find_pack(&packs, "unknown").is_none());
    }

    #[test]
    fn pack_label_names_count_only_above_one() {
        assert_eq!(with_lang(Lang::En, || pack_label("GLM 1M", 1)), "GLM 1M");
        assert_eq!(
            with_lang(Lang::En, || pack_label("GLM 1M", 3)),
            "3 x GLM 1M"
        );
        assert_eq!(
            with_lang(Lang::Id, || pack_label("GLM 1M", 3)),
            "3 x GLM 1M"
        );
    }

    #[test]
    fn pack_limit_message_covers_zero_and_partial_with_optional_time() {
        let wib = UtcOffset::from_hms(7, 0, 0).unwrap();
        let zero_at = sample_pack(Some(0), Some(1_799_366_400));
        let msg = with_lang(Lang::En, || pack_limit_message(&zero_at, 1, 0, Some(wib)));
        assert_eq!(
            msg,
            "you cannot buy GLM 1M right now (limit reached). Try again after 2027-01-08 07:00 +07:00"
        );
        let zero_plain = sample_pack(Some(0), None);
        assert_eq!(
            with_lang(Lang::En, || pack_limit_message(&zero_plain, 2, 0, None)),
            "you cannot buy GLM 1M right now (limit reached)"
        );
        let left_at = sample_pack(Some(2), Some(1_799_366_400));
        assert_eq!(
            with_lang(Lang::En, || pack_limit_message(&left_at, 3, 2, None)),
            "you can only buy 2 of GLM 1M right now (asked for 3). Try again after 2027-01-08 00:00 UTC"
        );
        let left_plain = sample_pack(Some(2), None);
        assert_eq!(
            with_lang(Lang::Id, || pack_limit_message(&left_plain, 3, 2, None)),
            "kamu hanya dapat membeli 2 pack GLM 1M saat ini (diminta 3)"
        );
    }

    #[test]
    fn pack_bought_message_names_tokens_expiry_and_replay() {
        let receipt = PackReceipt {
            claim_id: "claim_1".to_string(),
            payment_id: Some("pay_1".to_string()),
            pack: None,
            quantity: 3,
            tokens: 3_000_000,
            expires_at: Some(1_799_366_400),
            balance_micro_idr: 25_000_000_000,
            replayed: false,
        };
        assert_eq!(
            with_lang(Lang::En, || pack_bought_message("3 x GLM 1M", &receipt, None)),
            "bought 3 x GLM 1M, 3M tokens until 2027-01-08 00:00 UTC (claim claim_1). New balance: Rp25,000"
        );
        let replayed = PackReceipt {
            replayed: true,
            ..receipt.clone()
        };
        assert_eq!(
            with_lang(Lang::En, || pack_bought_message("3 x GLM 1M", &replayed, None)),
            "3 x GLM 1M was already purchased, 3M tokens until 2027-01-08 00:00 UTC (claim claim_1). Balance: Rp25,000"
        );
        let no_expiry = PackReceipt {
            expires_at: None,
            ..receipt
        };
        assert_eq!(
            with_lang(Lang::Id, || pack_bought_message(
                "3 x GLM 1M",
                &no_expiry,
                None
            )),
            "berhasil membeli 3 x GLM 1M, 3M token (klaim claim_1). Saldo baru: Rp25.000"
        );
        let replayed_no_expiry = PackReceipt {
            replayed: true,
            ..no_expiry
        };
        assert_eq!(
            with_lang(Lang::Id, || pack_bought_message(
                "3 x GLM 1M",
                &replayed_no_expiry,
                None
            )),
            "3 x GLM 1M sudah dibeli sebelumnya, 3M token (klaim claim_1). Saldo: Rp25.000"
        );
    }
}
