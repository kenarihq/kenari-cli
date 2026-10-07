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
//! - `GET /v1/account` style identity read for `kenari whoami` (whatever the docs
//!   repo `account.md` documents)
