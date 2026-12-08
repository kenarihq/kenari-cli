//! Per-tool child keys (docs/m4-spec.md D1, DESIGN.md §8).
//!
//! A persistent target (an IDE extension, an editor, a daemon) cannot have a router, so it
//! never holds the login key. It holds a **child key** minted for that tool from the login
//! key through the M0 endpoints: `POST /v1/account/keys` with `{"tool", "host"}`,
//! `GET /v1/account/keys` and `DELETE /v1/account/keys/:id`. Only the key `kenari login`
//! returned (server side `created_via = 'cli-login'`) may call them, a login key may hold 30
//! active children, and each is labelled `kenari-cli · <tool> · <host>`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::credentials::ApiKey;
use crate::gateway::{Client, Verb};
use crate::redact::{redact, redact_capped};

const KEYS_PATH: &str = "/v1/account/keys";

/// Active children one login key may hold (the server's `CHILD_KEY_CAP`).
pub const CHILD_KEY_CAP: usize = 30;
/// What a hostname with no usable characters becomes.
pub const UNKNOWN_HOST: &str = "unknown-host";
/// Longest `host` the server accepts.
pub const HOST_MAX: usize = 64;

/// Whose key a target holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyKind {
    /// A per-tool child key (the default, and the only kind `setup` mints).
    #[default]
    Child,
    /// The login key itself, stored by `--use-login-key` after an explicit consent.
    /// `doctor` keeps flagging it.
    Login,
}

/// Which store holds the secret of one child (M4-12). Exactly one does: a write clears the
/// other, a read goes only to this one, and `remove` and `logout` purge both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChildStore {
    Keychain,
    File,
}

impl ChildStore {
    pub fn describe(self) -> &'static str {
        match self {
            ChildStore::Keychain => "the OS keychain",
            ChildStore::File => "the private child-keys file",
        }
    }
}

/// What kenari remembers about the child it minted for one harness. Recorded in the
/// manifest, which never holds a key: the key itself is in the credential store
/// (`ChildSecrets`). `prefix` is [`short_prefix`], so nothing here has the shape of a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildRecord {
    /// The server's id, what `DELETE /v1/account/keys/:id` takes.
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub host: String,
    /// Epoch seconds, from the server.
    pub created_at: i64,
    /// [`fingerprint`] of the login key that minted it.
    pub parent: String,
    /// The login key changed since (`kenari login` with another key): this child belongs
    /// to a login this machine no longer holds, and `kenari sync` mints a new one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orphaned: bool,
    /// The store that holds its secret (M4-12). `None` in a record made before that was
    /// kept: it is looked for in both, keychain first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<ChildStore>,
    /// The key was revoked or given up, and its secret could not be deleted from the
    /// credential store (M4-11 c). The record stays, marked, until a later command deletes
    /// the secret; `doctor` lists it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forget_pending: bool,
}

/// A child that `remove` could not revoke (offline, a server error). Retried quietly by
/// every later command that has a connection, and listed by `doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRevoke {
    pub harness: String,
    pub id: String,
    pub prefix: String,
    pub label: String,
    /// [`fingerprint`] of the login key that minted it: only that key can revoke it.
    pub parent: String,
    /// Epoch seconds when the revoke was first tried.
    pub since: i64,
}

/// What the server remembers about one child, as `GET /v1/account/keys` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildInfo {
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub created_at: i64,
    #[serde(default)]
    pub last_used_at: Option<i64>,
}

/// A freshly minted child. The key is returned by the server exactly once.
#[derive(Debug, Clone)]
pub struct Minted {
    pub id: String,
    pub key: ApiKey,
    pub prefix: String,
    pub label: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildKeyError {
    /// 403 `cli_login_key_required`: the key is a dashboard key, a child or a share key.
    LoginKeyRequired,
    /// 409 `child_key_cap`.
    Cap,
    /// 429.
    RateLimited,
    /// 404: the id is not an active child of this login key.
    NotFound,
    /// 401, or a 403 with some other reason: the login key itself is not accepted.
    Unauthorized { status: u16 },
    /// The gateway could not be reached.
    Network(String),
    /// Any other status, with the gateway's own (redacted) message.
    Server { status: u16, message: String },
    /// The request was not sent: `tool` or `host` the server would refuse, or no login key.
    Invalid(String),
    /// The gateway answered 2xx with something that is not the documented body.
    Response(String),
}

impl std::fmt::Display for ChildKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            ChildKeyError::LoginKeyRequired => "Kenari lets only the key from `kenari login` (the browser sign-in) create per-tool keys, and the key you are using is not one (a dashboard key given to `kenari login --api-key`, for example). Run `kenari login` and sign in with the browser, or pass --use-login-key to store the login key itself in the tool's config (not recommended: that tool then holds your whole login)".to_string(),
            ChildKeyError::Cap => format!("this login already has {CHILD_KEY_CAP} per-tool keys, the most Kenari allows. Free one with `kenari remove <harness>` for a setup you no longer use, or revoke keys in the dashboard ({}), then run this again", crate::credentials::KEYS_URL),
            ChildKeyError::RateLimited => "Kenari is limiting how fast per-tool keys can be created. Wait a minute, then run this again".to_string(),
            ChildKeyError::NotFound => "that per-tool key does not exist (it may already be revoked)".to_string(),
            ChildKeyError::Unauthorized { status } => format!("Kenari rejected your login key (HTTP {status}) when managing per-tool keys. Run: kenari login"),
            ChildKeyError::Network(cause) => format!("cannot reach Kenari to manage per-tool keys ({cause}). Check your connection and run this again, or pass --use-login-key to store the login key itself in the tool's config (not recommended)"),
            ChildKeyError::Server { status, message } if message.is_empty() => format!("Kenari could not manage per-tool keys (HTTP {status})"),
            ChildKeyError::Server { status, message } => format!("Kenari could not manage per-tool keys (HTTP {status}): {message}"),
            ChildKeyError::Invalid(why) => why.clone(),
            ChildKeyError::Response(why) => format!("Kenari's per-tool key response is not what was documented: {why}"),
        };
        f.write_str(&redact(&text))
    }
}

impl std::error::Error for ChildKeyError {}

impl From<ChildKeyError> for crate::Error {
    fn from(e: ChildKeyError) -> Self {
        crate::Error::msg(e.to_string())
    }
}

/// The machine's hostname reduced to the characters the server accepts (`[A-Za-z0-9._-]`,
/// at most 64): everything else is dropped. `unknown-host` when nothing is left.
pub fn sanitize_host(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(HOST_MAX)
        .collect();
    if kept.is_empty() {
        UNKNOWN_HOST.to_string()
    } else {
        kept
    }
}

/// This machine's name as a child key's `host`: `HOSTNAME`, `COMPUTERNAME`,
/// `/etc/hostname`, then the `hostname` command, reduced by [`sanitize_host`].
pub fn host_name() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return sanitize_host(v.trim());
            }
        }
    }
    if let Ok(v) = std::fs::read_to_string("/etc/hostname") {
        if !v.trim().is_empty() {
            return sanitize_host(v.trim());
        }
    }
    let from_command = std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    sanitize_host(&from_command)
}

/// `tool` as the server wants it: 1 to 40 characters of `[a-z0-9.-]`.
pub fn check_tool(tool: &str) -> Result<(), ChildKeyError> {
    let ok = (1..=40).contains(&tool.len())
        && tool
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(ChildKeyError::Invalid(format!(
            "{tool:?} cannot name a per-tool key: it must be 1 to 40 characters of a-z, 0-9, dot and dash. This is a bug in the harness module"
        )))
    }
}

fn check_host(host: &str) -> Result<(), ChildKeyError> {
    let ok = (1..=HOST_MAX).contains(&host.len())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(ChildKeyError::Invalid(format!(
            "{host:?} cannot be the host of a per-tool key: it must be 1 to {HOST_MAX} characters of A-Z, a-z, 0-9, dot, underscore and dash"
        )))
    }
}

/// A server id is a path segment of a DELETE: only plain characters go in it.
fn check_id(id: &str) -> Result<(), ChildKeyError> {
    let ok = (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(ChildKeyError::Invalid(format!(
            "{id:?} is not the id of a per-tool key"
        )))
    }
}

/// A short name for a prefix the server returned, `kn-abcd…`. The full prefix is `kn-` and
/// eight characters, which is the shape of a key and would be redacted wherever it is
/// printed; four are enough to tell two keys apart in a list.
pub fn short_prefix(prefix: &str) -> String {
    let keep: String = prefix.chars().take("kn-".len() + 4).collect();
    format!("{keep}\u{2026}")
}

/// The label the server gives a child. The middle dot is U+00B7.
pub fn label(tool: &str, host: &str) -> String {
    format!("kenari-cli \u{b7} {tool} \u{b7} {host}")
}

/// A stable name for a login key that is not the key: the first 12 hex characters of its
/// SHA-256. Recorded with each child so a login with a different key is noticed.
pub fn fingerprint(key: &ApiKey) -> String {
    let digest = Sha256::digest(key.expose().as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn error_fields(body: &str) -> (Option<String>, String) {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let field = |name: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(|e| e.get(name))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    (
        field("code"),
        field("message")
            .map(|m| redact_capped(m.trim(), 200))
            .unwrap_or_default(),
    )
}

fn failure(status: u16, body: &str) -> ChildKeyError {
    let (code, message) = error_fields(body);
    match (status, code.as_deref()) {
        (403, Some("cli_login_key_required")) => ChildKeyError::LoginKeyRequired,
        (409, Some("child_key_cap")) => ChildKeyError::Cap,
        (429, _) => ChildKeyError::RateLimited,
        (404, _) => ChildKeyError::NotFound,
        (401, _) => ChildKeyError::Unauthorized { status },
        _ => ChildKeyError::Server { status, message },
    }
}

fn call(
    client: &Client,
    verb: Verb,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, String), ChildKeyError> {
    if !client.has_key() {
        return Err(ChildKeyError::Invalid(
            "Kenari login required. Run: kenari login".to_string(),
        ));
    }
    let (status, text) = client
        .account_call(verb, path, body)
        .map_err(|cause| ChildKeyError::Network(redact(&cause)))?;
    if (200..300).contains(&status) {
        Ok((status, text))
    } else {
        Err(failure(status, &text))
    }
}

#[derive(Deserialize)]
struct MintWire {
    id: String,
    key: String,
    prefix: String,
    label: String,
    created_at: i64,
}

/// `POST /v1/account/keys`: a child of the login key for `tool` on `host`. The plaintext
/// key is in the reply once; keep it or lose it.
pub fn mint(client: &Client, tool: &str, host: &str) -> Result<Minted, ChildKeyError> {
    check_tool(tool)?;
    check_host(host)?;
    let (_, text) = call(
        client,
        Verb::Post,
        KEYS_PATH,
        Some(&serde_json::json!({"tool": tool, "host": host})),
    )?;
    let wire: MintWire = serde_json::from_str(&text).map_err(|_| {
        ChildKeyError::Response(
            "the reply to a mint has no id, key, prefix, label and created_at".into(),
        )
    })?;
    let key = ApiKey::parse(&wire.key).map_err(|_| {
        ChildKeyError::Response("the key in the reply does not look like a Kenari key".into())
    })?;
    Ok(Minted {
        id: wire.id,
        key,
        prefix: wire.prefix,
        label: wire.label,
        created_at: wire.created_at,
    })
}

#[derive(Deserialize)]
struct ListWire {
    data: Vec<ChildInfo>,
}

/// `GET /v1/account/keys`: the login key's active children, newest first.
pub fn list(client: &Client) -> Result<Vec<ChildInfo>, ChildKeyError> {
    let (_, text) = call(client, Verb::Get, KEYS_PATH, None)?;
    let wire: ListWire = serde_json::from_str(&text)
        .map_err(|_| ChildKeyError::Response("the list has no data".into()))?;
    Ok(wire.data)
}

#[derive(Deserialize)]
struct CallerWire {
    #[serde(default)]
    api_key_id: Option<String>,
}

/// The id of the key that calls `GET /v1/account/keys` (the login key), when the gateway
/// reports it. `None` from a gateway that does not, or for a key it refuses there.
pub fn caller_id(client: &Client) -> Option<String> {
    let (_, text) = call(client, Verb::Get, KEYS_PATH, None).ok()?;
    let wire: CallerWire = serde_json::from_str(&text).ok()?;
    wire.api_key_id.filter(|id| !id.is_empty())
}

/// `DELETE /v1/account/keys/:id`. [`ChildKeyError::NotFound`] means there is no such active
/// child: an id already revoked is as good as one just revoked, and the caller decides.
pub fn revoke(client: &Client, id: &str) -> Result<(), ChildKeyError> {
    check_id(id)?;
    call(client, Verb::Delete, &format!("{KEYS_PATH}/{id}"), None).map(|_| ())
}

mod secrets;
pub use secrets::{ChildSecrets, ChildVault, FileChildren};

#[cfg(test)]
mod tests;
