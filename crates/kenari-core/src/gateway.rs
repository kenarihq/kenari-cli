//! HTTP client for the gateway's account and catalog endpoints. DESIGN.md §6, §8.
//!
//! Blocking client (`ureq` 3 with rustls; no OpenSSL so musl builds stay static).
//! Every request sends `User-Agent: kenari/<version> (<os>; <arch>)`.
//! Timeouts: connect 5 s, total 10 s for catalog and account calls.
//! 401/403 map to [`crate::Error::Unauthorized`]; other non-2xx to a message naming
//! the status; network failures to `cannot reach <origin>: <cause>`.
//!
//! Endpoints used in M1:
//! - `GET /v1/models` (public; send the key when we have one)
//! - the loopback OAuth/PKCE login used by kenarihq/cli `src/oauth.js` and
//!   `exchangeCode` in `src/cli.js` (port it exactly)
//! - `GET /v1/account/balance` and `GET /v1/account/quota` for `kenari whoami`. The
//!   gateway documents no identity endpoint (no name or email), so "who am I" is the
//!   masked key, the plan and the balance.
//! - `GET /v1/tools` and `tools/call` over `POST /mcp` for `kenari tools` and `kenari tool`
//!   (the `tools` module), with longer limits of their own.
//!
//! Redirects are never followed: the gateway does not redirect, and following one
//! would send the key to whatever host the response names.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::CatalogFetcher;
use crate::credentials::{ApiKey, KEYS_URL};
use crate::endpoint::Gateway;
use crate::redact::redact_capped;
use crate::{Error, Result};

mod pay;
mod tools;
pub use pay::{
    uuid_v4, Decimal, Deposit, DepositFamily, DepositNetwork, DepositPanel, DepositToken, Invoice,
    Pack, PackExpected, PackModel, PackReceipt, PacksResponse, PayError, Payment, PaymentStatus,
    PlanOffer, PlanSaldoReceipt, PlansResponse, DETAIL_CODES,
};
pub use tools::ToolError;

/// What went wrong with a request, for a person: `timed out`, or the transport's own words.
/// Every caller redacts it (an [`Error`] does on construction, a [`ToolError`] where it is made).
fn cause(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => "timed out".to_string(),
        other => other.to_string(),
    }
}

/// The verbs the account endpoints use.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Verb {
    Get,
    Post,
    Delete,
}

/// Most characters of a gateway's own message that reach an error.
const DETAIL_CAP: usize = 200;
const LOGIN_AGAIN: &str = "Run: kenari login to start over";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(10);

/// `kenari/<version> (<os>; <arch>)`, e.g. `kenari/0.1.0 (linux; x86_64)`.
pub fn user_agent() -> String {
    format!(
        "kenari/{} ({}; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    connect: Duration,
    total: Duration,
}

pub struct Client {
    agent: ureq::Agent,
    gateway: Gateway,
    key: Option<ApiKey>,
    /// The `X-Kenari-Client` value the tool requests send ([`Client::with_attribution`]).
    attribution: Option<String>,
}

impl Client {
    /// `key` is sent as a bearer token when present. Honors `HTTPS_PROXY`/`ALL_PROXY`
    /// from the environment, which people behind corporate proxies need.
    pub fn new(gateway: Gateway, key: Option<ApiKey>) -> Client {
        Client::build(
            gateway,
            key,
            true,
            Timeouts {
                connect: CONNECT_TIMEOUT,
                total: TOTAL_TIMEOUT,
            },
        )
    }

    /// A client that ignores proxy variables in the environment, for tests that talk to
    /// 127.0.0.1 and must not depend on the developer's shell.
    #[cfg(test)]
    pub(crate) fn direct(gateway: Gateway, key: Option<ApiKey>) -> Client {
        Client::build(
            gateway,
            key,
            false,
            Timeouts {
                connect: CONNECT_TIMEOUT,
                total: TOTAL_TIMEOUT,
            },
        )
    }

    /// [`Client::new`] with the limits the caller chooses. For the quiet retries every
    /// command makes (a pending revoke): they must not hold a command up for ten seconds.
    pub fn with_timeouts(
        gateway: Gateway,
        key: Option<ApiKey>,
        connect: Duration,
        total: Duration,
    ) -> Client {
        Client::build(gateway, key, true, Timeouts { connect, total })
    }

    fn build(
        gateway: Gateway,
        key: Option<ApiKey>,
        proxy_from_env: bool,
        timeouts: Timeouts,
    ) -> Client {
        let mut config = ureq::Agent::config_builder()
            .timeout_connect(Some(timeouts.connect))
            .timeout_global(Some(timeouts.total))
            // Statuses are mapped by `check` so the messages are ours.
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .user_agent(user_agent());
        if !proxy_from_env {
            config = config.proxy(None);
        }
        Client {
            agent: config.build().into(),
            gateway,
            key,
            attribution: None,
        }
    }

    pub fn gateway(&self) -> &Gateway {
        &self.gateway
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.gateway.origin())
    }

    fn unreachable(&self, error: &ureq::Error) -> Error {
        Error::msg(format!(
            "cannot reach {}: {}",
            self.gateway.origin(),
            cause(error)
        ))
    }

    /// GET `path` as JSON. `what` names the thing in errors ("catalog", "account").
    fn get_json(&self, path: &str, what: &str, key: Option<&ApiKey>) -> Result<Value> {
        let mut request = self
            .agent
            .get(&self.url(path))
            .header("accept", "application/json");
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {}", key.expose()));
        }
        let mut response = request.call().map_err(|e| self.unreachable(&e))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| self.unreachable(&e))?;
        check(status, &body, what)?;
        serde_json::from_str(&body)
            .map_err(|_| Error::msg(format!("Kenari {what} response is not valid JSON")))
    }

    /// Whether this client sends a key.
    pub(crate) fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// One authenticated request to an account path, answered as `(status, body)` whatever
    /// the status is. `Err` is the cause when the gateway could not be reached or the body
    /// could not be read. A redirect is not followed (the key would go with it).
    pub(crate) fn account_call(
        &self,
        verb: Verb,
        path: &str,
        body: Option<&Value>,
    ) -> std::result::Result<(u16, String), String> {
        let Some(key) = self.key.as_ref() else {
            return Err("no login key".to_string());
        };
        let url = self.url(path);
        let auth = format!("Bearer {}", key.expose());
        let why = |e: ureq::Error| cause(&e);
        let result = match verb {
            Verb::Get => self
                .agent
                .get(&url)
                .header("accept", "application/json")
                .header("authorization", &auth)
                .call(),
            Verb::Delete => self
                .agent
                .delete(&url)
                .header("accept", "application/json")
                .header("authorization", &auth)
                .call(),
            Verb::Post => self
                .agent
                .post(&url)
                .header("accept", "application/json")
                .header("authorization", &auth)
                .send_json(body.unwrap_or(&Value::Null)),
        };
        let mut response = result.map_err(why)?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(why)?;
        Ok((status, text))
    }

    /// The raw `GET /v1/models` body. Public: the key is sent when we have one so the
    /// gateway can tailor the list, and a client with no key still works.
    pub fn models(&self) -> Result<Value> {
        self.get_json("/v1/models", "catalog", self.key.as_ref())
    }

    fn account<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let key = self.key.as_ref().ok_or(Error::LoginRequired)?;
        let body = self.get_json(path, "account", Some(key))?;
        serde_json::from_value(body).map_err(|e| {
            Error::msg(format!(
                "Kenari account response is not what was documented: {e}"
            ))
        })
    }

    /// `GET /v1/account/balance`.
    pub fn balance(&self) -> Result<Balance> {
        self.account("/v1/account/balance")
    }

    /// `GET /v1/account/quota`.
    pub fn quota(&self) -> Result<Quota> {
        self.account("/v1/account/quota")
    }

    /// `GET /v1/usage?start=<unix>&end=<unix>&api_key_id=<id>`.
    /// Returns the `total` summary only on HTTP 200 with the documented JSON shape.
    pub fn usage(&self, start: i64, end: i64, api_key_id: &str) -> Result<UsageTotal> {
        if !self.has_key() {
            return Err(Error::LoginRequired);
        }
        let path = format!(
            "/v1/usage?start={start}&end={end}&api_key_id={}",
            encode_query(api_key_id)
        );
        let (status, body) = self.account_call(Verb::Get, &path, None).map_err(|cause| {
            Error::msg(format!("cannot reach {}: {cause}", self.gateway.origin()))
        })?;
        if status != 200 {
            check(status, &body, "usage")?;
            return Err(Error::msg(format!("Kenari usage error (HTTP {status})")));
        }
        let parsed: UsageResponse = serde_json::from_str(&body).map_err(|e| {
            Error::msg(format!(
                "Kenari usage response is not what was documented: {e}"
            ))
        })?;
        Ok(parsed.total)
    }

    /// What `kenari whoami` shows: the gateway, the masked key, the balance and the plan.
    pub fn whoami(&self) -> Result<Whoami> {
        let key = self.key.as_ref().ok_or(Error::LoginRequired)?;
        Ok(Whoami {
            gateway: self.gateway.origin(),
            key: key.masked(),
            balance: self.balance()?,
            quota: self.quota()?,
        })
    }

    /// The last step of the loopback login: trade the one-time `code` and the PKCE
    /// `verifier` for a key. `POST /api/cli-auth/token` with `{code, verifier}`.
    ///
    /// A failing status carries the gateway's own plain-text reason ("code expired"),
    /// which is what the person needs to see. It is shown, but redacted and capped at
    /// 200 characters (a proxy page or a diagnostic can echo anything, including the
    /// key), and followed by what to do next.
    pub fn exchange_cli_code(&self, code: &str, verifier: &str) -> Result<CliGrant> {
        let payload = serde_json::json!({ "code": code, "verifier": verifier });
        let mut response = self
            .agent
            .post(&self.url("/api/cli-auth/token"))
            .send_json(&payload)
            .map_err(|e| self.unreachable(&e))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| self.unreachable(&e))?;
        if !(200..300).contains(&status) {
            let message = redact_capped(body.trim(), DETAIL_CAP);
            return Err(if message.is_empty() {
                Error::msg(format!("login failed (HTTP {status}). {LOGIN_AGAIN}"))
            } else {
                Error::msg(format!(
                    "login failed (HTTP {status}): {message}. {LOGIN_AGAIN}"
                ))
            });
        }
        let grant: GrantWire = serde_json::from_str(&body)
            .map_err(|_| Error::msg("Kenari login response is not valid JSON"))?;
        let key = ApiKey::parse(&grant.key).map_err(|_| {
            Error::msg(format!(
                "Kenari returned a key that does not look right. Create one at {KEYS_URL}"
            ))
        })?;
        Ok(CliGrant {
            key,
            prefix: grant.prefix.filter(|p| !p.is_empty()),
        })
    }
}

impl CatalogFetcher for Client {
    fn fetch_models(&self) -> Result<Value> {
        self.models()
    }

    fn gateway(&self) -> String {
        self.gateway.origin()
    }
}

/// Map a non-2xx status to the right error. 401 and 403 mean the credential is the
/// problem (`kenari login` fixes it) except the two documented 403 codes that mean the
/// key is fine but may not read the account, where re-logging in would loop forever.
fn check(status: u16, body: &str, what: &str) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let field = |name: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(|e| e.get(name))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    if status == 403 && what == "account" {
        if let Some(code) = field("code")
            .filter(|c| c == "restricted_key_not_allowed" || c == "shared_key_not_allowed")
        {
            let kind = if code.starts_with("shared") {
                "shared"
            } else {
                "restricted"
            };
            return Err(Error::msg(format!(
                "this is a {kind} key, which cannot read account details. \
                 Use an unrestricted key from your own account: {KEYS_URL}"
            )));
        }
    }
    if status == 401 || status == 403 {
        return Err(Error::Unauthorized { status });
    }
    let detail = field("message")
        .map(|m| redact_capped(m.trim(), DETAIL_CAP))
        .filter(|m| !m.is_empty())
        .map(|m| format!(": {m}"))
        .unwrap_or_default();
    let hint = if status == 429 || status >= 500 {
        "Try again in a minute, or run: kenari status"
    } else {
        "Check the gateway and your key with: kenari status"
    };
    Err(Error::msg(format!(
        "Kenari {what} error (HTTP {status}){detail}. {hint}"
    )))
}

#[derive(Deserialize)]
struct GrantWire {
    key: String,
    prefix: Option<String>,
}

/// What the gateway hands back for a login code.
#[derive(Debug, Clone)]
pub struct CliGrant {
    pub key: ApiKey,
    /// The gateway's own label for the key, shown as "signed in as <prefix>".
    pub prefix: Option<String>,
}

/// `GET /v1/account/balance`. Amounts are micro-Rupiah (Rp 1 = 1,000,000).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Balance {
    pub balance_micro_idr: i64,
    pub reserved_micro_idr: i64,
    /// `balance - reserved`, never below 0: what a new request can reserve against.
    pub available_micro_idr: i64,
    #[serde(default)]
    pub currency: String,
}

/// Whole Rupiah, rounded down (also for a negative balance, which can happen when a
/// finished request cost more than its hold).
pub fn micro_idr_to_rp(micro: i64) -> i64 {
    micro.div_euclid(1_000_000)
}

/// `GET /v1/account/quota`. Both parts are `None` when they do not apply.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Quota {
    pub plan: Option<Plan>,
    pub coupon: Option<Coupon>,
    /// The used percent at which the account wants to be warned (50, 80 or 90). Absent on a
    /// gateway older than the notifications: callers then assume [`DEFAULT_ALERT_PCT`].
    #[serde(default)]
    pub alert_pct: Option<u8>,
}

/// The alert threshold of an account the gateway did not report one for. It is the
/// gateway's own default for `notify_quota_pct`.
pub const DEFAULT_ALERT_PCT: u8 = 80;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Plan {
    pub name: String,
    /// Only windows that have a ceiling are present.
    #[serde(default)]
    pub windows: Windows,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
pub struct Windows {
    pub five_hour: Option<QuotaWindow>,
    pub week: Option<QuotaWindow>,
    pub month: Option<QuotaWindow>,
}

impl Windows {
    /// `(label, window)` for each present window, shortest first.
    pub fn present(&self) -> Vec<(&'static str, &QuotaWindow)> {
        [
            ("five_hour", &self.five_hour),
            ("week", &self.week),
            ("month", &self.month),
        ]
        .into_iter()
        .filter_map(|(name, w)| w.as_ref().map(|w| (name, w)))
        .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct QuotaWindow {
    pub used_rp: i64,
    pub remaining_rp: i64,
    /// RFC 3339 UTC.
    pub resets_at: String,
    /// The window's ceiling in whole Rupiah. Absent on a gateway that does not send it.
    #[serde(default)]
    pub budget_rp: Option<i64>,
    /// `used / budget`, 0 to 1, four decimals. Absent on a gateway that does not send it.
    #[serde(default)]
    pub used_frac: Option<f64>,
}

impl QuotaWindow {
    /// The used share in basis points (1 percent = 100), 0 to 10 000, or `None` for a
    /// window with no ceiling. Taken from `used_frac` when the gateway sent it, else worked
    /// out from the Rupiah amounts. Whole basis points, so 0.29 is 2900 and not 28.99...
    pub fn used_bp(&self) -> Option<u32> {
        let frac = match self.used_frac {
            Some(f) if f.is_finite() => f,
            _ => {
                let budget = self
                    .budget_rp
                    .unwrap_or_else(|| self.used_rp.saturating_add(self.remaining_rp));
                if budget <= 0 {
                    return None;
                }
                self.used_rp as f64 / budget as f64
            }
        };
        Some((frac.clamp(0.0, 1.0) * 10_000.0).round() as u32)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Coupon {
    pub name: String,
    pub used_rp: i64,
    /// `None`: the coupon has no spending limit.
    pub remaining_rp: Option<i64>,
    /// RFC 3339 UTC.
    pub expires_at: String,
    #[serde(default)]
    pub scope_models: Vec<String>,
}

fn encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `GET /v1/usage?start=<unix>&end=<unix>&api_key_id=<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct UsageResponse {
    pub total: UsageTotal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct UsageTotal {
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub cost_micro_idr: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Whoami {
    pub gateway: String,
    /// The key, masked.
    pub key: String,
    pub balance: Balance,
    pub quota: Quota,
}

#[cfg(test)]
pub(crate) mod test_server {
    //! A one-thread HTTP/1.1 server on 127.0.0.1 that records requests and answers from
    //! a closure. Shared by the gateway and login tests; no dependency on kenari-fakegw.
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    #[derive(Debug, Clone)]
    pub struct Recorded {
        pub method: String,
        pub target: String,
        /// Lower-cased names.
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl Recorded {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }
    }

    pub struct Reply {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
        pub delay: Duration,
    }

    impl Reply {
        pub fn json(status: u16, body: &str) -> Reply {
            Reply {
                status,
                headers: vec![("content-type".into(), "application/json".into())],
                body: body.into(),
                delay: Duration::ZERO,
            }
        }
        pub fn text(status: u16, body: &str) -> Reply {
            Reply {
                status,
                headers: vec![("content-type".into(), "text/plain".into())],
                body: body.into(),
                delay: Duration::ZERO,
            }
        }
    }

    pub struct TestServer {
        pub addr: SocketAddr,
        pub requests: Arc<Mutex<Vec<Recorded>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        pub fn start(handler: impl Fn(&Recorded) -> Reply + Send + 'static) -> TestServer {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let (log, flag) = (requests.clone(), stop.clone());
            let handle = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let Some(request) = read_request(&mut stream) else {
                        continue;
                    };
                    log.lock().unwrap().push(request.clone());
                    let reply = handler(&request);
                    std::thread::sleep(reply.delay);
                    let mut head = format!(
                        "HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n",
                        reply.status,
                        reply.body.len()
                    );
                    for (k, v) in &reply.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(reply.body.as_bytes());
                }
            });
            TestServer {
                addr,
                requests,
                stop,
                handle: Some(handle),
            }
        }

        pub fn origin(&self) -> String {
            format!("http://{}", self.addr)
        }

        pub fn recorded(&self) -> Vec<Recorded> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(self.addr);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn read_request(stream: &mut TcpStream) -> Option<Recorded> {
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target) = (first.next()?.to_string(), first.next()?.to_string());
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let length = headers
            .iter()
            .find(|(k, _)| k == "content-length")
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = buf[head_end + 4..].to_vec();
        while body.len() < length {
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        Some(Recorded {
            method,
            target,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{Recorded, Reply, TestServer};
    use super::*;
    use crate::catalog::CatalogFetcher;

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    fn client_for(server: &TestServer, key: Option<&str>) -> Client {
        let gateway = Gateway::parse(&server.origin(), true).unwrap();
        Client::build(
            gateway,
            key.map(|k| ApiKey::parse(k).unwrap()),
            false,
            Timeouts {
                connect: Duration::from_secs(2),
                total: Duration::from_secs(3),
            },
        )
    }

    fn ok_models(_: &Recorded) -> Reply {
        Reply::json(200, r#"{"object":"list","data":[{"id":"glm-5-2"}]}"#)
    }

    #[test]
    fn user_agent_names_version_os_and_arch() {
        let ua = user_agent();
        assert_eq!(
            ua,
            format!(
                "kenari/{} ({}; {})",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        );
    }

    #[test]
    fn models_sends_the_user_agent_and_the_key_when_there_is_one() {
        let server = TestServer::start(ok_models);
        let body = client_for(&server, Some(KEY)).models().unwrap();
        assert_eq!(body["data"][0]["id"], "glm-5-2");
        let seen = &server.recorded()[0];
        assert_eq!(
            (seen.method.as_str(), seen.target.as_str()),
            ("GET", "/v1/models")
        );
        assert_eq!(
            seen.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(seen.header("user-agent"), Some(user_agent().as_str()));
    }

    #[test]
    fn models_without_a_key_sends_no_authorization() {
        let server = TestServer::start(ok_models);
        client_for(&server, None).models().unwrap();
        assert_eq!(server.recorded()[0].header("authorization"), None);
    }

    #[test]
    fn the_catalog_fetcher_is_the_same_call_and_names_the_origin() {
        let server = TestServer::start(ok_models);
        let client = client_for(&server, None);
        let fetcher: &dyn CatalogFetcher = &client;
        assert_eq!(fetcher.fetch_models().unwrap()["data"][0]["id"], "glm-5-2");
        assert_eq!(fetcher.gateway(), server.origin());
    }

    #[test]
    fn unauthorized_statuses_say_to_log_in() {
        for status in [401u16, 403] {
            let server = TestServer::start(move |_| Reply::text(status, "nope"));
            let err = client_for(&server, Some(KEY)).models().unwrap_err();
            assert!(
                matches!(err, Error::Unauthorized { status: s } if s == status),
                "{err:?}"
            );
            assert!(err.to_string().contains("kenari login"));
        }
    }

    #[test]
    fn other_statuses_name_the_status_and_the_gateways_message() {
        let server = TestServer::start(|_| {
            Reply::json(
                429,
                r#"{"error":{"message":"slow down","code":"free_quota_rpm"}}"#,
            )
        });
        let err = client_for(&server, None).models().unwrap_err().to_string();
        assert_eq!(
            err,
            "Kenari catalog error (HTTP 429): slow down. Try again in a minute, or run: kenari status"
        );

        let server = TestServer::start(|_| Reply::text(502, "<html>bad gateway</html>"));
        let err = client_for(&server, None).models().unwrap_err().to_string();
        assert_eq!(
            err,
            "Kenari catalog error (HTTP 502). Try again in a minute, or run: kenari status"
        );

        let server =
            TestServer::start(|_| Reply::json(404, r#"{"error":{"message":"no such route"}}"#));
        let err = client_for(&server, None).models().unwrap_err().to_string();
        assert_eq!(
            err,
            "Kenari catalog error (HTTP 404): no such route. Check the gateway and your key with: kenari status"
        );
    }

    #[test]
    fn a_redirect_is_an_error_and_the_key_is_not_sent_on() {
        let target = TestServer::start(ok_models);
        let location = format!("{}/v1/models", target.origin());
        let server = TestServer::start(move |_| {
            let mut r = Reply::text(302, "");
            r.headers.push(("location".into(), location.clone()));
            r
        });
        let err = client_for(&server, Some(KEY))
            .models()
            .unwrap_err()
            .to_string();
        assert!(err.contains("HTTP 302"), "{err}");
        assert!(
            target.recorded().is_empty(),
            "the redirect target must never be contacted"
        );
    }

    #[test]
    fn invalid_json_is_reported_not_panicked_on() {
        let server = TestServer::start(|_| Reply::text(200, "<html>captive portal</html>"));
        let err = client_for(&server, None).models().unwrap_err().to_string();
        assert_eq!(err, "Kenari catalog response is not valid JSON");
    }

    #[test]
    fn a_closed_port_says_cannot_reach_with_the_origin() {
        let server = TestServer::start(ok_models);
        let origin = server.origin();
        let client = client_for(&server, None);
        drop(server);
        let err = client.models().unwrap_err().to_string();
        assert!(
            err.starts_with(&format!("cannot reach {origin}: ")),
            "{err}"
        );
    }

    #[test]
    fn a_slow_gateway_times_out_with_a_readable_cause() {
        let server = TestServer::start(|_| {
            let mut r = Reply::json(200, "{}");
            r.delay = Duration::from_millis(1500);
            r
        });
        let gateway = Gateway::parse(&server.origin(), true).unwrap();
        let client = Client::build(
            gateway,
            None,
            false,
            Timeouts {
                connect: Duration::from_millis(500),
                total: Duration::from_millis(300),
            },
        );
        let err = client.models().unwrap_err().to_string();
        assert!(
            err.starts_with("cannot reach ") && err.ends_with("timed out"),
            "{err}"
        );
    }

    // ----- account -----

    const BALANCE: &str = r#"{"object":"account.balance","balance_micro_idr":25000000000,"reserved_micro_idr":1500000,"available_micro_idr":24998500000,"currency":"IDR"}"#;
    const QUOTA: &str = r#"{"plan":{"name":"Indie","windows":{"week":{"used_rp":12000,"remaining_rp":63000,"resets_at":"2026-10-13T07:12:00Z"},"month":{"used_rp":12000,"remaining_rp":288000,"resets_at":"2026-10-30T07:12:00Z"}}},"coupon":null}"#;

    fn account_server() -> TestServer {
        TestServer::start(|r| match r.target.as_str() {
            "/v1/account/balance" => Reply::json(200, BALANCE),
            "/v1/account/quota" => Reply::json(200, QUOTA),
            _ => Reply::text(404, "no"),
        })
    }

    #[test]
    fn balance_parses_the_documented_example() {
        let server = account_server();
        let balance = client_for(&server, Some(KEY)).balance().unwrap();
        assert_eq!(balance.balance_micro_idr, 25_000_000_000);
        assert_eq!(balance.reserved_micro_idr, 1_500_000);
        assert_eq!(balance.available_micro_idr, 24_998_500_000);
        assert_eq!(balance.currency, "IDR");
        assert_eq!(micro_idr_to_rp(balance.available_micro_idr), 24_998);
        assert_eq!(
            server.recorded()[0].header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
    }

    #[test]
    fn micro_rupiah_round_down_even_when_negative() {
        assert_eq!(micro_idr_to_rp(0), 0);
        assert_eq!(micro_idr_to_rp(999_999), 0);
        assert_eq!(micro_idr_to_rp(-1), -1);
    }

    #[test]
    fn quota_parses_windows_and_a_null_coupon() {
        let server = account_server();
        let quota = client_for(&server, Some(KEY)).quota().unwrap();
        let plan = quota.plan.unwrap();
        assert_eq!(plan.name, "Indie");
        assert!(plan.windows.five_hour.is_none());
        let labels: Vec<_> = plan.windows.present().into_iter().map(|(n, _)| n).collect();
        assert_eq!(labels, ["week", "month"]);
        assert_eq!(plan.windows.month.unwrap().remaining_rp, 288_000);
        assert!(quota.coupon.is_none());
    }

    #[test]
    fn quota_reads_the_new_fields_and_their_absence() {
        // A gateway without the notification fields: all three are `None`.
        let server = account_server();
        let quota = client_for(&server, Some(KEY)).quota().unwrap();
        let week = quota.plan.unwrap().windows.week.unwrap();
        assert_eq!(
            (quota.alert_pct, week.budget_rp, week.used_frac),
            (None, None, None)
        );

        let body = r#"{"plan":{"name":"Indie","windows":{"week":{"used_rp":15000,"remaining_rp":60000,"resets_at":"2026-10-13T07:12:00Z","budget_rp":75000,"used_frac":0.2}}},"coupon":null,"alert_pct":90}"#;
        let server = TestServer::start(move |_| Reply::json(200, body));
        let quota = client_for(&server, Some(KEY)).quota().unwrap();
        assert_eq!(quota.alert_pct, Some(90));
        let week = quota.plan.unwrap().windows.week.unwrap();
        assert_eq!((week.budget_rp, week.used_frac), (Some(75_000), Some(0.2)));
    }

    #[test]
    fn used_share_prefers_the_gateways_fraction_and_falls_back_to_rupiah() {
        let window =
            |used: i64, remaining: i64, budget: Option<i64>, frac: Option<f64>| QuotaWindow {
                used_rp: used,
                remaining_rp: remaining,
                resets_at: String::new(),
                budget_rp: budget,
                used_frac: frac,
            };
        // 0.29 * 100 is 28.999999999999996 in floating point; whole basis points keep 29.00.
        assert_eq!(window(0, 0, None, Some(0.29)).used_bp(), Some(2900));
        assert_eq!(window(1, 1, None, Some(0.8123)).used_bp(), Some(8123));
        // Truncating instead of rounding turns 0.0029 into 28.
        assert_eq!(window(0, 0, None, Some(0.0029)).used_bp(), Some(29));
        assert_eq!(window(0, 0, None, Some(1.7)).used_bp(), Some(10_000));
        assert_eq!(window(0, 0, None, Some(-0.2)).used_bp(), Some(0));
        // No fraction: used over the budget, or over used + remaining without one.
        assert_eq!(
            window(15_000, 60_000, Some(75_000), None).used_bp(),
            Some(2000)
        );
        assert_eq!(window(12_000, 63_000, None, None).used_bp(), Some(1600));
        // A window with no ceiling has no share.
        assert_eq!(window(0, 0, None, None).used_bp(), None);
        assert_eq!(window(5, 0, Some(0), None).used_bp(), None);
    }

    #[test]
    fn quota_parses_a_coupon_and_a_missing_plan() {
        let body = r#"{"plan":null,"coupon":{"name":"Launch","used_rp":10,"remaining_rp":null,"expires_at":"2026-12-01T00:00:00Z","scope_models":["glm-5-2"]}}"#;
        let server = TestServer::start(move |_| Reply::json(200, body));
        let quota = client_for(&server, Some(KEY)).quota().unwrap();
        assert!(quota.plan.is_none());
        let coupon = quota.coupon.unwrap();
        assert_eq!(
            (coupon.remaining_rp, coupon.scope_models),
            (None, vec!["glm-5-2".to_string()])
        );
    }

    #[test]
    fn whoami_combines_both_reads_and_masks_the_key() {
        let server = account_server();
        let me = client_for(&server, Some(KEY)).whoami().unwrap();
        assert_eq!(me.key, "kn-f4ke…1234");
        assert_eq!(me.gateway, server.origin());
        assert_eq!(me.balance.currency, "IDR");
        assert_eq!(me.quota.plan.unwrap().name, "Indie");
        let paths: Vec<_> = server.recorded().into_iter().map(|r| r.target).collect();
        assert_eq!(paths, ["/v1/account/balance", "/v1/account/quota"]);
    }

    #[test]
    fn account_calls_without_a_key_never_hit_the_network() {
        let server = account_server();
        let client = client_for(&server, None);
        assert!(matches!(
            client.balance().unwrap_err(),
            Error::LoginRequired
        ));
        assert!(matches!(client.quota().unwrap_err(), Error::LoginRequired));
        assert!(matches!(client.whoami().unwrap_err(), Error::LoginRequired));
        assert!(server.recorded().is_empty());
    }

    #[test]
    fn a_plain_text_401_is_unauthorized() {
        // The balance docs: 401 has a short plain-text body, not JSON.
        let server = TestServer::start(|_| Reply::text(401, "invalid api key"));
        let err = client_for(&server, Some(KEY)).balance().unwrap_err();
        assert!(
            matches!(err, Error::Unauthorized { status: 401 }),
            "{err:?}"
        );
    }

    #[test]
    fn restricted_and_shared_keys_are_told_why_not_to_log_in_again() {
        for (code, word) in [
            ("restricted_key_not_allowed", "restricted"),
            ("shared_key_not_allowed", "shared"),
        ] {
            let body = format!(
                r#"{{"error":{{"message":"x","type":"permission_error","param":null,"code":"{code}"}}}}"#
            );
            let server = TestServer::start(move |_| Reply::json(403, &body));
            let err = client_for(&server, Some(KEY)).balance().unwrap_err();
            let text = err.to_string();
            assert!(!matches!(err, Error::Unauthorized { .. }), "{text}");
            assert!(
                text.contains(word) && text.contains("unrestricted"),
                "{text}"
            );
        }
        // A 403 on the catalog is still a credential problem.
        let server = TestServer::start(|_| {
            Reply::json(403, r#"{"error":{"code":"restricted_key_not_allowed"}}"#)
        });
        assert!(matches!(
            client_for(&server, Some(KEY)).models().unwrap_err(),
            Error::Unauthorized { status: 403 }
        ));
    }

    #[test]
    fn an_account_500_names_the_status() {
        let body = r#"{"error":{"message":"balance read failed","type":"api_error","code":"internal_error"}}"#;
        let server = TestServer::start(move |_| Reply::json(500, body));
        let err = client_for(&server, Some(KEY))
            .balance()
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "Kenari account error (HTTP 500): balance read failed. Try again in a minute, or run: kenari status"
        );
    }

    #[test]
    fn an_account_body_that_is_not_the_documented_shape_is_an_error() {
        let server = TestServer::start(|_| Reply::json(200, r#"{"balance":"lots"}"#));
        let err = client_for(&server, Some(KEY))
            .balance()
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("Kenari account response is not what was documented"),
            "{err}"
        );
    }

    // ----- login code exchange -----

    #[test]
    fn exchange_posts_code_and_verifier_as_json_and_returns_the_key() {
        let body = format!(r#"{{"key":"{KEY}","prefix":"kn-f4ke…1234"}}"#);
        let server = TestServer::start(move |_| Reply::json(200, &body));
        let grant = client_for(&server, None)
            .exchange_cli_code("the-code", "the-verifier")
            .unwrap();
        assert_eq!(grant.key.expose(), KEY);
        assert_eq!(grant.prefix.as_deref(), Some("kn-f4ke…1234"));
        let seen = &server.recorded()[0];
        assert_eq!(
            (seen.method.as_str(), seen.target.as_str()),
            ("POST", "/api/cli-auth/token")
        );
        assert!(seen
            .header("content-type")
            .unwrap()
            .starts_with("application/json"));
        let sent: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"code": "the-code", "verifier": "the-verifier"})
        );
        assert_eq!(seen.header("user-agent"), Some(user_agent().as_str()));
    }

    #[test]
    fn exchange_failure_shows_the_gateways_own_words_or_the_status() {
        let server = TestServer::start(|_| Reply::text(400, "  code expired\n"));
        let err = client_for(&server, None)
            .exchange_cli_code("c", "v")
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "login failed (HTTP 400): code expired. Run: kenari login to start over"
        );
        let server = TestServer::start(|_| Reply::text(500, ""));
        let err = client_for(&server, None)
            .exchange_cli_code("c", "v")
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "login failed (HTTP 500). Run: kenari login to start over"
        );
    }

    // ----- errors never carry a key (Astra core I3, review decision R5) -----

    fn json_error(message: &str) -> String {
        serde_json::json!({"error": {"message": message}}).to_string()
    }

    #[test]
    fn a_server_diagnostic_that_echoes_the_current_key_is_redacted() {
        let body = json_error(&format!("failed for Bearer {KEY}"));
        let server = TestServer::start(move |_| Reply::json(500, &body));
        let err = client_for(&server, Some(KEY))
            .balance()
            .unwrap_err()
            .to_string();
        assert!(!err.contains("f4kef4ke"), "{err}");
        assert!(err.contains("Bearer kn-****"), "{err}");
        assert!(err.ends_with("run: kenari status"), "{err}");
    }

    #[test]
    fn an_unrelated_key_in_a_diagnostic_is_redacted_too() {
        let other = "kn-0123456789abcdef0123456789abcdef";
        let body = json_error(&format!("duplicate of {other}"));
        let server = TestServer::start(move |_| Reply::json(409, &body));
        let err = client_for(&server, None).models().unwrap_err().to_string();
        assert!(!err.contains("0123456789abcdef"), "{err}");
        assert!(err.contains("kn-****"), "{err}");
    }

    #[test]
    fn a_key_straddling_the_200_character_cut_is_not_half_shown() {
        let message = format!("{}{KEY}", "x".repeat(195));
        let body = json_error(&message);
        let server = TestServer::start(move |_| Reply::json(500, &body));
        let err = client_for(&server, Some(KEY))
            .balance()
            .unwrap_err()
            .to_string();
        assert!(!err.contains("kn-f4"), "{err}");
    }

    #[test]
    fn long_gateway_messages_are_capped_at_200_characters() {
        let body = json_error(&"y".repeat(5000));
        let server = TestServer::start(move |_| Reply::json(500, &body));
        let err = client_for(&server, None).models().unwrap_err().to_string();
        assert!(err.len() < 400, "{} chars", err.len());
        assert!(
            err.contains(&"y".repeat(200)) && !err.contains(&"y".repeat(201)),
            "{err}"
        );
    }

    #[test]
    fn exchange_errors_are_redacted_capped_and_end_with_a_fix() {
        let echoing = format!("bad request for {KEY}");
        let server = TestServer::start(move |_| Reply::text(400, &echoing));
        let err = client_for(&server, None)
            .exchange_cli_code("c", "v")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("f4kef4ke"), "{err}");
        assert!(
            err.contains("kn-****") && err.ends_with("Run: kenari login to start over"),
            "{err}"
        );

        let server = TestServer::start(|_| Reply::text(502, &"<html>".repeat(1000)));
        let err = client_for(&server, None)
            .exchange_cli_code("c", "v")
            .unwrap_err()
            .to_string();
        assert!(err.len() < 400, "{} chars", err.len());
        assert!(err.ends_with("Run: kenari login to start over"), "{err}");
    }

    #[test]
    fn a_malformed_account_body_that_echoes_a_key_is_redacted() {
        // serde's "invalid type: string \"kn-...\"" would otherwise carry the value.
        let body = format!(r#"{{"balance_micro_idr":"{KEY}"}}"#);
        let server = TestServer::start(move |_| Reply::json(200, &body));
        let err = client_for(&server, Some(KEY))
            .balance()
            .unwrap_err()
            .to_string();
        assert!(!err.contains("f4kef4ke"), "{err}");
    }

    #[test]
    fn exchange_rejects_a_key_that_is_not_a_kenari_key() {
        let server = TestServer::start(|_| Reply::json(200, r#"{"key":"sk-surprise"}"#));
        let err = client_for(&server, None)
            .exchange_cli_code("c", "v")
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not look right"), "{err}");
        assert!(!err.contains("sk-surprise"));
    }

    #[test]
    fn usage_queries_with_window_and_api_key_id_and_rejects_non_200() {
        let server = TestServer::start(|_| {
            Reply::json(
                200,
                r#"{"total":{"requests":14,"prompt_tokens":150000,"completion_tokens":60000,"cost_micro_idr":3420000000}}"#,
            )
        });
        let total = client_for(&server, Some(KEY))
            .usage(1_700_000_000, 1_700_000_200, "key_00000001")
            .unwrap();
        assert_eq!(
            total,
            UsageTotal {
                requests: 14,
                prompt_tokens: 150_000,
                completion_tokens: 60_000,
                cost_micro_idr: 3_420_000_000,
            }
        );
        let seen = &server.recorded()[0];
        assert_eq!(seen.method, "GET");
        assert_eq!(
            seen.target,
            "/v1/usage?start=1700000000&end=1700000200&api_key_id=key_00000001"
        );
        assert_eq!(
            seen.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );

        let err_server = TestServer::start(|_| Reply::text(204, ""));
        assert!(client_for(&err_server, Some(KEY))
            .usage(1, 2, "key_1")
            .is_err());

        assert!(matches!(
            client_for(&server, None).usage(1, 2, "key_1"),
            Err(Error::LoginRequired)
        ));
    }
}
