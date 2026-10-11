//! Where the child keys live (docs/m4-spec.md D1): the OS keychain under the account
//! `child/<harness id>`, or the 0600 file `Paths::child_keys_file()` when there is no
//! keychain or `KENARI_CREDENTIAL_STORE=file`. The server id and prefix of a child are
//! not here; they are recorded in the manifest, which never holds a key.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{check_tool, ChildStore};
use crate::credentials::{
    is_keychain_unavailable, ApiKey, CredentialStore, KeychainStore, STORE_ENV,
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
        let raw = match crate::fsx::read_to_string(&self.path) {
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

/// The child keys of every harness. A secret is in exactly one store (M4-12): the keychain
/// when there is one, the file when there is not or when the keychain refuses the write.
/// `set` says which and clears the other, a read goes only to the store the child's record
/// names, and a delete clears both, the keychain too when the file store is forced.
pub struct ChildSecrets {
    keychain: Option<Box<dyn ChildVault>>,
    /// Never read from or written to; only cleared. Present when the keychain is not used
    /// (forced file store, none answering) so a purge still reaches an entry an earlier
    /// run left there.
    purge_keychain: Option<Box<dyn ChildVault>>,
    file: FileChildren,
}

fn owned_keychain(env: &dyn EnvSource) -> Box<dyn ChildVault> {
    Box::new(OwnedKeychain {
        service_env: env.var(crate::credentials::KEYCHAIN_SERVICE_ENV),
    })
}

impl ChildSecrets {
    /// The stores this machine has: the keychain unless `KENARI_CREDENTIAL_STORE=file` or
    /// none answers, and the file.
    pub fn open(env: &dyn EnvSource, paths: &Paths) -> ChildSecrets {
        let forced = env
            .var(STORE_ENV)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("file"));
        let usable = !forced && KeychainStore::from_env(env).is_available();
        ChildSecrets {
            keychain: usable.then(|| owned_keychain(env)),
            purge_keychain: (!usable).then(|| owned_keychain(env)),
            file: FileChildren::new(paths),
        }
    }

    /// Only the file, whatever the machine has.
    pub fn file_only(paths: &Paths) -> ChildSecrets {
        ChildSecrets {
            keychain: None,
            purge_keychain: None,
            file: FileChildren::new(paths),
        }
    }

    /// Only the file for reads and writes, with `keychain` cleared by a delete (tests).
    pub fn file_only_purging(keychain: Box<dyn ChildVault>, paths: &Paths) -> ChildSecrets {
        ChildSecrets {
            keychain: None,
            purge_keychain: Some(keychain),
            file: FileChildren::new(paths),
        }
    }

    /// A keychain of the caller's (tests).
    pub fn with_keychain(keychain: Box<dyn ChildVault>, paths: &Paths) -> ChildSecrets {
        ChildSecrets {
            keychain: Some(keychain),
            purge_keychain: None,
            file: FileChildren::new(paths),
        }
    }

    fn read_keychain(&self, harness: &str) -> Result<Option<ApiKey>> {
        let Some(keychain) = &self.keychain else {
            return Ok(None);
        };
        match keychain.get(harness) {
            Ok(found) => Ok(found),
            Err(e) if is_keychain_unavailable(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The key of `harness` and the store it came from. `from` is the store the child's
    /// record names and the only one looked in; `None` is a record made before that was
    /// kept, which looks in the keychain and then the file.
    pub fn get(
        &self,
        harness: &str,
        from: Option<ChildStore>,
    ) -> Result<Option<(ApiKey, ChildStore)>> {
        check_tool(harness)?;
        if from != Some(ChildStore::File) {
            if let Some(key) = self.read_keychain(harness)? {
                return Ok(Some((key, ChildStore::Keychain)));
            }
        }
        if from == Some(ChildStore::Keychain) {
            return Ok(None);
        }
        Ok(self.file.get(harness)?.map(|key| (key, ChildStore::File)))
    }

    /// Store `key` for `harness`, say where it went, and clear the other store so one
    /// secret is never in two places. A stale copy that cannot be cleared is not read
    /// (reads follow the record) and `remove` and `logout` purge it.
    pub fn set(&self, harness: &str, key: &ApiKey) -> Result<ChildStore> {
        check_tool(harness)?;
        if let Some(keychain) = &self.keychain {
            match keychain.set(harness, key) {
                Ok(()) => {
                    let _ = self.file.delete(harness);
                    return Ok(ChildStore::Keychain);
                }
                Err(e) if is_keychain_unavailable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        self.file.set(harness, key)?;
        for keychain in self.keychain.iter().chain(self.purge_keychain.iter()) {
            let _ = keychain.delete(harness);
        }
        Ok(ChildStore::File)
    }

    /// Store `key` for `harness` in `store` and nowhere else: the store a child's record
    /// names, to put a secret back where the record says it is (M4-41). Fails, and writes
    /// nothing, when that store cannot take it; the other store is cleared once it has.
    pub fn set_in(&self, harness: &str, key: &ApiKey, store: ChildStore) -> Result<()> {
        check_tool(harness)?;
        match store {
            ChildStore::Keychain => {
                let Some(keychain) = &self.keychain else {
                    return Err(Error::msg(
                        "the OS keychain is not available in this session",
                    ));
                };
                keychain.set(harness, key)?;
                let _ = self.file.delete(harness);
            }
            ChildStore::File => {
                self.file.set(harness, key)?;
                for keychain in self.keychain.iter().chain(self.purge_keychain.iter()) {
                    let _ = keychain.delete(harness);
                }
            }
        }
        Ok(())
    }

    /// Forget the key of `harness` everywhere. Both places are always tried; the first
    /// failure is returned after that. Whether anything was removed. Without a record to
    /// ask, an unavailable keychain is taken to hold nothing; see [`ChildSecrets::delete_from`].
    pub fn delete(&self, harness: &str) -> Result<bool> {
        self.delete_from(harness, None)
    }

    /// [`ChildSecrets::delete`] for a child whose record says where its secret is. A
    /// keychain that cannot be reached holds nothing as far as a machine without one is
    /// concerned, but when the record says the secret is in it, it may hold exactly that:
    /// the delete then fails, so the caller keeps the record and tries again when the
    /// keychain is back (M4-40).
    pub fn delete_from(&self, harness: &str, from: Option<ChildStore>) -> Result<bool> {
        check_tool(harness)?;
        let mut removed = false;
        let mut failure = None;
        for keychain in self.keychain.iter().chain(self.purge_keychain.iter()) {
            match keychain.delete(harness) {
                Ok(gone) => removed |= gone,
                Err(e) if is_keychain_unavailable(&e) => {
                    if from == Some(ChildStore::Keychain) {
                        failure = failure.or(Some(Error::msg(format!(
                            "the OS keychain holds the key of {harness} and cannot be reached now ({e})"
                        ))));
                    }
                }
                Err(e) => failure = failure.or(Some(e)),
            }
        }
        // The record names the keychain, and this session has none to ask (a machine
        // without one, or a forced file store whose purge handle is not here).
        if from == Some(ChildStore::Keychain)
            && self.keychain.is_none()
            && self.purge_keychain.is_none()
        {
            failure = failure.or(Some(Error::msg(format!(
                "the OS keychain holds the key of {harness} and this session has no keychain to delete it from"
            ))));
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
