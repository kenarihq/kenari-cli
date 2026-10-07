//! The persistent editor's narrowed contract (DESIGN.md §5.6, review decision R3), and
//! the review scenarios it exists to rule out. Ownership is per object key; arrays are
//! reached only by `Upsert`; `Remove` is not a persistent edit.

use kenari_edit::{apply, drifted, revert, EditError};
use kenari_plan::{Edit, Format};
use serde_json::{json, Value};

fn set(pointer: &str, value: Value) -> Edit {
    Edit::Set {
        pointer: pointer.into(),
        value,
    }
}

fn err_text(format: Format, text: &str, edits: &[Edit]) -> String {
    match apply(format, text, edits) {
        Ok((out, _)) => panic!("expected a refusal, got:\n{out}"),
        Err(e) => e.to_string(),
    }
}

// ---- index pointers and `-` ---------------------------------------------------------

#[test]
fn index_pointers_are_refused_in_json_and_toml() {
    for (format, text) in [
        (Format::Jsonc, "{\"a\": [1, 2]}"),
        (Format::Toml, "a = [1, 2]\n"),
    ] {
        for pointer in ["/a/0", "/a/1", "/a/5", "/a/0/x"] {
            let msg = err_text(format, text, &[set(pointer, json!(9))]);
            assert!(msg.contains("array"), "{format:?} {pointer}: {msg}");
            assert!(msg.contains("upsert"), "{format:?} {pointer}: {msg}");
        }
    }
}

#[test]
fn dash_is_refused_as_an_array_append_token() {
    // Astra edit F3: `Set /a/-` then removing the appended element made revert delete
    // the user's own equal-looking element.
    let msg = err_text(Format::Jsonc, "{\"a\": [1]}", &[set("/a/-", json!(1))]);
    assert!(msg.contains("upsert"), "{msg}");
    let msg = err_text(Format::Toml, "a = [1]\n", &[set("/a/-", json!(1))]);
    assert!(msg.contains("upsert"), "{msg}");
}

#[test]
fn a_literal_dash_object_key_is_an_ordinary_key() {
    // Astra edit F10.
    let (out, applied) = apply(Format::Jsonc, "{\"-\": {}}", &[set("/-/x", json!(1))]).unwrap();
    assert_eq!(
        kenari_edit::parse(Format::Jsonc, &out).unwrap(),
        json!({"-": {"x": 1}})
    );
    assert_eq!(
        revert(Format::Jsonc, &out, &applied).unwrap(),
        "{\"-\": {}}"
    );
    let (out, _) = apply(Format::Jsonc, "{}", &[set("/-", json!(1))]).unwrap();
    assert_eq!(
        kenari_edit::parse(Format::Jsonc, &out).unwrap(),
        json!({"-": 1})
    );
}

// ---- Remove ----------------------------------------------------------------------------

#[test]
fn remove_is_refused_by_apply_in_every_format() {
    for (format, text) in [
        (Format::Json, "{\"a\": 1}"),
        (Format::Jsonc, "{\"a\": 1}"),
        (Format::Toml, "a = 1\n"),
    ] {
        let msg = err_text(
            format,
            text,
            &[Edit::Remove {
                pointer: "/a".into(),
            }],
        );
        assert!(msg.contains("remove"), "{format:?}: {msg}");
        assert!(msg.contains("shadow") || msg.contains("temporary"), "{msg}");
    }
}

// ---- TOML tables kenari does not own ------------------------------------------------------

#[test]
fn set_over_a_foreign_toml_table_is_refused() {
    // Astra edit F5: the table's comments and native types cannot be restored.
    let text = "[p]\n# keep\nwhen = 2026-10-07\n";
    let msg = err_text(Format::Toml, text, &[set("/p", json!({"when": "x"}))]);
    assert!(msg.contains("/p"), "{msg}");
    assert!(msg.contains("merge"), "{msg}");
    // An array of tables is refused the same way.
    let msg = err_text(
        Format::Toml,
        "[[s]]\nn = 1\n",
        &[set("/s", json!([{"n": 2}]))],
    );
    assert!(msg.contains("/s"), "{msg}");
}

#[test]
fn set_over_a_toml_value_or_a_missing_key_still_works() {
    let (out, applied) = apply(
        Format::Toml,
        "a = { x = 1 }  # inline\n",
        &[set("/a", json!({"y": 2})), set("/b", json!({"c": 1}))],
    )
    .unwrap();
    assert!(out.contains("[b]"), "{out}");
    assert_eq!(
        revert(Format::Toml, &out, &applied).unwrap(),
        "a = { x = 1 }  # inline\n"
    );
}

#[test]
fn a_table_is_never_replaced_even_one_an_earlier_edit_of_the_same_apply_wrote() {
    let msg = err_text(
        Format::Toml,
        "",
        &[set("/p", json!({"a": 1})), set("/p", json!({"a": 2}))],
    );
    assert!(msg.contains("merge"), "{msg}");
}

// ---- dotted keys ------------------------------------------------------------------------

#[test]
fn edits_under_a_dotted_key_table_are_refused() {
    // Astra edit F7: removing the last dotted child lost the parent on output.
    let text = "a.b = 1\n";
    for edit in [
        set("/a/c", json!(2)),
        set("/a/b", json!(2)),
        set("/a/deeper/x", json!(2)),
        Edit::Merge {
            pointer: "/a".into(),
            value: json!({"c": 2}),
        },
    ] {
        let msg = err_text(Format::Toml, text, std::slice::from_ref(&edit));
        assert!(msg.contains("dotted"), "{edit:?}: {msg}");
    }
}

// ---- created parents ----------------------------------------------------------------------

#[test]
fn an_empty_value_kenari_set_is_owned_not_a_disposable_parent() {
    // Astra edit F4: `Set /a = {}` was classified as a created parent, so a key the user
    // later added inside it was neither reported as drift nor protected from revert.
    let (out, applied) = apply(Format::Jsonc, "{}", &[set("/a", json!({}))]).unwrap();
    let user = "{\"a\": {\"keep\": 1}}";
    let d = drifted(Format::Jsonc, user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].pointer, "/a");
    assert_eq!(d[0].written, json!({}));
    // Untouched, it is not drift.
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
}

#[test]
fn a_parent_kenari_created_for_something_else_is_not_drift_and_not_a_claim() {
    let (out, applied) = apply(Format::Jsonc, "{}", &[set("/a/b", json!(1))]).unwrap();
    let user = out.replace("\"b\": 1", "\"b\": 1,\n    \"mine\": 2");
    assert!(drifted(Format::Jsonc, &user, &applied).unwrap().is_empty());
    let back = revert(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(
        kenari_edit::parse(Format::Jsonc, &back).unwrap(),
        json!({"a": {"mine": 2}})
    );
}

// ---- errors never carry source text ------------------------------------------------------

#[test]
fn toml_parse_errors_do_not_echo_the_source_line() {
    // Astra edit F1 / Fable edit 1: toml_edit's Display prints the offending line.
    let text = "api_key = \"kn-abcdefgh12345678\" garbage\n";
    let msg = err_text(Format::Toml, text, &[set("/x", json!(1))]);
    assert!(!msg.contains("kn-abcdefgh"), "{msg}");
    assert!(!msg.contains("garbage"), "{msg}");
    assert!(msg.contains("line 1"), "{msg}");
    let e = kenari_edit::parse(Format::Toml, text).unwrap_err();
    assert!(!e.to_string().contains("kn-abcdefgh"), "{e}");
    assert!(matches!(e, EditError::Parse { .. }));
    // Multi-line input: the position points at the right line and column.
    let e = kenari_edit::parse(Format::Toml, "a = 1\nb = = 2\n").unwrap_err();
    assert!(e.to_string().contains("line 2"), "{e}");
}

// ---- line endings -------------------------------------------------------------------------

#[test]
fn jsonc_with_mixed_endings_writes_the_dominant_one() {
    // Astra edit F9: the first line break decided, whatever the rest of the file did.
    let text = "{\n  \"a\": 1,\r\n  \"b\": 2,\r\n  \"c\": 3\r\n}\r\n";
    let (out, applied) = apply(Format::Jsonc, text, &[set("/d", json!({"e": 1}))]).unwrap();
    assert!(
        out.contains("3,\r\n  \"d\": {\r\n    \"e\": 1\r\n  }"),
        "{out:?}"
    );
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), text);
    // A file that is mostly LF keeps writing LF even if it starts with CRLF.
    let text = "{\r\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3\n}\n";
    let (out, _) = apply(Format::Jsonc, text, &[set("/d", json!(1))]).unwrap();
    assert!(out.contains("3,\n  \"d\": 1"), "{out:?}");
}
