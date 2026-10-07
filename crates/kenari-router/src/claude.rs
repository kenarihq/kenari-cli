//! Claude Code's model remap. A port of the router-facing half of
//! `src/runtime/claude.js` (`remapClaudeModel`, `detectClaudeFamily`, the side-request
//! classes and the all-slots-fixed rule).
//!
//! Claude Code names its models after Anthropic's: a bare alias (`sonnet`), a full id
//! (`claude-sonnet-4-6`) or either with a `[1m]` context marker. Kenari slots are
//! environment variables that make Claude Code ask for `kenari/<id>` directly, but it
//! also sends requests that never go through a slot (its built-in haiku for titles,
//! compaction, subagents it spawns by family). Those arrive with Anthropic ids and
//! this module decides which of them follow a fixed Kenari slot.

use http::HeaderMap;

use crate::roles::Roles;

/// Every Claude Code slot. "All Kenari" means every one of these is fixed.
pub const CLAUDE_ROLES: [&str; 6] = ["main", "opus", "sonnet", "haiku", "fable", "subagents"];

pub const CLAUDE_BARE_ALIASES: [&str; 6] = ["opus", "sonnet", "haiku", "fable", "best", "opusplan"];

/// Values of `x-claude-code-request-class` that mark a request as a side request:
/// work Claude Code did for itself, not the user's main turn.
pub const CLAUDE_SIDE_REQUEST_CLASSES: [&str; 4] =
    ["auxiliary", "compaction", "subagent", "workflow"];

const REQUEST_CLASS_HEADER: &str = "x-claude-code-request-class";
const AGENT_TYPE_HEADER: &str = "x-claude-code-agent-type";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeFamily {
    Best,
    Opusplan,
    Opus,
    Sonnet,
    Haiku,
    Fable,
}

/// `model` without a trailing `[1m]` marker (any case).
pub fn strip_claude_one_m_marker(model: &str) -> &str {
    let bytes = model.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b"[1m]") {
        &model[..model.len() - 4]
    } else {
        model
    }
}

pub fn detect_claude_family(model: &str) -> Option<ClaudeFamily> {
    let lower = strip_claude_one_m_marker(model).to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower == "best" {
        return Some(ClaudeFamily::Best);
    }
    if lower == "opusplan" {
        return Some(ClaudeFamily::Opusplan);
    }
    let pairs = [
        ("opus", "claude-opus", ClaudeFamily::Opus),
        ("sonnet", "claude-sonnet", ClaudeFamily::Sonnet),
        ("haiku", "claude-haiku", ClaudeFamily::Haiku),
        ("fable", "claude-fable", ClaudeFamily::Fable),
    ];
    pairs
        .into_iter()
        .find(|(alias, id, _)| lower == *alias || lower.contains(id))
        .map(|(_, _, family)| family)
}

pub fn is_claude_bare_alias(model: &str) -> bool {
    let lower = strip_claude_one_m_marker(model).to_ascii_lowercase();
    CLAUDE_BARE_ALIASES.contains(&lower.as_str())
}

fn header_lower(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The lowercased, trimmed `x-claude-code-request-class`, or empty.
pub fn claude_request_class(headers: &HeaderMap) -> String {
    header_lower(headers, REQUEST_CLASS_HEADER)
}

pub fn is_claude_side_request(headers: &HeaderMap) -> bool {
    CLAUDE_SIDE_REQUEST_CLASSES.contains(&claude_request_class(headers).as_str())
}

/// True when no slot can produce a request for api.anthropic.com, which is what makes
/// it safe to hand Claude Code a stand-in credential.
pub fn claude_routes_every_slot(roles: &Roles) -> bool {
    CLAUDE_ROLES.iter().all(|role| roles.fixed(role).is_some())
}

fn slot_for_family(family: ClaudeFamily, roles: &Roles, headers: &HeaderMap) -> &'static str {
    match family {
        ClaudeFamily::Best => {
            if roles.fixed("fable").is_some() {
                "fable"
            } else {
                "opus"
            }
        }
        ClaudeFamily::Opusplan => {
            let agent = header_lower(headers, AGENT_TYPE_HEADER);
            let class = claude_request_class(headers);
            if (class.is_empty() && agent.is_empty()) || agent == "plan" {
                "opus"
            } else {
                "sonnet"
            }
        }
        ClaudeFamily::Opus => "opus",
        ClaudeFamily::Sonnet => "sonnet",
        ClaudeFamily::Haiku => "haiku",
        ClaudeFamily::Fable => "fable",
    }
}

/// Hint-aware remap. Unprefixed main-turn IDs stay native. Bare aliases and hinted
/// side requests follow the matching fixed slot. All-Kenari remaps every leftover id
/// because a stand-in credential cannot reach Anthropic.
pub fn remap_claude_model(model: &str, headers: &HeaderMap, roles: &Roles) -> String {
    if model.is_empty() || model.starts_with("kenari/") {
        return model.to_string();
    }
    let slot = detect_claude_family(model)
        .map(|family| slot_for_family(family, roles, headers))
        .unwrap_or("main");
    let every = claude_routes_every_slot(roles);
    let mapped = roles
        .fixed_model(slot)
        .or_else(|| every.then(|| roles.fixed_model("main")).flatten());
    if every {
        return mapped.unwrap_or_else(|| model.to_string());
    }
    match mapped {
        Some(mapped) if is_claude_bare_alias(model) || is_claude_side_request(headers) => mapped,
        _ => model.to_string(),
    }
}

#[cfg(test)]
mod tests;
