//! Where the child keys live (docs/m4-spec.md D1): the OS keychain under the account
//! `child/<harness id>`, or the 0600 file `Paths::child_keys_file()` when there is no
//! keychain or `KENARI_CREDENTIAL_STORE=file`. The server id and prefix of a child are
//! not here; they are recorded in the manifest, which never holds a key.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::check_tool;
use crate::credentials::{
    is_keychain_unavailable, ApiKey, CredentialStore, KeySource, KeychainStore, STORE_ENV,
};
use crate::fsx::{self, Mode};
use crate::paths::{EnvSource, Paths};
use crate::{Error, Result};

/// One place children can be kept.
pub trait ChildVault {
    fn get(&self, harness: &str) -> Result<Option<ApiKey>>;
    fn set(&self, harness: &str, key: &ApiKey) -> Result<()>;
    fn delete(&self, harness: &str) -> Result<bool>;
}

/// The keychain handle owns what it needs, so it can outlive the borrowed environment.
struct OwnedKeychain {
    service_env: Option<String>,
}

impl OwnedKeychain {
    fn entry(&self, harness: &str) -> KeychainStore {
        struct One(Option<String>);
        impl EnvSource for One {
            fn var(&self, name: &str) -> Option<String> {
                if name == crate::credentials::KEYCHAIN_SERVICE_ENV {
                    self.0.clone()
                } else {
                    None
                }
            }
            fn home_dir(&self) -> Option<PathBuf> {
                None
            }
            fn os(&self) -> crate::paths::Os {
                crate::paths::Os::Linux
            }
        }
        KeychainStore::for_child(&One(self.service_env.clone()), harness)
    }
}

impl ChildVault for OwnedKeychain {
    fn get(&self, harness: &str) -> Result<Option<ApiKey>> {
        self.entry(harness).get()
    }
    fn set(&self, harness: &str, key: &ApiKey) -> Result<()> {
        self.entry(harness).set(key)
    }
    fn delete(&self, harness: &str) -> Result<bool> {
        self.entry(harness).delete()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct ChildFile {
    #[serde(default)]
    children: BTreeMap<String, String>,
}

/// `Paths::child_keys_file()`: `{"children": {"<harness id>": "kn-..."}}`, mode 0600 in a
/// 0700 directory, written atomically.
pub struct FileChildren {
    path: PathBuf,
}

impl FileChildren {
    pub fn new(paths: &Paths) -> FileChildren {
        FileChildren {
            path: paths.child_keys_file(),
        }
    }

    fn file_error(&self, message: impl Into<String>) -> Error {
        Error::File {
            path: self.path.clone(),
            message: message.into(),
        }
    }

    fn read(&self) -> Result<ChildFile> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ChildFile::default()),
            Err(e) => {
                return Err(self.file_error(format!(
                    "cannot read it ({e}). Check its permissions, or remove it and run: kenari sync"
                )))
            }
        };
        serde_json::from_str(&raw).map_err(|_| {
            self.file_error(
                "is not valid JSON. kenari will not overwrite it: fix it or remove it, then run: kenari sync",
            )
        })
    }

    fn write(&self, file: &ChildFile) -> Result<()> {
        let mut body = serde_json::to_string_pretty(file).expect("a map of strings serializes");
        body.push('\n');
        fsx::write_atomic(&self.path, body.as_bytes(), Mode::Private)
    }
}

impl ChildVault for FileChildren {
    fn get(&self, harness: &str) -> Result<Option<ApiKey>> {
        check_tool(harness)?;
        match self.read()?.children.get(harness) {
            None => Ok(None),
            Some(raw) => ApiKey::parse(raw).map(Some).map_err(|_| {
                self.file_error(format!(
                    "does not hold a Kenari key for {harness}. Run: kenari sync"
                ))
            }),
        }
    }

    fn set(&self, harness: &str, key: &ApiKey) -> Result<()> {
        check_tool(harness)?;
        let mut file = self.read()?;
        file.children
            .insert(harness.to_string(), key.expose().to_string());
        self.write(&file)
    }

    fn delete(&self, harness: &str) -> Result<bool> {
        check_tool(harness)?;
        let mut file = self.read()?;
        if file.children.remove(harness).is_none() {
            return Ok(false);
        }
        if file.children.is_empty() {
            std::fs::remove_file(&self.path).map_err(|e| {
                self.file_error(format!(
                    "cannot delete it ({e}). Delete the file by hand to finish forgetting the key"
                ))
            })?;
        } else {
            self.write(&file)?;
        }
        Ok(true)
    }
}

/// The child keys of every harness, wherever they are kept. Reads look in the keychain and
/// then in the file; a write goes to the keychain when there is one and to the file when
/// there is not (or when the keychain refuses it); a delete clears both.
pub struct ChildSecrets {
    keychain: Option<Box<dyn ChildVault>>,
    file: FileChildren,
}

impl ChildSecrets {
    /// The stores this machine has: the keychain unless `KENARI_CREDENTIAL_STORE=file` or
    /// none answers, and the file.
    pub fn open(env: &dyn EnvSource, paths: &Paths) -> ChildSecrets {
        let forced = env
            .var(STORE_ENV)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("file"));
        let keychain: Option<Box<dyn ChildVault>> = if forced {
            None
        } else {
            let probe = KeychainStore::from_env(env);
            probe.is_available().then(|| {
                Box::new(OwnedKeychain {
                    service_env: env.var(crate::credentials::KEYCHAIN_SERVICE_ENV),
                }) as Box<dyn ChildVault>
            })
        };
        ChildSecrets {
            keychain,
            file: FileChildren::new(paths),
        }
    }

    /// Only the file, whatever the machine has.
    pub fn file_only(paths: &Paths) -> ChildSecrets {
        ChildSecrets {
            keychain: None,
            file: FileChildren::new(paths),
        }
    }

    /// A keychain of the caller's (tests).
    pub fn with_keychain(keychain: Box<dyn ChildVault>, paths: &Paths) -> ChildSecrets {
        ChildSecrets {
            keychain: Some(keychain),
            file: FileChildren::new(paths),
        }
    }

    pub fn get(&self, harness: &str) -> Result<Option<(ApiKey, KeySource)>> {
        check_tool(harness)?;
        if let Some(keychain) = &self.keychain {
            match keychain.get(harness) {
                Ok(Some(key)) => return Ok(Some((key, KeySource::Keychain))),
                Ok(None) => {}
                Err(e) if is_keychain_unavailable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(self.file.get(harness)?.map(|key| (key, KeySource::File)))
    }

    /// Store `key` for `harness` and say where it went.
    pub fn set(&self, harness: &str, key: &ApiKey) -> Result<KeySource> {
        check_tool(harness)?;
        if let Some(keychain) = &self.keychain {
            match keychain.set(harness, key) {
                Ok(()) => return Ok(KeySource::Keychain),
                Err(e) if is_keychain_unavailable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        self.file.set(harness, key)?;
        Ok(KeySource::File)
    }

    /// Forget the key of `harness` everywhere. Both places are always tried; the first
    /// failure is returned after that. Whether anything was removed.
    pub fn delete(&self, harness: &str) -> Result<bool> {
        check_tool(harness)?;
        let mut removed = false;
        let mut failure = None;
        if let Some(keychain) = &self.keychain {
            match keychain.delete(harness) {
                Ok(gone) => removed |= gone,
                Err(e) if is_keychain_unavailable(&e) => {}
                Err(e) => failure = Some(e),
            }
        }
        match self.file.delete(harness) {
            Ok(gone) => removed |= gone,
            Err(e) => failure = failure.or(Some(e)),
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(removed),
        }
    }
}

#[cfg(test)]
#[path = "secrets/tests.rs"]
mod tests;
