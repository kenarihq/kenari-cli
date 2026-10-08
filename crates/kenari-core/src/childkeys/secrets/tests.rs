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
    assert_eq!(secrets.get("zed").unwrap(), None);
    assert_eq!(secrets.set("zed", &key(A)).unwrap(), KeySource::File);
    assert_eq!(secrets.set("kilo", &key(B)).unwrap(), KeySource::File);
    let (got, source) = secrets.get("zed").unwrap().unwrap();
    assert_eq!((got.expose(), source), (A, KeySource::File));
    assert_eq!(secrets.get("kilo").unwrap().unwrap().0.expose(), B);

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
    assert_eq!(secrets.get("zed").unwrap().unwrap().0.expose(), B);
    assert_eq!(secrets.get("kilo").unwrap().unwrap().0.expose(), B);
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
    assert_eq!(secrets.get("zed").unwrap(), None);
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
    let err = secrets.get("zed").unwrap_err().to_string();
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
        assert!(secrets.get(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_keychain_is_written_first_and_read_first_and_the_file_is_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let memory = Memory::default();
    let secrets = ChildSecrets::with_keychain(Box::new(memory.clone()), &paths);
    assert_eq!(secrets.set("zed", &key(A)).unwrap(), KeySource::Keychain);
    assert_eq!(
        memory.items.borrow().get("zed").map(String::as_str),
        Some(A)
    );
    assert!(
        !paths.child_keys_file().exists(),
        "nothing goes to the file"
    );
    assert_eq!(secrets.get("zed").unwrap().unwrap().1, KeySource::Keychain);

    // A key an earlier run left in the file is still found, and the keychain wins.
    ChildSecrets::file_only(&paths)
        .set("kilo", &key(B))
        .unwrap();
    assert_eq!(
        secrets.get("kilo").unwrap().unwrap(),
        (key(B), KeySource::File)
    );
    ChildSecrets::file_only(&paths).set("zed", &key(B)).unwrap();
    assert_eq!(secrets.get("zed").unwrap().unwrap().0.expose(), A);

    // Deleting clears both places.
    assert!(secrets.delete("zed").unwrap());
    assert_eq!(secrets.get("zed").unwrap(), None);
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
    assert_eq!(secrets.set("zed", &key(A)).unwrap(), KeySource::File);
    assert_eq!(
        secrets.get("zed").unwrap().unwrap(),
        (key(A), KeySource::File)
    );
    assert!(secrets.delete("zed").unwrap());
}
