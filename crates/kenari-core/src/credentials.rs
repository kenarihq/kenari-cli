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
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::endpoint::KEY_ENV;
use crate::paths::{EnvSource, Paths};
use crate::{Error, Result};

/// Where a person creates a key. Shown in errors so the fix is one click away.
pub const KEYS_URL: &str = "https://kenari.id/keys";
/// Forces the file store when set to `file`.
pub const STORE_ENV: &str = "KENARI_CREDENTIAL_STORE";

const KEYCHAIN_SERVICE: &str = "kenari";
const KEYCHAIN_ACCOUNT: &str = "default";
/// Keys at least this long show their first and last four characters when masked.
/// Below it, four plus four would give away half the secret or more.
const MASK_REVEAL_MIN: usize = 16;

#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Accepts only `kn-` keys of plausible length after trimming whitespace.
    ///
    /// Same rule as the Node CLI's `setKey`: `kn-` then at least eight ASCII
    /// alphanumerics. Anything else (a `sk-` key pasted by mistake, a key with a
    /// space in the middle from a bad line wrap) is refused before it is stored.
    pub fn parse(raw: &str) -> Result<ApiKey> {
        let key = raw.trim();
        let valid = key
            .strip_prefix("kn-")
            .is_some_and(|rest| rest.len() >= 8 && rest.bytes().all(|b| b.is_ascii_alphanumeric()));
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

impl KeychainStore {
    pub fn new() -> KeychainStore {
        let vault = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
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
/// (bad encoding, an oversized value) are about the entry itself and are reported as is.
fn map_keychain_error(e: keyring::Error) -> Error {
    match e {
        keyring::Error::NoDefaultStore
        | keyring::Error::NoStorageAccess(_)
        | keyring::Error::PlatformFailure(_) => unavailable(&e.to_string()),
        other => Error::msg(format!("keychain error: {other}")),
    }
}

impl CredentialStore for KeychainStore {
    fn get(&self) -> Result<Option<ApiKey>> {
        match self.vault()?.get() {
            Ok(raw) => ApiKey::parse(&raw).map(Some).map_err(|_| {
                Error::msg("the key in the OS keychain is not a Kenari key. Run: kenari login")
            }),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_keychain_error(e)),
        }
    }

    fn set(&self, key: &ApiKey) -> Result<()> {
        self.vault()?.set(key.expose()).map_err(map_keychain_error)
    }

    fn delete(&self) -> Result<bool> {
        match self.vault()?.delete() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(map_keychain_error(e)),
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
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(self.file_error(e.to_string())),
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
        write_private_atomic(&self.path, body.as_bytes())
    }

    fn delete(&self) -> Result<bool> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(self.file_error(e.to_string())),
        }
    }

    fn kind(&self) -> KeySource {
        KeySource::File
    }
}

/// Write `content` to `file` through a temp file in the same directory, so a crash
/// never leaves a half-written key. The file is created 0600 and the parent 0700.
/// Refuses to replace a symlink: following one would write the key wherever it points.
fn write_private_atomic(file: &Path, content: &[u8]) -> Result<()> {
    let file_err = |message: String| Error::File {
        path: file.to_path_buf(),
        message,
    };
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(file_err(
                "is a symlink. Refusing to replace it with a regular file. \
                 Point kenari at the real file or edit it manually."
                    .into(),
            ))
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(file_err(e.to_string())),
    }
    let dir = file
        .parent()
        .ok_or_else(|| file_err("has no parent directory".into()))?;
    create_private_dir(dir).map_err(|e| file_err(e.to_string()))?;

    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.kenari-{}.tmp", std::process::id()));
    // A leftover from a crashed run. `create_new` below would refuse it, and refusing
    // is also what stops a planted symlink at this name from being written through.
    let _ = fs::remove_file(&tmp);
    let written = (|| -> std::io::Result<()> {
        let mut f = open_private(&tmp)?;
        f.write_all(content)?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(file_err(e.to_string()));
    }
    if let Err(e) = rename_with_retry(&tmp, file) {
        let _ = fs::remove_file(&tmp);
        return Err(file_err(e.to_string()));
    }
    Ok(())
}

#[cfg(unix)]
fn open_private(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // `mode` only applies to directories we create; tighten one that already existed
    // (an earlier version, or `mkdir` by hand, may have left 0755).
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)
}

/// On Windows a rename onto a file another process has open (antivirus, an editor)
/// fails transiently with EPERM/EBUSY/EACCES, so retry briefly, as the Node CLI did.
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let attempts = if cfg!(windows) { 5 } else { 1 };
    let mut last = None;
    for attempt in 0..attempts {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let retriable = e.kind() == std::io::ErrorKind::PermissionDenied;
                last = Some(e);
                if !retriable || attempt + 1 == attempts {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    Err(last.expect("loop ran at least once"))
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

fn file_store_forced(env: &dyn EnvSource) -> bool {
    env.var(STORE_ENV)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("file"))
}

/// The store `kenari login` writes to and `kenari logout` clears: the file store when
/// `KENARI_CREDENTIAL_STORE=file`, else the keychain when one answers, else the file
/// store. Probes the keychain once (it can be slow on a locked Secret Service).
pub fn default_store(env: &dyn EnvSource, paths: &Paths) -> Box<dyn CredentialStore> {
    if !file_store_forced(env) {
        let keychain = KeychainStore::new();
        if keychain.is_available() {
            return Box::new(keychain);
        }
    }
    Box::new(FileStore::new(paths))
}

/// The key to use and where it came from: env, then keychain, then file.
///
/// An unusable keychain is skipped, not fatal, so a container with no Secret Service
/// still reads its credentials file. A `KENARI_API_KEY` that is set but malformed is an
/// error: silently falling through to a stored key would send requests as the wrong account.
pub fn resolve_key(env: &dyn EnvSource, paths: &Paths) -> Result<Option<(ApiKey, KeySource)>> {
    resolve_key_with(env, paths, &KeychainStore::new())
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
    use std::path::PathBuf;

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
            *self.key.borrow_mut() = Some(key.clone());
            Ok(())
        }
        fn delete(&self) -> Result<bool> {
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

    #[test]
    fn keychain_roundtrip_through_the_vault() {
        let s = store_with(vec![Ok(KEY.to_string())], vec![Ok(()), Ok(())]);
        s.set(&ApiKey::parse(KEY).unwrap()).unwrap();
        assert_eq!(s.get().unwrap().unwrap().expose(), KEY);
        assert!(s.delete().unwrap());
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
