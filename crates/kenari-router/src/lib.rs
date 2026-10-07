//! Local proxy (hyper 1 on tokio, in-process). DESIGN.md §5.5.
//!
//! A port of kenarihq/cli `src/router.js` and the per-tool router behaviour in
//! `src/runtime/{claude,codex,grok}.js`. The JS tests (`test/v2-router.test.js`,
//! `test/claude.test.js`, `test/codex.test.js`, `test/grok.test.js`) are the spec:
//! every case is ported under the same name or retired with a reason
//! (DESIGN.md §11.2).
//!
//! Contract:
//! - [`start`] binds `127.0.0.1:0` on a dedicated tokio runtime thread and returns
//!   once it accepts connections. [`RouterHandle::shutdown`] stops it and closes
//!   open connections. Dropping the handle shuts it down too.
//! - A request is Kenari's when its JSON `model` starts with `kenari/` (after the
//!   hook's remap), or when the hooks route a model-list GET to Kenari. Kenari
//!   requests get `Authorization: Bearer <key>`, and every native auth header is
//!   stripped first. The `kenari/` prefix (and Claude's `[1m]` marker) is removed
//!   from `model`. Native requests pass through untouched to `native_base`.
//! - Bodies stream in both directions. The request body limit is 64 MiB (413 above
//!   it). Hop-by-hop headers and `x-kenari-capability` are never forwarded. An
//!   upstream that closes early aborts the downstream response; a client that goes
//!   away aborts the upstream request.
//! - With `capability_token`, every request except the Claude warmup probe
//!   (`HEAD`/`GET /api/hello`) must carry `x-kenari-capability: <token>`, else 403.
//! - Unknown or unavailable `kenari/<id>` (not in the catalog) is a 400, and a
//!   Kenari request without a key is a 401, both as `{"error":{"message":...}}`.
//! - Effort pins (from `RouterSpec::hooks_config`) set `output_config.effort` on
//!   pinned Kenari models. Effort is observed, never adjusted: the router reports
//!   `(model, requested, gated, status, pinned)` through [`RouterEvent::Effort`]
//!   only when it changed for that model (`x-kenari-gated-effort` response header).
//! - The attribution header from the plan (`X-Kenari-Client`) is added to Kenari
//!   requests only.
//! - `trace` writes one redacted line per request/response to the trace sink
//!   (`kenari trace`, DESIGN.md §5.5); nothing is logged otherwise.

use kenari_core::credentials::ApiKey;
use kenari_core::ModelSpec;
use kenari_plan::RouterSpec;

/// Per-tool behaviour, selected by `RouterSpec::hooks` (`"claude"`, `"codex"`,
/// `"grok"`, `"passthrough"`), configured by `RouterSpec::hooks_config`.
pub trait RouterHooks: Send + Sync {
    /// Rewrite the request's `model` before routing (Claude's bare-alias and
    /// side-request remap). Default: unchanged.
    fn remap_model(&self, model: &str, headers: &http::HeaderMap) -> String {
        let _ = headers;
        model.to_string()
    }
    /// Answer a `GET .../models` from Kenari's catalog with ids prefixed
    /// `kenari/` (Grok all-Kenari). Default: false.
    fn serve_kenari_catalog(&self) -> bool {
        false
    }
    /// Server tools to append to Kenari requests that lack them (Grok:
    /// `kenari:web_search`). Default: none.
    fn inject_tools(&self) -> &[String] {
        &[]
    }
}

/// Built-in hook sets by id. Unknown ids are an error at [`start`].
pub fn hooks_for(
    id: &str,
    config: &serde_json::Value,
) -> Result<Box<dyn RouterHooks>, RouterError> {
    let _ = (id, config);
    todo!("M2")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterEvent {
    Effort {
        model: String,
        requested: Option<String>,
        gated: Option<String>,
        status: u16,
        pinned: bool,
    },
    /// A redacted trace line (only with `RouterSpec::trace`).
    Trace(String),
}

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("unknown router hooks \"{0}\"")]
    UnknownHooks(String),
    #[error("invalid router configuration: {0}")]
    Config(String),
    #[error("cannot start the local router: {0}")]
    Bind(#[from] std::io::Error),
}

pub struct RouterHandle {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    /// The capability token clients must send, when the spec asked for one.
    pub capability_token: Option<String>,
    _private: (),
}

impl RouterHandle {
    pub fn shutdown(self) {
        todo!("M2")
    }
}

/// Start the router for one launch. `catalog` is the live model list (for the
/// unknown-model check and Grok's catalog answer). `events` receives effort and
/// trace events; it must never block the proxy (use a bounded channel and drop on
/// full).
pub fn start(
    spec: &RouterSpec,
    key: Option<&ApiKey>,
    attribution: &[(String, String)],
    catalog: &[ModelSpec],
    events: std::sync::mpsc::SyncSender<RouterEvent>,
) -> Result<RouterHandle, RouterError> {
    let _ = (spec, key, attribution, catalog, events);
    todo!("M2")
}
