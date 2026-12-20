//! Account payment routes on the fake gateway: top-up (QRIS and crypto), the crypto deposit
//! panel, plans, packs and payment status.
//!
//! Canned defaults:
//! - balance: Rp 50,000 (`50_000_000_000` micro-IDR), debited by saldo purchases and credited
//!   when a top-up payment turns `paid`.
//! - two plans: `starter` (current, Rp 49,000) and `indie` (upgrade, Rp 150,000, net Rp 101,000).
//! - one pack: `pack-glm-1m` (Rp 25,000, 1M tokens, 2 models, limit 5).
//! - top-up / plan QRIS payments turn `paid` on the second status poll (`GET /v1/account/payments/{id}`).
//! - crypto top-up invoices (`"method": "crypto"`, Rp 1,000 to Rp 100,000,000, refused as
//!   `below_minimum` under [`CRYPTO_MIN_IDR`]) carry no QRIS and turn `paid` the same way.
//! - the deposit panel: `base` and `polygon` (family `evm`) share one address, which is null
//!   until `POST /v1/account/crypto/deposit {"family": "evm"}`, one past deposit, and
//!   `acting_in_team` false unless a test sets it.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};

use crate::accounts::{Caller, LoginKind};
use crate::server::{check_auth, lock, ok_json, plain, Shared};

/// Default starting saldo in micro-IDR (Rp 50,000), matching `GET /v1/account/balance`.
pub const DEFAULT_BALANCE_MICRO_IDR: i64 = 50_000_000_000;

/// Sample EMVCo QRIS payload long enough for a realistic QR matrix.
pub const SAMPLE_QRIS: &str = "00020101021226580014ID.CO.KENARI.WWW01189360099900000000010215KENARI1234567890303UMI51440014ID.CO.QRIS.WWW0215ID10200000000010303UMI5204573453033605405500005802ID5906KENARI6007JAKARTA6105101106304ABCD";

/// Server message attached to injected errors so tests can assert the CLI never prints it.
pub const SERVER_SECRET_MESSAGE: &str = "server internal detail do not display";

/// The fake's minimum crypto invoice, in whole Rupiah.
pub const CRYPTO_MIN_IDR: i64 = 20_000;

/// The message of a `below_minimum` crypto top-up: the one server message the CLI shows.
pub const CRYPTO_MIN_MESSAGE: &str = "The minimum crypto top-up is Rp20,000";

/// The EVM address `POST /v1/account/crypto/deposit {"family": "evm"}` allocates.
pub const SAMPLE_EVM_ADDRESS: &str = "0x4B3c9E1a7D2f5A8b6C0e9F1d3A5b7C9e1F2a4B6c";

/// Rupiah per US dollar on the deposit panel and in crypto invoices.
const RATE_IDR_PER_USD: i64 = 17_500;

#[derive(Debug, Clone)]
pub(crate) struct FakePlan {
    pub id: String,
    pub name: String,
    pub price_idr: i64,
    pub net_idr: i64,
    pub credit_idr: i64,
    pub is_upgrade: bool,
    pub current: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FakePackModel {
    pub model: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FakePack {
    pub id: String,
    pub name: String,
    pub models: Vec<FakePackModel>,
    pub tokens: u64,
    pub duration_secs: Option<u64>,
    pub price_idr: i64,
    pub can_buy: Option<u8>,
    pub can_buy_again_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub(crate) struct FakePayment {
    pub id: String,
    pub status: String,
    pub amount_idr: i64,
    pub kind: String,
    pub plan_id: Option<String>,
    pub plan_name: Option<String>,
    /// Unix seconds, as the gateway sends them.
    pub paid_at: Option<i64>,
    /// Unix seconds.
    pub expires_at: i64,
    pub qris: Option<String>,
    pub polls: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct ForcedError {
    pub status: u16,
    pub code: String,
    pub retry_after_secs: Option<u64>,
}

pub(crate) struct PayState {
    pub balance_micro_idr: Mutex<i64>,
    pub plans: Mutex<Vec<FakePlan>>,
    pub packs: Mutex<Vec<FakePack>>,
    pub payments: Mutex<HashMap<String, FakePayment>>,
    pub idempotency: Mutex<HashMap<String, Value>>,
    pub forced_error: Mutex<Option<ForcedError>>,
    pub terminal_status: Mutex<String>,
    pub polls_before_done: Mutex<u32>,
    /// The EVM deposit address once allocated.
    pub evm_address: Mutex<Option<String>>,
    pub acting_in_team: Mutex<bool>,
}

impl PayState {
    pub fn new() -> PayState {
        PayState {
            balance_micro_idr: Mutex::new(DEFAULT_BALANCE_MICRO_IDR),
            plans: Mutex::new(default_plans()),
            packs: Mutex::new(default_packs()),
            payments: Mutex::new(HashMap::new()),
            idempotency: Mutex::new(HashMap::new()),
            forced_error: Mutex::new(None),
            terminal_status: Mutex::new("paid".to_string()),
            polls_before_done: Mutex::new(2),
            evm_address: Mutex::new(None),
            acting_in_team: Mutex::new(false),
        }
    }
}

fn default_plans() -> Vec<FakePlan> {
    vec![
        FakePlan {
            id: "starter".to_string(),
            name: "Starter".to_string(),
            price_idr: 49_000,
            net_idr: 49_000,
            credit_idr: 0,
            is_upgrade: false,
            current: true,
        },
        FakePlan {
            id: "indie".to_string(),
            name: "Indie".to_string(),
            price_idr: 150_000,
            net_idr: 101_000,
            credit_idr: 49_000,
            is_upgrade: true,
            current: false,
        },
    ]
}

fn default_packs() -> Vec<FakePack> {
    vec![FakePack {
        id: "pack-glm-1m".to_string(),
        name: "GLM 1M".to_string(),
        models: vec![
            FakePackModel {
                model: "glm-5-2".to_string(),
                display_name: Some("GLM 5.2".to_string()),
            },
            FakePackModel {
                model: "glm-5-1".to_string(),
                display_name: None,
            },
        ],
        tokens: 1_000_000,
        duration_secs: Some(2_592_000),
        price_idr: 25_000,
        can_buy: Some(5),
        can_buy_again_at: None,
    }]
}

/// Payment routes, or `None` when `path` is not one of the payment endpoints.
pub(crate) fn route(
    shared: &Shared,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    body: Option<&Value>,
    key_id: &mut Option<String>,
) -> Option<(StatusCode, Response)> {
    let target = match_route(method, path)?;
    let key = match check_auth(headers) {
        Ok(key) => key,
        Err(why) => {
            return Some((
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, why),
            ));
        }
    };
    let caller = lock(&shared.accounts).classify(&key);
    match &caller {
        Caller::Revoked => {
            return Some((
                StatusCode::UNAUTHORIZED,
                plain(StatusCode::UNAUTHORIZED, "invalid key"),
            ));
        }
        Caller::Child { id } => *key_id = Some(id.clone()),
        Caller::Login(_) => {}
    }

    if let Some(err) = lock(&shared.pay.forced_error).clone() {
        let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return Some(pay_error(
            status,
            &err.code,
            SERVER_SECRET_MESSAGE,
            err.retry_after_secs,
        ));
    }

    Some(match target {
        Target::Topup => handle_topup(shared, body),
        Target::DepositPanel => deposit_panel(shared),
        Target::DepositAllocate => handle_deposit_allocate(shared, body),
        Target::Plans => handle_plans(shared),
        Target::BuyPlan(plan_id) => handle_buy_plan(shared, &plan_id, &caller, body),
        Target::Packs => handle_packs(shared),
        Target::BuyPack(pack_id) => handle_buy_pack(shared, &pack_id, &caller, body),
        Target::Payment(id) => handle_payment(shared, &id),
    })
}

enum Target {
    Topup,
    DepositPanel,
    DepositAllocate,
    Plans,
    BuyPlan(String),
    Packs,
    BuyPack(String),
    Payment(String),
}

fn match_route(method: &Method, path: &str) -> Option<Target> {
    match (method, path) {
        (&Method::POST, "/v1/account/topup") => Some(Target::Topup),
        (&Method::GET, "/v1/account/crypto/deposit") => Some(Target::DepositPanel),
        (&Method::POST, "/v1/account/crypto/deposit") => Some(Target::DepositAllocate),
        (&Method::GET, "/v1/account/plans") => Some(Target::Plans),
        (&Method::GET, "/v1/account/packs") => Some(Target::Packs),
        (&Method::POST, p) => {
            if let Some(rest) = p.strip_prefix("/v1/account/plans/") {
                let id = rest.strip_suffix("/buy")?;
                if !id.is_empty() && !id.contains('/') {
                    return Some(Target::BuyPlan(id.to_string()));
                }
            }
            if let Some(rest) = p.strip_prefix("/v1/account/packs/") {
                let id = rest.strip_suffix("/buy")?;
                if !id.is_empty() && !id.contains('/') {
                    return Some(Target::BuyPack(id.to_string()));
                }
            }
            None
        }
        (&Method::GET, p) => {
            let id = p.strip_prefix("/v1/account/payments/")?;
            if !id.is_empty() && !id.contains('/') {
                Some(Target::Payment(id.to_string()))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn handle_topup(shared: &Shared, body: Option<&Value>) -> (StatusCode, Response) {
    let amount = body
        .and_then(|b| b.get("amount_idr"))
        .and_then(Value::as_i64);
    match body.and_then(|b| b.get("method")) {
        None => {}
        Some(m) if m == "qris" => {}
        Some(m) if m == "crypto" => return handle_topup_crypto(shared, amount),
        Some(_) => {
            return pay_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                SERVER_SECRET_MESSAGE,
                None,
            )
        }
    }
    let Some(amount) = amount.filter(|&a| (1_000..=9_900_000).contains(&a)) else {
        return pay_error(
            StatusCode::BAD_REQUEST,
            "invalid_amount",
            SERVER_SECRET_MESSAGE,
            None,
        );
    };
    let id = format!("pay_{}", shared.next_id());
    let fee_idr = 350_i64;
    let total_paid_idr = amount + fee_idr;
    let expires_at: i64 = 1_796_812_200;
    let payment = FakePayment {
        id: id.clone(),
        status: "pending".to_string(),
        amount_idr: amount,
        kind: "topup".to_string(),
        plan_id: None,
        plan_name: None,
        paid_at: None,
        expires_at,
        qris: Some(SAMPLE_QRIS.to_string()),
        polls: 0,
    };
    lock(&shared.pay.payments).insert(id.clone(), payment);
    ok_json(&json!({
        "id": id,
        "method": "qris",
        "amount_idr": amount,
        "status": "pending",
        "qris": SAMPLE_QRIS,
        "expires_at": expires_at,
        "fee_idr": fee_idr,
        "total_paid_idr": total_paid_idr,
        "pay_url": format!("https://kenari.id/pay/{id}"),
    }))
}

fn handle_topup_crypto(shared: &Shared, amount: Option<i64>) -> (StatusCode, Response) {
    let Some(amount) = amount.filter(|&a| (1_000..=100_000_000).contains(&a)) else {
        return pay_error(
            StatusCode::BAD_REQUEST,
            "invalid_amount",
            SERVER_SECRET_MESSAGE,
            None,
        );
    };
    if amount < CRYPTO_MIN_IDR {
        return pay_error(
            StatusCode::BAD_REQUEST,
            "below_minimum",
            CRYPTO_MIN_MESSAGE,
            None,
        );
    }
    let id = format!("pay_{}", shared.next_id());
    // Cents, rounded half up: Rp 50,000 at Rp 17,500 is USD 2.86.
    let cents = (amount * 100 + RATE_IDR_PER_USD / 2) / RATE_IDR_PER_USD;
    let amount_usd = format!("{}.{:02}", cents / 100, cents % 100);
    let payment = FakePayment {
        id: id.clone(),
        status: "pending".to_string(),
        amount_idr: amount,
        kind: "topup".to_string(),
        plan_id: None,
        plan_name: None,
        paid_at: None,
        expires_at: 1_796_814_000,
        qris: None,
        polls: 0,
    };
    lock(&shared.pay.payments).insert(id.clone(), payment);
    ok_json(&json!({
        "id": id,
        "method": "crypto",
        "amount_idr": amount,
        "amount_usd": amount_usd,
        "status": "pending",
        "expires_at": 1_796_814_000,
        "pay_url": format!("https://kenari.id/pay/{id}"),
        "qris": null,
    }))
}

/// `GET /v1/account/crypto/deposit`: the panel, allocating nothing.
fn deposit_panel(shared: &Shared) -> (StatusCode, Response) {
    let address = lock(&shared.pay.evm_address).clone();
    let acting_in_team = *lock(&shared.pay.acting_in_team);
    let tokens = json!([
        {"symbol": "USDC", "min_amount": "1"},
        {"symbol": "USDT", "min_amount": "1"},
    ]);
    ok_json(&json!({
        "credit_to": "personal",
        "acting_in_team": acting_in_team,
        "rate_idr_per_usd": RATE_IDR_PER_USD,
        "min_usd": "1",
        "networks": [
            {
                "chain": "base",
                "family": "evm",
                "name": "Base",
                "tokens": tokens,
                "confirm_hint_secs": 60,
                "address": address,
            },
            {
                "chain": "polygon",
                "family": "evm",
                "name": "Polygon",
                "tokens": tokens,
                "confirm_hint_secs": 120,
                "address": address,
            },
        ],
        "deposits": [
            {
                "payment_id": "pay_dep_1",
                "network": "base",
                "token": "USDC",
                "amount": "25",
                "amount_idr": 437_500,
                "state": "credited",
                "tx_hash": "0x9f2c",
                "explorer_url": "https://basescan.org/tx/0x9f2c",
                "detected_at": 1_796_699_700,
            },
        ],
    }))
}

/// `POST /v1/account/crypto/deposit {"family"}`: allocate the family's address once, then
/// answer the panel.
fn handle_deposit_allocate(shared: &Shared, body: Option<&Value>) -> (StatusCode, Response) {
    match body.and_then(|b| b.get("family")).and_then(Value::as_str) {
        Some("evm") => {
            lock(&shared.pay.evm_address).get_or_insert_with(|| SAMPLE_EVM_ADDRESS.to_string());
        }
        // The fake offers no Solana network, so there is nothing to allocate.
        Some("solana") => {}
        _ => {
            return pay_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                SERVER_SECRET_MESSAGE,
                None,
            );
        }
    }
    deposit_panel(shared)
}

fn handle_plans(shared: &Shared) -> (StatusCode, Response) {
    let plans: Vec<Value> = lock(&shared.pay.plans)
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "price_idr": p.price_idr,
                "net_idr": p.net_idr,
                "net_micro_idr": p.net_idr * 1_000_000,
                "credit_idr": p.credit_idr,
                "is_upgrade": p.is_upgrade,
                "current": p.current,
            })
        })
        .collect();
    ok_json(&json!({ "plans": plans }))
}

fn handle_buy_plan(
    shared: &Shared,
    plan_id: &str,
    caller: &Caller,
    body: Option<&Value>,
) -> (StatusCode, Response) {
    let pay_from_saldo = body
        .and_then(|b| b.get("pay_from_balance"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let plan = {
        let plans = lock(&shared.pay.plans);
        plans.iter().find(|p| p.id == plan_id).cloned()
    };
    let Some(plan) = plan else {
        return pay_error(
            StatusCode::NOT_FOUND,
            "not_found",
            SERVER_SECRET_MESSAGE,
            None,
        );
    };

    if pay_from_saldo {
        if !matches!(caller, Caller::Login(LoginKind::CliLogin)) {
            return pay_error(
                StatusCode::FORBIDDEN,
                "balance_needs_login_key",
                SERVER_SECRET_MESSAGE,
                None,
            );
        }
        let cost_micro = plan.net_idr.saturating_mul(1_000_000);
        let mut balance = lock(&shared.pay.balance_micro_idr);
        if *balance < cost_micro {
            return pay_error(
                StatusCode::PAYMENT_REQUIRED,
                "insufficient_balance",
                SERVER_SECRET_MESSAGE,
                None,
            );
        }
        *balance -= cost_micro;
        drop(balance);
        let mut plans = lock(&shared.pay.plans);
        for p in plans.iter_mut() {
            p.current = p.id == plan.id;
        }
        return ok_json(&json!({
            "paid_from_balance": true,
            "plan_id": plan.id,
        }));
    }

    if plan.net_idr < 1_000 {
        return pay_error(
            StatusCode::BAD_REQUEST,
            "below_minimum",
            SERVER_SECRET_MESSAGE,
            None,
        );
    }
    let id = format!("pay_{}", shared.next_id());
    let expires_at: i64 = 1_796_812_200;
    let payment = FakePayment {
        id: id.clone(),
        status: "pending".to_string(),
        amount_idr: plan.net_idr,
        kind: "plan".to_string(),
        plan_id: Some(plan.id.clone()),
        plan_name: Some(plan.name.clone()),
        paid_at: None,
        expires_at,
        qris: Some(SAMPLE_QRIS.to_string()),
        polls: 0,
    };
    lock(&shared.pay.payments).insert(id.clone(), payment);
    ok_json(&json!({
        "id": id,
        "plan_id": plan.id,
        "amount_idr": plan.net_idr,
        "status": "pending",
        "qris": SAMPLE_QRIS,
        "expires_at": expires_at,
        "pay_url": format!("https://kenari.id/pay/{id}"),
    }))
}

fn pack_json(p: &FakePack) -> Value {
    let models: Vec<Value> = p
        .models
        .iter()
        .map(|m| json!({ "model": m.model, "display_name": m.display_name }))
        .collect();
    json!({
        "id": p.id,
        "name": p.name,
        "models": models,
        "tokens": p.tokens,
        "duration_secs": p.duration_secs,
        "price_idr": p.price_idr,
        "can_buy": p.can_buy,
        "can_buy_again_at": p.can_buy_again_at,
    })
}

fn handle_packs(shared: &Shared) -> (StatusCode, Response) {
    let packs: Vec<Value> = lock(&shared.pay.packs).iter().map(pack_json).collect();
    ok_json(&json!({
        "packs": packs,
        "media_packs": [],
    }))
}

fn handle_buy_pack(
    shared: &Shared,
    pack_id: &str,
    caller: &Caller,
    body: Option<&Value>,
) -> (StatusCode, Response) {
    if !matches!(caller, Caller::Login(LoginKind::CliLogin)) {
        return pay_error(
            StatusCode::FORBIDDEN,
            "balance_needs_login_key",
            SERVER_SECRET_MESSAGE,
            None,
        );
    }
    let pack = {
        let packs = lock(&shared.pay.packs);
        packs.iter().find(|p| p.id == pack_id).cloned()
    };
    let Some(pack) = pack else {
        return pay_error(
            StatusCode::NOT_FOUND,
            "not_found",
            SERVER_SECRET_MESSAGE,
            None,
        );
    };

    let idem = body
        .and_then(|b| b.get("idempotency_key"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(ref key) = idem {
        if let Some(saved) = lock(&shared.pay.idempotency).get(key).cloned() {
            let mut replayed = saved;
            replayed["replayed"] = json!(true);
            return ok_json(&replayed);
        }
    }

    let quantity: u8 = match body.and_then(|b| b.get("quantity")) {
        None => 1,
        Some(v) => match v.as_u64() {
            Some(q) if (1..=5).contains(&q) => q as u8,
            _ => {
                return pay_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    SERVER_SECRET_MESSAGE,
                    None,
                );
            }
        },
    };

    if let Some(expected) = body.and_then(|b| b.get("expected")) {
        let price_ok = expected.get("price_idr").and_then(Value::as_i64) == Some(pack.price_idr);
        let tokens_ok = match expected.get("tokens") {
            None => true,
            Some(v) => v.as_u64() == Some(pack.tokens),
        };
        let dur_ok = match expected.get("duration_secs") {
            None => true,
            Some(Value::Null) => pack.duration_secs.is_none(),
            Some(v) => v.as_u64() == pack.duration_secs,
        };
        let models_ok = match expected.get("models") {
            None => true,
            Some(v) => v.as_array().is_some_and(|arr| {
                let mut got: Vec<&str> = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(s) = item.as_str() else {
                        return false;
                    };
                    got.push(s);
                }
                let mut want: Vec<&str> = pack.models.iter().map(|m| m.model.as_str()).collect();
                got.sort_unstable();
                want.sort_unstable();
                got == want
            }),
        };
        if !(price_ok && tokens_ok && dur_ok && models_ok) {
            return pay_error(
                StatusCode::CONFLICT,
                "terms_changed",
                SERVER_SECRET_MESSAGE,
                None,
            );
        }
    }

    if let Some(left) = pack.can_buy {
        if left < quantity {
            return pay_error(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                SERVER_SECRET_MESSAGE,
                None,
            );
        }
    }

    let cost_micro = pack
        .price_idr
        .saturating_mul(i64::from(quantity))
        .saturating_mul(1_000_000);
    let new_balance = {
        let mut balance = lock(&shared.pay.balance_micro_idr);
        if *balance < cost_micro {
            return pay_error(
                StatusCode::PAYMENT_REQUIRED,
                "insufficient_balance",
                SERVER_SECRET_MESSAGE,
                None,
            );
        }
        *balance -= cost_micro;
        *balance
    };
    {
        let mut packs = lock(&shared.pay.packs);
        if let Some(p) = packs.iter_mut().find(|p| p.id == pack.id) {
            p.can_buy = p.can_buy.map(|left| left.saturating_sub(quantity));
        }
    }

    let claim_id = format!("claim_{}", shared.next_id());
    let payment_id = format!("pay_{}", shared.next_id());
    let total_tokens = pack.tokens.saturating_mul(u64::from(quantity));
    let receipt = json!({
        "claim_id": claim_id,
        "payment_id": payment_id,
        "pack": pack_json(&pack),
        "quantity": quantity,
        "tokens": total_tokens,
        "expires_at": 1_799_366_400,
        "balance_micro_idr": new_balance,
        "replayed": false,
    });
    if let Some(key) = idem {
        lock(&shared.pay.idempotency).insert(key, receipt.clone());
    }
    ok_json(&receipt)
}

fn handle_payment(shared: &Shared, id: &str) -> (StatusCode, Response) {
    let polls_needed = *lock(&shared.pay.polls_before_done);
    let terminal = lock(&shared.pay.terminal_status).clone();
    let mut credit_topup: Option<i64> = None;
    let mut activate_plan: Option<String> = None;

    let snapshot = {
        let mut payments = lock(&shared.pay.payments);
        let Some(p) = payments.get_mut(id) else {
            return pay_error(
                StatusCode::NOT_FOUND,
                "not_found",
                SERVER_SECRET_MESSAGE,
                None,
            );
        };
        if p.status == "pending" {
            p.polls += 1;
            if p.polls >= polls_needed {
                p.status = terminal.clone();
                if p.status == "paid" {
                    p.paid_at = Some(1_796_809_800);
                    if p.kind == "topup" {
                        credit_topup = Some(p.amount_idr);
                    } else if let Some(ref pid) = p.plan_id {
                        activate_plan = Some(pid.clone());
                    }
                }
            }
        }
        p.clone()
    };

    if let Some(amount) = credit_topup {
        *lock(&shared.pay.balance_micro_idr) += amount.saturating_mul(1_000_000);
    }
    if let Some(plan_id) = activate_plan {
        let mut plans = lock(&shared.pay.plans);
        for p in plans.iter_mut() {
            p.current = p.id == plan_id;
        }
    }

    ok_json(&json!({
        "id": snapshot.id,
        "status": snapshot.status,
        "amount_idr": snapshot.amount_idr,
        "kind": snapshot.kind,
        "plan_name": snapshot.plan_name,
        "paid_at": snapshot.paid_at,
        "expires_at": snapshot.expires_at,
        "qris": snapshot.qris,
    }))
}

fn pay_error(
    status: StatusCode,
    code: &str,
    message: &str,
    retry_after: Option<u64>,
) -> (StatusCode, Response) {
    let body = json!({
        "error": {
            "message": message,
            "type": code,
            "code": code,
        }
    });
    let mut r = ok_json(&body).1;
    *r.status_mut() = status;
    if let Some(secs) = retry_after {
        if let Ok(val) = HeaderValue::from_str(&secs.to_string()) {
            r.headers_mut().insert("retry-after", val);
        }
    }
    (status, r)
}
