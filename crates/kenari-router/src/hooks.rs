//! The built-in hook sets: `claude`, `codex`, `grok` and `passthrough`.

use http::HeaderMap;
use serde_json::Value;

use crate::claude::remap_claude_model;
use crate::roles::Roles;
use crate::RouterError;

/// The server tool Grok gets on every Kenari request.
pub const GROK_WEB_SEARCH_TOOL: &str = "kenari:web_search";

/// Per-tool behaviour, selected by `RouterSpec::hooks` (`"claude"`, `"codex"`,
/// `"grok"`, `"passthrough"`), configured by `RouterSpec::hooks_config`.
pub trait RouterHooks: Send + Sync {
    /// Rewrite the request's `model` before routing (Claude's bare-alias and
    /// side-request remap). Default: unchanged.
    fn remap_model(&self, model: &str, headers: &HeaderMap) -> String {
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
    /// The reasoning level the user pinned on this Kenari model (id without the
    /// `kenari/` prefix), set as `output_config.effort` on every request for it.
    /// Default: no pin.
    fn effort_pin(&self, model_id: &str) -> Option<&str> {
        let _ = model_id;
        None
    }
    /// Answer `HEAD`/`GET /api/hello` locally. Claude Code probes it before inference
    /// and may omit the capability header, so it must not reach the capability check
    /// or leave the machine. Default: false, so other harnesses' `/api/hello` is
    /// forwarded like any other path.
    fn answers_warmup_probe(&self) -> bool {
        false
    }
    /// Answer `GET /v1/api-key` locally (Grok Build 1.0.50 probes its `XAI_API_KEY` with
    /// it before it starts and is "Not signed in" unless it answers 200). The request
    /// names no model, so the router would send it to the native upstream, which has no
    /// business with the stand-in. Only a caller that authenticated is answered, and the
    /// request is never forwarded either way. Default: false, so the probe goes to the
    /// native upstream like any other request.
    fn answers_api_key_probe(&self) -> bool {
        false
    }
}

/// Built-in hook sets by id. Unknown ids are an error at [`crate::start`].
pub fn hooks_for(id: &str, config: &Value) -> Result<Box<dyn RouterHooks>, RouterError> {
    match id {
        "claude" => Ok(Box::new(ClaudeHooks {
            roles: Roles::from_config(config)?,
        })),
        "codex" => Ok(Box::new(CodexHooks {
            roles: Roles::from_config(config)?,
        })),
        "grok" => Ok(Box::new(GrokHooks {
            roles: Roles::from_config(config)?,
            tools: vec![GROK_WEB_SEARCH_TOOL.to_string()],
        })),
        // No rewriting, so the configuration is not even read: a `kenari trace` on any
        // harness must not change a byte of what the harness sends.
        "passthrough" => Ok(Box::new(Passthrough)),
        other => Err(RouterError::UnknownHooks(other.to_string())),
    }
}

struct ClaudeHooks {
    roles: Roles,
}

impl RouterHooks for ClaudeHooks {
    fn remap_model(&self, model: &str, headers: &HeaderMap) -> String {
        remap_claude_model(model, headers, &self.roles)
    }
    fn effort_pin(&self, model_id: &str) -> Option<&str> {
        self.roles.pin(model_id)
    }
    fn answers_warmup_probe(&self) -> bool {
        true
    }
}

/// Codex needs no remap: it asks for `kenari/<id>` itself (its model catalog is
/// rewritten by the harness plan) and everything else is native. The router only
/// carries its effort pins.
///
/// The Node CLI's `compatibility` rule (raising `max_tokens` to a model's output
/// limit) is not ported: `src/cli.js` never passed it to the router, so it only ever
/// ran in tests. See docs/retired-tests.md.
struct CodexHooks {
    roles: Roles,
}

impl RouterHooks for CodexHooks {
    fn effort_pin(&self, model_id: &str) -> Option<&str> {
        self.roles.pin(model_id)
    }
}

struct GrokHooks {
    roles: Roles,
    tools: Vec<String>,
}

impl GrokHooks {
    /// Both Grok slots are Kenari's: no native model exists to list, so `GET /models`
    /// answers from Kenari with prefixed ids (`grokRoutesEverySlot`).
    fn routes_every_slot(&self) -> bool {
        ["main", "subagents"]
            .iter()
            .all(|role| self.roles.fixed(role).is_some())
    }
}

impl RouterHooks for GrokHooks {
    fn serve_kenari_catalog(&self) -> bool {
        self.routes_every_slot()
    }
    fn inject_tools(&self) -> &[String] {
        &self.tools
    }
    /// With a native slot Grok's own login probes its own upstream and that is where the
    /// probe belongs.
    fn answers_api_key_probe(&self) -> bool {
        self.routes_every_slot()
    }
    fn effort_pin(&self, model_id: &str) -> Option<&str> {
        self.roles.pin(model_id)
    }
}

struct Passthrough;

impl RouterHooks for Passthrough {}

#[cfg(test)]
mod tests;
