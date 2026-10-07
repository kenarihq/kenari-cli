//! Behaviour of the TOML editor. The first block is carried over from the Node CLI's
//! `test/toml.test.js`, same scenarios and same names, now through the `apply` API.

mod common;

use common::{applied, merge, remove, roundtrip, set, upsert, user_edit};
use kenari_edit::{apply, drifted, parse, revert, Applied, EditError};
use kenari_plan::{Edit, Format};
use serde_json::{json, Value};

fn tm(text: &str, edits: &[Edit]) -> (String, Applied) {
    applied(Format::Toml, text, edits)
}

fn doc(text: &str) -> Value {
    parse(Format::Toml, text).unwrap()
}

fn rt(text: &str, edits: &[Edit]) -> String {
    roundtrip(Format::Toml, text, edits)
}

const SAMPLE: &str = r#"# my codex config
model = "gpt-5-5"  # keep me fast
approval_policy = "never"

[profiles.work]
model = "o5"

[mcp_servers.db]
command = "npx"
"#;

// ---- ported from toml.test.js ---------------------------------------------------------

#[test]
fn get_top_level_reads_only_the_top_region() {
    let v = doc(SAMPLE);
    assert_eq!(v["model"], json!("gpt-5-5"));
    assert_eq!(v["approval_policy"], json!("never"));
    // `command` lives in [mcp_servers.db], not at the top.
    assert_eq!(v.get("command"), None);
}

#[test]
fn set_top_level_replaces_in_place_preserves_everything_else() {
    let out = rt(SAMPLE, &[set("/model", json!("glm-5-2"))]);
    assert!(out.contains("model = \"glm-5-2\"  # keep me fast\n"));
    assert!(out.contains("# my codex config"));
    assert!(out.contains("[profiles.work]"));
    assert_eq!(doc(&out)["approval_policy"], json!("never"));
    assert_eq!(out, SAMPLE.replace("\"gpt-5-5\"", "\"glm-5-2\""));
}

#[test]
fn set_top_level_inserts_before_first_header_when_absent() {
    let out = rt(SAMPLE, &[set("/model_provider", json!("kenari"))]);
    let top_region = out.split('[').next().unwrap();
    assert!(top_region.contains("model_provider = \"kenari\""), "{out}");
}

#[test]
fn set_top_level_on_empty_content() {
    let out = rt("", &[set("/model", json!("glm-5-2"))]);
    assert_eq!(out, "model = \"glm-5-2\"\n");
}

#[test]
fn crlf_preserved() {
    let crlf = SAMPLE.replace('\n', "\r\n");
    let out = rt(&crlf, &[set("/model", json!("glm-5-2"))]);
    assert!(out.contains("\r\n"));
    assert!(!out.replace("\r\n", "").contains('\n'));
    // Text kenari adds uses the file's line ending too.
    let out = rt(
        &crlf,
        &[set(
            "/model_providers/kenari",
            json!({"name": "Kenari", "env_key": "K"}),
        )],
    );
    assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
}

#[test]
fn content_outside_owned_regions_always_survives() {
    let with_comment = format!("{SAMPLE}\n# tail comment\n");
    let out = rt(
        &with_comment,
        &[set("/model_providers/kenari", json!({"name": "Kenari"}))],
    );
    assert!(out.contains("# tail comment"));
}

// A mixed-EOL file: top region uses CRLF, one table uses LF, the other CRLF. The old
// patcher normalised these to the dominant ending; this one leaves every byte it does
// not edit alone, which is the stronger guarantee.
const MIXED: &str = "# my codex config\r\nmodel = \"gpt-5-5\"\r\napproval_policy = \"never\"\r\n\r\n[profiles.work]\nmodel = \"o5\"\nextra = \"keep\"\r\n\r\n[mcp_servers.db]\r\ncommand = \"npx\"\r\n";

#[test]
fn mixed_eol_set_top_level_keeps_every_table_line_and_key() {
    let (out, _) = tm(MIXED, &[set("/model", json!("glm-5-2"))]);
    assert_eq!(out, MIXED.replace("gpt-5-5", "glm-5-2"));
    let v = doc(&out);
    assert_eq!(
        v["profiles"]["work"],
        json!({"model": "o5", "extra": "keep"})
    );
    assert_eq!(v["mcp_servers"]["db"], json!({"command": "npx"}));
    assert_eq!(v["approval_policy"], json!("never"));
}

// ---- structure ------------------------------------------------------------------------

#[test]
fn nested_new_tables_get_one_header_not_a_ladder() {
    let out = rt("", &[set("/a/b/c", json!({"k": 1}))]);
    assert_eq!(out, "[a.b.c]\nk = 1\n");
    let out = rt("x = 1\n", &[set("/a/b", json!(2))]);
    assert_eq!(doc(&out), json!({"x": 1, "a": {"b": 2}}));
}

#[test]
fn values_keep_their_decor_when_replaced() {
    let text = "a   =   1   # one\nb = 'literal'\nlist = [\n  1,\n  2, # two\n]\n";
    let out = rt(text, &[set("/a", json!(5)), set("/b", json!("s"))]);
    assert_eq!(
        out,
        "a   =   5   # one\nb = \"s\"\nlist = [\n  1,\n  2, # two\n]\n"
    );
}

#[test]
fn revert_restores_values_exactly_as_the_user_spelled_them() {
    let text = "n = 1_000   # grouped\ns = 'lit\\eral'\nlist = [\n  1,   2,\n]\nh = 0xff\n";
    rt(
        text,
        &[
            set("/n", json!(2)),
            set("/s", json!("x")),
            set("/list", json!(["a"])),
            set("/h", json!(1)),
        ],
    );
}

#[test]
fn arrays_of_tables_take_new_entries_by_upsert_and_never_replace_one() {
    let text = "[[servers]]\nname = \"a\"\nport = 1\n\n[[servers]]\nname = \"b\"\n";
    let out = rt(
        text,
        &[upsert("/servers", "name", json!({"name": "c", "port": 3}))],
    );
    assert_eq!(
        doc(&out)["servers"],
        json!([{"name": "a", "port": 1}, {"name": "b"}, {"name": "c", "port": 3}])
    );
    assert_eq!(out.matches("[[servers]]").count(), 3);
    // An existing `[[servers]]` entry cannot be given back exactly, so it is not replaced.
    let e = apply(
        Format::Toml,
        text,
        &[upsert("/servers", "name", json!({"name": "b", "port": 2}))],
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("[[table]]") && e.contains("\"b\""), "{e}");
}

#[test]
fn inline_arrays_of_inline_tables_are_upserted_and_restored_exactly() {
    let text = "models = [ {id = \"a\", v = 1},   { id = \"b\" } ]  # mine\n";
    let out = rt(
        text,
        &[
            upsert("/models", "id", json!({"id": "b", "v": 2})),
            upsert("/models", "id", json!({"id": "c"})),
        ],
    );
    assert_eq!(
        doc(&out)["models"],
        json!([{"id": "a", "v": 1}, {"id": "b", "v": 2}, {"id": "c"}])
    );
    assert!(out.ends_with("# mine\n"), "{out}");
}

#[test]
fn toml_elements_are_found_by_identity_not_position() {
    let text = "models = [{id = \"a\"}]\n";
    let (out, applied) = tm(text, &[upsert("/models", "id", json!({"id": "b"}))]);
    // The user puts another entry in front of ours, and one that looks like ours after.
    let user = "models = [{id = \"z\"}, {id = \"a\"}, {id = \"b\"}]\n";
    assert!(drifted(Format::Toml, user, &applied).unwrap().is_empty());
    let back = revert(Format::Toml, user, &applied).unwrap();
    assert_eq!(doc(&back)["models"], json!([{"id": "z"}, {"id": "a"}]));
    // The user deleted ours: nothing else is touched, and drift says so.
    let gone = "models = [{id = \"a\"}]\n";
    let d = drifted(Format::Toml, gone, &applied).unwrap();
    assert_eq!(d[0].pointer, "/models[id=\"b\"]");
    assert_eq!(revert(Format::Toml, gone, &applied).unwrap(), gone);
    let _ = out;
}

#[test]
fn upsert_creates_an_array_of_tables() {
    let out = rt(
        "",
        &[upsert("/hooks", "id", json!({"id": "x", "cmd": "run"}))],
    );
    assert_eq!(out, "[[hooks]]\nid = \"x\"\ncmd = \"run\"\n");
}

#[test]
fn merge_into_existing_and_missing_tables() {
    let text = "[model_providers.mine]\nname = \"Mine\"\n";
    let out = rt(
        text,
        &[merge(
            "/model_providers",
            json!({"kenari": {"name": "Kenari", "base_url": "u"}, "mine": {"extra": 1}}),
        )],
    );
    let v = doc(&out);
    assert_eq!(
        v["model_providers"]["mine"],
        json!({"name": "Mine", "extra": 1})
    );
    assert_eq!(v["model_providers"]["kenari"]["base_url"], json!("u"));
}

#[test]
fn merge_records_only_the_leaves_it_wrote() {
    let (_, applied) = tm(
        "[t]\nkeep = 1\n",
        &[merge("/t", json!({"a": 1, "sub": {"b": 2}}))],
    );
    let pointers: Vec<_> = applied.changes.iter().map(|c| c.pointer.as_str()).collect();
    assert_eq!(pointers, ["/t/a", "/t/sub", "/t/sub/b"]);
}

#[test]
fn an_empty_object_is_a_visible_empty_table() {
    let out = rt("", &[set("/empty", json!({}))]);
    assert_eq!(doc(&out), json!({"empty": {}}));
}

#[test]
fn file_without_trailing_newline() {
    let out = rt("a = 1", &[set("/b", json!(2))]);
    assert_eq!(doc(&out), json!({"a": 1, "b": 2}));
    let out = rt("[t]\na = 1", &[set("/u/x", json!(2))]);
    assert_eq!(doc(&out), json!({"t": {"a": 1}, "u": {"x": 2}}));
}

#[test]
fn numbers_keep_their_kind() {
    let out = rt(
        "",
        &[
            set("/i", json!(3)),
            set("/f", json!(1.5)),
            set("/g", json!(2.0)),
            set("/neg", json!(-7)),
        ],
    );
    assert!(
        out.contains("i = 3\n") && out.contains("f = 1.5\n") && out.contains("g = 2.0\n"),
        "{out}"
    );
}

#[test]
fn toml_has_no_null_and_no_u64_beyond_i64() {
    let e = apply(Format::Toml, "", &[set("/a", json!(null))]).unwrap_err();
    assert!(e.to_string().contains("no null"), "{e}");
    let e = apply(Format::Toml, "", &[set("/a", json!(u64::MAX))]).unwrap_err();
    assert!(e.to_string().contains("64-bit"), "{e}");
}

#[test]
fn dates_read_as_strings_and_are_left_alone() {
    let text = "when = 2026-10-07T10:00:00Z\n";
    assert_eq!(doc(text)["when"], json!("2026-10-07T10:00:00Z"));
    let out = rt(text, &[set("/other", json!(1))]);
    assert!(out.starts_with(text));
}

#[test]
fn scalars_in_the_way_are_explained() {
    let e = apply(Format::Toml, "a = 1\n", &[set("/a/b", json!(1))]).unwrap_err();
    match e {
        EditError::Pointer { pointer, message } => {
            assert_eq!(pointer, "/a");
            assert!(message.contains("a number"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn parse_errors_carry_a_position_and_leave_the_file_alone() {
    let e = apply(Format::Toml, "a = \n", &[set("/b", json!(1))]).unwrap_err();
    match e {
        EditError::Parse { format, message } => {
            assert_eq!(format, Format::Toml);
            assert!(message.contains("line 1"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(parse(Format::Toml, "[a\nb = 1").is_err());
    assert!(parse(Format::Toml, "a = 1\na = 2").is_err());
}

#[test]
fn drift_in_toml() {
    let (out, applied) = tm(
        SAMPLE,
        &[
            set("/model", json!("glm-5-2")),
            set("/model_providers/kenari", json!({"name": "K"})),
        ],
    );
    assert!(drifted(Format::Toml, &out, &applied).unwrap().is_empty());
    let user = out
        .replace("\"glm-5-2\"", "\"mine\"")
        .replace("name = \"K\"", "name = \"Mine\"");
    let d = drifted(Format::Toml, &user, &applied).unwrap();
    let mut got: Vec<_> = d
        .iter()
        .map(|d| (d.pointer.as_str(), d.current.clone()))
        .collect();
    got.sort_by(|a, b| a.0.cmp(b.0));
    assert_eq!(
        got,
        vec![
            ("/model", Some(json!("mine"))),
            ("/model_providers/kenari", Some(json!({"name": "Mine"})))
        ]
    );
}

#[test]
fn revert_keeps_user_content_added_after_apply() {
    let (out, applied) = tm(
        SAMPLE,
        &[set("/model_providers/kenari", json!({"name": "K"}))],
    );
    let user = format!("{out}\n[mine]\nx = 1\n");
    let back = revert(Format::Toml, &user, &applied).unwrap();
    assert_eq!(
        doc(&back),
        json!({
            "model": "gpt-5-5", "approval_policy": "never",
            "profiles": {"work": {"model": "o5"}},
            "mcp_servers": {"db": {"command": "npx"}},
            "mine": {"x": 1}
        })
    );
}

#[test]
fn render_makes_readable_toml() {
    let v = json!({"model": "m", "n": 1, "providers": {"kenari": {"url": "u", "models": ["a", "b"]}}, "hooks": [{"id": 1}, {"id": 2}]});
    let text = kenari_edit::render(Format::Toml, &v).unwrap();
    assert_eq!(doc(&text), v);
    assert!(text.contains("[providers.kenari]"), "{text}");
    assert!(text.contains("[[hooks]]"), "{text}");
    assert!(kenari_edit::render(Format::Toml, &json!([1])).is_err());
    assert!(kenari_edit::render(Format::Toml, &json!({"a": null})).is_err());
}

// ---- the narrowed contract, TOML side ------------------------------------------------

#[test]
fn revert_of_a_created_key_removes_only_that_line() {
    // The comment above a key leaves with it, as toml_edit ties it to that key; a comment
    // kenari did not write is not above the key kenari adds, so nothing of the user's goes.
    let out = rt(SAMPLE, &[set("/model_provider", json!("kenari"))]);
    assert!(out.contains("model_provider = \"kenari\""));
}

#[test]
fn a_table_is_created_merged_into_and_reverted_without_touching_the_rest() {
    let body = json!({"name": "Kenari", "base_url": "https://kenari.id/v1"});
    let (out, applied) = tm(SAMPLE, &[set("/model_providers/kenari", body)]);
    assert!(out.contains("[model_providers.kenari]"));
    assert_eq!(
        doc(&out)["model_providers"]["kenari"]["base_url"],
        json!("https://kenari.id/v1")
    );
    assert_eq!(revert(Format::Toml, &out, &applied).unwrap(), SAMPLE);
    // Changing the table later is a merge into it, which touches only the named keys.
    let (out2, applied2) = tm(
        &SAMPLE.replace(
            "[mcp_servers.db]",
            "[model_providers.mine]\nx = 1\n\n[mcp_servers.db]",
        ),
        &[merge(
            "/model_providers",
            json!({"mine": {"y": 2}, "kenari": {"name": "K2"}}),
        )],
    );
    let v = doc(&out2);
    assert_eq!(v["model_providers"]["mine"], json!({"x": 1, "y": 2}));
    assert_eq!(v["model_providers"]["kenari"], json!({"name": "K2"}));
    assert!(out2.contains("[mcp_servers.db]") && out2.contains("[profiles.work]"));
    let back = revert(Format::Toml, &out2, &applied2).unwrap();
    assert!(
        !back.contains("kenari") && !back.contains("y = 2"),
        "{back}"
    );
}

#[test]
fn merge_into_a_table_at_end_of_file_and_mid_file_leaves_its_neighbours() {
    let (out, applied) = tm(SAMPLE, &[merge("/profiles/work", json!({"model": "o6"}))]);
    assert_eq!(doc(&out)["profiles"]["work"], json!({"model": "o6"}));
    assert_eq!(doc(&out)["mcp_servers"]["db"], json!({"command": "npx"}));
    assert_eq!(revert(Format::Toml, &out, &applied).unwrap(), SAMPLE);
    let (out, applied) = tm(
        SAMPLE,
        &[merge("/mcp_servers/db", json!({"command": "uvx"}))],
    );
    assert_eq!(doc(&out)["profiles"]["work"], json!({"model": "o5"}));
    assert_eq!(doc(&out)["mcp_servers"]["db"], json!({"command": "uvx"}));
    assert_eq!(revert(Format::Toml, &out, &applied).unwrap(), SAMPLE);
}

#[test]
fn merge_into_a_table_with_mixed_endings_keeps_every_other_line() {
    let (out, applied) = tm(MIXED, &[merge("/profiles/work", json!({"model": "o6"}))]);
    assert_eq!(out.matches("[profiles.work]").count(), 1);
    assert!(out.contains("extra = \"keep\""));
    assert!(out.contains("[mcp_servers.db]"));
    // Lines between the first and last untouched ones take the dominant ending (the
    // documented bend), so compare meaning after the revert.
    let back = revert(Format::Toml, &out, &applied).unwrap();
    assert_eq!(doc(&back), doc(MIXED));
    assert!(back.starts_with("# my codex config\r\nmodel = \"gpt-5-5\"\r\n"));
    assert!(back.ends_with("[mcp_servers.db]\r\ncommand = \"npx\"\r\n"));
}

#[test]
fn inline_tables_are_edited_by_key_and_arrays_are_not_stepped_into() {
    let text = "[x]\ninline = { a = 1, b = [10, 20] }\n";
    let out = rt(
        text,
        &[set("/x/inline/c", json!(3)), set("/x/inline/a", json!(5))],
    );
    assert!(
        out.contains("inline = { a = 5, b = [10, 20], c = 3 }"),
        "{out}"
    );
    let e = apply(Format::Toml, text, &[set("/x/inline/b/1", json!(99))]).unwrap_err();
    assert!(e.to_string().contains("upsert"), "{e}");
}

#[test]
fn replacing_a_value_with_an_object_keeps_it_a_value_and_restores_its_text() {
    let text = "a = 1  # one\nb = [1, 2]\nc = { x = 1 }  # inline\n";
    let (out, applied) = tm(
        text,
        &[
            set("/a", json!({"k": "v"})),
            set("/b", json!([{"id": 1}])),
            set("/c", json!({"y": 2})),
        ],
    );
    assert_eq!(
        out,
        "a = { k = \"v\" }  # one\nb = [{ id = 1 }]\nc = { y = 2 }  # inline\n"
    );
    assert_eq!(revert(Format::Toml, &out, &applied).unwrap(), text);
    assert!(drifted(Format::Toml, &out, &applied).unwrap().is_empty());
}

#[test]
fn dotted_keys_read_fine_and_sibling_tables_are_editable() {
    let text = "a.b = 1\na.c = 2\n\n[t]\nx = 1\n";
    assert_eq!(doc(text)["a"], json!({"b": 1, "c": 2}));
    let out = rt(text, &[set("/t/y", json!(2)), set("/z", json!(3))]);
    assert_eq!(doc(&out)["t"], json!({"x": 1, "y": 2}));
    // Inside the dotted table, or into a dotted table by merge, it is refused.
    for edit in [
        set("/a/b", json!(9)),
        merge("/a", json!({"d": 3})),
        set("/a", json!(0)),
    ] {
        let e = apply(Format::Toml, text, std::slice::from_ref(&edit)).unwrap_err();
        assert!(
            e.to_string().contains("dotted") || e.to_string().contains("is a TOML table"),
            "{edit:?}: {e}"
        );
    }
    // A dotted key inside a [table] and in an inline table is refused the same way.
    let e = apply(Format::Toml, "[t]\nd.e = 1\n", &[set("/t/d/f", json!(2))]).unwrap_err();
    assert!(e.to_string().contains("dotted"), "{e}");
    let e = apply(
        Format::Toml,
        "i = { d.e = 1 }\n",
        &[set("/i/d/f", json!(2))],
    )
    .unwrap_err();
    assert!(e.to_string().contains("dotted"), "{e}");
}

#[test]
fn drift_in_toml_counts_a_table_the_user_changed_and_a_key_inside_a_created_parent() {
    let (out, applied) = tm(SAMPLE, &[set("/new/deeper/key", json!("v"))]);
    // [new] and [new.deeper] are created parents: the user adding to them is not drift.
    let user = format!("{out}\n[new]\nmine = 1\n");
    assert!(drifted(Format::Toml, &user, &applied).unwrap().is_empty());
    // Changing the key is.
    let d = drifted(Format::Toml, &out.replace("\"v\"", "\"w\""), &applied).unwrap();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].pointer, "/new/deeper/key");
    // The user deleting it is drift too, played through values.
    let gone = user_edit(Format::Toml, &out, &[remove("/new/deeper/key")]);
    let d = drifted(Format::Toml, &gone, &applied).unwrap();
    assert_eq!(
        (d[0].pointer.as_str(), d[0].current.clone()),
        ("/new/deeper/key", None)
    );
}

#[test]
fn an_explicitly_set_empty_table_is_owned() {
    // Astra edit F4, TOML side.
    let (out, applied) = tm("", &[set("/a", json!({}))]);
    assert!(applied.changes.iter().all(|c| !c.created_parent));
    assert!(drifted(Format::Toml, &out, &applied).unwrap().is_empty());
    let user = user_edit(Format::Toml, &out, &[set("/a/keep", json!(1))]);
    assert_eq!(drifted(Format::Toml, &user, &applied).unwrap().len(), 1);
}

#[test]
fn array_of_tables_entries_kenari_added_go_away_on_revert() {
    let text = "x = 1\n";
    let out = rt(text, &[upsert("/hooks", "id", json!({"id": "a"}))]);
    assert!(out.contains("[[hooks]]"));
    let (out, applied) = tm(&out, &[upsert("/hooks", "id", json!({"id": "b"}))]);
    assert_eq!(out.matches("[[hooks]]").count(), 2);
    let back = revert(Format::Toml, &out, &applied).unwrap();
    assert_eq!(doc(&back)["hooks"], json!([{"id": "a"}]));
    let out = rt(
        text,
        &[
            upsert("/hooks", "id", json!({"id": "a"})),
            upsert("/hooks", "id", json!({"id": "b"})),
        ],
    );
    assert_eq!(out.matches("[[hooks]]").count(), 2);
}

#[test]
fn toml_parse_errors_say_where_and_what_never_the_line() {
    for text in [
        "key = \"kn-0123456789abcdef\" oops\n",
        "key = kn-0123456789abcdef\n",
        "[kn-0123456789abcdef\n",
        "\"kn-0123456789abcdef\" = = 1\n",
    ] {
        for e in [
            parse(Format::Toml, text).unwrap_err().to_string(),
            apply(Format::Toml, text, &[set("/x", json!(1))])
                .unwrap_err()
                .to_string(),
        ] {
            assert!(e.contains("line 1 column"), "{e}");
            assert!(!e.contains("kn-0123"), "{text:?} leaked into {e}");
        }
    }
}
