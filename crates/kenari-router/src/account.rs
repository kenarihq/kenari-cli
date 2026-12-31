//! R96: the paths of the gateway that are about the account or its keys, not inference.
//!
//! The router serves inference. The stand-in (or the capability token) is the Kenari key's
//! authority on this machine, and `/v1/account/keys` would let it mint a durable key, so a
//! request for these paths is answered 403 by the router and never forwarded. The check is
//! on the path the router would request (the upstream's base path, `/v1` for Codex, then the
//! request's: R103), as a framework would fold it: percent escapes decoded (repeatedly, so a
//! double-encoded spelling is no way round), `\` read as `/`, empty and `.` segments
//! dropped, `..` applied, case ignored. The gateway's routes this covers (kenari/engine):
//!
//! - `/v1/account/{balance,quota,keys,keys/:id}`: the account and the per-tool child keys;
//! - `/v1/usage`, `/v1/usage/daily`, `/v1/usage/log`: the account's usage history;
//! - everything under `/api/` (sessions, keys, billing, pods, the CLI login, `/api/admin/`)
//!   and under `/admin`: the dashboard's surface, which a `kn-` key is not meant for. Two
//!   probes are let through, exactly and nothing under or beside them, because Hermes sends
//!   them to any custom endpoint and the gateway answers them 404 (docs/smoke/hermes.md):
//!   `/api/v1/models` and `/api/tags`.

/// Whether `path` (a request path, with or without its query) is an account or
/// key-management path of the gateway.
pub(crate) fn is_account_path(path: &str) -> bool {
    let path_only = path.split(['?', '#']).next().unwrap_or_default();
    let segments = folded_segments(path_only);
    let mut it = segments.iter().map(String::as_str);
    match (it.next(), it.next()) {
        // The two discovery probes Hermes sends to any custom endpoint (docs/smoke/hermes.md),
        // and nothing under or beside them: the gateway answers them 404.
        (Some("api"), Some("tags")) if segments.len() == 2 => false,
        (Some("api"), Some("v1")) if segments.len() == 3 && segments[2] == "models" => false,
        (Some("api" | "admin" | "account" | "mcp" | "media"), _) => true,
        (Some("v1"), Some("account" | "usage")) => true,
        _ => false,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn folded_segments(path: &str) -> Vec<String> {
    let mut text = path.to_string();
    // Decode until it stops changing (a few rounds at most): `%2561` is `%61` is `a`.
    for _ in 0..4 {
        let decoded = percent_decode(&text);
        if decoded == text {
            break;
        }
        text = decoded;
    }
    let text = text.replace('\\', "/").to_ascii_lowercase();
    let mut out: Vec<String> = Vec::new();
    for segment in text.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other.to_string()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::is_account_path;

    #[test]
    fn account_paths_in_every_spelling_are_recognised() {
        for path in [
            "/v1/account/keys",
            "/v1/account",
            "/v1/usage/log?x=1",
            "/api/keys",
            "/V1/ACCOUNT/keys",
            "/v1//account/keys",
            "/v1/./account/keys",
            "/v1/a/../account/keys",
            "/v1/%61ccount/keys",
            "/v1/%2561ccount/keys",
            "/v1\\account/keys",
            "/admin/domain",
            "/api/v1",
            "/api/v1/keys",
            "/api/v1/models/x",
            "/api/tags/x",
            "/api/tags/../keys",
            "/api/v2/models",
        ] {
            assert!(is_account_path(path), "{path}");
        }
    }

    #[test]
    fn inference_paths_and_look_alikes_are_not() {
        for path in [
            "/v1/chat/completions",
            "/v1/messages?beta=true",
            "/v1/models",
            "/v1/accounts",
            "/v1/accounting",
            "/v1/usages",
            "/v1/x/account/keys",
            "/apis/keys",
            "/api/v1/models",
            "/api/v1/models?limit=1",
            "/api/tags",
            "/API/Tags/",
            "/",
            "",
        ] {
            assert!(!is_account_path(path), "{path}");
        }
    }
}
