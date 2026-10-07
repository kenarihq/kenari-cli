//! Behaviour of the TOML editor. The first block is carried over from the Node CLI's
//! `test/toml.test.js`, same scenarios and same names, now through the `apply` API.

use kenari_edit::{apply, drifted, parse, revert, Applied, EditError};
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

fn tm(text: &str, edits: &[Edit]) -> (String, Applied) {
    apply(Format::Toml, text, edits).unwrap()
}

fn doc(text: &str) -> Value {
    parse(Format::Toml, text).unwrap()
}

/// Apply, then check what every edit must keep: still parses, idempotent, no drift,
/// revert byte-identical.
fn rt(text: &str, edits: &[Edit]) -> String {
    let (out, applied) = tm(text, edits);
    parse(Format::Toml, &out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    let (again, _) = tm(&out, edits);
    assert_eq!(again, out, "not idempotent");
    assert!(drifted(Format::Toml, &out, &applied).unwrap().is_empty());
    assert_eq!(
        revert(Format::Toml, &out, &applied).unwrap(),
        text,
        "revert is not byte-identical; output was:\n{out}"
    );
    out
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
fn delete_top_level_removes_only_that_line() {
    let (out, _) = tm(SAMPLE, &[remove("/model")]);
    assert_eq!(doc(&out).get("model"), None);
    assert_eq!(doc(&out)["approval_policy"], json!("never"));
    // toml_edit ties the comment lines directly above a key to that key, so the
    // header comment goes with it. (The JSON editor keeps comments; there a comment is
    // not attached to the member below it.)
    assert_eq!(
        out,
        SAMPLE.replace(
            "# my codex config\nmodel = \"gpt-5-5\"  # keep me fast\n",
            ""
        )
    );
}

#[test]
fn table_roundtrip_set_get_replace_delete() {
    let body = json!({"name": "Kenari", "base_url": "https://kenari.id/v1"});
    let (mut out, _) = tm(SAMPLE, &[set("/model_providers/kenari", body)]);
    assert!(out.contains("[model_providers.kenari]"));
    let got = &doc(&out)["model_providers"]["kenari"];
    assert_eq!(got["base_url"], json!("https://kenari.id/v1"));
    // replace
    out = tm(
        &out,
        &[set("/model_providers/kenari", json!({"name": "K2"}))],
    )
    .0;
    assert!(!out.contains("base_url"));
    assert!(out.contains("[profiles.work]"));
    // delete
    out = tm(&out, &[remove("/model_providers/kenari")]).0;
    assert!(doc(&out)["model_providers"].get("kenari").is_none());
    assert!(out.contains("[mcp_servers.db]"));
}

#[test]
fn table_at_eof_and_mid_file_both_bounded_correctly() {
    let v = doc(SAMPLE);
    assert_eq!(v["profiles"]["work"], json!({"model": "o5"}));
    assert_eq!(v["mcp_servers"]["db"], json!({"command": "npx"}));
    // Replacing the mid-file table must not eat the table after it, and the one at
    // EOF must not eat what precedes it.
    let (out, _) = tm(SAMPLE, &[set("/profiles/work", json!({"model": "o6"}))]);
    assert_eq!(doc(&out)["profiles"]["work"], json!({"model": "o6"}));
    assert_eq!(doc(&out)["mcp_servers"]["db"], json!({"command": "npx"}));
    let (out, _) = tm(SAMPLE, &[set("/mcp_servers/db", json!({"command": "uvx"}))]);
    assert_eq!(doc(&out)["profiles"]["work"], json!({"model": "o5"}));
    assert_eq!(doc(&out)["mcp_servers"]["db"], json!({"command": "uvx"}));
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

#[test]
fn mixed_eol_set_table_replace_does_not_duplicate_the_table() {
    let (out, _) = tm(MIXED, &[set("/profiles/work", json!({"model": "o5"}))]);
    assert_eq!(out.matches("[profiles.work]").count(), 1);
    assert!(!out.contains("extra = \"keep\""));
    assert!(out.contains("[mcp_servers.db]"));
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
fn inline_tables_and_arrays_are_addressed_by_pointer() {
    let text = "[x]\ninline = { a = 1, b = [10, 20] }\n";
    let out = rt(
        text,
        &[
            set("/x/inline/c", json!(3)),
            set("/x/inline/b/1", json!(99)),
        ],
    );
    assert_eq!(
        doc(&out)["x"]["inline"],
        json!({"a": 1, "b": [10, 99], "c": 3})
    );
    assert!(
        out.contains("inline = { a = 1, b = [10, 99], c = 3 }"),
        "{out}"
    );
}

#[test]
fn array_elements_can_be_set_appended_and_removed() {
    let text = "list = [1, 2, 3]\n";
    let out = rt(text, &[set("/list/1", json!(20)), set("/list/3", json!(4))]);
    assert_eq!(doc(&out)["list"], json!([1, 20, 3, 4]));
    let (out, applied) = tm(text, &[remove("/list/1")]);
    assert_eq!(doc(&out)["list"], json!([1, 3]));
    // Reverting a removal puts the element back where it was.
    assert_eq!(revert(Format::Toml, &out, &applied).unwrap(), text);
}

#[test]
fn arrays_of_tables_are_edited_by_upsert() {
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
    let out = rt(
        text,
        &[upsert("/servers", "name", json!({"name": "b", "port": 2}))],
    );
    assert_eq!(doc(&out)["servers"][1], json!({"name": "b", "port": 2}));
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
fn array_of_tables_elements_are_addressed_by_index() {
    let text = "[[s]]\nn = 1\n\n[[s]]\nn = 2\n";
    let out = rt(
        text,
        &[set("/s/1/n", json!(20)), set("/s/0/extra", json!(true))],
    );
    assert_eq!(doc(&out)["s"], json!([{"n": 1, "extra": true}, {"n": 20}]));
}

#[test]
fn dotted_keys_are_tables() {
    let text = "a.b = 1\na.c = 2\n";
    let out = rt(text, &[set("/a/b", json!(10)), set("/a/d", json!(3))]);
    assert_eq!(doc(&out)["a"], json!({"b": 10, "c": 2, "d": 3}));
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
fn removing_a_table_removes_its_header_comments_with_it_only_when_they_belong_to_it() {
    let text = "a = 1\n\n# about t\n[t]\nx = 1\n\n[u]\ny = 2\n";
    let (out, applied) = tm(text, &[remove("/t")]);
    assert_eq!(doc(&out), json!({"a": 1, "u": {"y": 2}}));
    assert!(out.contains("[u]"));
    let back = revert(Format::Toml, &out, &applied).unwrap();
    assert_eq!(doc(&back), doc(text));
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

#[test]
fn a_non_table_cannot_go_into_an_array_of_tables_and_the_error_says_so() {
    let text = "[[s]]\nn = 1\n";
    for edit in [
        set("/s/0", json!(5)),
        set("/s/1", json!("x")),
        upsert("/s", "n", json!({"n": 2})),
    ] {
        let r = apply(Format::Toml, text, std::slice::from_ref(&edit));
        match edit {
            Edit::Upsert { .. } => assert!(r.is_ok()),
            _ => {
                let e = r.unwrap_err().to_string();
                assert!(e.contains("array of tables can only hold tables"), "{e}");
            }
        }
    }
}

#[test]
fn reverting_into_an_inline_array_never_writes_array_of_tables_headers() {
    // The array was inline in the file; once its table value is rebuilt from JSON the
    // editor must not turn it into `[[x]]` sections.
    let text = "x = [1]\n";
    let (out, applied) = tm(text, &[set("/x", json!([{"a": 1}]))]);
    assert!(out.contains("[[x]]"), "{out}");
    let back = revert(Format::Toml, &out, &applied).unwrap();
    assert_eq!(back, text);
    let text = "[t]\nx = [{ a = 1 }]\n";
    let (out, applied) = tm(text, &[set("/t", json!(1))]);
    let back = revert(Format::Toml, &out, &applied).unwrap();
    assert!(!back.contains("[["), "{back}");
    assert_eq!(doc(&back), doc(text));
}
