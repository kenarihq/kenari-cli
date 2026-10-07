//! Helpers shared by the editor test files.
#![allow(dead_code)]

use kenari_edit::{apply, apply_value, drifted, parse, render, revert, Applied};
use kenari_plan::{Edit, Format};
use serde_json::Value;

pub fn set(pointer: &str, value: Value) -> Edit {
    Edit::Set {
        pointer: pointer.into(),
        value,
    }
}

pub fn merge(pointer: &str, value: Value) -> Edit {
    Edit::Merge {
        pointer: pointer.into(),
        value,
    }
}

pub fn upsert(pointer: &str, key: &'static str, value: Value) -> Edit {
    Edit::Upsert {
        pointer: pointer.into(),
        key,
        value,
    }
}

/// `Remove` is not a persistent edit; tests use it only to play the user, through
/// [`user_edit`].
pub fn remove(pointer: &str) -> Edit {
    Edit::Remove {
        pointer: pointer.into(),
    }
}

/// Play the user editing the file by hand: parse it, change the value, write it back
/// with the format's own renderer. Comments and layout are gone afterwards, which is
/// fine for tests that only look at values, drift and meaning.
pub fn user_edit(format: Format, text: &str, edits: &[Edit]) -> String {
    let mut v = parse(format, text).unwrap();
    apply_value(&mut v, edits).unwrap();
    render(format, &v).unwrap()
}

/// What every edit must keep, in one place: the result parses; applying the edits on top
/// of their own result changes nothing (the one exception: replacing a TOML table or
/// `[[table]]` entry is refused, so a second pass on a file that holds one fails with
/// that refusal);
/// revert then apply gives the same file, which is what `sync` does; there is no drift;
/// and revert is byte-identical.
pub fn roundtrip(format: Format, text: &str, edits: &[Edit]) -> String {
    let (out, applied) = apply(format, text, edits).unwrap();
    parse(format, &out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    match apply(format, &out, edits) {
        Ok((again, _)) => assert_eq!(again, out, "not idempotent"),
        Err(e) => assert!(
            e.to_string().contains("is a TOML table") || e.to_string().contains("[[table]] entry"),
            "re-apply failed for another reason: {e}"
        ),
    }
    let base = revert(format, &out, &applied).unwrap();
    assert_eq!(
        base, text,
        "revert is not byte-identical; output was:\n{out}"
    );
    let (again, _) = apply(format, &base, edits).unwrap();
    assert_eq!(again, out, "revert then apply does not give the same file");
    assert!(
        drifted(format, &out, &applied).unwrap().is_empty(),
        "false drift"
    );
    out
}

/// Apply and also hand back what was recorded.
pub fn applied(format: Format, text: &str, edits: &[Edit]) -> (String, Applied) {
    apply(format, text, edits).unwrap()
}
