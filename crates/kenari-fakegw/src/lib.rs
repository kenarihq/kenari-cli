//! A fake Kenari gateway for tests and the nightly canary (DESIGN.md §10). Serves
//! `GET /v1/models` from a fixture, answers `/v1/chat/completions`, `/v1/responses`
//! and `/v1/messages` (streaming and not) with scripted replies, including a tool
//! call and an image round trip, and records every request for assertions.
//!
//! The server runs on its own thread with its own tokio runtime, so callers (plain
//! `#[test]` functions, the canary driver) need no async runtime of their own.
//!
//! What it mimics from the real gateway (docs: errors, streaming, authentication):
//! - `GET /v1/models` is public; every other route needs `Authorization: Bearer kn-...`
//!   or `x-api-key: kn-...`. Failures are plain-text 401 (`missing authorization` /
//!   `invalid key`), not JSON, exactly as the real gateway answers.
//! - kenari Connect: `GET /v1/tools` is public, `tools/call` over `POST /mcp` answers JSON or
//!   SSE and refuses as the real server does, and `GET /media/...` serves the files a result
//!   lists (`mcp.rs`).
//! - A model id absent from the fixture is a 400 `model_not_found`, in the OpenAI error
//!   shape on Chat and Responses and the Anthropic shape on Messages.
//! - Streams use the real event sets, so a client that needs an event the gateway never
//!   sends fails here first.
//!
//! Recorded requests never hold a credential: `authorization`, `x-api-key` and the like
//! are masked in the log and in the `--record` file (which is private, 0600). The
//! recorded `status` says whether the key was accepted.

mod accounts;
mod inspect;
mod mcp;
mod pay;
mod record;
mod server;
pub mod wire;

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use serde_json::Value;
use tokio::sync::oneshot;

pub use accounts::{ChildKey, LoginKind};
pub use mcp::{MEDIA_BYTES, TOOLS_FIXTURE};
pub use pay::{
    CRYPTO_MIN_IDR, CRYPTO_MIN_MESSAGE, DEFAULT_BALANCE_MICRO_IDR, SAMPLE_EVM_ADDRESS, SAMPLE_QRIS,
    SERVER_SECRET_MESSAGE,
};
pub use record::Recorded;
pub use server::caller_key_id;
pub use wire::Wire;

/// How the gateway answers chat requests.
#[derive(Debug, Clone, PartialEq)]
pub enum Script {
    /// Always answer with this text.
    Text(String),
    /// Answer the first request with a call to `name`, then answer the follow-up
    /// request (the one whose last turn is the tool result) with
    /// `tool result received: <result text>`. A request that declares no tools cannot
    /// be answered with a tool call, so it gets plain text instead; that keeps a
    /// harness's tool-less side requests (titles, summaries) from breaking.
    ToolCall { name: String, arguments: Value },
    /// Describe the request: `model=<id> image=<true|false> tools=<n>`.
    Echo,
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Body of `GET /v1/models`, served verbatim. Its `data[].id` values are the
    /// models the chat routes accept.
    pub models_fixture: Value,
    pub script: Script,
}

/// Fluent start-up for callers that need a fixed port or a JSONL record file.
#[derive(Debug, Clone)]
pub struct FakeGateway {
    options: Options,
    port: u16,
    record_to: Option<PathBuf>,
    accounts: accounts::Config,
}

impl FakeGateway {
    /// Bind `127.0.0.1:0` and serve. Panics when loopback cannot be bound, which only
    /// happens when the machine is out of ports; use [`FakeGateway::builder`] to handle it.
    pub fn start(options: Options) -> Handle {
        Self::builder(options)
            .spawn()
            .expect("kenari-fakegw: cannot bind 127.0.0.1:0")
    }

    pub fn builder(options: Options) -> Self {
        Self {
            options,
            port: 0,
            record_to: None,
            accounts: accounts::Config::default(),
        }
    }

    /// What kind of key every key the gateway did not mint itself is (default
    /// [`LoginKind::CliLogin`]). `Dashboard` starts the login key as a dashboard key, which
    /// the real server refuses on `/v1/account/keys` with `cli_login_key_required`.
    pub fn login_key_kind(mut self, kind: LoginKind) -> Self {
        self.accounts.login_kind = kind;
        self
    }

    /// Active children one login key may hold (the real server: 30).
    pub fn child_key_cap(mut self, cap: usize) -> Self {
        self.accounts.cap = cap;
        self
    }

    /// Mints per minute per caller key (the real server: 20).
    pub fn mint_limit_per_minute(mut self, limit: u32) -> Self {
        self.accounts.mints_per_minute = limit;
        self
    }

    /// Listen on this port instead of an ephemeral one (0 means ephemeral).
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Append every request to this file as one JSON object per line, flushed per
    /// request so a killed process loses nothing. The file is truncated at start.
    pub fn record_to(mut self, path: impl Into<PathBuf>) -> Self {
        self.record_to = Some(path.into());
        self
    }

    pub fn spawn(self) -> io::Result<Handle> {
        let listener = std::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], self.port)))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let state = Arc::new(server::Shared::new(
            self.options,
            self.record_to,
            self.accounts,
        )?);

        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let served = state.clone();
        let thread = std::thread::Builder::new()
            .name("kenari-fakegw".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("kenari-fakegw: tokio runtime");
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener)
                        .expect("kenari-fakegw: adopt listener");
                    // Not a graceful shutdown: a client holding an idle keep-alive
                    // connection (or a half-read stream) must not make shutdown hang.
                    tokio::select! {
                        _ = server::serve(listener, served) => {}
                        _ = stop_rx => {}
                    }
                });
            })?;

        Ok(Handle {
            addr,
            state,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }
}

/// A quota body for [`Handle::set_quota`]: the Indie plan with a week window used 81% and a
/// month window used 40%, and the account's alert threshold at 80.
pub fn quota_with_windows() -> Value {
    serde_json::json!({
        "plan": {
            "name": "Indie",
            "windows": {
                "week": {
                    "used_rp": 60_750,
                    "remaining_rp": 14_250,
                    "resets_at": "2026-10-14T02:00:00Z",
                    "budget_rp": 75_000,
                    "used_frac": 0.81,
                },
                "month": {
                    "used_rp": 120_000,
                    "remaining_rp": 180_000,
                    "resets_at": "2026-10-30T02:00:00Z",
                    "budget_rp": 300_000,
                    "used_frac": 0.4,
                },
            },
        },
        "coupon": null,
        "alert_pct": 80,
    })
}

/// A running fake gateway. Dropping it shuts the server down.
pub struct Handle {
    addr: SocketAddr,
    state: Arc<server::Shared>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Handle {
    /// Origin without a trailing slash and without `/v1`, e.g. `http://127.0.0.1:41233`.
    /// OpenAI-style clients append `/v1` themselves; Anthropic SDKs use the origin.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Every request received so far, oldest first, including rejected ones.
    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests()
    }

    /// Every child key the gateway minted, oldest first, with its plaintext key (this is a
    /// test double: the real server returns it once).
    pub fn children(&self) -> Vec<ChildKey> {
        self.state.children()
    }

    /// Revoke a login key, as the dashboard does: the key stops working and so does every
    /// child it minted.
    pub fn revoke_login_key(&self, key: &str) {
        self.state.revoke_login_key(key);
    }

    /// Revoke one child by id, as the dashboard does. `false`: there is no such active
    /// child.
    pub fn revoke_child(&self, id: &str) -> bool {
        self.state.revoke_child(id)
    }

    /// Make every revoke answer `status` (and revoke nothing) until called with `None`: the
    /// server being down for the one call a cleanup depends on.
    pub fn fail_revokes_with(&self, status: Option<u16>) {
        self.state.fail_revokes_with(status);
    }

    /// Hold every mint for `millis` before it is handled, so two kenari processes can both
    /// be past their look at the manifest when either mints.
    pub fn delay_mints(&self, millis: u64) {
        self.state.delay_mints(millis);
    }

    /// Answer `GET /v1/account/quota` with `body` from now on (default: no plan, no coupon).
    /// [`quota_with_windows`] is a plan with a week and a month window.
    pub fn set_quota(&self, body: Value) {
        self.state.set_quota(body);
    }

    /// Answer `GET /v1/usage` with HTTP 200 and `body` from now on.
    pub fn set_usage(&self, body: Value) {
        self.state.set_usage_sequence(vec![(200, body)]);
    }

    /// Answer successive `GET /v1/usage` requests with `(status, body)` in order, repeating
    /// the last entry once exhausted.
    pub fn set_usage_sequence(&self, replies: Vec<(u16, Value)>) {
        self.state.set_usage_sequence(replies);
    }

    /// Hold every `GET /v1/usage` reply for `millis` before answering.
    pub fn delay_usage(&self, millis: u64) {
        self.state.delay_usage(millis);
    }

    /// Every redacted query string received by `GET /v1/usage`, oldest first.
    pub fn usage_queries(&self) -> Vec<String> {
        self.state.usage_queries()
    }

    /// Answer every `tools/call` with this result instead of its own, until called with
    /// `None`. The key is still checked first.
    pub fn set_tool_result(&self, result: Option<Value>) {
        *server::lock(&self.state.tools.result) = result;
    }

    /// Refuse every `tools/call` of a tool that needs a key with the `kenari.id/error` code
    /// `code` (`insufficient_balance`, `invalid_api_key`, ...), until called with `None`.
    pub fn refuse_tools_with(&self, code: Option<&str>) {
        *server::lock(&self.state.tools.refusal) = code.map(str::to_string);
    }

    /// Answer every `tools/call` as an SSE stream (`Some(true)`) or as JSON (`Some(false)`).
    /// `None`, the default: SSE for a result that lists a file, JSON for the rest.
    pub fn answer_tools_as_sse(&self, sse: Option<bool>) {
        *server::lock(&self.state.tools.sse) = sse;
    }

    /// Answer every `GET /media/...` with `status` (and no file) until called with `None`.
    pub fn fail_media_with(&self, status: Option<u16>) {
        *server::lock(&self.state.tools.media_failure) = status;
    }

    /// Set the fake account's saldo in whole Rupiah (default: Rp 50,000).
    pub fn set_balance_idr(&self, idr: i64) {
        *server::lock(&self.state.pay.balance_micro_idr) = idr.saturating_mul(1_000_000);
    }

    /// Current fake account saldo in micro-IDR.
    pub fn balance_micro_idr(&self) -> i64 {
        *server::lock(&self.state.pay.balance_micro_idr)
    }

    /// Force every payment route to return `(status, code)` with an internal server message
    /// that the CLI must never print, until cleared with `None`.
    pub fn fail_payments_with(&self, error: Option<(u16, &str)>) {
        *server::lock(&self.state.pay.forced_error) =
            error.map(|(status, code)| pay::ForcedError {
                status,
                code: code.to_string(),
                retry_after_secs: None,
            });
    }

    /// Force every payment route to return `(status, code)` plus a `Retry-After` header.
    pub fn fail_payments_with_retry_after(&self, status: u16, code: &str, retry_after_secs: u64) {
        *server::lock(&self.state.pay.forced_error) = Some(pay::ForcedError {
            status,
            code: code.to_string(),
            retry_after_secs: Some(retry_after_secs),
        });
    }

    /// Set the terminal status a pending payment moves to once polled enough times
    /// (`"paid"`, `"expired"` or `"failed"`; default `"paid"`).
    pub fn set_payment_terminal_status(&self, status: &str) {
        *server::lock(&self.state.pay.terminal_status) = status.to_string();
    }

    /// How many `GET /v1/account/payments/{id}` polls before a pending payment transitions
    /// (default: 2, so the first poll returns `pending` and the second returns `paid`).
    pub fn set_payment_polls_before_done(&self, polls: u32) {
        *server::lock(&self.state.pay.polls_before_done) = polls;
    }

    /// Whether the deposit panel says the key acts in a team workspace (default: false).
    pub fn set_acting_in_team(&self, team: bool) {
        *server::lock(&self.state.pay.acting_in_team) = team;
    }

    /// Change a pack's price on the server (for testing `terms_changed`).
    pub fn set_pack_price_idr(&self, pack_id: &str, price_idr: i64) {
        for pack in server::lock(&self.state.pay.packs).iter_mut() {
            if pack.id == pack_id {
                pack.price_idr = price_idr;
            }
        }
    }

    /// Set a pack's purchase limit and optional unix-second retry timestamp.
    pub fn set_pack_limit(
        &self,
        pack_id: &str,
        can_buy: Option<u8>,
        can_buy_again_at: Option<i64>,
    ) {
        for pack in server::lock(&self.state.pay.packs).iter_mut() {
            if pack.id == pack_id {
                pack.can_buy = can_buy;
                pack.can_buy_again_at = can_buy_again_at;
            }
        }
    }

    /// Seed a payment record directly for `GET /v1/account/payments/{id}`.
    pub fn seed_payment(&self, id: &str, status: &str, amount_idr: i64) {
        server::lock(&self.state.pay.payments).insert(
            id.to_string(),
            pay::FakePayment {
                id: id.to_string(),
                status: status.to_string(),
                amount_idr,
                kind: "topup".to_string(),
                plan_id: None,
                plan_name: None,
                paid_at: (status == "paid").then_some(1_796_809_800),
                expires_at: 1_796_812_200,
                qris: Some(pay::SAMPLE_QRIS.to_string()),
                polls: 0,
            },
        );
    }

    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        if let Some(tx) = self.stop.take() {
            // The receiver is gone only if the server thread already exited.
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

#[cfg(test)]
mod tests;
