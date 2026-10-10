//! `/v1/account/keys`: the per-tool child keys of the kenari CLI, with the real server's
//! rules (engine/src/api/account_keys.rs, M0 #1293):
//!
//! - only the key `kenari login` returned may call the three endpoints; a child, a
//!   dashboard key and anything else gets 403 `cli_login_key_required`;
//! - `tool` is 1 to 40 characters of `[a-z0-9.-]`, `host` 1 to 64 of `[A-Za-z0-9._-]`;
//! - a login key holds at most 30 active children (409 `child_key_cap`) and mints at most
//!   20 a minute (429);
//! - the label is `kenari-cli · <tool> · <host>`, the prefix the first 11 characters of the
//!   key, and the key is in the mint reply only;
//! - a child that is not the caller's, does not exist or is revoked already is 404;
//! - revoking a login key revokes its children, and a revoked key is a 401 everywhere.
//!
//! Keys the gateway did not mint are "login keys" (see [`LoginKind`]): the chat routes
//! still accept any `kn-` key, as they always did.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginKind {
    /// The key `kenari login` returned: may mint children.
    #[default]
    CliLogin,
    /// A key made in the dashboard: may not.
    Dashboard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildKey {
    pub id: String,
    /// The plaintext key. A test double keeps it; the real server returns it once.
    pub key: String,
    pub prefix: String,
    pub label: String,
    /// The login key that minted it.
    pub parent: String,
    pub active: bool,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub login_kind: LoginKind,
    pub cap: usize,
    pub mints_per_minute: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            login_kind: LoginKind::CliLogin,
            cap: 30,
            mints_per_minute: 20,
        }
    }
}

/// Who a presented key is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// A key the gateway never minted, of the configured kind.
    Login(LoginKind),
    /// A child that is still good.
    Child { id: String },
    /// A revoked child, or a revoked login key.
    Revoked,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MintError {
    Cap,
    RateLimited,
}

#[derive(Default)]
pub struct Accounts {
    config: Config,
    next: u64,
    children: Vec<ChildKey>,
    revoked_logins: HashSet<String>,
    mints: HashMap<String, Vec<i64>>,
}

pub fn valid_tool(tool: &str) -> bool {
    (1..=40).contains(&tool.len())
        && tool
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

pub fn valid_host(host: &str) -> bool {
    (1..=64).contains(&host.len())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn random_hex48() -> String {
    let state = std::collections::hash_map::RandomState::new();
    (0..3u64)
        .map(|i| {
            let mut hasher = state.build_hasher();
            hasher.write_u64(i);
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

impl Accounts {
    pub fn new(config: Config) -> Accounts {
        Accounts {
            config,
            ..Accounts::default()
        }
    }

    pub fn classify(&self, key: &str) -> Caller {
        if let Some(child) = self.children.iter().find(|c| c.key == key) {
            return if child.active {
                Caller::Child {
                    id: child.id.clone(),
                }
            } else {
                Caller::Revoked
            };
        }
        if self.revoked_logins.contains(key) {
            return Caller::Revoked;
        }
        Caller::Login(self.config.login_kind)
    }

    /// A chat request was authenticated by `key`.
    pub fn used(&mut self, key: &str, now: i64) {
        if let Some(child) = self.children.iter_mut().find(|c| c.key == key) {
            child.last_used_at = Some(now);
        }
    }

    pub fn mint(
        &mut self,
        parent: &str,
        tool: &str,
        host: &str,
        now: i64,
    ) -> Result<ChildKey, MintError> {
        let window = self.mints.entry(parent.to_string()).or_default();
        window.retain(|t| now - *t < 60);
        if window.len() >= self.config.mints_per_minute as usize {
            return Err(MintError::RateLimited);
        }
        let active = self
            .children
            .iter()
            .filter(|c| c.parent == parent && c.active)
            .count();
        if active >= self.config.cap {
            return Err(MintError::Cap);
        }
        window.push(now);
        self.next += 1;
        let key = format!("kn-{}", random_hex48());
        let child = ChildKey {
            id: format!("key_{:08}", self.next),
            prefix: key.chars().take(11).collect(),
            key,
            label: format!("kenari-cli \u{b7} {tool} \u{b7} {host}"),
            parent: parent.to_string(),
            active: true,
            created_at: now,
            last_used_at: None,
        };
        self.children.push(child.clone());
        Ok(child)
    }

    /// The active children of `parent`, newest first.
    pub fn list(&self, parent: &str) -> Vec<ChildKey> {
        let mut rows: Vec<ChildKey> = self
            .children
            .iter()
            .filter(|c| c.parent == parent && c.active)
            .cloned()
            .collect();
        rows.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        rows
    }

    /// Revoke the active child `id` of `parent`. `false`: there is none.
    pub fn revoke(&mut self, parent: &str, id: &str) -> bool {
        match self
            .children
            .iter_mut()
            .find(|c| c.id == id && c.parent == parent && c.active)
        {
            Some(child) => {
                child.active = false;
                true
            }
            None => false,
        }
    }

    pub fn revoke_login(&mut self, key: &str) {
        self.revoked_logins.insert(key.to_string());
        for child in self.children.iter_mut().filter(|c| c.parent == key) {
            child.active = false;
        }
    }

    /// Revoke one child by id, as the dashboard does. `false`: no such active child.
    pub fn revoke_child(&mut self, id: &str) -> bool {
        match self.children.iter_mut().find(|c| c.id == id && c.active) {
            Some(child) => {
                child.active = false;
                true
            }
            None => false,
        }
    }

    pub fn all(&self) -> Vec<ChildKey> {
        self.children.clone()
    }
}
