//! Account payment endpoints: top-up, plans, packs and payment status.
//!
//! All seven routes authenticate with `Authorization: Bearer <key>` using the stored
//! login key. Server error bodies carry `{"error": {"message", "type", "code"}}`; only
//! `code` (and `Retry-After` on HTTP 429) is kept here so the CLI words every error from
//! its own catalog and never prints the server's message.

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
    /// delay are preserved; the server's `message` is deliberately discarded.
    Api {
        status: u16,
        code: Option<String>,
        retry_after_secs: Option<u64>,
    },
    /// HTTP 200 whose body did not match the documented JSON shape.
    BadReply(String),
}

/// Invoice returned by `POST /v1/account/topup` and `POST /v1/account/plans/{id}/buy`
/// (with `pay_from_balance: false`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Invoice {
    pub id: String,
    pub amount_idr: i64,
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Pack {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    pub price_idr: i64,
}

/// The `expected` snapshot sent with `POST /v1/account/packs/{pack_id}/buy` so the server
/// rejects a purchase as `terms_changed` if the pack changed since it was listed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PackExpected {
    pub price_idr: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl From<&Pack> for PackExpected {
    fn from(pack: &Pack) -> PackExpected {
        PackExpected {
            price_idr: pack.price_idr,
            input_tokens: pack.input_tokens,
            output_tokens: pack.output_tokens,
            duration_secs: pack.duration_secs,
            model: pack.model.clone(),
        }
    }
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
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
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
            return Err(PayError::Api {
                status,
                code: parse_error_code(&text),
                retry_after_secs,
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
        expected: &PackExpected,
    ) -> std::result::Result<PackReceipt, PayError> {
        let path = format!("/v1/account/packs/{}/buy", encode_query(pack_id));
        let payload = json!({
            "idempotency_key": idempotency_key,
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
            r#"{"claim_id":"cl_1","payment_id":null,"pack":{"id":"pack-1","name":"Pack 1M","model":"glm-5-2","display_name":null,"input_tokens":1000000,"output_tokens":250000,"duration_secs":null,"price_idr":25000},"input_tokens":1000000,"output_tokens":250000,"expires_at":null,"balance_micro_idr":0,"replayed":true}"#,
        )
        .unwrap();
        assert_eq!(receipt.payment_id, None);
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
    fn packs_and_pack_buy_send_idempotency_key_and_expected() {
        let server = TestServer::start(|req: &Recorded| {
            match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/v1/account/packs") => Reply::json(
                    200,
                    r#"{"packs":[{"id":"pack-1","name":"glm-1m","model":"glm-5-2","display_name":"GLM 1M","input_tokens":1000000,"output_tokens":250000,"duration_secs":2592000,"price_idr":25000}],"media_packs":[]}"#,
                ),
                ("POST", "/v1/account/packs/pack-1/buy") => {
                    let sent: Value = serde_json::from_str(&req.body).unwrap();
                    assert_eq!(sent["idempotency_key"], "idem-1");
                    assert_eq!(sent["expected"]["price_idr"], 25_000);
                    assert_eq!(sent["expected"]["model"], "glm-5-2");
                    Reply::json(
                        200,
                        r#"{"claim_id":"cl_1","payment_id":"pay_3","pack":{"id":"pack-1","name":"Pack 1M"},"input_tokens":1000000,"output_tokens":250000,"expires_at":1799366400,"balance_micro_idr":25000000000,"replayed":false}"#,
                    )
                }
                _ => Reply::text(404, "missing"),
            }
        });
        let client = client_for(&server, Some(KEY));
        let listed = client.packs().unwrap();
        let pack = &listed.packs[0];
        let expected = PackExpected::from(pack);
        let receipt = client.buy_pack(&pack.id, "idem-1", &expected).unwrap();
        assert_eq!(receipt.claim_id, "cl_1");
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
            }
        );
        assert_eq!(
            client_for(&server, None).payment("pay_ok").unwrap_err(),
            PayError::NoKey
        );
    }
}
