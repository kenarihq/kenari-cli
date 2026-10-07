//! Behaviour of the JSON/JSONC editor, one scenario per test.

use kenari_edit::{apply, drifted, parse, render, revert, Applied, Change, EditError};
use kenari_plan::{Edit, Format};
use serde_json::{json, Value};

fn set(pointer: &str, value: Value) -> Edit {
    Edit::Set {
        pointer: pointer.into(),
        value,
    }
}

fn merge(pointer: &str, value: Value) -> Edit {
    Edit::Merge {
        pointer: pointer.into(),
        value,
    }
}

fn remove(pointer: &str) -> Edit {
    Edit::Remove {
        pointer: pointer.into(),
    }
}

fn upsert(pointer: &str, key: &'static str, value: Value) -> Edit {
    Edit::Upsert {
        pointer: pointer.into(),
        key,
        value,
    }
}

fn jc(text: &str, edits: &[Edit]) -> (String, Applied) {
    apply(Format::Jsonc, text, edits).unwrap()
}

/// Apply, then check the invariants every edit must keep: still parses, idempotent,
/// no drift, revert is byte-identical.
fn roundtrip(format: Format, text: &str, edits: &[Edit]) -> String {
    let (out, applied) = apply(format, text, edits).unwrap();
    parse(format, &out).unwrap();
    let (again, _) = apply(format, &out, edits).unwrap();
    assert_eq!(again, out, "not idempotent");
    assert!(drifted(format, &out, &applied).unwrap().is_empty());
    assert_eq!(
        revert(format, &out, &applied).unwrap(),
        text,
        "revert is not byte-identical; output was:\n{out}"
    );
    out
}

fn rt(text: &str, edits: &[Edit]) -> String {
    roundtrip(Format::Jsonc, text, edits)
}

// ---- insertion style ----------------------------------------------------------------

#[test]
fn new_file_gets_a_pretty_document() {
    let out = rt("", &[set("/a/b", json!(1))]);
    assert_eq!(out, "{\n  \"a\": {\n    \"b\": 1\n  }\n}\n");
}

#[test]
fn empty_object_file_is_filled_and_closed_again() {
    let out = rt("{}", &[set("/a", json!(true))]);
    assert_eq!(out, "{\n  \"a\": true\n}");
    let out = rt("{}\n", &[set("/a", json!([1, 2]))]);
    assert_eq!(out, "{\n  \"a\": [1, 2]\n}\n");
}

#[test]
fn an_empty_object_spread_over_two_lines_comes_back_as_braces() {
    // The one place revert is not byte-identical: `{\n}` and `{}` both become the same
    // text once filled, so reverting cannot tell which one the user had.
    let (out, applied) = jc("{\n}\n", &[set("/a", json!(1))]);
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), "{}\n");
}

#[test]
fn comment_only_file_keeps_its_comments() {
    let text = "// settings go here\n";
    let out = rt(text, &[set("/a", json!(1))]);
    assert_eq!(out, "// settings go here\n{\n  \"a\": 1\n}\n");
}

#[test]
fn whitespace_only_file_is_treated_as_new() {
    let out = apply(Format::Jsonc, "\n\n", &[set("/a", json!(1))])
        .unwrap()
        .0;
    assert_eq!(out, "{\n  \"a\": 1\n}\n");
}

#[test]
fn new_key_matches_two_space_indent_without_trailing_commas() {
    let out = rt("{\n  \"a\": 1\n}\n", &[set("/b", json!(2))]);
    assert_eq!(out, "{\n  \"a\": 1,\n  \"b\": 2\n}\n");
}

#[test]
fn new_key_matches_tab_indent() {
    let out = rt(
        "{\n\t\"a\": {\n\t\t\"x\": 1\n\t}\n}\n",
        &[set("/a/y", json!([1, 2]))],
    );
    assert_eq!(
        out,
        "{\n\t\"a\": {\n\t\t\"x\": 1,\n\t\t\"y\": [1, 2]\n\t}\n}\n"
    );
}

#[test]
fn new_nested_object_uses_the_documents_indent_unit() {
    let out = rt("{\n    \"a\": 1\n}\n", &[set("/b", json!({"c": {"d": 1}}))]);
    assert_eq!(
        out,
        "{\n    \"a\": 1,\n    \"b\": {\n        \"c\": {\n            \"d\": 1\n        }\n    }\n}\n"
    );
}

#[test]
fn trailing_commas_are_matched_including_in_new_nested_values() {
    let text = "{\n  \"a\": 1,\n}\n";
    let out = rt(text, &[set("/b", json!({"c": [1, {"d": 2}]}))]);
    assert_eq!(
        out,
        "{\n  \"a\": 1,\n  \"b\": {\n    \"c\": [\n      1,\n      {\n        \"d\": 2,\n      },\n    ],\n  },\n}\n"
    );
}

#[test]
fn crlf_is_preserved_in_everything_kenari_writes() {
    let text = "{\r\n  \"a\": 1\r\n}\r\n";
    let out = rt(text, &[set("/b", json!({"c": 2}))]);
    assert_eq!(
        out,
        "{\r\n  \"a\": 1,\r\n  \"b\": {\r\n    \"c\": 2\r\n  }\r\n}\r\n"
    );
    assert!(!out.replace("\r\n", "").contains('\n'));
}

#[test]
fn inline_objects_stay_inline() {
    let out = rt("{\"a\": 1, \"b\": {\"c\": 2}}", &[set("/b/d", json!(3))]);
    assert_eq!(out, "{\"a\": 1, \"b\": {\"c\": 2, \"d\": 3}}");
    let out = rt("{ \"a\": 1 }", &[set("/z", json!("x"))]);
    assert_eq!(out, "{ \"a\": 1, \"z\": \"x\" }");
}

#[test]
fn trailing_line_comment_stays_on_its_own_line() {
    let text = "{\n  \"a\": 1 // note about a\n}\n";
    let out = rt(text, &[set("/b", json!(2))]);
    assert_eq!(out, "{\n  \"a\": 1, // note about a\n  \"b\": 2\n}\n");
}

#[test]
fn trailing_comment_after_a_trailing_comma_stays_put() {
    let text = "{\n  \"a\": 1, // note about a\n}\n";
    let out = rt(text, &[set("/b", json!(2))]);
    assert_eq!(out, "{\n  \"a\": 1, // note about a\n  \"b\": 2,\n}\n");
}

#[test]
fn comments_inside_an_otherwise_empty_object_are_kept() {
    let text = "{\n  // add your keys here\n}\n";
    let out = rt(text, &[set("/a", json!(1))]);
    assert_eq!(out, "{\n  \"a\": 1\n  // add your keys here\n}\n");
}

#[test]
fn block_comments_between_members_survive() {
    let text = "{\n  \"a\": 1, /* one */\n  /* two */ \"b\": 2\n}\n";
    let out = rt(text, &[set("/c", json!(3)), set("/a", json!(10))]);
    assert_eq!(
        out,
        "{\n  \"a\": 10, /* one */\n  /* two */ \"b\": 2,\n  \"c\": 3\n}\n"
    );
}

#[test]
fn bom_is_preserved() {
    let text = "\u{feff}{\n  \"a\": 1\n}\n";
    let out = rt(text, &[set("/b", json!(2))]);
    assert!(out.starts_with('\u{feff}'));
    let out = apply(Format::Jsonc, "\u{feff}", &[set("/b", json!(2))])
        .unwrap()
        .0;
    assert!(out.starts_with("\u{feff}{"));
}

#[test]
fn long_scalar_arrays_wrap() {
    let items: Vec<Value> = (0..40).map(|i| json!(format!("item-{i}"))).collect();
    let out = rt("{}\n", &[set("/a", Value::Array(items))]);
    assert!(out.contains("[\n    \"item-0\",\n"), "{out}");
}

#[test]
fn strings_are_escaped_and_unicode_kept() {
    let out = rt("{}", &[set("/k", json!("quote\" slash\\ nl\n é 日本"))]);
    assert!(out.contains(r#""quote\" slash\\ nl\n é 日本""#), "{out}");
    let v = parse(Format::Jsonc, &out).unwrap();
    assert_eq!(v["k"], json!("quote\" slash\\ nl\n é 日本"));
}

// ---- set ------------------------------------------------------------------------------

#[test]
fn set_replaces_only_the_value_text() {
    let text = "{\n  // keep\n  \"a\": 1, // me\n  \"b\": [1,2,  3] /* too */\n}\n";
    let out = rt(text, &[set("/b", json!("x"))]);
    assert_eq!(
        out,
        "{\n  // keep\n  \"a\": 1, // me\n  \"b\": \"x\" /* too */\n}\n"
    );
}

#[test]
fn revert_restores_the_replaced_value_exactly_as_written() {
    // The previous value had odd spacing and a comment inside; restoring it from the
    // parsed value would lose both.
    let text = "{\n  \"a\": {  \"x\" : 1, /* why */ \"y\":[1,2 ,3]  }\n}\n";
    rt(text, &[set("/a", json!({"z": 1}))]);
    rt(text, &[set("/a/y", json!("s")), set("/a/x", json!(null))]);
}

#[test]
fn set_with_the_same_value_changes_nothing() {
    let text = "{\n  \"a\": 1,\n  \"b\": [1,   2]\n}\n";
    let (out, applied) = jc(text, &[set("/a", json!(1)), set("/b", json!([1, 2]))]);
    assert_eq!(out, text);
    assert_eq!(applied.changes.len(), 2);
    assert!(applied
        .changes
        .iter()
        .all(|c| c.previous.as_ref() == Some(&c.written)));
}

#[test]
fn set_replaces_across_types() {
    rt("{\"a\": {\"b\": 1}}", &[set("/a", json!("now a string"))]);
    rt("{\"a\": \"s\"}", &[set("/a", json!({"b": [1]}))]);
    rt("{\"a\": null}", &[set("/a", json!(false))]);
}

#[test]
fn set_creates_missing_parents_and_records_them() {
    let (out, applied) = jc("{\"x\": 1}", &[set("/a/b/c", json!(1))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"x": 1, "a": {"b": {"c": 1}}})
    );
    let pointers: Vec<_> = applied.changes.iter().map(|c| c.pointer.as_str()).collect();
    assert_eq!(pointers, ["/a", "/a/b", "/a/b/c"]);
    assert_eq!(applied.changes[0].written, json!({}));
    assert_eq!(applied.changes[0].previous, None);
}

#[test]
fn revert_removes_parents_kenari_created_but_keeps_ones_it_found() {
    let text = "{\n  \"a\": {\n    \"keep\": 1\n  }\n}\n";
    let out = rt(text, &[set("/a/b/c", json!(1))]);
    assert!(out.contains("\"keep\": 1"));
}

#[test]
fn revert_keeps_a_created_parent_the_user_has_since_filled() {
    let (out, applied) = jc("{}", &[set("/a/b", json!(1))]);
    // The user adds a sibling inside the container kenari created.
    let (edited, _) = jc(&out, &[set("/a/mine", json!(2))]);
    let reverted = revert(Format::Jsonc, &edited, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &reverted).unwrap(),
        json!({"a": {"mine": 2}})
    );
}

#[test]
fn set_through_a_scalar_explains_what_is_in_the_way() {
    let err = apply(Format::Jsonc, "{\"a\": \"str\"}", &[set("/a/b", json!(1))]).unwrap_err();
    match err {
        EditError::Pointer { pointer, message } => {
            assert_eq!(pointer, "/a");
            assert!(message.contains("a string"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn set_root_replaces_or_creates_the_document() {
    let out = rt("", &[set("", json!({"a": 1}))]);
    assert_eq!(out, "{\n  \"a\": 1\n}\n");
    let (out, applied) = jc("{\"old\": true}\n", &[set("", json!({"new": 1}))]);
    assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!({"new": 1}));
    assert_eq!(
        revert(Format::Jsonc, &out, &applied).unwrap(),
        "{\"old\": true}\n"
    );
}

#[test]
fn pointer_escapes_address_keys_with_slashes_and_tildes() {
    let out = rt(
        "{\"a/b\": {\"c~d\": 1}}",
        &[set("/a~1b/c~0d", json!(2)), set("/a~1b/new~1key", json!(3))],
    );
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"a/b": {"c~d": 2, "new/key": 3}})
    );
}

#[test]
fn empty_and_numeric_looking_keys_are_object_keys() {
    let out = rt("{}", &[set("/", json!(1)), set("/0", json!(2))]);
    assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!({"": 1, "0": 2}));
}

#[test]
fn malformed_pointers_are_rejected() {
    for p in ["a/b", "/a~", "/a~2"] {
        let e = apply(Format::Jsonc, "{}", &[set(p, json!(1))]).unwrap_err();
        assert!(matches!(e, EditError::Pointer { .. }), "{p}: {e:?}");
    }
}

// ---- arrays ---------------------------------------------------------------------------

#[test]
fn set_addresses_array_elements_by_index() {
    let out = rt(
        "{\"a\": [10, 20, 30]}",
        &[set("/a/1", json!(99)), set("/a/3", json!(40))],
    );
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"a": [10, 99, 30, 40]})
    );
}

#[test]
fn set_dash_appends() {
    let (out, applied) = jc("{\"a\": [1]}", &[set("/a/-", json!(2))]);
    assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!({"a": [1, 2]}));
    assert_eq!(applied.changes[0].pointer, "/a/1");
}

#[test]
fn array_index_errors_say_what_is_wrong() {
    let e = apply(Format::Jsonc, "{\"a\": [1]}", &[set("/a/5", json!(2))]).unwrap_err();
    assert!(e.to_string().contains("past the end"), "{e}");
    let e = apply(Format::Jsonc, "{\"a\": [1]}", &[set("/a/x", json!(2))]).unwrap_err();
    assert!(e.to_string().contains("not an array index"), "{e}");
    let e = apply(Format::Jsonc, "{\"a\": [1]}", &[set("/a/-/x", json!(2))]).unwrap_err();
    assert!(e.to_string().contains("last segment"), "{e}");
}

#[test]
fn multiline_arrays_of_objects_take_new_elements() {
    let text = "{\n  \"models\": [\n    {\n      \"id\": \"a\"\n    }\n  ]\n}\n";
    let out = rt(text, &[upsert("/models", "id", json!({"id": "b", "n": 1}))]);
    assert_eq!(
        out,
        "{\n  \"models\": [\n    {\n      \"id\": \"a\"\n    },\n    {\n      \"id\": \"b\",\n      \"n\": 1\n    }\n  ]\n}\n"
    );
}

// ---- merge ----------------------------------------------------------------------------

#[test]
fn merge_adds_keys_and_leaves_siblings_alone() {
    let text = "{\n  \"o\": {\n    // mine\n    \"keep\": 1,\n    \"deep\": {\"x\": 1}\n  }\n}\n";
    let out = rt(text, &[merge("/o", json!({"new": 2, "deep": {"y": 2}}))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"o": {"keep": 1, "deep": {"x": 1, "y": 2}, "new": 2}})
    );
    assert!(out.contains("// mine"));
}

#[test]
fn merge_records_only_the_leaves_it_wrote() {
    let (_, applied) = jc(
        "{\"o\": {\"keep\": 1}}",
        &[merge("/o", json!({"a": 1, "b": {"c": 2}}))],
    );
    let pointers: Vec<_> = applied.changes.iter().map(|c| c.pointer.as_str()).collect();
    assert_eq!(pointers, ["/o/a", "/o/b", "/o/b/c"]);
}

#[test]
fn merge_creates_the_target_object() {
    let out = rt("{}", &[merge("/a/b", json!({"c": {"d": 1}, "e": []}))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"a": {"b": {"c": {"d": 1}, "e": []}}})
    );
}

#[test]
fn merge_replaces_arrays_wholesale_and_scalars_in_the_way() {
    let out = rt(
        "{\"o\": {\"list\": [1, 2, 3], \"s\": \"str\"}}",
        &[merge("/o", json!({"list": [9], "s": {"now": "object"}}))],
    );
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"o": {"list": [9], "s": {"now": "object"}}})
    );
}

#[test]
fn merge_into_a_non_object_or_with_a_non_object_is_an_error() {
    let e = apply(
        Format::Jsonc,
        "{\"o\": [1]}",
        &[merge("/o", json!({"a": 1}))],
    )
    .unwrap_err();
    assert!(e.to_string().contains("cannot be merged into"), "{e}");
    let e = apply(Format::Jsonc, "{}", &[merge("/o", json!(1))]).unwrap_err();
    assert!(e.to_string().contains("merge needs an object"), "{e}");
}

#[test]
fn merge_at_the_root() {
    let out = rt("{\"a\": 1}", &[merge("", json!({"b": 2}))]);
    assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!({"a": 1, "b": 2}));
    let out = rt("", &[merge("", json!({"b": 2}))]);
    assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!({"b": 2}));
}

// ---- remove ---------------------------------------------------------------------------

fn removed(text: &str, pointer: &str) -> String {
    let (out, applied) = jc(text, &[remove(pointer)]);
    parse(Format::Jsonc, &out).unwrap();
    // Reverting brings the value back (at the end of its object, so compare values).
    let back = revert(Format::Jsonc, &out, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &back).unwrap(),
        parse(Format::Jsonc, text).unwrap()
    );
    out
}

#[test]
fn remove_middle_member() {
    let out = removed("{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3\n}\n", "/b");
    assert_eq!(out, "{\n  \"a\": 1,\n  \"c\": 3\n}\n");
}

#[test]
fn remove_last_member_takes_the_comma_before_it() {
    let out = removed("{\n  \"a\": 1,\n  \"b\": 2\n}\n", "/b");
    assert_eq!(out, "{\n  \"a\": 1\n}\n");
}

#[test]
fn remove_last_member_with_trailing_comma_style() {
    let out = removed("{\n  \"a\": 1,\n  \"b\": 2,\n}\n", "/b");
    assert_eq!(out, "{\n  \"a\": 1,\n}\n");
}

#[test]
fn remove_first_member() {
    let out = removed("{\n  \"a\": 1,\n  \"b\": 2\n}\n", "/a");
    assert_eq!(out, "{\n  \"b\": 2\n}\n");
}

#[test]
fn remove_only_member_closes_the_object() {
    assert_eq!(removed("{\n  \"a\": 1\n}\n", "/a"), "{}\n");
    assert_eq!(removed("{\"a\": {\"b\": 1}}", "/a/b"), "{\"a\": {}}");
}

#[test]
fn remove_keeps_comments_that_belong_to_neighbours() {
    let text = "{\n  \"a\": 1, // about a\n  // about b\n  \"b\": 2, // trailing b\n  \"c\": 3 // about c\n}\n";
    assert_eq!(
        removed(text, "/b"),
        "{\n  \"a\": 1, // about a\n  // about b\n  \"c\": 3 // about c\n}\n"
    );
    assert_eq!(
        removed(text, "/c"),
        "{\n  \"a\": 1, // about a\n  // about b\n  \"b\": 2 // trailing b\n}\n"
    );
}

#[test]
fn remove_inline_members() {
    assert_eq!(
        removed("{\"a\": 1, \"b\": 2, \"c\": 3}", "/b"),
        "{\"a\": 1, \"c\": 3}"
    );
    assert_eq!(
        removed("{\"a\": 1, \"b\": 2, \"c\": 3}", "/c"),
        "{\"a\": 1, \"b\": 2}"
    );
    assert_eq!(
        removed("{\"a\": 1, \"b\": 2, \"c\": 3}", "/a"),
        "{\"b\": 2, \"c\": 3}"
    );
}

#[test]
fn remove_array_element() {
    assert_eq!(removed("{\"a\": [1, 2, 3]}", "/a/1"), "{\"a\": [1, 3]}");
}

#[test]
fn remove_of_something_absent_is_a_no_op() {
    let text = "{\n  \"a\": 1\n}\n";
    let (out, applied) = jc(text, &[remove("/nope"), remove("/a/b/c"), remove("/x/0")]);
    assert_eq!(out, text);
    assert!(applied.changes.is_empty());
}

#[test]
fn removing_the_whole_document_is_refused() {
    assert!(apply(Format::Jsonc, "{}", &[remove("")]).is_err());
}

#[test]
fn revert_of_a_removal_reinserts_the_exact_text() {
    let text = "{\n  \"a\": 1,\n  \"b\": {  \"x\":1 /* c */ }\n}\n";
    let (out, applied) = jc(text, &[remove("/b")]);
    let back = revert(Format::Jsonc, &out, &applied).unwrap();
    assert_eq!(back, text, "removing the last member is exactly undoable");
}

// ---- upsert ---------------------------------------------------------------------------

#[test]
fn upsert_appends_then_replaces_by_key() {
    let text = "{\n  \"models\": [\n    {\"id\": \"a\", \"v\": 1}\n  ]\n}\n";
    let out = rt(text, &[upsert("/models", "id", json!({"id": "b", "v": 2}))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"models": [{"id": "a", "v": 1}, {"id": "b", "v": 2}]})
    );
    let out2 = rt(&out, &[upsert("/models", "id", json!({"id": "a", "v": 9}))]);
    assert_eq!(
        parse(Format::Jsonc, &out2).unwrap(),
        json!({"models": [{"id": "a", "v": 9}, {"id": "b", "v": 2}]})
    );
}

#[test]
fn upsert_creates_the_array_and_its_parents() {
    let (out, applied) = jc("{}", &[upsert("/a/list", "id", json!({"id": 1}))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"a": {"list": [{"id": 1}]}})
    );
    assert_eq!(applied.changes.len(), 3);
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), "{}");
}

#[test]
fn upsert_at_the_root_array() {
    let out = rt("[]", &[upsert("", "id", json!({"id": 1}))]);
    assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!([{"id": 1}]));
}

#[test]
fn upsert_replace_restores_the_original_element_text() {
    let text = "{\"m\": [ { \"id\" : \"a\" ,  \"v\": 1 /* odd */ } ]}";
    rt(text, &[upsert("/m", "id", json!({"id": "a", "v": 2}))]);
}

#[test]
fn upsert_errors() {
    let e = apply(
        Format::Jsonc,
        "{}",
        &[upsert("/a", "id", json!({"nope": 1}))],
    )
    .unwrap_err();
    assert!(e.to_string().contains("\"id\" field"), "{e}");
    let e = apply(Format::Jsonc, "{}", &[upsert("/a", "id", json!(5))]).unwrap_err();
    assert!(e.to_string().contains("\"id\" field"), "{e}");
    let e = apply(
        Format::Jsonc,
        "{\"a\": {}}",
        &[upsert("/a", "id", json!({"id": 1}))],
    )
    .unwrap_err();
    assert!(e.to_string().contains("not an array"), "{e}");
}

#[test]
fn revert_finds_an_upserted_element_after_the_array_was_reordered() {
    let (out, applied) = jc(
        "{\"m\": [{\"id\": 1}]}",
        &[upsert("/m", "id", json!({"id": 2}))],
    );
    // The user inserts an element in front, so our index (1) now points elsewhere.
    let (shifted, _) = jc(&out, &[set("/m/2", json!({"id": 3}))]);
    let mut v = parse(Format::Jsonc, &shifted).unwrap();
    v["m"].as_array_mut().unwrap().swap(1, 2);
    let text = render(Format::Jsonc, &v).unwrap();
    assert!(drifted(Format::Jsonc, &text, &applied).unwrap().is_empty());
    let back = revert(Format::Jsonc, &text, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &back).unwrap(),
        json!({"m": [{"id": 1}, {"id": 3}]})
    );
}

// ---- strict JSON ----------------------------------------------------------------------

#[test]
fn plain_json_is_edited_without_comments_or_trailing_commas() {
    let text = "{\n  \"a\": 1\n}\n";
    let out = roundtrip(Format::Json, text, &[set("/b", json!({"c": [1, 2]}))]);
    assert!(!out.contains("//"));
    assert!(!out.contains(",\n}") && !out.contains(",\n  }"), "{out}");
    serde_json::from_str::<Value>(&out).unwrap();
}

#[test]
fn plain_json_rejects_comments_and_trailing_commas_with_a_position() {
    for text in ["{\n // c\n \"a\": 1}", "{\"a\": 1,}"] {
        let e = apply(Format::Json, text, &[set("/b", json!(1))]).unwrap_err();
        match e {
            EditError::Parse { format, message } => {
                assert_eq!(format, Format::Json);
                assert!(message.starts_with("line "), "{message}");
            }
            other => panic!("{other:?}"),
        }
        // The same text is fine as JSONC.
        apply(Format::Jsonc, text, &[set("/b", json!(1))]).unwrap();
    }
}

#[test]
fn a_file_that_does_not_parse_is_never_modified() {
    let e = apply(Format::Jsonc, "{\"a\": ", &[set("/b", json!(1))]).unwrap_err();
    assert!(matches!(e, EditError::Parse { .. }));
}

#[test]
fn a_failing_edit_returns_nothing_even_after_earlier_ones_worked() {
    let r = apply(
        Format::Jsonc,
        "{\"a\": 1}",
        &[set("/b", json!(1)), set("/a/x", json!(1))],
    );
    assert!(r.is_err());
}

// ---- drift ----------------------------------------------------------------------------

#[test]
fn drift_reports_values_the_user_changed() {
    let (out, applied) = jc(
        "{\"keep\": 1}",
        &[set("/a", json!(1)), set("/o/x", json!("kenari"))],
    );
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());

    let user = out.replace("\"kenari\"", "\"mine\"");
    let d = drifted(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].pointer, "/o/x");
    assert_eq!(d[0].written, json!("kenari"));
    assert_eq!(d[0].current, Some(json!("mine")));
}

#[test]
fn drift_reports_deleted_keys_and_ignores_unrelated_edits() {
    let (out, applied) = jc("{}", &[set("/a", json!(1)), set("/b", json!(2))]);
    let (unrelated, _) = jc(&out, &[set("/zzz", json!(true))]);
    assert!(drifted(Format::Jsonc, &unrelated, &applied)
        .unwrap()
        .is_empty());

    let (gone, _) = jc(&out, &[remove("/b")]);
    let d = drifted(Format::Jsonc, &gone, &applied).unwrap();
    assert_eq!(d.len(), 1);
    assert_eq!((d[0].pointer.as_str(), d[0].current.clone()), ("/b", None));
}

#[test]
fn drift_ignores_parents_kenari_created() {
    let (out, applied) = jc("{}", &[set("/a/b", json!(1))]);
    let (more, _) = jc(&out, &[set("/a/c", json!(2))]);
    assert!(drifted(Format::Jsonc, &more, &applied).unwrap().is_empty());
}

#[test]
fn drift_after_our_own_removal() {
    let (out, applied) = jc("{\"a\": 1, \"b\": 2}", &[remove("/b")]);
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
    let (readded, _) = jc(&out, &[set("/b", json!(3))]);
    let d = drifted(Format::Jsonc, &readded, &applied).unwrap();
    assert_eq!(d[0].pointer, "/b");
    assert_eq!(d[0].current, Some(json!(3)));
}

// ---- Applied --------------------------------------------------------------------------

#[test]
fn applied_survives_a_trip_through_the_manifest_json() {
    let (_, applied) = jc(
        "{\"a\": 1 }",
        &[set("/a", json!(2)), set("/n/k", json!([1]))],
    );
    let s = serde_json::to_string(&applied).unwrap();
    let back: Applied = serde_json::from_str(&s).unwrap();
    assert_eq!(back, applied);
}

#[test]
fn manifests_written_before_previous_raw_existed_still_load() {
    let old = r#"{"changes":[{"pointer":"/a","previous":1,"written":2}]}"#;
    let applied: Applied = serde_json::from_str(old).unwrap();
    assert_eq!(applied.changes[0].previous_raw, None);
    // Without raw text revert falls back to rendering the previous value.
    let text = revert(Format::Jsonc, "{\"a\": 2}", &applied).unwrap();
    assert_eq!(text, "{\"a\": 1}");
}

#[test]
fn merge_keeps_the_first_previous_across_re_applies() {
    let edits = [set("/a", json!(1)), set("/n/k", json!("x"))];
    let original = "{\"a\": 0}\n";
    let (out1, mut applied) = jc(original, &edits);
    // `sync` later writes a new value for /a on top of what kenari wrote.
    let edits2 = [set("/a", json!(5)), set("/n/k", json!("x"))];
    let (out2, second) = jc(&out1, &edits2);
    applied.merge(second);
    assert_eq!(
        applied
            .changes
            .iter()
            .find(|c| c.pointer == "/a")
            .unwrap()
            .previous,
        Some(json!(0))
    );
    assert_eq!(
        applied
            .changes
            .iter()
            .find(|c| c.pointer == "/a")
            .unwrap()
            .written,
        json!(5)
    );
    assert_eq!(revert(Format::Jsonc, &out2, &applied).unwrap(), original);
}

#[test]
fn a_re_apply_alone_is_a_no_op_and_merging_it_changes_nothing() {
    let edits = [set("/a/b", json!(1))];
    let (out, first) = jc("{}", &edits);
    let (again, second) = jc(&out, &edits);
    assert_eq!(again, out);
    let mut merged = first.clone();
    merged.merge(second);
    assert_eq!(merged, first);
}

#[test]
fn merge_appends_changes_for_keys_only_the_later_apply_touched() {
    let (out, mut first) = jc("{}", &[set("/a", json!(1))]);
    let (out2, second) = jc(&out, &[set("/b", json!(2))]);
    first.merge(second);
    assert_eq!(revert(Format::Jsonc, &out2, &first).unwrap(), "{}");
}

// ---- other formats --------------------------------------------------------------------

#[test]
fn yaml_and_dotenv_refuse_surgical_edits() {
    for f in [Format::Yaml, Format::DotEnv] {
        assert!(matches!(
            apply(f, "", &[set("/a", json!(1))]),
            Err(EditError::Unsupported { format }) if format == f
        ));
        assert!(matches!(
            revert(f, "", &Applied::default()),
            Err(EditError::Unsupported { .. })
        ));
        assert!(matches!(
            drifted(f, "", &Applied::default()),
            Err(EditError::Unsupported { .. })
        ));
        let msg = apply(f, "", &[]).unwrap_err().to_string();
        assert!(msg.contains("whole-file"), "{msg}");
    }
}

#[test]
fn parse_and_render_roundtrip_in_every_format() {
    let v = json!({"name": "kenari", "n": 3, "on": true, "list": ["a", "b"], "t": {"k": "v"}});
    for f in [Format::Json, Format::Jsonc, Format::Toml, Format::Yaml] {
        let text = render(f, &v).unwrap();
        assert_eq!(parse(f, &text).unwrap(), v, "{f:?}\n{text}");
    }
    let flat = json!({"A": "1", "B": "two words"});
    let text = render(Format::DotEnv, &flat).unwrap();
    assert_eq!(parse(Format::DotEnv, &text).unwrap(), flat);
}

#[test]
fn parse_drops_comments_and_accepts_trailing_commas() {
    let v = parse(Format::Jsonc, "// c\n{\"a\": [1,], /* x */ \"b\": null,}").unwrap();
    assert_eq!(v, json!({"a": [1], "b": null}));
}

#[test]
fn parse_of_an_empty_file_is_an_empty_object() {
    for f in [
        Format::Json,
        Format::Jsonc,
        Format::Toml,
        Format::Yaml,
        Format::DotEnv,
    ] {
        assert_eq!(parse(f, "").unwrap(), json!({}), "{f:?}");
    }
}

#[test]
fn parse_errors_name_the_format_and_position() {
    let e = parse(Format::Jsonc, "{\n  \"a\": nope\n}")
        .unwrap_err()
        .to_string();
    assert!(e.contains("Jsonc") && e.contains("line 2"), "{e}");
    assert!(parse(Format::Json, "{\"a\": 1,}").is_err());
    assert!(parse(Format::Toml, "a = ").is_err());
}

#[test]
fn applied_changes_hold_what_was_written() {
    let (_, applied) = jc("{}", &[set("/a", json!({"b": 1}))]);
    assert_eq!(
        applied.changes,
        vec![Change {
            pointer: "/a".into(),
            previous: None,
            previous_raw: None,
            removed: false,
            written: json!({"b": 1}),
        }]
    );
}

// ---- more edge cases ------------------------------------------------------------------

#[test]
fn repeated_keys_edit_the_one_serde_json_reads() {
    // JSON parsers disagree about duplicate keys; we follow serde_json (the last one
    // wins), so what `parse` reports is exactly what an edit changes.
    let text = "{\"a\": 1, \"b\": 0, \"a\": 2}";
    let out = rt(text, &[set("/a", json!(3))]);
    assert_eq!(out, "{\"a\": 1, \"b\": 0, \"a\": 3}");
}

#[test]
fn reverting_twice_is_harmless() {
    let (out, applied) = jc(
        "{\"a\": 1}\n",
        &[set("/a", json!(2)), set("/b/c", json!(3))],
    );
    let once = revert(Format::Jsonc, &out, &applied).unwrap();
    assert_eq!(once, "{\"a\": 1}\n");
    assert_eq!(revert(Format::Jsonc, &once, &applied).unwrap(), once);
}

#[test]
fn removed_flag_survives_the_manifest_and_defaults_to_false() {
    let (_, applied) = jc(
        "{\"a\": 1, \"b\": null}",
        &[remove("/a"), set("/b", json!(null))],
    );
    assert!(applied.changes[0].removed);
    assert!(!applied.changes[1].removed);
    let json_text = serde_json::to_string(&applied).unwrap();
    assert_eq!(
        serde_json::from_str::<Applied>(&json_text).unwrap(),
        applied
    );
    assert!(!json_text.contains("\"removed\":false"), "{json_text}");
}

#[test]
fn setting_null_is_not_a_removal() {
    let text = "{\"a\": [1, null, 3]}";
    // Replacing an element with null, then reverting, must not duplicate the element.
    let out = rt(text, &[set("/a/1", json!(null)), set("/a/2", json!(null))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"a": [1, null, null]})
    );
}

#[test]
fn removing_an_array_element_is_undone_in_place() {
    for (text, idx) in [
        ("{\"a\": [1, 2, 3]}", "/a/0"),
        ("{\"a\": [1, 2, 3]}", "/a/1"),
        ("{\"a\": [1, 2, 3]}", "/a/2"),
        ("{\n  \"a\": [\n    1,\n    2,\n    3\n  ]\n}\n", "/a/1"),
        ("{\n  \"a\": [\n    1,\n    2,\n    3,\n  ]\n}\n", "/a/2"),
        (
            "{\n  \"a\": [\n    1,\n    2, // two\n    3 // three\n  ]\n}\n",
            "/a/0",
        ),
    ] {
        let (out, applied) = jc(text, &[remove(idx)]);
        assert_eq!(
            revert(Format::Jsonc, &out, &applied).unwrap(),
            text,
            "{idx} in {text}"
        );
    }
}

#[test]
fn removing_a_line_takes_its_trailing_comment_and_revert_does_not_bring_it_back() {
    let text = "{\n  \"a\": 1, // about a\n  \"b\": 2 // about b\n}\n";
    let (out, applied) = jc(text, &[remove("/a")]);
    assert_eq!(out, "{\n  \"b\": 2 // about b\n}\n");
    let back = revert(Format::Jsonc, &out, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &back).unwrap(),
        json!({"a": 1, "b": 2})
    );
    assert!(back.contains("// about b") && !back.contains("// about a"));
}

#[test]
fn removing_the_last_member_is_undone_exactly() {
    for text in [
        "{\n  \"a\": 1,\n  \"b\": {\"x\": [1,2]}\n}\n",
        "{\n  \"a\": 1,\n  \"b\": 2,\n}\n",
        "{\"a\": 1, \"b\": 2}",
    ] {
        let (out, applied) = jc(text, &[remove("/b")]);
        assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), text);
    }
}

#[test]
fn drift_counts_later_edits_inside_a_value_as_part_of_what_was_written() {
    let (out, applied) = jc(
        "{}",
        &[
            set("/p", json!({"a": 1})),
            set("/p/b", json!(2)),
            set("/p/a", json!(10)),
        ],
    );
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
    let user = out.replace("\"b\": 2", "\"b\": 99");
    let d = drifted(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].pointer, "/p");
    assert_eq!(d[0].written, json!({"a": 10, "b": 2}));
}

#[test]
fn drift_judges_the_last_edit_to_a_key() {
    let (out, applied) = jc("{}", &[set("/a", json!(1)), set("/a", json!(2))]);
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
    assert_eq!(
        revert(Format::Jsonc, &out, &applied).unwrap(),
        "{}",
        "both writes unwind"
    );
}

#[test]
fn a_big_document_with_many_edits_stays_fast() {
    let mut text = String::from("{\n");
    for i in 0..3000 {
        text.push_str(&format!("  \"key{i}\": {{\"v\": {i}}}, // note {i}\n"));
    }
    text.push_str("  \"last\": 0\n}\n");
    let edits: Vec<Edit> = (0..25)
        .map(|i| set(&format!("/kenari/k{i}"), json!(i)))
        .collect();
    let start = std::time::Instant::now();
    let (out, applied) = jc(&text, &edits);
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), text);
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
}

#[test]
fn escaped_keys_work_in_toml_too() {
    let out = apply(
        Format::Toml,
        "",
        &[set("/a~1b/c~0d", json!(1)), set("/plain", json!(2))],
    )
    .unwrap()
    .0;
    assert_eq!(
        parse(Format::Toml, &out).unwrap(),
        json!({"a/b": {"c~d": 1}, "plain": 2})
    );
}
