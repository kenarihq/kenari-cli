use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use super::*;
use crate::paths::testing::FakeEnv;
use crate::paths::Os;
use crate::Error;

const A: &str = "kn-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "kn-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn paths(dir: &tempfile::TempDir) -> Paths {
    Paths::resolve(
        &FakeEnv::new(Os::Linux, dir.path().to_str().unwrap())
            .with("KENARI_HOME", dir.path().to_str().unwrap()),
    )
    .unwrap()
}

fn key(raw: &str) -> ApiKey {
    ApiKey::parse(raw).unwrap()
}

/// An in-memory keychain, shared so a test can look inside it.
#[derive(Clone, Default)]
struct Memory {
    items: Rc<RefCell<BTreeMap<String, String>>>,
    unavailable: bool,
}

impl ChildVault for Memory {
    fn get(&self, harness: &str) -> Result<Option<ApiKey>> {
        if self.unavailable {
            return Err(Error::msg(
                "no OS keychain is available on this machine (test)",
            ));
        }
        Ok(self
            .items
            .borrow()
            .get(harness)
            .map(|k| ApiKey::parse(k).unwrap()))
    }
    fn set(&self, harness: &str, key: &ApiKey) -> Result<()> {
        if self.unavailable {
            return Err(Error::msg(
                "no OS keychain is available on this machine (test)",
            ));
        }
        self.items
            .borrow_mut()
            .insert(harness.into(), key.expose().into());
        Ok(())
    }
    fn delete(&self, harness: &str) -> Result<bool> {
        if self.unavailable {
            return Err(Error::msg(
                "no OS keychain is available on this machine (test)",
            ));
        }
        Ok(self.items.borrow_mut().remove(harness).is_some())
    }
}

#[test]
fn the_file_store_keeps_one_key_per_harness_privately() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let secrets = ChildSecrets::file_only(&paths);
    assert_eq!(secrets.get("zed", None).unwrap(), None);
    assert_eq!(secrets.set("zed", &key(A)).unwrap(), ChildStore::File);
    assert_eq!(secrets.set("kilo", &key(B)).unwrap(), ChildStore::File);
    let (got, source) = secrets.get("zed", Some(ChildStore::File)).unwrap().unwrap();
    assert_eq!((got.expose(), source), (A, ChildStore::File));
    assert_eq!(secrets.get("kilo", None).unwrap().unwrap().0.expose(), B);

    let file = paths.child_keys_file();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = std::fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
    // Replacing a key keeps the others.
    secrets.set("zed", &key(B)).unwrap();
    assert_eq!(secrets.get("zed", None).unwrap().unwrap().0.expose(), B);
    assert_eq!(secrets.get("kilo", None).unwrap().unwrap().0.expose(), B);
}

#[test]
fn deleting_the_last_key_removes_the_file_and_deleting_a_missing_one_is_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let secrets = ChildSecrets::file_only(&paths);
    assert!(!secrets.delete("zed").unwrap());
    secrets.set("zed", &key(A)).unwrap();
    secrets.set("kilo", &key(B)).unwrap();
    assert!(secrets.delete("zed").unwrap());
    assert!(paths.child_keys_file().exists());
    assert_eq!(secrets.get("zed", None).unwrap(), None);
    assert!(secrets.delete("kilo").unwrap());
    assert!(!paths.child_keys_file().exists());
    assert!(!secrets.delete("kilo").unwrap());
}

#[test]
fn a_corrupt_file_is_an_error_naming_it_and_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    std::fs::create_dir_all(&paths.config).unwrap();
    std::fs::write(paths.child_keys_file(), "{not json").unwrap();
    let secrets = ChildSecrets::file_only(&paths);
    let err = secrets.get("zed", None).unwrap_err().to_string();
    assert!(err.contains("child-keys.json"), "{err}");
    assert!(secrets.set("zed", &key(A)).is_err());
    assert_eq!(
        std::fs::read_to_string(paths.child_keys_file()).unwrap(),
        "{not json"
    );
}

#[test]
fn a_harness_name_that_is_not_a_tool_id_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = ChildSecrets::file_only(&paths(&dir));
    for bad in ["", "A", "a/b", "../x", "a b"] {
        assert!(secrets.set(bad, &key(A)).is_err(), "{bad:?}");
        assert!(secrets.get(bad, None).is_err(), "{bad:?}");
    }
}

#[test]
fn the_keychain_is_written_first_and_the_file_is_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let memory = Memory::default();
    let secrets = ChildSecrets::with_keychain(Box::new(memory.clone()), &paths);
    assert_eq!(secrets.set("zed", &key(A)).unwrap(), ChildStore::Keychain);
    assert_eq!(
        memory.items.borrow().get("zed").map(String::as_str),
        Some(A)
    );
    assert!(
        !paths.child_keys_file().exists(),
        "nothing goes to the file"
    );
    assert_eq!(
        secrets
            .get("zed", Some(ChildStore::Keychain))
            .unwrap()
            .unwrap()
            .1,
        ChildStore::Keychain
    );

    // A record made before the store was kept looks in the keychain and then the file.
    ChildSecrets::file_only(&paths)
        .set("kilo", &key(B))
        .unwrap();
    assert_eq!(
        secrets.get("kilo", None).unwrap().unwrap(),
        (key(B), ChildStore::File)
    );

    // Deleting clears both places.
    assert!(secrets.delete("zed").unwrap());
    assert_eq!(secrets.get("zed", None).unwrap(), None);
}

// M4-12: this replaces the test that pinned "the keychain wins". A child's secret is in one
// store, the record says which, and a read goes only there, so a leftover in the other
// store (a revoked key from a session that had no keychain) can never be taken for it.
#[test]
fn a_read_goes_only_to_the_store_the_record_names() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let memory = Memory::default();
    memory.items.borrow_mut().insert("zed".into(), A.into());
    ChildSecrets::file_only(&paths).set("zed", &key(B)).unwrap();
    let secrets = ChildSecrets::with_keychain(Box::new(memory), &paths);
    assert_eq!(
        secrets.get("zed", Some(ChildStore::File)).unwrap().unwrap(),
        (key(B), ChildStore::File)
    );
    assert_eq!(
        secrets
            .get("zed", Some(ChildStore::Keychain))
            .unwrap()
            .unwrap(),
        (key(A), ChildStore::Keychain)
    );
    // Nothing in the named store is "no key", whatever the other holds.
    memory_without(&secrets, "zed");
    assert_eq!(
        secrets.get("zed", Some(ChildStore::Keychain)).unwrap(),
        None
    );
    assert_eq!(
        secrets
            .get("zed", Some(ChildStore::File))
            .unwrap()
            .unwrap()
            .0
            .expose(),
        B
    );
}

fn memory_without(secrets: &ChildSecrets, harness: &str) {
    secrets.keychain.as_ref().unwrap().delete(harness).unwrap();
}

#[test]
fn writing_a_secret_clears_the_other_store() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let memory = Memory::default();
    // A file entry from an earlier run without a keychain.
    ChildSecrets::file_only(&paths).set("zed", &key(A)).unwrap();
    let secrets = ChildSecrets::with_keychain(Box::new(memory.clone()), &paths);
    assert_eq!(secrets.set("zed", &key(B)).unwrap(), ChildStore::Keychain);
    assert_eq!(
        ChildSecrets::file_only(&paths).get("zed", None).unwrap(),
        None,
        "the file no longer has it"
    );

    // And the other way: the keychain stops answering, the file takes the new key and the
    // keychain's stale entry is cleared when it can be.
    let dir = tempfile::tempdir().unwrap();
    let paths = self::paths(&dir);
    let memory = Memory::default();
    memory.items.borrow_mut().insert("zed".into(), A.into());
    let secrets = ChildSecrets::file_only_purging(Box::new(memory.clone()), &paths);
    assert_eq!(secrets.set("zed", &key(B)).unwrap(), ChildStore::File);
    assert!(memory.items.borrow().get("zed").is_none());
}

// M4-12: with the file store forced the keychain is not used, but a purge still reaches an
// entry an earlier run left in it.
#[test]
fn a_delete_clears_the_keychain_too_when_only_the_file_is_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let memory = Memory::default();
    memory.items.borrow_mut().insert("zed".into(), A.into());
    let secrets = ChildSecrets::file_only_purging(Box::new(memory.clone()), &paths);
    secrets.set("kilo", &key(B)).unwrap();
    assert!(secrets.delete("zed").unwrap());
    assert!(memory.items.borrow().is_empty());
    assert_eq!(secrets.get("zed", None).unwrap(), None);
}

#[test]
fn a_keychain_that_stops_answering_falls_back_to_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let memory = Memory {
        unavailable: true,
        ..Memory::default()
    };
    let secrets = ChildSecrets::with_keychain(Box::new(memory), &paths);
    assert_eq!(secrets.set("zed", &key(A)).unwrap(), ChildStore::File);
    assert_eq!(
        secrets.get("zed", Some(ChildStore::File)).unwrap().unwrap(),
        (key(A), ChildStore::File)
    );
    // A record that names the keychain, asked while it does not answer: no key.
    assert_eq!(
        secrets.get("zed", Some(ChildStore::Keychain)).unwrap(),
        None
    );
    assert!(secrets.delete("zed").unwrap());
}
