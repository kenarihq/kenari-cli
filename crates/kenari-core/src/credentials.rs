//! The Kenari key. DESIGN.md §8.
//!
//! Resolution order: `KENARI_API_KEY` in the environment, then the OS keychain
//! (service `kenari`, account `default`), then the file `Paths::credentials_file()`
//! (mode 0600, parent 0700) used when no keychain is available (containers, SSH, CI).
//! `KENARI_CREDENTIAL_STORE=file` forces the file store.
//!
//! A key is never accepted on argv (`kenari login --api-key kn-...` is rejected:
//! shell history and `ps`), and never printed except masked (`kn-abcd…wxyz`).

use crate::Result;

#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Accepts only `kn-` keys of plausible length after trimming whitespace.
    pub fn parse(raw: &str) -> Result<ApiKey> {
        let _ = raw;
        todo!("M1: trim; must start with `kn-`; no inner whitespace; else Error::msg(\"that does not look like a Kenari key (kn-...)\")")
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    /// `kn-abcd…wxyz`. Short keys mask everything after `kn-`.
    pub fn masked(&self) -> String {
        todo!("M1")
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Env,
    Keychain,
    File,
}

pub trait CredentialStore {
    fn get(&self) -> Result<Option<ApiKey>>;
    fn set(&self, key: &ApiKey) -> Result<()>;
    /// Returns whether something was removed.
    fn delete(&self) -> Result<bool>;
    fn kind(&self) -> KeySource;
}
