//! The Kenari key. DESIGN.md §8.
//!
//! Resolution order: `KENARI_API_KEY` in the environment, then the OS keychain
//! (service `kenari`, account `default`), then the file `Paths::credentials_file()`
//! (mode 0600, parent 0700) used when no keychain is available (containers, SSH, CI).
//! `KENARI_CREDENTIAL_STORE=file` forces the file store.
//!
//! A key is never accepted on argv (`kenari login --api-key kn-...` is rejected:
//! shell history and `ps`), and never printed except masked (`kn-abcd…wxyz`).

use std::fs;

use serde::{Deserialize, Serialize};

use crate::endpoint::KEY_ENV;
use crate::fsx::{self, Mode};
use crate::paths::{EnvSource, Paths};
use crate::{Error, Result};

/// Where a person creates a key. Shown in errors so the fix is one click away.
pub const KEYS_URL: &str = "https://kenari.id/keys";
/// Forces the file store when set to `file`.
pub const STORE_ENV: &str = "KENARI_CREDENTIAL_STORE";

/// Test-only override of the keychain service name.
pub const KEYCHAIN_SERVICE_ENV: &str = "KENARI_KEYCHAIN_SERVICE";
/// Test-only: `1` makes kenari act as if the machine had no OS keychain, without opening
/// one. The test suites and CI set it, so a run under a real account (a developer's Mac, a
/// CI runner that is someone's own machine) never reads, writes or deletes an entry in that
/// account's keychain or Credential Manager. It is not documented for people.
pub const NO_KEYCHAIN_ENV: &str = "KENARI_NO_KEYCHAIN";
const KEYCHAIN_SERVICE: &str = "kenari";
/// Keys at least this long show their first and last four characters when masked.
/// Below it, four plus four would give away half the secret or more.
const MASK_REVEAL_MIN: usize = 16;

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Accepts only `kn-` keys of plausible length after trimming whitespace.
    ///
    /// `kn-` then at least eight of `[A-Za-z0-9_-]`. Today's keys are `kn-` plus 48 hex
    /// characters, so this is wider than the Node CLI's `setKey` (alphanumerics only) on
    /// purpose: a future key format using `-` or `_` must not lock people out. Anything
    /// else (a `sk-` key pasted by mistake, a key with a space in the middle from a bad
    /// line wrap) is refused before it is stored.
    pub fn parse(raw: &str) -> Result<ApiKey> {
        let key = raw.trim();
        let valid = key
            .strip_prefix("kn-")
            .is_some_and(|rest| rest.len() >= 8 && rest.bytes().all(is_key_byte));
        if valid {
            Ok(ApiKey(key.to_string()))
        } else {
            Err(Error::msg(format!(
                "that does not look like a Kenari key (kn-...). Create one at {KEYS_URL}"
            )))
        }
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// `kn-abcd…wxyz`. Short keys mask everything after `kn-`.
    pub fn masked(&self) -> String {
        // `parse` guarantees the `kn-` prefix and ASCII, so byte slicing is safe.
        let body = &self.0[3..];
        if body.len() < MASK_REVEAL_MIN {
            return "kn-…".to_string();
        }
        format!("kn-{}…{}", &body[..4], &body[body.len() - 4..])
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

// ---------------------------------------------------------------------------
// Keychain
// ---------------------------------------------------------------------------

const NO_KEYCHAIN: &str = "no OS keychain is available on this machine";

/// True when `error` came from [`KeychainStore`] because the platform has no usable
/// keychain (headless Linux without a Secret Service, a container, SSH). Callers fall
/// back to [`FileStore`] on this and treat every other error as real.
pub fn is_keychain_unavailable(error: &Error) -> bool {
    matches!(error, Error::Message(m) if m.starts_with(NO_KEYCHAIN))
}

/// The three calls we make on a keychain entry, so the error mapping is testable
/// without a keychain (CI has none).
trait Vault {
    fn get(&self) -> keyring::Result<String>;
    fn set(&self, secret: &str) -> keyring::Result<()>;
    fn delete(&self) -> keyring::Result<()>;
}

struct KeyringVault(keyring::Entry);

impl Vault for KeyringVault {
    fn get(&self) -> keyring::Result<String> {
        self.0.get_password()
    }
    fn set(&self, secret: &str) -> keyring::Result<()> {
        self.0.set_password(secret)
    }
    fn delete(&self) -> keyring::Result<()> {
        self.0.delete_credential()
    }
}

/// The OS keychain: macOS Keychain, Windows Credential Manager, or a Secret Service
/// (GNOME Keyring, KWallet) on Linux. Service `kenari`, account `default`.
pub struct KeychainStore {
    vault: Result<Box<dyn Vault>, String>,
}

/// The keychain account of the login key.
const LOGIN_ACCOUNT: &str = "default";

impl KeychainStore {
    pub fn new() -> KeychainStore {
        KeychainStore::with_service(KEYCHAIN_SERVICE)
    }

    /// The keychain entry named by `env` (see [`KEYCHAIN_SERVICE_ENV`]).
    pub fn from_env(env: &dyn EnvSource) -> KeychainStore {
        KeychainStore::with_service(&keychain_service(env))
    }

    /// The entry for the child key of `harness` (account `child/<harness id>`) in the
    /// service named by `env`.
    pub fn for_child(env: &dyn EnvSource, harness: &str) -> KeychainStore {
        KeychainStore::with_account(&keychain_service(env), &format!("child/{harness}"))
    }

    fn with_service(service: &str) -> KeychainStore {
        KeychainStore::with_account(service, LOGIN_ACCOUNT)
    }

    fn with_account(service: &str, account: &str) -> KeychainStore {
        // Unit tests plant an in-memory vault under a unique service name, so the
        // public entry points (`clear_all`, `resolve_key`) can be driven end to end
        // without a Secret Service. Not compiled into the product.
        #[cfg(test)]
        if let Some(vault) = tests::planted_vault(service) {
            return KeychainStore { vault: Ok(vault) };
        }
        // Read here, the one place every keychain handle is made, so no caller can miss it.
        if keychain_switched_off(std::env::var_os(NO_KEYCHAIN_ENV).as_deref()) {
            return KeychainStore {
                vault: Err(format!("{NO_KEYCHAIN_ENV}=1")),
            };
        }
        let vault = keyring::Entry::new(service, account)
            .map(|entry| Box::new(KeyringVault(entry)) as Box<dyn Vault>)
            .map_err(|e| e.to_string());
        KeychainStore { vault }
    }

    /// Whether a keychain backend answers at all. A missing entry counts as available;
    /// only "no backend" and "cannot reach it" do not.
    pub fn is_available(&self) -> bool {
        !matches!(self.get(), Err(ref e) if is_keychain_unavailable(e))
    }

    fn vault(&self) -> Result<&dyn Vault> {
        match &self.vault {
            Ok(v) => Ok(v.as_ref()),
            Err(cause) => Err(unavailable(cause)),
        }
    }
}

/// Whether [`NO_KEYCHAIN_ENV`] holds `1`.
fn keychain_switched_off(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

impl Default for KeychainStore {
    fn default() -> Self {
        KeychainStore::new()
    }
}

fn unavailable(cause: &str) -> Error {
    Error::msg(format!(
        "{NO_KEYCHAIN} ({cause}). Set {STORE_ENV}=file to keep the key in a private file instead, \
         or export {KEY_ENV}"
    ))
}

/// Backend-level failures mean "this machine has no keychain we can use"; the rest
/// (bad encoding, an oversized value) are about the entry itself. Those say which
/// operation failed and how to get unstuck: replace the entry, or use the file store.
fn map_keychain_error(e: keyring::Error, doing: &str) -> Error {
    match e {
        keyring::Error::NoDefaultStore
        | keyring::Error::NoStorageAccess(_)
        | keyring::Error::PlatformFailure(_) => unavailable(&e.to_string()),
        other => Error::msg(format!(
            "keychain error while {doing} the kenari key: {other}. \
             Run: kenari logout, then kenari login to replace the entry, \
             or set {STORE_ENV}=file to keep the key in a private file instead"
        )),
    }
}

impl CredentialStore for KeychainStore {
    fn get(&self) -> Result<Option<ApiKey>> {
        match self.vault()?.get() {
            Ok(raw) => ApiKey::parse(&raw).map(Some).map_err(|_| {
                Error::msg("the key in the OS keychain is not a Kenari key. Run: kenari login")
            }),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_keychain_error(e, "reading")),
        }
    }

    fn set(&self, key: &ApiKey) -> Result<()> {
        self.vault()?
            .set(key.expose())
            .map_err(|e| map_keychain_error(e, "storing"))
    }

    fn delete(&self) -> Result<bool> {
        match self.vault()?.delete() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(map_keychain_error(e, "removing")),
        }
    }

    fn kind(&self) -> KeySource {
        KeySource::Keychain
    }
}

// ---------------------------------------------------------------------------
// File
// ---------------------------------------------------------------------------

/// `Paths::credentials_file()`: `{"key": "kn-..."}`, mode 0600 in a 0700 directory.
pub struct FileStore {
    path: std::path::PathBuf,
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    key: Option<String>,
}

impl FileStore {
    pub fn new(paths: &Paths) -> FileStore {
        FileStore {
            path: paths.credentials_file(),
        }
    }

    fn file_error(&self, message: impl Into<String>) -> Error {
        Error::File {
            path: self.path.clone(),
            message: message.into(),
        }
    }
}

impl CredentialStore for FileStore {
    fn get(&self) -> Result<Option<ApiKey>> {
        let raw = match crate::fsx::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(self.file_error(format!(
                "cannot read it ({e}). Check its permissions, or remove it and run: kenari login"
            )))
            }
        };
        let file: KeyFile = serde_json::from_str(&raw)
            .map_err(|_| self.file_error("is not valid JSON. Fix or remove it, then retry."))?;
        match file.key {
            None => Ok(None),
            Some(k) => ApiKey::parse(&k)
                .map(Some)
                .map_err(|_| self.file_error("does not hold a Kenari key. Run: kenari login")),
        }
    }

    fn set(&self, key: &ApiKey) -> Result<()> {
        let body = serde_json::to_string_pretty(&KeyFile {
            key: Some(key.expose().to_string()),
        })
        .expect("a string field always serializes")
            + "\n";
        fsx::write_atomic(&self.path, body.as_bytes(), Mode::Private)
    }

    fn delete(&self) -> Result<bool> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(self.file_error(format!(
                "cannot delete it ({e}). Delete the file by hand to finish logging out"
            ))),
        }
    }

    fn kind(&self) -> KeySource {
        KeySource::File
    }
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// The keychain service name: `kenari`, unless `KENARI_KEYCHAIN_SERVICE` names another.
/// The override exists for tests (the CLI end-to-end tests give every run a unique name,
/// so a developer's real `kenari` entry is never read or deleted). It is not documented
/// for people and nothing in kenari sets it.
fn keychain_service(env: &dyn EnvSource) -> String {
    env.var(KEYCHAIN_SERVICE_ENV)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| KEYCHAIN_SERVICE.to_string())
}

fn file_store_forced(env: &dyn EnvSource) -> bool {
    env.var(STORE_ENV)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("file"))
}

/// The store `kenari login` writes to: the file store when `KENARI_CREDENTIAL_STORE=file`,
/// else the keychain when one answers, else the file store. Probes the keychain once
/// (it can be slow on a locked Secret Service).
///
/// This is the write target only. It is not what logout clears: resolution reads the
/// keychain and then the file, so emptying just the write target can leave the other
/// store's key active. Logout is [`clear_all`].
pub fn default_store(env: &dyn EnvSource, paths: &Paths) -> Box<dyn CredentialStore> {
    if !file_store_forced(env) {
        let keychain = KeychainStore::from_env(env);
        if keychain.is_available() {
            return Box::new(keychain);
        }
    }
    Box::new(FileStore::new(paths))
}

/// What [`clear_all`] found and did in one store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cleared {
    /// A key was there and is gone.
    Removed,
    /// Nothing was stored.
    Absent,
    /// There is no keychain on this machine, so there was nothing to clear.
    Unavailable,
    /// The store could not be cleared; the message says why and what to do.
    Failed(String),
}

/// The outcome of [`clear_all`], store by store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearReport {
    pub keychain: Cleared,
    pub file: Cleared,
}

impl ClearReport {
    /// Whether a key was removed from at least one store.
    pub fn any_removed(&self) -> bool {
        [&self.keychain, &self.file].contains(&&Cleared::Removed)
    }

    /// `(store, message)` for every store that could not be cleared.
    pub fn failures(&self) -> Vec<(&'static str, &str)> {
        [
            ("the OS keychain", &self.keychain),
            ("the credentials file", &self.file),
        ]
        .into_iter()
        .filter_map(|(name, c)| match c {
            Cleared::Failed(m) => Some((name, m.as_str())),
            _ => None,
        })
        .collect()
    }
}

/// Remove the stored key from every store, for `kenari logout`. Both stores are always
/// attempted, even when the first fails, and the report says what happened in each, so
/// a half-finished logout is never presented as done: resolution reads the keychain and
/// then the file (see [`resolve_key`]), and clearing only one would let the other's key
/// become the active one (Astra core D1). `KENARI_CREDENTIAL_STORE=file` changes where
/// login writes and where resolution starts, never what logout clears (R16): the
/// keychain is cleared too, or unsetting the variable would revive its old key.
pub fn clear_all(env: &dyn EnvSource, paths: &Paths) -> ClearReport {
    clear_all_with(paths, &KeychainStore::from_env(env))
}

/// [`clear_all`] with the keychain injected (`None`: not to be touched).
pub(crate) fn clear_all_with(paths: &Paths, keychain: &dyn CredentialStore) -> ClearReport {
    let outcome = |result: Result<bool>| match result {
        Ok(true) => Cleared::Removed,
        Ok(false) => Cleared::Absent,
        Err(e) if is_keychain_unavailable(&e) => Cleared::Unavailable,
        Err(e) => Cleared::Failed(e.to_string()),
    };
    ClearReport {
        keychain: outcome(keychain.delete()),
        file: outcome(FileStore::new(paths).delete()),
    }
}

/// The key to use and where it came from: env, then keychain, then file.
///
/// An unusable keychain is skipped, not fatal, so a container with no Secret Service
/// still reads its credentials file. A `KENARI_API_KEY` that is set but malformed is an
/// error: silently falling through to a stored key would send requests as the wrong account.
pub fn resolve_key(env: &dyn EnvSource, paths: &Paths) -> Result<Option<(ApiKey, KeySource)>> {
    resolve_key_with(env, paths, &KeychainStore::from_env(env))
}

/// [`resolve_key`] with the keychain injected, so tests never touch a real one.
pub(crate) fn resolve_key_with(
    env: &dyn EnvSource,
    paths: &Paths,
    keychain: &dyn CredentialStore,
) -> Result<Option<(ApiKey, KeySource)>> {
    if let Some(raw) = env.var(KEY_ENV).filter(|v| !v.trim().is_empty()) {
        let key = ApiKey::parse(&raw).map_err(|_| {
            Error::msg(format!(
                "{KEY_ENV} is set but does not look like a Kenari key (kn-...). \
                 Fix or unset it, or create a key at {KEYS_URL}"
            ))
        })?;
        return Ok(Some((key, KeySource::Env)));
    }
    stored_key_with(env, paths, keychain)
}

/// The key `kenari login` stored (keychain, then file), whatever `KENARI_API_KEY` says.
/// What `logout` revokes the per-tool keys with: the parent is the stored login (M4-26).
pub fn stored_key(env: &dyn EnvSource, paths: &Paths) -> Result<Option<(ApiKey, KeySource)>> {
    stored_key_with(env, paths, &KeychainStore::from_env(env))
}

fn stored_key_with(
    env: &dyn EnvSource,
    paths: &Paths,
    keychain: &dyn CredentialStore,
) -> Result<Option<(ApiKey, KeySource)>> {
    if !file_store_forced(env) {
        match keychain.get() {
            Ok(Some(key)) => return Ok(Some((key, KeySource::Keychain))),
            Ok(None) => {}
            Err(e) if is_keychain_unavailable(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(FileStore::new(paths)
        .get()?
        .map(|key| (key, KeySource::File)))
}

#[derive(Deserialize)]
struct LegacyCredentials {
    api_key: Option<String>,
}

/// The key the v2 Node CLI stored in `<legacy_home>/credentials.json`
/// (`{"api_key": "kn-..."}`), for migration. `Ok(None)` when there is no such file.
pub fn legacy_key(paths: &Paths) -> Result<Option<ApiKey>> {
    let path = paths.legacy_home.join("credentials.json");
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Error::File {
                path,
                message: e.to_string(),
            })
        }
    };
    let parsed: LegacyCredentials = serde_json::from_str(&raw).map_err(|_| Error::File {
        path: path.clone(),
        message: "is not valid JSON. Fix or remove it, then retry.".into(),
    })?;
    match parsed.api_key {
        None => Ok(None),
        Some(k) => ApiKey::parse(&k).map(Some).map_err(|_| Error::File {
            path,
            message: "does not hold a Kenari key. Run: kenari login".into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Os;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    const KEY: &str = "kn-f4kef4kef4kef4kef4kef4kef4kef4kef4kef4kef4ke1234";

    struct FakeEnv(HashMap<String, String>);
    impl FakeEnv {
        fn new(pairs: &[(&str, &str)]) -> FakeEnv {
            FakeEnv(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            )
        }
    }
    impl EnvSource for FakeEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
        fn home_dir(&self) -> Option<PathBuf> {
            None
        }
        fn os(&self) -> Os {
            Os::Linux
        }
    }

    fn paths_in(root: &Path) -> Paths {
        Paths {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
            runtime: root.join("run"),
            legacy_home: root.join("legacy"),
        }
    }

    /// An in-memory keychain with a switchable failure.
    struct FakeKeychain {
        key: RefCell<Option<ApiKey>>,
        unavailable: bool,
    }
    impl FakeKeychain {
        fn with(key: Option<&str>) -> FakeKeychain {
            FakeKeychain {
                key: RefCell::new(key.map(|k| ApiKey::parse(k).unwrap())),
                unavailable: false,
            }
        }
        fn broken() -> FakeKeychain {
            FakeKeychain {
                key: RefCell::new(None),
                unavailable: true,
            }
        }
    }
    impl CredentialStore for FakeKeychain {
        fn get(&self) -> Result<Option<ApiKey>> {
            if self.unavailable {
                return Err(unavailable("test"));
            }
            Ok(self.key.borrow().clone())
        }
        fn set(&self, key: &ApiKey) -> Result<()> {
            if self.unavailable {
                return Err(unavailable("test"));
            }
            *self.key.borrow_mut() = Some(key.clone());
            Ok(())
        }
        fn delete(&self) -> Result<bool> {
            if self.unavailable {
                return Err(unavailable("test"));
            }
            Ok(self.key.borrow_mut().take().is_some())
        }
        fn kind(&self) -> KeySource {
            KeySource::Keychain
        }
    }

    // ----- ApiKey -----

    #[test]
    fn key_roundtrip_validation_masking() {
        // Port of "key roundtrip, validation, masking" in the Node store test. The mask
        // format changed (`kn-f4ke…1234`, DESIGN.md §8) but the rule is the same: never
        // the whole key.
        assert!(ApiKey::parse("sk-nope").is_err());
        let key = ApiKey::parse(KEY).unwrap();
        assert_eq!(key.expose(), KEY);
        assert_eq!(key.masked(), "kn-f4ke…1234");
        assert!(!key.masked().contains(&KEY[8..40]));
    }

    #[test]
    fn parse_trims_and_rejects_bad_shapes() {
        assert_eq!(ApiKey::parse(&format!("  {KEY}\n")).unwrap().expose(), KEY);
        for bad in [
            "",
            "kn-",
            "kn-short",
            "kn-1234567",
            "KN-12345678",
            "kn-1234 5678",
            "kn-12345678\nkn-12345678",
            "kn-1234567é",
            "sk-12345678",
        ] {
            assert!(ApiKey::parse(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(ApiKey::parse("kn-12345678").is_ok());
        // `-` and `_` are accepted after the prefix, as hardening against a new format.
        assert!(ApiKey::parse("kn-abc_def-123").is_ok());
        assert!(ApiKey::parse("kn-_-_-_-_-").is_ok());
        assert!(ApiKey::parse("kn-abc.def-123").is_err());
        let msg = ApiKey::parse("nope").unwrap_err().to_string();
        assert!(msg.contains("kn-") && msg.contains(KEYS_URL), "{msg}");
    }

    #[test]
    fn short_keys_mask_everything_after_the_prefix() {
        assert_eq!(ApiKey::parse("kn-12345678").unwrap().masked(), "kn-…");
        // 15 chars after the prefix is still "short"; 16 is the first that reveals ends.
        assert_eq!(
            ApiKey::parse("kn-123456789012345").unwrap().masked(),
            "kn-…"
        );
        assert_eq!(
            ApiKey::parse("kn-abcd12345678wxyz").unwrap().masked(),
            "kn-abcd…wxyz"
        );
    }

    #[test]
    fn debug_never_shows_the_key() {
        let key = ApiKey::parse(KEY).unwrap();
        assert!(!format!("{key:?}").contains("f4ke"));
    }

    // ----- keychain mapping -----

    struct FakeVault(
        RefCell<Vec<keyring::Result<String>>>,
        RefCell<Vec<keyring::Result<()>>>,
    );
    impl Vault for FakeVault {
        fn get(&self) -> keyring::Result<String> {
            self.0.borrow_mut().remove(0)
        }
        fn set(&self, _: &str) -> keyring::Result<()> {
            self.1.borrow_mut().remove(0)
        }
        fn delete(&self) -> keyring::Result<()> {
            self.1.borrow_mut().remove(0)
        }
    }
    fn store_with(
        gets: Vec<keyring::Result<String>>,
        writes: Vec<keyring::Result<()>>,
    ) -> KeychainStore {
        KeychainStore {
            vault: Ok(Box::new(FakeVault(
                RefCell::new(gets),
                RefCell::new(writes),
            ))),
        }
    }

    #[test]
    fn keychain_no_entry_is_none_and_delete_false() {
        let s = store_with(
            vec![Err(keyring::Error::NoEntry)],
            vec![Err(keyring::Error::NoEntry)],
        );
        assert_eq!(s.get().unwrap(), None);
        assert!(!s.delete().unwrap());
    }

    /// A vault that keeps what it is given, like a real keychain, and remembers every
    /// secret it was asked to store.
    struct MemoryVault {
        secret: RefCell<Option<String>>,
        stored: std::rc::Rc<RefCell<Vec<String>>>,
    }
    impl Vault for MemoryVault {
        fn get(&self) -> keyring::Result<String> {
            self.secret.borrow().clone().ok_or(keyring::Error::NoEntry)
        }
        fn set(&self, secret: &str) -> keyring::Result<()> {
            self.stored.borrow_mut().push(secret.to_owned());
            *self.secret.borrow_mut() = Some(secret.to_owned());
            Ok(())
        }
        fn delete(&self) -> keyring::Result<()> {
            self.secret
                .borrow_mut()
                .take()
                .map(|_| ())
                .ok_or(keyring::Error::NoEntry)
        }
    }

    #[test]
    fn keychain_roundtrip_through_the_vault() {
        // Astra core V1: with a queued fake the returned key was preloaded, so a setter
        // that stored the wrong thing still passed. The vault here only ever returns
        // what `set` gave it.
        let stored = std::rc::Rc::new(RefCell::new(Vec::new()));
        let s = KeychainStore {
            vault: Ok(Box::new(MemoryVault {
                secret: RefCell::new(None),
                stored: stored.clone(),
            })),
        };
        assert_eq!(s.get().unwrap(), None);
        s.set(&ApiKey::parse(KEY).unwrap()).unwrap();
        assert_eq!(
            *stored.borrow(),
            vec![KEY.to_owned()],
            "the exact secret reaches the vault"
        );
        assert_eq!(s.get().unwrap().unwrap().expose(), KEY);
        s.set(&ApiKey::parse("kn-another12345678").unwrap())
            .unwrap();
        assert_eq!(s.get().unwrap().unwrap().expose(), "kn-another12345678");
        assert!(s.delete().unwrap());
        assert_eq!(s.get().unwrap(), None, "deleting changes what is read next");
        assert!(!s.delete().unwrap());
    }

    #[test]
    fn keychain_errors_that_are_not_unavailability_say_how_to_recover() {
        // Astra core K2: BadEncoding used to surface as a bare `keychain error: ...`.
        for (failure, doing) in [
            (keyring::Error::BadEncoding(vec![0xff]), "reading"),
            (keyring::Error::TooLong("password".into(), 10), "reading"),
        ] {
            let s = store_with(vec![Err(failure)], vec![]);
            let err = s.get().unwrap_err();
            assert!(!is_keychain_unavailable(&err), "{err}");
            let text = err.to_string();
            assert!(text.contains(doing), "{text}");
            assert!(
                text.contains("kenari login") && text.contains("KENARI_CREDENTIAL_STORE=file"),
                "{text}"
            );
        }
        let s = store_with(vec![], vec![Err(keyring::Error::BadEncoding(vec![0xff]))]);
        let text = s.set(&ApiKey::parse(KEY).unwrap()).unwrap_err().to_string();
        assert!(
            text.contains("storing") && text.contains("kenari login"),
            "{text}"
        );
        let s = store_with(vec![], vec![Err(keyring::Error::BadEncoding(vec![0xff]))]);
        let text = s.delete().unwrap_err().to_string();
        assert!(text.contains("removing"), "{text}");
    }

    #[test]
    fn keychain_with_no_backend_says_so_and_names_the_fallback() {
        // A headless box: the Secret Service is not on the bus. The caller must be able
        // to tell this apart from a real failure so it can fall back to the file store.
        let failure = || keyring::Error::NoStorageAccess("no secret service".into());
        let s = store_with(vec![Err(failure())], vec![Err(failure())]);
        let err = s.get().unwrap_err();
        assert!(is_keychain_unavailable(&err), "{err}");
        assert!(
            err.to_string().contains("KENARI_CREDENTIAL_STORE=file"),
            "{err}"
        );
        assert!(is_keychain_unavailable(
            &s.set(&ApiKey::parse(KEY).unwrap()).unwrap_err()
        ));

        let broken = KeychainStore {
            vault: Err("no default store".into()),
        };
        assert!(is_keychain_unavailable(&broken.get().unwrap_err()));
        assert!(!broken.is_available());
    }

    #[test]
    fn keychain_garbage_value_is_a_real_error_not_unavailable() {
        let s = store_with(vec![Ok("sk-not-ours".into())], vec![]);
        let err = s.get().unwrap_err();
        assert!(!is_keychain_unavailable(&err));
        assert!(err.to_string().contains("kenari login"));
    }

    /// Needs a real keychain (macOS, Windows, or Linux with a Secret Service), which CI
    /// does not have. Run with `cargo test -p kenari-core -- --ignored keychain_live`.
    #[test]
    #[ignore = "needs a real OS keychain"]
    fn keychain_live_roundtrip() {
        let s = KeychainStore::new();
        let key = ApiKey::parse(KEY).unwrap();
        let before = s.get().unwrap();
        s.set(&key).unwrap();
        assert_eq!(s.get().unwrap(), Some(key));
        assert!(s.delete().unwrap());
        assert_eq!(s.get().unwrap(), None);
        if let Some(prev) = before {
            s.set(&prev).unwrap();
        }
    }

    // ----- file store -----

    #[test]
    fn file_store_roundtrip_and_layout() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let store = FileStore::new(&paths);
        assert_eq!(store.get().unwrap(), None);
        assert!(!store.delete().unwrap());
        let key = ApiKey::parse(KEY).unwrap();
        store.set(&key).unwrap();
        assert_eq!(store.get().unwrap(), Some(key));
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(paths.credentials_file()).unwrap()).unwrap();
        assert_eq!(on_disk, serde_json::json!({ "key": KEY }));
        assert!(store.delete().unwrap());
        assert_eq!(store.get().unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn credentials_file_is_0600_and_parent_0700() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        // A pre-existing, too-open config dir is tightened, not trusted.
        fs::create_dir_all(&paths.config).unwrap();
        fs::set_permissions(&paths.config, fs::Permissions::from_mode(0o755)).unwrap();
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&paths.credentials_file()), 0o600);
        assert_eq!(mode(&paths.config), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn overwriting_resets_a_loosened_mode_and_leaves_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let store = FileStore::new(&paths);
        store.set(&ApiKey::parse(KEY).unwrap()).unwrap();
        fs::set_permissions(paths.credentials_file(), fs::Permissions::from_mode(0o644)).unwrap();
        store
            .set(&ApiKey::parse("kn-another12345678").unwrap())
            .unwrap();
        assert_eq!(
            fs::metadata(paths.credentials_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let names: Vec<_> = fs::read_dir(&paths.config)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("credentials")]);
    }

    #[cfg(unix)]
    #[test]
    fn file_store_refuses_to_write_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        fs::create_dir_all(&paths.config).unwrap();
        let real = dir.path().join("real.txt");
        fs::write(&real, "x").unwrap();
        std::os::unix::fs::symlink(&real, paths.credentials_file()).unwrap();
        let err = FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&real).unwrap(), "x");
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_at_the_temp_name_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        fs::create_dir_all(&paths.config).unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "keep").unwrap();
        let tmp = paths
            .config
            .join(format!(".credentials.kenari-{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        assert!(FileStore::new(&paths).get().unwrap().is_some());
    }

    #[test]
    fn file_store_reports_garbage_with_the_path_and_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        fs::create_dir_all(&paths.config).unwrap();
        let file = paths.credentials_file();
        fs::write(&file, "{oops").unwrap();
        let err = FileStore::new(&paths).get().unwrap_err().to_string();
        assert!(
            err.contains("credentials") && err.contains("not valid JSON"),
            "{err}"
        );

        fs::write(&file, r#"{"key":"sk-wrong"}"#).unwrap();
        let err = FileStore::new(&paths).get().unwrap_err().to_string();
        assert!(err.contains("kenari login"), "{err}");

        // An empty object is "no key yet", not corruption.
        fs::write(&file, "{}").unwrap();
        assert_eq!(FileStore::new(&paths).get().unwrap(), None);
    }

    // ----- resolution -----

    #[test]
    fn resolve_prefers_env_then_keychain_then_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse("kn-fromfile12345678").unwrap())
            .unwrap();
        let keychain = FakeKeychain::with(Some("kn-fromkeychain12345678"));
        let env = FakeEnv::new(&[("KENARI_API_KEY", "kn-fromenv123456789")]);

        let (key, source) = resolve_key_with(&env, &paths, &keychain).unwrap().unwrap();
        assert_eq!(
            (key.expose(), source),
            ("kn-fromenv123456789", KeySource::Env)
        );

        let none = FakeEnv::new(&[]);
        let (key, source) = resolve_key_with(&none, &paths, &keychain).unwrap().unwrap();
        assert_eq!(
            (key.expose(), source),
            ("kn-fromkeychain12345678", KeySource::Keychain)
        );

        let empty_keychain = FakeKeychain::with(None);
        let (key, source) = resolve_key_with(&none, &paths, &empty_keychain)
            .unwrap()
            .unwrap();
        assert_eq!(
            (key.expose(), source),
            ("kn-fromfile12345678", KeySource::File)
        );
    }

    #[test]
    fn resolve_skips_an_unavailable_keychain_and_reads_the_file() {
        // The container case: no Secret Service, credentials in the file store.
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let (key, source) = resolve_key_with(&FakeEnv::new(&[]), &paths, &FakeKeychain::broken())
            .unwrap()
            .unwrap();
        assert_eq!((key.expose(), source), (KEY, KeySource::File));
    }

    #[test]
    fn resolve_returns_none_when_nothing_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        assert!(
            resolve_key_with(&FakeEnv::new(&[]), &paths, &FakeKeychain::broken())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn credential_store_file_forces_the_file_and_never_asks_the_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let keychain = FakeKeychain::with(Some("kn-fromkeychain12345678"));
        let forced = FakeEnv::new(&[("KENARI_CREDENTIAL_STORE", "file")]);
        assert!(resolve_key_with(&forced, &paths, &keychain)
            .unwrap()
            .is_none());
        assert_eq!(default_store(&forced, &paths).kind(), KeySource::File);
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let (_, source) = resolve_key_with(&forced, &paths, &keychain)
            .unwrap()
            .unwrap();
        assert_eq!(source, KeySource::File);
    }

    #[test]
    fn env_is_still_first_when_the_file_store_is_forced() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let env = FakeEnv::new(&[
            ("KENARI_CREDENTIAL_STORE", "file"),
            ("KENARI_API_KEY", "kn-fromenv123456789"),
        ]);
        let (_, source) = resolve_key_with(&env, &paths, &FakeKeychain::broken())
            .unwrap()
            .unwrap();
        assert_eq!(source, KeySource::Env);
    }

    #[test]
    fn a_malformed_env_key_is_an_error_not_a_silent_fallthrough() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let env = FakeEnv::new(&[("KENARI_API_KEY", "sk-wrong")]);
        let err = resolve_key_with(&env, &paths, &FakeKeychain::broken())
            .unwrap_err()
            .to_string();
        assert!(err.contains("KENARI_API_KEY"), "{err}");
        // Blank counts as unset.
        let blank = FakeEnv::new(&[("KENARI_API_KEY", "  ")]);
        let (_, source) = resolve_key_with(&blank, &paths, &FakeKeychain::broken())
            .unwrap()
            .unwrap();
        assert_eq!(source, KeySource::File);
    }

    #[test]
    fn a_real_keychain_error_is_not_swallowed() {
        struct Failing;
        impl CredentialStore for Failing {
            fn get(&self) -> Result<Option<ApiKey>> {
                Err(Error::msg("keychain error: bad encoding"))
            }
            fn set(&self, _: &ApiKey) -> Result<()> {
                unreachable!()
            }
            fn delete(&self) -> Result<bool> {
                unreachable!()
            }
            fn kind(&self) -> KeySource {
                KeySource::Keychain
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        assert!(resolve_key_with(&FakeEnv::new(&[]), &paths, &Failing).is_err());
    }

    // ----- logout -----

    /// A keychain whose delete fails for a reason that is not "no keychain here".
    struct StuckKeychain;
    impl CredentialStore for StuckKeychain {
        fn get(&self) -> Result<Option<ApiKey>> {
            Ok(None)
        }
        fn set(&self, _: &ApiKey) -> Result<()> {
            Ok(())
        }
        fn delete(&self) -> Result<bool> {
            Err(Error::msg(
                "keychain error while removing the kenari key: locked",
            ))
        }
        fn kind(&self) -> KeySource {
            KeySource::Keychain
        }
    }

    #[test]
    fn logout_with_an_empty_keychain_still_removes_the_file_key() {
        // Astra core D1: the write target was an empty keychain, so "delete the default
        // store" left the file key active.
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let keychain = FakeKeychain::with(None);
        let report = clear_all_with(&paths, &keychain);
        assert_eq!(
            report,
            ClearReport {
                keychain: Cleared::Absent,
                file: Cleared::Removed
            }
        );
        assert!(report.any_removed() && report.failures().is_empty());
        assert!(resolve_key_with(&FakeEnv::new(&[]), &paths, &keychain)
            .unwrap()
            .is_none());
    }

    #[test]
    fn logout_removes_both_stores_so_an_older_file_key_does_not_surface() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse("kn-oldfilekey12345678").unwrap())
            .unwrap();
        let keychain = FakeKeychain::with(Some(KEY));
        let report = clear_all_with(&paths, &keychain);
        assert_eq!(
            report,
            ClearReport {
                keychain: Cleared::Removed,
                file: Cleared::Removed
            }
        );
        assert!(resolve_key_with(&FakeEnv::new(&[]), &paths, &keychain)
            .unwrap()
            .is_none());
    }

    #[test]
    fn logout_reports_each_store_and_never_stops_at_the_first_failure() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let report = clear_all_with(&paths, &StuckKeychain);
        assert!(
            matches!(&report.keychain, Cleared::Failed(m) if m.contains("locked")),
            "{report:?}"
        );
        assert_eq!(
            report.file,
            Cleared::Removed,
            "the file store is cleared regardless"
        );
        assert_eq!(report.failures().len(), 1);
        assert_eq!(report.failures()[0].0, "the OS keychain");

        let none = clear_all_with(&paths, &FakeKeychain::broken());
        assert_eq!(
            none,
            ClearReport {
                keychain: Cleared::Unavailable,
                file: Cleared::Absent
            }
        );
        assert!(!none.any_removed());
    }

    type PlantedKey = std::rc::Rc<RefCell<Option<String>>>;

    struct PlantedVault(PlantedKey);
    impl Vault for PlantedVault {
        fn get(&self) -> keyring::Result<String> {
            self.0.borrow().clone().ok_or(keyring::Error::NoEntry)
        }
        fn set(&self, secret: &str) -> keyring::Result<()> {
            *self.0.borrow_mut() = Some(secret.to_owned());
            Ok(())
        }
        fn delete(&self) -> keyring::Result<()> {
            self.0
                .borrow_mut()
                .take()
                .map(|_| ())
                .ok_or(keyring::Error::NoEntry)
        }
    }

    thread_local! {
        static PLANTED: RefCell<HashMap<String, PlantedKey>> = RefCell::new(HashMap::new());
    }

    /// The vault planted for `service` on this thread, if any (see `with_service`).
    pub(super) fn planted_vault(service: &str) -> Option<Box<dyn Vault>> {
        PLANTED.with(|p| {
            p.borrow()
                .get(service)
                .map(|key| Box::new(PlantedVault(key.clone())) as Box<dyn Vault>)
        })
    }

    /// An in-memory keychain entry that every `KeychainStore` for `service` on this
    /// thread talks to, holding `key`. The returned cell shows what is left in it.
    fn plant_keychain(service: &str, key: Option<&str>) -> PlantedKey {
        let cell = std::rc::Rc::new(RefCell::new(key.map(str::to_owned)));
        PLANTED.with(|p| p.borrow_mut().insert(service.to_owned(), cell.clone()));
        cell
    }

    #[test]
    fn clear_all_with_the_file_store_forced_still_clears_the_keychain() {
        // Astra core A2 (round 3), R16. The earlier regression called `clear_all_with`,
        // which already cleared whatever keychain it was handed, so restoring the
        // forced-file bypass in `clear_all` itself would not have failed it. This one
        // goes through the public wrapper with KENARI_CREDENTIAL_STORE=file set and a
        // keychain (isolated with KENARI_KEYCHAIN_SERVICE) holding an older key.
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let service = "kenari-test-a2-forced-file-logout";
        let keychain = plant_keychain(service, Some("kn-oldkeychainkey12345678"));
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let forced = FakeEnv::new(&[(STORE_ENV, "file"), (KEYCHAIN_SERVICE_ENV, service)]);
        assert_eq!(
            default_store(&forced, &paths).kind(),
            KeySource::File,
            "the premise: login writes to the file store here"
        );

        let report = clear_all(&forced, &paths);

        assert_eq!(
            report,
            ClearReport {
                keychain: Cleared::Removed,
                file: Cleared::Removed
            }
        );
        assert_eq!(*keychain.borrow(), None, "the keychain entry is gone");
        // The variable is unset again: no stored key may come back.
        let unforced = FakeEnv::new(&[(KEYCHAIN_SERVICE_ENV, service)]);
        assert!(resolve_key(&unforced, &paths).unwrap().is_none());
    }

    #[test]
    fn logout_with_the_file_store_forced_still_clears_the_keychain() {
        // Astra core D1/A2, R16: both stores hold a key, logout runs with
        // KENARI_CREDENTIAL_STORE=file, then the variable is unset. The keychain key
        // used to become the active one again.
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        let keychain = FakeKeychain::with(Some("kn-oldkeychainkey12345678"));
        let report = clear_all_with(&paths, &keychain);
        assert_eq!(
            report,
            ClearReport {
                keychain: Cleared::Removed,
                file: Cleared::Removed
            }
        );
        let unforced = FakeEnv::new(&[]);
        assert!(resolve_key_with(&unforced, &paths, &keychain)
            .unwrap()
            .is_none());
    }

    #[test]
    fn only_a_1_switches_the_keychain_off() {
        use std::ffi::OsStr;
        assert!(keychain_switched_off(Some(OsStr::new("1"))));
        for other in ["", "0", "true", " 1"] {
            assert!(!keychain_switched_off(Some(OsStr::new(other))), "{other:?}");
        }
        assert!(!keychain_switched_off(None));
    }

    #[test]
    fn the_keychain_service_name_can_be_overridden_for_tests() {
        assert_eq!(keychain_service(&FakeEnv::new(&[])), "kenari");
        assert_eq!(
            keychain_service(&FakeEnv::new(&[(
                "KENARI_KEYCHAIN_SERVICE",
                "kenari-test-7"
            )])),
            "kenari-test-7"
        );
        assert_eq!(
            keychain_service(&FakeEnv::new(&[("KENARI_KEYCHAIN_SERVICE", "  ")])),
            "kenari",
            "a blank override is ignored"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_store_that_cannot_be_deleted_says_what_to_do() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        FileStore::new(&paths)
            .set(&ApiKey::parse(KEY).unwrap())
            .unwrap();
        fs::set_permissions(&paths.config, fs::Permissions::from_mode(0o500)).unwrap();
        let result = FileStore::new(&paths).delete();
        fs::set_permissions(&paths.config, fs::Permissions::from_mode(0o700)).unwrap();
        // root ignores directory permissions; only assert when the delete really failed.
        if let Err(e) = result {
            assert!(e.to_string().contains("by hand"), "{e}");
        }
    }

    // ----- concurrency -----

    #[test]
    fn concurrent_file_stores_each_write_a_whole_key_and_the_last_one_wins_intact() {
        // Astra core R2: two writers shared one temp name and could publish each
        // other's partial file while reporting success.
        let dir = tempfile::tempdir().unwrap();
        let paths = std::sync::Arc::new(paths_in(dir.path()));
        let keys: Vec<String> = (0..12)
            .map(|i| format!("kn-writer{i:02}{}", "a".repeat(40)))
            .collect();
        let handles: Vec<_> = keys
            .iter()
            .cloned()
            .map(|raw| {
                let paths = paths.clone();
                std::thread::spawn(move || {
                    let key = ApiKey::parse(&raw).unwrap();
                    for _ in 0..20 {
                        FileStore::new(&paths).set(&key).unwrap();
                        let read = FileStore::new(&paths).get().unwrap().unwrap();
                        assert!(
                            read.expose().starts_with("kn-writer"),
                            "a whole key, never a mix"
                        );
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let last = FileStore::new(&paths).get().unwrap().unwrap();
        assert!(keys.iter().any(|k| k == last.expose()));
        let leftovers: Vec<_> = fs::read_dir(&paths.config).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temp files remain");
    }

    // ----- legacy -----

    #[test]
    fn legacy_key_reads_the_v2_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        assert_eq!(legacy_key(&paths).unwrap(), None);
        fs::create_dir_all(&paths.legacy_home).unwrap();
        let file = paths.legacy_home.join("credentials.json");
        fs::write(&file, format!("{{\n  \"api_key\": \"{KEY}\"\n}}\n")).unwrap();
        assert_eq!(legacy_key(&paths).unwrap().unwrap().expose(), KEY);
        fs::write(&file, "{}").unwrap();
        assert_eq!(legacy_key(&paths).unwrap(), None);
        fs::write(&file, "{oops").unwrap();
        assert!(legacy_key(&paths)
            .unwrap_err()
            .to_string()
            .contains("not valid JSON"));
        fs::write(&file, r#"{"api_key":"sk-x"}"#).unwrap();
        assert!(legacy_key(&paths).is_err());
    }
}
