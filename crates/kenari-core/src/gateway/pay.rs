//! Account payment endpoints: top-up, plans, packs and payment status.
//!
//! Every route authenticates with `Authorization: Bearer <key>` using the stored login key.
//! Server error bodies carry `{"error": {"message", "type", "code"}}`; only `code` (and
//! `Retry-After` on HTTP 429) is kept here so the CLI words every error from its own catalog
//! and never prints the server's message. The one exception is `below_minimum`, whose message
//! names the server's minimum: it is kept, stripped of control characters, redacted and capped,
//! as [`PayError::Api`]'s `detail`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{cause, encode_query, Client};
use crate::redact::redact_capped;
use crate::{Error, Result};

/// Most characters of a transport or parse detail kept in [`PayError`].
const DETAIL_CAP: usize = 200;

/// Why a payment gateway request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayError {
    /// No login key is available.
    NoKey,
    /// The gateway could not be reached, timed out, or the body could not be read.
    Unreachable(String),
    /// HTTP 401: the gateway rejected the credential.
    Unauthorized,
    /// Another non-2xx response. Only the server's `code` and optional `Retry-After`
    /// delay are preserved; the server's `message` is deliberately discarded, except for
    /// `below_minimum` (see [`DETAIL_CODES`]), where it is the `detail`.
    Api {
        status: u16,
        code: Option<String>,
        retry_after_secs: Option<u64>,
        detail: Option<String>,
    },
    /// HTTP 200 whose body did not match the documented JSON shape.
    BadReply(String),
}

/// Error codes whose server message is kept as [`PayError::Api`]'s `detail`: the message of
/// `below_minimum` names the server's minimum amount.
pub const DETAIL_CODES: &[&str] = &["below_minimum"];

/// Invoice returned by `POST /v1/account/topup` and `POST /v1/account/plans/{id}/buy`
/// (with `pay_from_balance: false`). A crypto invoice (`method: "crypto"`) has no `qris` and
/// carries `amount_usd`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Invoice {
    pub id: String,
    /// `"qris"` or `"crypto"`; absent from older servers, which only made QRIS invoices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub amount_idr: i64,
    /// The USD amount of a crypto invoice, as the decimal string the server sends (`"12.34"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_usd: Option<String>,
    pub status: PaymentStatus,
    /// The QRIS payload, or `None` when the invoice is paid on its `pay_url` page only.
    #[serde(default)]
    pub qris: Option<String>,
    /// Unix seconds, or `None` when the invoice has no expiry.
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_idr: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_paid_idr: Option<i64>,
    pub pay_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
}

impl Invoice {
    /// What the person pays: `total_paid_idr` when the gateway includes a fee, else `amount_idr`.
    pub fn payable_idr(&self) -> i64 {
        self.total_paid_idr.unwrap_or(self.amount_idr)
    }
}

/// Which address family a deposit address belongs to, for
/// `POST /v1/account/crypto/deposit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepositFamily {
    Evm,
    Solana,
}

impl DepositFamily {
    /// The family named by a network's `family` field, case-insensitively.
    pub fn parse(name: &str) -> Option<DepositFamily> {
        if name.eq_ignore_ascii_case("evm") {
            Some(DepositFamily::Evm)
        } else if name.eq_ignore_ascii_case("solana") {
            Some(DepositFamily::Solana)
        } else {
            None
        }
    }

    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            DepositFamily::Evm => "evm",
            DepositFamily::Solana => "solana",
        }
    }
}

/// A decimal amount the server sends either as a JSON string (`"12.5"`) or a number. It is
/// kept exactly as sent, so `--json` prints the wire shape back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Decimal {
    Text(String),
    Number(serde_json::Number),
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Decimal::Text(text) => f.write_str(text),
            Decimal::Number(number) => write!(f, "{number}"),
        }
    }
}

/// `GET` and `POST /v1/account/crypto/deposit`: the deposit panel.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct DepositPanel {
    /// Whose balance a deposit credits: always `"personal"` today.
    #[serde(default)]
    pub credit_to: String,
    /// The login key acts in a team workspace, while deposits credit the personal one.
    #[serde(default)]
    pub acting_in_team: bool,
    /// Rupiah per US dollar at which a deposit is credited.
    pub rate_idr_per_usd: serde_json::Number,
    /// The smallest deposit credited, in US dollars, a decimal string on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_usd: Option<Decimal>,
    #[serde(default)]
    pub networks: Vec<DepositNetwork>,
    #[serde(default)]
    pub deposits: Vec<Deposit>,
}

impl DepositPanel {
    /// [`DepositPanel::rate_idr_per_usd`] rounded to whole Rupiah.
    pub fn rate_idr(&self) -> Option<i64> {
        let rate = self.rate_idr_per_usd.as_f64()?;
        (rate.is_finite() && rate >= 0.0 && rate < i64::MAX as f64).then(|| rate.round() as i64)
    }
}

/// One network the deposit address takes. Several networks may share one address (every
/// network of a family does).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DepositNetwork {
    pub chain: String,
    pub family: String,
    pub name: String,
    #[serde(default)]
    pub tokens: Vec<DepositToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_hint_secs: Option<u64>,
    /// The person's address on this network, or `None` until one is allocated for the family.
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DepositToken {
    pub symbol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_amount: Option<Decimal>,
}

/// One deposit the gateway has seen on the person's addresses.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Deposit {
    #[serde(default)]
    pub payment_id: Option<String>,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub amount_idr: Option<i64>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub tx_hash: Option<String>,
    #[serde(default)]
    pub explorer_url: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub detected_at: Option<i64>,
}

/// `GET /v1/account/plans`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlansResponse {
    #[serde(default)]
    pub plans: Vec<PlanOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlanOffer {
    pub id: String,
    pub name: String,
    pub price_idr: i64,
    pub net_idr: i64,
    /// The exact net price in micro-rupiah (rupiah x 1,000,000): what a payment from saldo
    /// debits. `net_idr` is the QRIS invoice amount, which can be lower by under one rupiah.
    #[serde(default)]
    pub net_micro_idr: Option<i64>,
    #[serde(default)]
    pub credit_idr: i64,
    #[serde(default)]
    pub is_upgrade: bool,
    #[serde(default)]
    pub current: bool,
}

impl PlanOffer {
    /// The price a payment from saldo is shown at: the exact quote rounded up to whole rupiah,
    /// so the price the person confirms is never below what is debited.
    pub fn saldo_price_idr(&self) -> i64 {
        match self.net_micro_idr {
            Some(m) if m > 0 => (m + 999_999) / 1_000_000,
            Some(_) => 0,
            None => self.net_idr,
        }
    }
}

/// `POST /v1/account/plans/{plan_id}/buy` with `{"pay_from_balance": true}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlanSaldoReceipt {
    pub paid_from_balance: bool,
    pub plan_id: String,
}

/// `GET /v1/account/packs`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct PacksResponse {
    #[serde(default)]
    pub packs: Vec<Pack>,
    #[serde(default)]
    pub media_packs: Vec<Value>,
}

/// One model included in a [`Pack`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PackModel {
    pub model: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Pack {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub models: Vec<PackModel>,
    /// Total tokens in one pack (input, output and cache together).
    pub tokens: u64,
    #[serde(default)]
    pub duration_secs: Option<u64>,
    pub price_idr: i64,
    /// Remaining packs the account may buy right now (0 to 5), or `None` when unknown.
    #[serde(default)]
    pub can_buy: Option<u8>,
    /// Unix seconds when buying is allowed again, or `None` when not given.
    #[serde(default)]
    pub can_buy_again_at: Option<i64>,
}

/// The `expected` snapshot sent with `POST /v1/account/packs/{pack_id}/buy` so the server
/// rejects a purchase as `terms_changed` if the pack changed since it was listed.
/// Always describes one pack regardless of `quantity`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PackExpected {
    pub price_idr: i64,
    pub models: Vec<String>,
    pub tokens: u64,
    pub duration_secs: Option<u64>,
}

impl From<&Pack> for PackExpected {
    fn from(pack: &Pack) -> PackExpected {
        PackExpected {
            price_idr: pack.price_idr,
            models: pack.models.iter().map(|m| m.model.clone()).collect(),
            tokens: pack.tokens,
            duration_secs: pack.duration_secs,
        }
    }
}

fn default_pack_quantity() -> u8 {
    1
}

/// `POST /v1/account/packs/{pack_id}/buy`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PackReceipt {
    pub claim_id: String,
    #[serde(default)]
    pub payment_id: Option<String>,
    /// The pack as `GET /v1/account/packs` lists it, kept as sent.
    #[serde(default)]
    pub pack: Option<serde_json::Value>,
    #[serde(default = "default_pack_quantity")]
    pub quantity: u8,
    /// Total tokens across all packs bought together.
    #[serde(default)]
    pub tokens: u64,
    /// Unix seconds.
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub balance_micro_idr: i64,
    #[serde(default)]
    pub replayed: bool,
}

/// `GET /v1/account/payments/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Payment {
    pub id: String,
    pub status: PaymentStatus,
    pub amount_idr: i64,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub plan_name: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub paid_at: Option<i64>,
    /// Unix seconds.
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub qris: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentStatus {
    Pending,
    Paid,
    Expired,
    Failed,
    #[serde(other)]
    Unknown,
}

/// A fresh RFC 4122 UUID v4 from OS randomness, for pack purchase idempotency keys.
pub fn uuid_v4() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| Error::msg(format!("cannot read random bytes from the OS: {e}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ))
}

fn unreachable(error: ureq::Error) -> PayError {
    PayError::Unreachable(redact_capped(&cause(&error), DETAIL_CAP))
}

fn parse_error_code(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error")?.get("code")?.as_str().map(str::to_string))
        .filter(|c| !c.is_empty())
}

/// The server's message for a code in [`DETAIL_CODES`]: control characters dropped (no
/// terminal escapes), whitespace collapsed, redacted and capped. `None` for any other code.
fn parse_error_detail(body: &str, code: Option<&str>) -> Option<String> {
    if !code.is_some_and(|c| DETAIL_CODES.contains(&c)) {
        return None;
    }
    let message = serde_json::from_str::<Value>(body)
        .ok()?
        .get("error")?
        .get("message")?
        .as_str()?
        .to_string();
    let cleaned: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then(|| redact_capped(&collapsed, DETAIL_CAP))
}

fn parse_retry_after(response: &ureq::http::Response<ureq::Body>) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

impl Client {
    fn pay_call<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: Option<&Value>,
    ) -> std::result::Result<T, PayError> {
        let Some(key) = self.key.as_ref() else {
            return Err(PayError::NoKey);
        };
        let url = self.url(path);
        let auth = format!("Bearer {}", key.expose());
        let response = match body {
            None => self
                .agent
                .get(&url)
                .header("accept", "application/json")
                .header("authorization", &auth)
                .call(),
            Some(payload) => self
                .agent
                .post(&url)
                .header("accept", "application/json")
                .header("authorization", &auth)
                .send_json(payload),
        };
        let mut response = response.map_err(unreachable)?;
        let status = response.status().as_u16();
        let retry_after_secs = parse_retry_after(&response);
        let text = response.body_mut().read_to_string().map_err(unreachable)?;
        if status == 401 {
            return Err(PayError::Unauthorized);
        }
        if !(200..300).contains(&status) {
            let code = parse_error_code(&text);
            let detail = parse_error_detail(&text, code.as_deref());
            return Err(PayError::Api {
                status,
                code,
                retry_after_secs,
                detail,
            });
        }
        serde_json::from_str(&text)
            .map_err(|e| PayError::BadReply(redact_capped(&e.to_string(), DETAIL_CAP)))
    }

    /// `POST /v1/account/topup` with `{"amount_idr": n}`.
    pub fn topup(&self, amount_idr: i64) -> std::result::Result<Invoice, PayError> {
        self.pay_call(
            "/v1/account/topup",
            Some(&json!({ "amount_idr": amount_idr })),
        )
    }

    /// `POST /v1/account/topup` with `{"amount_idr": n, "method": "crypto"}`: an invoice for
    /// the coins the deposit address does not take, paid on the `pay_url` page.
    pub fn topup_crypto(&self, amount_idr: i64) -> std::result::Result<Invoice, PayError> {
        self.pay_call(
            "/v1/account/topup",
            Some(&json!({ "amount_idr": amount_idr, "method": "crypto" })),
        )
    }

    /// `GET /v1/account/crypto/deposit`: the deposit panel. Allocates nothing.
    pub fn crypto_deposit(&self) -> std::result::Result<DepositPanel, PayError> {
        self.pay_call("/v1/account/crypto/deposit", None)
    }

    /// `POST /v1/account/crypto/deposit` with `{"family": ...}`: shows the person's address
    /// for that family, allocating it the first time, and answers the same panel.
    pub fn crypto_deposit_allocate(
        &self,
        family: DepositFamily,
    ) -> std::result::Result<DepositPanel, PayError> {
        self.pay_call(
            "/v1/account/crypto/deposit",
            Some(&json!({ "family": family.as_str() })),
        )
    }

    /// `GET /v1/account/plans`.
    pub fn plans(&self) -> std::result::Result<PlansResponse, PayError> {
        self.pay_call("/v1/account/plans", None)
    }

    /// `POST /v1/account/plans/{plan_id}/buy` with `{"pay_from_balance": false}`.
    pub fn buy_plan_qris(&self, plan_id: &str) -> std::result::Result<Invoice, PayError> {
        let path = format!("/v1/account/plans/{}/buy", encode_query(plan_id));
        self.pay_call(&path, Some(&json!({ "pay_from_balance": false })))
    }

    /// `POST /v1/account/plans/{plan_id}/buy` with `{"pay_from_balance": true}`.
    pub fn buy_plan_saldo(&self, plan_id: &str) -> std::result::Result<PlanSaldoReceipt, PayError> {
        let path = format!("/v1/account/plans/{}/buy", encode_query(plan_id));
        self.pay_call(&path, Some(&json!({ "pay_from_balance": true })))
    }

    /// `GET /v1/account/packs`.
    pub fn packs(&self) -> std::result::Result<PacksResponse, PayError> {
        self.pay_call("/v1/account/packs", None)
    }

    /// `POST /v1/account/packs/{pack_id}/buy`.
    pub fn buy_pack(
        &self,
        pack_id: &str,
        idempotency_key: &str,
        quantity: u8,
        expected: &PackExpected,
    ) -> std::result::Result<PackReceipt, PayError> {
        let path = format!("/v1/account/packs/{}/buy", encode_query(pack_id));
        let payload = json!({
            "idempotency_key": idempotency_key,
            "quantity": quantity,
            "expected": expected,
        });
        self.pay_call(&path, Some(&payload))
    }

    /// `GET /v1/account/payments/{id}`.
    pub fn payment(&self, payment_id: &str) -> std::result::Result<Payment, PayError> {
        let path = format!("/v1/account/payments/{}", encode_query(payment_id));
        self.pay_call(&path, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::ApiKey;
    use crate::endpoint::Gateway;
    use crate::gateway::test_server::{Recorded, Reply, TestServer};

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    fn client_for(server: &TestServer, key: Option<&str>) -> Client {
        let gateway = Gateway::parse(&server.origin(), true).unwrap();
        Client::direct(gateway, key.map(|k| ApiKey::parse(k).unwrap()))
    }

    /// The edge shapes the gateway sends (engine `engine/static/openapi.json`, `AccountPay*`):
    /// times are unix seconds or null, `qris` may be null, a pack claim's `payment_id` may be
    /// null and its `pack` is the listed pack object.
    #[test]
    fn engine_answers_parse_with_null_and_unix_second_fields() {
        let invoice: Invoice = serde_json::from_str(
            r#"{"id":"pay_1","amount_idr":50000,"status":"pending","qris":null,"expires_at":null,"pay_url":"https://kenari.id/pay/pay_1"}"#,
        )
        .unwrap();
        assert_eq!((invoice.qris, invoice.expires_at), (None, None));
        let invoice: Invoice = serde_json::from_str(
            r#"{"id":"pay_1","amount_idr":50000,"status":"pending","qris":"000201","expires_at":1796812200,"fee_idr":350,"total_paid_idr":50350,"pay_url":"https://kenari.id/pay/pay_1"}"#,
        )
        .unwrap();
        assert_eq!(invoice.expires_at, Some(1_796_812_200));
        let payment: Payment = serde_json::from_str(
            r#"{"id":"pay_1","status":"paid","amount_idr":50000,"kind":"topup","plan_name":null,"paid_at":1796809800,"expires_at":null,"qris":null}"#,
        )
        .unwrap();
        assert_eq!(payment.paid_at, Some(1_796_809_800));
        let receipt: PackReceipt = serde_json::from_str(
            r#"{"claim_id":"cl_1","payment_id":null,"pack":{"id":"pack-1","name":"Pack 1M","models":[{"model":"glm-5-2","display_name":null}],"tokens":1000000,"duration_secs":null,"price_idr":25000,"can_buy":null,"can_buy_again_at":null},"quantity":1,"tokens":1000000,"expires_at":null,"balance_micro_idr":0,"replayed":true}"#,
        )
        .unwrap();
        assert_eq!(receipt.payment_id, None);
        assert_eq!(receipt.quantity, 1);
        assert_eq!(receipt.tokens, 1_000_000);
        assert_eq!(receipt.pack.unwrap()["name"], "Pack 1M");
    }

    #[test]
    fn uuid_v4_has_canonical_shape_and_version_bits() {
        let a = uuid_v4().unwrap();
        let b = uuid_v4().unwrap();
        assert_ne!(a, b);
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(parts.len(), 5, "{a}");
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'), "{a}");
        assert!(
            matches!(parts[3].chars().next(), Some('8' | '9' | 'a' | 'b')),
            "{a}"
        );
    }

    #[test]
    fn topup_sends_amount_and_parses_invoice() {
        let server = TestServer::start(|req: &Recorded| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, "/v1/account/topup");
            assert_eq!(
                req.header("authorization"),
                Some(format!("Bearer {KEY}").as_str())
            );
            let sent: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(sent, json!({"amount_idr": 50_000}));
            Reply::json(
                200,
                r#"{"id":"pay_1","amount_idr":50000,"status":"pending","qris":"000201","expires_at":1796812200,"fee_idr":350,"total_paid_idr":50350,"pay_url":"https://kenari.id/pay/pay_1"}"#,
            )
        });
        let invoice = client_for(&server, Some(KEY)).topup(50_000).unwrap();
        assert_eq!(invoice.id, "pay_1");
        assert_eq!(invoice.payable_idr(), 50_350);
        assert_eq!(invoice.status, PaymentStatus::Pending);
    }

    #[test]
    fn plans_and_plan_buy_cover_both_qris_and_saldo() {
        let server = TestServer::start(|req: &Recorded| {
            match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/v1/account/plans") => Reply::json(
                    200,
                    r#"{"plans":[{"id":"indie","name":"Indie","price_idr":150000,"net_idr":100000,"credit_idr":50000,"is_upgrade":true,"current":false}]}"#,
                ),
                ("POST", "/v1/account/plans/indie/buy") => {
                    let sent: Value = serde_json::from_str(&req.body).unwrap();
                    if sent["pay_from_balance"] == true {
                        Reply::json(200, r#"{"paid_from_balance":true,"plan_id":"indie"}"#)
                    } else {
                        Reply::json(
                            200,
                            r#"{"id":"pay_2","plan_id":"indie","amount_idr":100000,"status":"pending","qris":"000201","expires_at":1796812200,"pay_url":"https://kenari.id/pay/pay_2"}"#,
                        )
                    }
                }
                _ => Reply::text(404, "missing"),
            }
        });
        let client = client_for(&server, Some(KEY));
        let list = client.plans().unwrap();
        assert_eq!(list.plans.len(), 1);
        assert_eq!(list.plans[0].net_idr, 100_000);
        assert_eq!(list.plans[0].saldo_price_idr(), 100_000);
        let fractional = PlanOffer {
            net_micro_idr: Some(100_000_333_333),
            ..list.plans[0].clone()
        };
        assert_eq!(fractional.saldo_price_idr(), 100_001);

        let inv = client.buy_plan_qris("indie").unwrap();
        assert_eq!(inv.plan_id.as_deref(), Some("indie"));
        assert_eq!(inv.payable_idr(), 100_000);

        let receipt = client.buy_plan_saldo("indie").unwrap();
        assert!(receipt.paid_from_balance);
        assert_eq!(receipt.plan_id, "indie");
    }

    #[test]
    fn packs_and_pack_buy_send_idempotency_key_quantity_and_expected() {
        let server = TestServer::start(|req: &Recorded| {
            match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/v1/account/packs") => Reply::json(
                    200,
                    r#"{"packs":[{"id":"pack-1","name":"GLM 1M","models":[{"model":"glm-5-2","display_name":"GLM 5.2"},{"model":"glm-5-1","display_name":null}],"tokens":1000000,"duration_secs":2592000,"price_idr":25000,"can_buy":5,"can_buy_again_at":null}],"media_packs":[]}"#,
                ),
                ("POST", "/v1/account/packs/pack-1/buy") => {
                    let sent: Value = serde_json::from_str(&req.body).unwrap();
                    assert_eq!(sent["idempotency_key"], "idem-1");
                    assert_eq!(sent["quantity"], 3);
                    assert_eq!(
                        sent["expected"],
                        json!({
                            "price_idr": 25_000,
                            "models": ["glm-5-2", "glm-5-1"],
                            "tokens": 1_000_000,
                            "duration_secs": 2_592_000,
                        })
                    );
                    Reply::json(
                        200,
                        r#"{"claim_id":"cl_1","payment_id":"pay_3","pack":{"id":"pack-1","name":"GLM 1M"},"quantity":3,"tokens":3000000,"expires_at":1799366400,"balance_micro_idr":25000000000,"replayed":false}"#,
                    )
                }
                _ => Reply::text(404, "missing"),
            }
        });
        let client = client_for(&server, Some(KEY));
        let listed = client.packs().unwrap();
        let pack = &listed.packs[0];
        assert_eq!(pack.models.len(), 2);
        assert_eq!(pack.models[0].model, "glm-5-2");
        assert_eq!(pack.models[1].display_name, None);
        assert_eq!(pack.tokens, 1_000_000);
        assert_eq!(pack.can_buy, Some(5));
        assert_eq!(pack.can_buy_again_at, None);
        let expected = PackExpected::from(pack);
        let receipt = client.buy_pack(&pack.id, "idem-1", 3, &expected).unwrap();
        assert_eq!(receipt.claim_id, "cl_1");
        assert_eq!(receipt.quantity, 3);
        assert_eq!(receipt.tokens, 3_000_000);
        assert_eq!(receipt.expires_at, Some(1_799_366_400));
        assert_eq!(receipt.balance_micro_idr, 25_000_000_000);
        assert!(!receipt.replayed);
    }

    #[test]
    fn payment_status_and_api_errors_extract_code_and_retry_after() {
        let server = TestServer::start(|req: &Recorded| match req.target.as_str() {
            "/v1/account/payments/pay_ok" => Reply::json(
                200,
                r#"{"id":"pay_ok","status":"paid","amount_idr":50000,"kind":"topup","plan_name":null,"paid_at":1796809800,"expires_at":1796812200,"qris":null}"#,
            ),
            "/v1/account/payments/pay_429" => {
                let body = r#"{"error":{"message":"never show this","type":"rate_limit","code":"rate_limited"}}"#;
                Reply {
                    status: 429,
                    headers: vec![
                        ("content-type".into(), "application/json".into()),
                        ("retry-after".into(), "12".into()),
                    ],
                    body: body.into(),
                    delay: std::time::Duration::ZERO,
                }
            }
            "/v1/account/payments/pay_401" => Reply::text(401, "invalid key"),
            _ => Reply::json(
                404,
                r#"{"error":{"message":"not found secret","type":"not_found","code":"not_found"}}"#,
            ),
        });
        let client = client_for(&server, Some(KEY));
        let paid = client.payment("pay_ok").unwrap();
        assert_eq!(paid.status, PaymentStatus::Paid);

        let err = client.payment("pay_429").unwrap_err();
        assert_eq!(
            err,
            PayError::Api {
                status: 429,
                code: Some("rate_limited".to_string()),
                retry_after_secs: Some(12),
                detail: None,
            }
        );

        assert_eq!(
            client.payment("pay_401").unwrap_err(),
            PayError::Unauthorized
        );
        assert_eq!(
            client.payment("pay_missing").unwrap_err(),
            PayError::Api {
                status: 404,
                code: Some("not_found".to_string()),
                retry_after_secs: None,
                detail: None,
            }
        );
        assert_eq!(
            client_for(&server, None).payment("pay_ok").unwrap_err(),
            PayError::NoKey
        );
    }

    #[test]
    fn topup_crypto_sends_method_and_parses_an_invoice_without_qris() {
        let server = TestServer::start(|req: &Recorded| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, "/v1/account/topup");
            let sent: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(sent, json!({"amount_idr": 50_000, "method": "crypto"}));
            Reply::json(
                200,
                r#"{"id":"pay_c","method":"crypto","amount_idr":50000,"amount_usd":"2.86","status":"pending","expires_at":null,"pay_url":"https://kenari.id/pay/pay_c","qris":null,"extra":1}"#,
            )
        });
        let invoice = client_for(&server, Some(KEY)).topup_crypto(50_000).unwrap();
        assert_eq!(invoice.method.as_deref(), Some("crypto"));
        assert_eq!(invoice.amount_usd.as_deref(), Some("2.86"));
        assert_eq!(invoice.qris, None);
        assert_eq!(invoice.expires_at, None);
        let back = serde_json::to_value(&invoice).unwrap();
        assert_eq!(back["qris"], Value::Null);
        assert_eq!(back["method"], "crypto");
    }

    #[test]
    fn crypto_deposit_reads_the_panel_and_allocate_sends_the_family() {
        let panel = r#"{"credit_to":"personal","acting_in_team":true,"rate_idr_per_usd":17500,"min_usd":"1","networks":[{"chain":"base","family":"evm","name":"Base","tokens":[{"symbol":"USDC","min_amount":"1"},{"symbol":"USDT","min_amount":1.5}],"confirm_hint_secs":60,"address":ADDR}],"deposits":[{"payment_id":"pay_d","network":"base","token":"USDC","amount":"10","amount_idr":175000,"state":"credited","tx_hash":"0xab","explorer_url":"https://basescan.org/tx/0xab","detected_at":1796806800,"new_field":true}],"unknown":[]}"#;
        let server = TestServer::start(move |req: &Recorded| {
            match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/v1/account/crypto/deposit") => {
                    Reply::json(200, &panel.replace("ADDR", "null"))
                }
                ("POST", "/v1/account/crypto/deposit") => {
                    let sent: Value = serde_json::from_str(&req.body).unwrap();
                    assert_eq!(sent, json!({"family": "evm"}));
                    Reply::json(200, &panel.replace("ADDR", "\"0xabc\""))
                }
                _ => Reply::text(404, "missing"),
            }
        });
        let client = client_for(&server, Some(KEY));
        let shown = client.crypto_deposit().unwrap();
        assert!(shown.acting_in_team);
        assert_eq!(shown.rate_idr(), Some(17_500));
        assert_eq!(shown.networks[0].address, None);
        assert_eq!(
            shown.networks[0].tokens[1]
                .min_amount
                .as_ref()
                .unwrap()
                .to_string(),
            "1.5"
        );
        let back = serde_json::to_value(&shown).unwrap();
        assert_eq!(back["rate_idr_per_usd"], json!(17500));
        assert_eq!(back["min_usd"], json!("1"));
        assert_eq!(back["networks"][0]["tokens"][0]["min_amount"], json!("1"));
        assert_eq!(back["networks"][0]["tokens"][1]["min_amount"], json!(1.5));
        assert_eq!(back["networks"][0]["address"], Value::Null);

        let allocated = client.crypto_deposit_allocate(DepositFamily::Evm).unwrap();
        assert_eq!(allocated.networks[0].address.as_deref(), Some("0xabc"));
        assert_eq!(allocated.deposits[0].amount_idr, Some(175_000));
        assert_eq!(DepositFamily::parse("EVM"), Some(DepositFamily::Evm));
        assert_eq!(DepositFamily::parse("solana"), Some(DepositFamily::Solana));
        assert_eq!(DepositFamily::parse("btc"), None);
    }

    #[test]
    fn only_below_minimum_keeps_the_server_message_cleaned_and_capped() {
        let server = TestServer::start(|req: &Recorded| match req.target.as_str() {
            "/v1/account/topup" => {
                let sent: Value = serde_json::from_str(&req.body).unwrap();
                if sent["amount_idr"] == 1_000 {
                    Reply::json(
                        400,
                        r#"{"error":{"message":"Minimum crypto top-up is\u001b[31m Rp20,000\n","type":"invalid_request_error","code":"below_minimum"}}"#,
                    )
                } else {
                    Reply::json(
                        400,
                        r#"{"error":{"message":"never show this","type":"invalid_request_error","code":"invalid_request"}}"#,
                    )
                }
            }
            _ => Reply::text(404, "missing"),
        });
        let client = client_for(&server, Some(KEY));
        let PayError::Api { code, detail, .. } = client.topup_crypto(1_000).unwrap_err() else {
            panic!("expected an API error");
        };
        assert_eq!(code.as_deref(), Some("below_minimum"));
        assert_eq!(
            detail.as_deref(),
            Some("Minimum crypto top-up is [31m Rp20,000")
        );
        let PayError::Api { code, detail, .. } = client.topup_crypto(2_000).unwrap_err() else {
            panic!("expected an API error");
        };
        assert_eq!(code.as_deref(), Some("invalid_request"));
        assert_eq!(detail, None);
    }
}
