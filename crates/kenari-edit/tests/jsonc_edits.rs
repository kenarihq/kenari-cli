//! Behaviour of the JSON/JSONC editor, one scenario per test.

mod common;

use common::{applied, merge, remove, roundtrip, set, upsert, user_edit};
use kenari_edit::{apply, drifted, parse, render, revert, Applied, Change, EditError};
use kenari_plan::{Edit, Format};
use serde_json::{json, Value};

fn rt(text: &str, edits: &[Edit]) -> String {
    roundtrip(Format::Jsonc, text, edits)
}

fn jc(text: &str, edits: &[Edit]) -> (String, Applied) {
    applied(Format::Jsonc, text, edits)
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
fn an_empty_object_spread_over_two_lines_comes_back_byte_for_byte() {
    // R29: `{\n}` and `{}` both become the same text once filled, so the container's
    // original text is recorded and put back by revert.
    let (out, applied) = jc("{\n}\n", &[set("/a", json!(1))]);
    assert_eq!(out, "{\n  \"a\": 1\n}\n");
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), "{\n}\n");
}

#[test]
fn a_crlf_empty_object_comes_back_byte_for_byte() {
    let (out, applied) = jc("{\r\n}\r\n", &[set("/a", json!(1))]);
    assert_eq!(out, "{\r\n  \"a\": 1\r\n}\r\n");
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), "{\r\n}\r\n");
}

#[test]
fn every_spelling_of_an_empty_container_comes_back_byte_for_byte() {
    for ws in [
        "", " ", "\n", "\r\n", "\n\n", " \r\n  ", "\t", "\r\n\t", "  \n    ",
    ] {
        for format in [Format::Json, Format::Jsonc] {
            // The root object, filled by a set, a merge and a created chain.
            for edits in [
                vec![set("/a", json!(1))],
                vec![merge("", json!({"a": {"b": 1}}))],
                vec![set("/a/b/c", json!([1]))],
                vec![upsert("/m", "id", json!({"id": 1}))],
            ] {
                let text = format!("{{{ws}}}\n");
                let (out, applied) = applied(format, &text, &edits);
                assert_eq!(
                    revert(format, &out, &applied).unwrap(),
                    text,
                    "root {ws:?} {format:?} {edits:?}"
                );
            }
            // Nested empty object and empty array.
            let text = format!("{{\"o\": {{{ws}}}, \"m\": [{ws}], \"n\": {{\"i\": {{{ws}}}}}}}\n");
            for edits in [
                vec![set("/o/x", json!(1))],
                vec![merge("/o", json!({"x": 1, "y": {"z": 2}}))],
                vec![upsert("/m", "id", json!({"id": 1}))],
                vec![set("/n/i/k", json!("v")), set("/o/x", json!(null))],
                vec![
                    set("/o/p/q", json!(true)),
                    upsert("/m", "id", json!({"id": 2})),
                ],
            ] {
                let (out, applied) = applied(format, &text, &edits);
                assert_eq!(
                    revert(format, &out, &applied).unwrap(),
                    text,
                    "nested {ws:?} {format:?} {edits:?}"
                );
            }
        }
    }
}

#[test]
fn the_recorded_empty_container_is_not_put_back_over_the_users_additions() {
    let (out, applied) = jc("{\r\n}\r\n", &[set("/a", json!(1))]);
    // The user adds a key of their own next to ours, then revert removes only ours.
    let edited = out.replace("\"a\": 1", "\"a\": 1,\r\n  \"mine\": 2");
    assert_eq!(
        revert(Format::Jsonc, &edited, &applied).unwrap(),
        "{\r\n  \"mine\": 2\r\n}\r\n"
    );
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
    // The two parents are marked as such; the key the edit asked for is not.
    let flags: Vec<_> = applied.changes.iter().map(|c| c.created_parent).collect();
    assert_eq!(flags, [true, true, false]);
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
    let edited = user_edit(Format::Jsonc, &out, &[set("/a/mine", json!(2))]);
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
    let flags: Vec<_> = applied.changes.iter().map(|c| c.created_parent).collect();
    assert_eq!(flags, [false, true, false], "only /o/b is a created parent");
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
fn upsert_at_the_root_creates_the_array_in_an_empty_file_and_takes_it_away_again() {
    for text in ["", "// models go here\n"] {
        let out = rt(text, &[upsert("", "id", json!({"id": 1}))]);
        assert_eq!(parse(Format::Jsonc, &out).unwrap(), json!([{"id": 1}]));
    }
    // A root object is not an array.
    let e = apply(Format::Jsonc, "{}", &[upsert("", "id", json!({"id": 1}))]).unwrap_err();
    assert!(e.to_string().contains("not an array"), "{e}");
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
    let unrelated = user_edit(Format::Jsonc, &out, &[set("/zzz", json!(true))]);
    assert!(drifted(Format::Jsonc, &unrelated, &applied)
        .unwrap()
        .is_empty());

    let gone = user_edit(Format::Jsonc, &out, &[remove("/b")]);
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
            written: json!({"b": 1}),
            created_parent: false,
            element: None,
            parent_raw: Some("{}".into()),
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

// ---- the narrowed contract: arrays and identity -------------------------------------

#[test]
fn set_with_the_empty_pointer_is_refused_but_merge_creates_the_document() {
    for text in ["", "{}", "{\"old\": true}"] {
        let e = apply(Format::Jsonc, text, &[set("", json!({"new": 1}))]).unwrap_err();
        assert!(e.to_string().contains("whole document"), "{e}");
    }
    let out = rt("", &[merge("", json!({"a": 1}))]);
    assert_eq!(out, "{\n  \"a\": 1\n}\n");
}

/// Every layout a created member can land in comes back byte for byte.
#[test]
fn created_members_revert_exactly_in_every_layout() {
    for text in [
        "{\n  \"a\": 1\n}\n",
        "{\n  \"a\": 1,\n}\n",
        "{\"a\": 1, \"b\": 2}",
        "{ \"a\": 1 }",
        "{\n  \"a\": 1, // about a\n  // about b\n  \"b\": 2 // about b\n}\n",
        "{\n  \"a\": 1, // about a\n  \"b\": 2, // about b\n}\n",
        "{\r\n  \"a\": {\"x\": [1,2]}\r\n}\r\n",
        "{\n  // nothing yet\n}\n",
        "{}\n",
        "// c\n{\"a\": 1}\n// tail\n",
    ] {
        rt(text, &[set("/kenari", json!({"k": [1, {"n": null}]}))]);
        rt(text, &[set("/kenari/deep/er", json!("x"))]);
        rt(text, &[merge("/kenari", json!({"a": 1, "b": {"c": 2}}))]);
    }
}

#[test]
fn the_empty_set_value_is_not_a_created_parent_and_survives_the_manifest() {
    let (out, applied) = jc("{}", &[set("/a", json!({})), set("/b", json!([]))]);
    assert!(applied.changes.iter().all(|c| !c.created_parent));
    // The user fills `/a`: that is drift, and revert (which `kenari remove` runs only
    // after the user agreed) takes the whole value away.
    let user = out.replace("\"a\": {}", "\"a\": {\"keep\": 1}");
    let d = drifted(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].pointer, "/a");
    let back = revert(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(parse(Format::Jsonc, &back).unwrap(), json!({}));
}

#[test]
fn a_user_value_replaced_by_set_comes_back_even_if_the_user_deleted_ours() {
    let text = "{\n  \"a\": {  \"x\" : 1 /* mine */ },\n  \"b\": 2\n}\n";
    let (out, applied) = jc(text, &[set("/a", json!("kenari"))]);
    // The user deletes the key altogether.
    let user = user_edit(Format::Jsonc, &out, &[remove("/a")]);
    let d = drifted(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!((d[0].pointer.as_str(), d[0].current.clone()), ("/a", None));
    let back = revert(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &back).unwrap(),
        json!({"a": {"x": 1}, "b": 2})
    );
}

#[test]
fn set_replaces_an_array_value_as_a_whole() {
    let text = "{\n  \"list\": [1,   2],\n  \"o\": {\"l\": [ {\"id\": 1} ]}\n}\n";
    let out = rt(text, &[set("/list", json!([3])), set("/o/l", json!([]))]);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"list": [3], "o": {"l": []}})
    );
}

#[test]
fn values_that_are_null_are_replaced_and_restored_like_any_other() {
    let text = "{\"a\": null, \"b\": {\"c\": null}}";
    let (out, applied) = jc(text, &[set("/a", json!(false)), set("/b/c", json!(1))]);
    assert_eq!(applied.changes[0].previous, Some(Value::Null));
    let s = serde_json::to_string(&applied).unwrap();
    assert!(s.contains("\"previous\":null"), "{s}");
    let applied: Applied = serde_json::from_str(&s).unwrap();
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), text);
}

#[test]
fn upsert_records_the_array_and_the_element_identity_not_an_index() {
    let (_, applied) = jc(
        "{\"m\": [{\"id\": \"a\"}]}",
        &[upsert("/m", "id", json!({"id": "b", "v": 1}))],
    );
    assert_eq!(applied.changes.len(), 1);
    let ch = &applied.changes[0];
    assert_eq!(ch.pointer, "/m");
    assert_eq!(ch.previous, None);
    assert!(!ch.created_parent);
    let el = ch.element.as_ref().unwrap();
    assert_eq!((el.key.as_str(), &el.id), ("id", &json!("b")));
    // A fresh array: the array is a created parent, its first element is the claim.
    let (_, applied) = jc("{}", &[upsert("/m", "id", json!({"id": "b"}))]);
    assert_eq!(applied.changes.len(), 2);
    assert!(applied.changes[0].created_parent && applied.changes[0].element.is_none());
    assert!(!applied.changes[1].created_parent && applied.changes[1].element.is_some());
    assert_eq!(applied.changes[1].pointer, "/m");
}

#[test]
fn revert_finds_an_upserted_element_by_identity_after_the_array_was_reordered() {
    let (out, applied) = jc(
        "{\"m\": [{\"id\": 1}]}",
        &[upsert("/m", "id", json!({"id": 2}))],
    );
    // The user puts an element of their own in front and swaps the order.
    let user = user_edit(
        Format::Jsonc,
        &out,
        &[Edit::Set {
            pointer: "/m".into(),
            value: json!([{"id": 2}, {"id": 3}, {"id": 1}]),
        }],
    );
    assert!(drifted(Format::Jsonc, &user, &applied).unwrap().is_empty());
    let back = revert(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &back).unwrap(),
        json!({"m": [{"id": 3}, {"id": 1}]})
    );
}

#[test]
fn revert_never_takes_an_element_the_user_owns_that_looks_like_ours() {
    // Astra edit F3. The user had {"id": 1}; kenari added {"id": 2}; the user removed
    // kenari's element. Revert must leave {"id": 1} alone, and drift must say ours is gone.
    let (out, applied) = jc(
        "{\"m\": [{\"id\": 1}]}",
        &[upsert("/m", "id", json!({"id": 2}))],
    );
    let user = "{\"m\": [{\"id\": 1}]}";
    let d = drifted(Format::Jsonc, user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?} (output was {out})");
    assert_eq!(d[0].pointer, "/m[id=2]");
    assert_eq!(d[0].current, None);
    assert_eq!(revert(Format::Jsonc, user, &applied).unwrap(), user);
}

#[test]
fn removing_an_unrelated_array_element_does_not_hide_drift_in_ours() {
    // Astra edit F2, with identity: an element's claim does not depend on its index or
    // on what happened to its neighbours.
    let text = "{\"a\": [{\"id\": \"x\", \"v\": 0}, {\"id\": \"y\"}]}";
    let (_, applied) = jc(text, &[upsert("/a", "id", json!({"id": "x", "v": 1}))]);
    let user = "{\"a\": [{\"id\": \"x\", \"v\": 2}]}";
    let d = drifted(Format::Jsonc, user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].pointer, "/a[id=\"x\"]");
    assert_eq!(d[0].written, json!({"id": "x", "v": 1}));
    assert_eq!(d[0].current, Some(json!({"id": "x", "v": 2})));
    // Without the user's edit to ours, removing the neighbour is not drift.
    let user = "{\"a\": [{\"id\": \"x\", \"v\": 1}]}";
    assert!(drifted(Format::Jsonc, user, &applied).unwrap().is_empty());
}

#[test]
fn upsert_replace_is_reverted_to_the_users_element_text_wherever_it_moved() {
    let text = "{\"m\": [ {\"id\": \"a\"} ,\n  { \"id\" : \"b\" ,  \"v\": 1 /* odd */ } ]}";
    let (out, applied) = jc(text, &[upsert("/m", "id", json!({"id": "b", "v": 2}))]);
    // Revert is exact when nothing moved...
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), text);
    // ...and restores the exact element text after the user moved it, too.
    let moved = out.replace("{\"id\": \"a\"} ,", "{\"id\": \"z\"}, {\"id\": \"a\"} ,");
    let back = revert(Format::Jsonc, &moved, &applied).unwrap();
    assert!(
        back.contains("{ \"id\" : \"b\" ,  \"v\": 1 /* odd */ }"),
        "{back}"
    );
    // Reverting twice changes nothing more.
    assert_eq!(revert(Format::Jsonc, &back, &applied).unwrap(), back);
}

#[test]
fn an_upserted_element_the_user_deleted_comes_back_on_revert_when_it_replaced_one() {
    let text = "{\"m\": [{\"id\": \"a\", \"v\": 1}]}";
    let (out, applied) = jc(text, &[upsert("/m", "id", json!({"id": "a", "v": 2}))]);
    // The user emptied the array.
    let user = "{\"m\": []}";
    let back = revert(Format::Jsonc, user, &applied).unwrap();
    assert_eq!(
        parse(Format::Jsonc, &back).unwrap(),
        json!({"m": [{"id": "a", "v": 1}]})
    );
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"m": [{"id": "a", "v": 2}]})
    );
}

#[test]
fn two_upserts_to_one_array_are_two_claims_and_unwind_in_order() {
    let text = "{\"m\": [{\"id\": 1}]}";
    let edits = [
        upsert("/m", "id", json!({"id": 2})),
        upsert("/m", "id", json!({"id": 3})),
        upsert("/m", "id", json!({"id": 2, "v": true})),
    ];
    let out = rt(text, &edits);
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"m": [{"id": 1}, {"id": 2, "v": true}, {"id": 3}]})
    );
    // Changing one of ours is drift on that one only.
    let user = out.replace("\"v\": true", "\"v\": false");
    let (_, applied) = jc(text, &edits);
    let d = drifted(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].pointer, "/m[id=2]");
}

#[test]
fn upsert_in_a_value_set_earlier_is_part_of_that_value() {
    let edits = [
        set("/x", json!({"list": [{"id": 1}]})),
        upsert("/x/list", "id", json!({"id": 2})),
        upsert("/x/list", "id", json!({"id": 1, "v": 1})),
    ];
    let (out, applied) = jc("{}", &edits);
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
    let user = out.replace("\"v\": 1", "\"v\": 9");
    let d = drifted(Format::Jsonc, &user, &applied).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].pointer, "/x");
    assert_eq!(
        d[0].written,
        json!({"list": [{"id": 1, "v": 1}, {"id": 2}]})
    );
    assert_eq!(revert(Format::Jsonc, &out, &applied).unwrap(), "{}");
}

#[test]
fn upsert_through_or_into_the_wrong_thing_is_an_error_that_says_so() {
    // Through an array on the way to the target.
    let e = apply(
        Format::Jsonc,
        "{\"a\": [{\"l\": []}]}",
        &[upsert("/a/0/l", "id", json!({"id": 1}))],
    )
    .unwrap_err();
    assert!(e.to_string().contains("upsert on the array itself"), "{e}");
    // A scalar element has no identity field: the new element appends, nothing is lost.
    let (out, _) = jc(
        "{\"m\": [1, \"x\"]}",
        &[upsert("/m", "id", json!({"id": 1}))],
    );
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"m": [1, "x", {"id": 1}]})
    );
}

// ---- Applied::merge -------------------------------------------------------------------

fn change(pointer: &str, previous: Option<Value>, written: Value) -> Change {
    Change {
        pointer: pointer.into(),
        previous_raw: previous.as_ref().map(Value::to_string),
        previous,
        written,
        created_parent: false,
        element: None,
        parent_raw: None,
    }
}

#[test]
fn merge_keeps_what_the_user_had_and_takes_what_is_on_disk_now() {
    let mut first = Applied {
        changes: vec![change("/a", Some(json!(0)), json!(1))],
    };
    let mut later = change("/a", Some(json!(1)), json!(2));
    later.previous_raw = Some("1 /* kenari's own text */".into());
    first.merge(Applied {
        changes: vec![later],
    });
    let ch = &first.changes[0];
    assert_eq!(ch.previous, Some(json!(0)));
    assert_eq!(ch.previous_raw.as_deref(), Some("0"));
    assert_eq!(ch.written, json!(2));
    assert_eq!(first.changes.len(), 1);
}

#[test]
fn merge_carries_created_parent_from_the_later_change() {
    // First apply created /a only as a parent; a later apply sets /a itself, so from
    // now on kenari answers for the whole value.
    let mut first = Applied {
        changes: vec![Change {
            created_parent: true,
            ..change("/a", None, json!({}))
        }],
    };
    first.merge(Applied {
        changes: vec![change("/a", Some(json!({})), json!({"k": 1}))],
    });
    let ch = &first.changes[0];
    assert!(!ch.created_parent);
    assert_eq!(
        (ch.previous.clone(), ch.written.clone()),
        (None, json!({"k": 1}))
    );
    // And the other way: a later change that is a created parent says so.
    let mut first = Applied {
        changes: vec![change("/a", None, json!({"k": 1}))],
    };
    first.merge(Applied {
        changes: vec![Change {
            created_parent: true,
            ..change("/a", None, json!({}))
        }],
    });
    assert!(first.changes[0].created_parent);
    assert_eq!(first.changes[0].written, json!({}));
}

#[test]
fn merge_matches_elements_by_identity_and_keeps_others_apart() {
    let el = |id: Value| {
        Some(kenari_edit::Element {
            key: "id".into(),
            id,
        })
    };
    let mk = |id: Value, written: Value| Change {
        element: el(id),
        ..change("/m", None, written)
    };
    let mut first = Applied {
        changes: vec![
            mk(json!(1), json!({"id": 1})),
            mk(json!(2), json!({"id": 2})),
        ],
    };
    first.merge(Applied {
        changes: vec![
            mk(json!(2), json!({"id": 2, "v": 1})),
            mk(json!(3), json!({"id": 3})),
        ],
    });
    assert_eq!(first.changes.len(), 3);
    assert_eq!(first.changes[0].written, json!({"id": 1}));
    assert_eq!(first.changes[1].written, json!({"id": 2, "v": 1}));
    assert_eq!(first.changes[2].written, json!({"id": 3}));
    // The same pointer without an element identity is a different claim.
    first.merge(Applied {
        changes: vec![change("/m", None, json!([]))],
    });
    assert_eq!(first.changes.len(), 4);
}

#[test]
fn merging_a_real_re_apply_keeps_revert_exact_for_upserts_too() {
    let text = "{\"m\": [{\"id\": 1, \"v\": 0}]}\n";
    let (out1, mut applied) = jc(
        text,
        &[
            upsert("/m", "id", json!({"id": 1, "v": 5})),
            upsert("/m", "id", json!({"id": 2})),
        ],
    );
    let (out2, second) = jc(
        &out1,
        &[
            upsert("/m", "id", json!({"id": 1, "v": 6})),
            upsert("/m", "id", json!({"id": 2})),
        ],
    );
    applied.merge(second);
    assert_eq!(applied.changes.len(), 2);
    assert!(drifted(Format::Jsonc, &out2, &applied).unwrap().is_empty());
    assert_eq!(revert(Format::Jsonc, &out2, &applied).unwrap(), text);
}

#[test]
fn manifest_json_omits_defaults_and_reads_them_back() {
    let plain = change("/a", None, json!(1));
    let s = serde_json::to_string(&plain).unwrap();
    assert!(
        !s.contains("created_parent") && !s.contains("element"),
        "{s}"
    );
    let full = Change {
        created_parent: true,
        element: Some(kenari_edit::Element {
            key: "id".into(),
            id: json!(7),
        }),
        ..plain
    };
    let s = serde_json::to_string(&full).unwrap();
    assert!(s.contains("\"created_parent\":true"), "{s}");
    assert_eq!(serde_json::from_str::<Change>(&s).unwrap(), full);
}

#[test]
fn a_literal_dash_key_and_numeric_keys_are_plain_object_keys_in_drift_and_revert() {
    let (out, applied) = jc(
        "{\"-\": {}}",
        &[set("/-/0", json!(1)), set("/-/-", json!(2))],
    );
    assert_eq!(
        parse(Format::Jsonc, &out).unwrap(),
        json!({"-": {"0": 1, "-": 2}})
    );
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
    assert_eq!(
        revert(Format::Jsonc, &out, &applied).unwrap(),
        "{\"-\": {}}"
    );
}

// ---- R28: merging overlapping histories ----------------------------------------------

#[test]
fn merging_a_rewritten_parent_drops_the_superseded_descendant_records() {
    let text = "{\"a\":{\"x\":0}}";
    let (out1, mut applied) = jc(text, &[set("/a", json!({"x": 1})), set("/a/x", json!(2))]);
    let (out2, second) = jc(&out1, &[set("/a", json!({"x": 3}))]);
    assert_eq!(parse(Format::Jsonc, &out2).unwrap(), json!({"a": {"x": 3}}));
    applied.merge(second);
    assert!(
        drifted(Format::Jsonc, &out2, &applied).unwrap().is_empty(),
        "the freshly written value is reported as drift: {:?}",
        drifted(Format::Jsonc, &out2, &applied).unwrap()
    );
    assert_eq!(applied.changes.len(), 1, "{:?}", applied.changes);
    assert_eq!(applied.changes[0].written, json!({"x": 3}));
    assert_eq!(applied.changes[0].previous, Some(json!({"x": 0})));
    assert_eq!(revert(Format::Jsonc, &out2, &applied).unwrap(), text);
}

#[test]
fn merging_a_rewritten_parent_keeps_earlier_records_and_unrelated_siblings() {
    let text = "{\"a\": {\"x\": 0}, \"b\": 1}";
    let (out1, mut applied) = jc(
        text,
        &[
            set("/b", json!(5)),
            set("/a/x", json!(1)),
            set("/a/y", json!(2)),
            set("/c", json!(true)),
        ],
    );
    let (out2, second) = jc(&out1, &[set("/a", json!({"x": 9}))]);
    applied.merge(second);
    // /b and /c are untouched claims; the /a/x and /a/y records came before the rewrite
    // of /a (which recorded their result as its previous value), so they stay in order.
    assert!(drifted(Format::Jsonc, &out2, &applied).unwrap().is_empty());
    assert_eq!(revert(Format::Jsonc, &out2, &applied).unwrap(), text);
}

#[test]
fn merge_drops_descendants_after_the_matched_record_only() {
    let mut first = Applied {
        changes: vec![
            change("/a", Some(json!({"x": 0})), json!({"x": 1})),
            change("/a/x", Some(json!(1)), json!(2)),
            change("/b", None, json!(1)),
            change("/ab", None, json!(1)),
            change("/a/q/r", None, json!(1)),
        ],
    };
    first.merge(Applied {
        changes: vec![change("/a", Some(json!({"x": 2})), json!({"x": 3}))],
    });
    let pointers: Vec<&str> = first.changes.iter().map(|c| c.pointer.as_str()).collect();
    assert_eq!(pointers, ["/a", "/b", "/ab"]);
    assert_eq!(first.changes[0].written, json!({"x": 3}));
}

#[test]
fn merging_a_child_write_after_a_parent_record_does_not_report_it_as_drift() {
    // Astra edit A4 (round 3): the overlap the other way round. The first history wrote
    // /a/x and then rewrote /a; a second apply sets /a/x again. The matching record
    // (/a/x) sits BEFORE the /a record, so updating it in place left the later /a claim
    // `{"x":2}` to supersede it, and the value kenari had just written (3) showed up as
    // drift. The /a claim has to be brought up to date as well.
    let text = "{\"a\":{\"x\":0}}";
    let (out1, mut applied) = jc(text, &[set("/a/x", json!(1)), set("/a", json!({"x": 2}))]);
    let (out2, second) = jc(&out1, &[set("/a/x", json!(3))]);
    assert_eq!(parse(Format::Jsonc, &out2).unwrap(), json!({"a": {"x": 3}}));
    applied.merge(second);
    assert_eq!(
        drifted(Format::Jsonc, &out2, &applied).unwrap(),
        vec![],
        "the freshly written value is reported as drift"
    );
    // The user's value is still the first `previous`, and revert goes all the way back.
    assert_eq!(revert(Format::Jsonc, &out2, &applied).unwrap(), text);
    // A real change after the merge is still seen.
    let edited = user_edit(Format::Jsonc, &out2, &[set("/a/x", json!(4))]);
    assert_eq!(drifted(Format::Jsonc, &edited, &applied).unwrap().len(), 1);
}

#[test]
fn merge_brings_every_later_enclosing_record_up_to_date_and_keeps_the_order() {
    let mut first = Applied {
        changes: vec![
            change("/a/b/x", Some(json!(0)), json!(1)),
            change("/q", None, json!(1)),
            change("/a/b", Some(json!({"x": 1})), json!({"x": 2, "y": 2})),
            change(
                "/a",
                Some(json!({"b": {"x": 1, "y": 2}})),
                json!({"b": {"x": 2, "y": 2}, "z": 0}),
            ),
            change("/ab", None, json!(7)),
        ],
    };
    first.merge(Applied {
        changes: vec![change("/a/b/x", Some(json!(2)), json!(5))],
    });
    let pointers: Vec<&str> = first.changes.iter().map(|c| c.pointer.as_str()).collect();
    assert_eq!(pointers, ["/a/b/x", "/q", "/a/b", "/a", "/ab"]);
    assert_eq!(first.changes[0].previous, Some(json!(0)));
    assert_eq!(first.changes[0].written, json!(5));
    assert_eq!(first.changes[2].written, json!({"x": 5, "y": 2}));
    assert_eq!(
        first.changes[3].written,
        json!({"b": {"x": 5, "y": 2}, "z": 0})
    );
    // Not an enclosing record (a sibling prefix), and untouched `previous` values.
    assert_eq!(first.changes[4].written, json!(7));
    assert_eq!(first.changes[2].previous, Some(json!({"x": 1})));
}

#[test]
fn merging_an_element_upsert_after_a_whole_array_record_does_not_report_drift() {
    let text = "{\"models\": [{\"id\": \"k\", \"v\": 0}]}";
    let (out1, mut applied) = jc(
        text,
        &[
            upsert("/models", "id", json!({"id": "k", "v": 1})),
            set("/models", json!([{"id": "k", "v": 2}])),
        ],
    );
    let (out2, second) = jc(
        &out1,
        &[upsert("/models", "id", json!({"id": "k", "v": 3}))],
    );
    applied.merge(second);
    assert_eq!(drifted(Format::Jsonc, &out2, &applied).unwrap(), vec![]);
    assert_eq!(revert(Format::Jsonc, &out2, &applied).unwrap(), text);
}

// ---- volatile keys (M4-1) -------------------------------------------------------------

mod volatile {
    use super::*;
    use kenari_edit::drifted_with;

    const THEIRS: &str = "{\n  \"p\": {\n    \"mine\": 1,\n    \"updatedAt\": \"u0\"\n  }\n}\n";

    fn volatile() -> Vec<String> {
        vec!["/p/updatedAt".to_string()]
    }

    #[test]
    fn a_change_to_a_leaf_key_the_edit_replaced_is_not_drift_but_its_siblings_are() {
        let (out, applied) = jc(
            THEIRS,
            &[merge("/p", json!({"updatedAt": "t0", "model": "m"}))],
        );
        let restamped = out.replace("\"t0\"", "\"t1\"");
        assert_eq!(
            drifted(Format::Jsonc, &restamped, &applied).unwrap().len(),
            1
        );
        assert!(
            drifted_with(Format::Jsonc, &restamped, &applied, &volatile())
                .unwrap()
                .is_empty()
        );
        // The key vanishing is the app's doing as much as rewriting it.
        let gone = restamped.replace("\"updatedAt\": \"t1\"", "\"other\": 1");
        assert!(drifted_with(Format::Jsonc, &gone, &applied, &volatile())
            .unwrap()
            .is_empty());
        // A real edit next to it is still reported, and only that one.
        let both = restamped.replace("\"m\"", "\"hand\"");
        let d = drifted_with(Format::Jsonc, &both, &applied, &volatile()).unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].pointer, "/p/model");
    }

    #[test]
    fn a_volatile_key_inside_a_value_the_edit_created_is_left_out_of_that_values_comparison() {
        let (out, applied) = jc(
            "{\n  \"a\": 1\n}\n",
            &[set("/p", json!({"model": "m", "updatedAt": "t0"}))],
        );
        let restamped = out.replace("\"t0\"", "\"t1\"");
        assert_eq!(
            drifted(Format::Jsonc, &restamped, &applied).unwrap().len(),
            1
        );
        assert!(
            drifted_with(Format::Jsonc, &restamped, &applied, &volatile())
                .unwrap()
                .is_empty()
        );
        let both = restamped.replace("\"m\"", "\"hand\"");
        let d = drifted_with(Format::Jsonc, &both, &applied, &volatile()).unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].pointer, "/p");
        // The comparison shown is without the volatile key: the diff is only the real edit.
        assert_eq!(d[0].written, json!({"model": "m"}));
        assert_eq!(d[0].current, Some(json!({"model": "hand"})));
    }

    #[test]
    fn a_volatile_object_covers_everything_inside_it() {
        let (out, applied) = jc(
            THEIRS,
            &[merge("/p", json!({"stamp": {"at": "t0", "by": "x"}}))],
        );
        let changed = out.replace("\"t0\"", "\"t1\"").replace("\"x\"", "\"y\"");
        let ptr = vec!["/p/stamp".to_string()];
        assert!(!drifted(Format::Jsonc, &changed, &applied)
            .unwrap()
            .is_empty());
        assert!(drifted_with(Format::Jsonc, &changed, &applied, &ptr)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn revert_puts_the_users_value_back_whatever_the_app_wrote_into_a_volatile_key() {
        let (out, applied) = jc(THEIRS, &[merge("/p", json!({"updatedAt": "t0"}))]);
        let restamped = out.replace("\"t0\"", "\"t1\"");
        assert_eq!(revert(Format::Jsonc, &restamped, &applied).unwrap(), THEIRS);
    }
}
