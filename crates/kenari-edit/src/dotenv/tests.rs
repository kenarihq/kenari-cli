use super::*;
use serde_json::json;

type Case = (
    &'static str,
    &'static [(&'static str, Option<&'static str>)],
    &'static [(&'static str, &'static str, Option<&'static str>)],
);

/// Recorded from python-dotenv 1.2.2 (`DotEnv(None, stream=io.StringIO(text),
/// interpolate=False).parse()` for the pairs, `variables.parse_variables` over each
/// value for the `${NAME}` / `${NAME:-default}` references). Each row is the text, the
/// `(key, value)` pairs the library yields and the `(key, name, default)` references it
/// would expand. The generator is a dozen lines of Python over the library; the point of
/// the table is that nothing in it is kenari's idea of dotenv.
const PYTHON_DOTENV: &[Case] = &[
    (
        "A=\"ab\\qcd\"\n",
        &[("A", Some("ab\\qcd"))],
        &[],
    ),
    (
        "A=\"\\a\\b\\f\\v\\$\\x41\\u0041\\\\n\"\n",
        &[("A", Some("\u{7}\u{8}\u{c}\u{b}\\$\\x41\\u0041\\n"))],
        &[],
    ),
    (
        "A=\"tab\\there\\nnl\\rcr\"\n",
        &[("A", Some("tab\there\nnl\rcr"))],
        &[],
    ),
    (
        "A=\"q\\\"uote and \\'apos\"\n",
        &[("A", Some("q\"uote and 'apos"))],
        &[],
    ),
    (
        "A=\"back\\\\slash\"\n",
        &[("A", Some("back\\slash"))],
        &[],
    ),
    (
        "A=\"\\\\\"\n",
        &[("A", Some("\\"))],
        &[],
    ),
    (
        "A=\"trailing\\\\\"\nB=y\n",
        &[("A", Some("trailing\\")), ("B", Some("y"))],
        &[],
    ),
    (
        "A=\"trailing\\\\\"\nB=\"x\"\n",
        &[],
        &[],
    ),
    (
        "A=\"\\0\\1\\e\\ \\/\"\n",
        &[("A", Some("\\0\\1\\e\\ \\/"))],
        &[],
    ),
    (
        "A=\"\\${B}\"\nB=1\n",
        &[("A", Some("\\${B}")), ("B", Some("1"))],
        &[("A", "B", None)],
    ),
    (
        "A=\"multi\nline\\nvalue\"\nB=1\n",
        &[("A", Some("multi\nline\nvalue")), ("B", Some("1"))],
        &[],
    ),
    (
        "A='a\\\\b\\'c'\n",
        &[("A", Some("a\\b'c"))],
        &[],
    ),
    (
        "A='raw \\n stays \\q'\n",
        &[("A", Some("raw \\n stays \\q"))],
        &[],
    ),
    (
        "A='it''s'\n",
        &[],
        &[],
    ),
    (
        "A='unterminated\nB=1\n",
        &[("B", Some("1"))],
        &[],
    ),
    (
        "A=\"unterminated\nB=1\n",
        &[("B", Some("1"))],
        &[],
    ),
    (
        "A= # c\nB=1 # c\nC=a#b\nD=  v  # c\nE=a\tb\nF=\n",
        &[("A", Some("# c")), ("B", Some("1")), ("C", Some("a#b")), ("D", Some("v")), ("E", Some("a\tb")), ("F", Some(""))],
        &[],
    ),
    (
        "A=x\\ny\n",
        &[("A", Some("x\\ny"))],
        &[],
    ),
    (
        "A=one two  # three\nB='q' # c\nC=\"q\" # c\n",
        &[("A", Some("one two")), ("B", Some("q")), ("C", Some("q"))],
        &[],
    ),
    (
        "A='q' tail\nB=2\n",
        &[("B", Some("2"))],
        &[],
    ),
    (
        "A=\"q\" tail\nB=2\n",
        &[("B", Some("2"))],
        &[],
    ),
    (
        "export  X=1\nexport=3\nexportY=4\n'Q K'=5\nFOO:BAR=7\nBARE\n  # c\n\n\nZ = 9\n",
        &[("X", Some("1")), ("export", Some("3")), ("exportY", Some("4")), ("Q K", Some("5")), ("FOO:BAR", Some("7")), ("BARE", None), ("Z", Some("9"))],
        &[],
    ),
    (
        "export X\n",
        &[("X", None)],
        &[],
    ),
    (
        "=novalue\nA=1\n",
        &[("A", Some("1"))],
        &[],
    ),
    (
        "''=1\nA=1\n",
        &[("A", Some("1"))],
        &[],
    ),
    (
        "'k'  =  v\n",
        &[("k", Some("v"))],
        &[],
    ),
    (
        "A.B-C=1\n1A=2\n",
        &[("A.B-C", Some("1")), ("1A", Some("2"))],
        &[],
    ),
    (
        "  A=1\n\tB=2\n",
        &[("A", Some("1")), ("B", Some("2"))],
        &[],
    ),
    (
        "A=1\r\nB=2\r\nC=\"x\r\ny\"\r\n",
        &[("A", Some("1")), ("B", Some("2")), ("C", Some("x\r\ny"))],
        &[],
    ),
    (
        "A=1\rB=2\r",
        &[("A", Some("1")), ("B", Some("2"))],
        &[],
    ),
    (
        "A=1\n\n\n# c\nB=2",
        &[("A", Some("1")), ("B", Some("2"))],
        &[],
    ),
    (
        "A=1\nB=${A}\nA=2\n",
        &[("A", Some("1")), ("B", Some("${A}")), ("A", Some("2"))],
        &[("B", "A", None)],
    ),
    (
        "A=${B}\nB=1\nC='${B}'\nD=\"${B:-dflt}\"\nE=$B\nF=${B:+x}\nG=${\nH=${B:-${C}}\nI=${}\nJ=${:-d}\nK=${B:-}\n",
        &[("A", Some("${B}")), ("B", Some("1")), ("C", Some("${B}")), ("D", Some("${B:-dflt}")), ("E", Some("$B")), ("F", Some("${B:+x}")), ("G", Some("${")), ("H", Some("${B:-${C}}")), ("I", Some("${}")), ("J", Some("${:-d}")), ("K", Some("${B:-}"))],
        &[("A", "B", None), ("C", "B", None), ("D", "B", Some("dflt")), ("H", "B", Some("${C")), ("I", "", None), ("J", "", Some("d")), ("K", "B", Some(""))],
    ),
    (
        "A=${B}${C}x${D:-e}\n",
        &[("A", Some("${B}${C}x${D:-e}"))],
        &[("A", "B", None), ("A", "C", None), ("A", "D", Some("e"))],
    ),
    (
        "A=h\u{e9}llo \u{2603}\nB=\"\u{e9}\\n\"\n",
        &[("A", Some("h\u{e9}llo \u{2603}")), ("B", Some("\u{e9}\n"))],
        &[],
    ),
    (
        "A=\u{a0}x\u{a0}\n",
        &[("A", Some("x"))],
        &[],
    ),
];

fn pairs_of(text: &str) -> Vec<(String, Option<String>)> {
    statements(text)
        .into_iter()
        .filter(|s| !s.error)
        .filter_map(|s| s.key.map(|k| (k, s.value)))
        .collect()
}

fn refs_of(text: &str) -> Vec<(String, String, Option<String>)> {
    let mut out = Vec::new();
    for s in assignments(text) {
        for r in references(s.value.as_deref().unwrap_or_default()) {
            out.push((s.key.clone().unwrap_or_default(), r.name, r.default));
        }
    }
    out
}

#[test]
fn the_reader_agrees_with_python_dotenv_on_every_recorded_text() {
    for (text, pairs, refs) in PYTHON_DOTENV {
        let want: Vec<(String, Option<String>)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.map(str::to_string)))
            .collect();
        assert_eq!(pairs_of(text), want, "{text:?}");
        let want: Vec<(String, String, Option<String>)> = refs
            .iter()
            .map(|(k, n, d)| (k.to_string(), n.to_string(), d.map(str::to_string)))
            .collect();
        assert_eq!(refs_of(text), want, "refs of {text:?}");
    }
}

/// `KENARI_DOTENV_CASES=<file>` points at lines of
/// `{"text": ..., "pairs": [[key, value|null], ...], "refs": [[key, name, default|null], ...]}`
/// recorded from python-dotenv over random text. Not run by default.
#[test]
#[ignore = "needs KENARI_DOTENV_CASES, a file recorded from python-dotenv"]
fn the_reader_agrees_with_python_dotenv_on_random_text() {
    let path = std::env::var("KENARI_DOTENV_CASES").expect("KENARI_DOTENV_CASES");
    let cases = std::fs::read_to_string(path).unwrap();
    let mut n = 0;
    for line in cases.lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let text = case["text"].as_str().unwrap();
        let want: Vec<(String, Option<String>)> = case["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p[0].as_str().unwrap().to_string(),
                    p[1].as_str().map(str::to_string),
                )
            })
            .collect();
        assert_eq!(pairs_of(text), want, "{text:?}");
        let want: Vec<(String, String, Option<String>)> = case["refs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r[0].as_str().unwrap().to_string(),
                    r[1].as_str().unwrap().to_string(),
                    r[2].as_str().map(str::to_string),
                )
            })
            .collect();
        assert_eq!(refs_of(text), want, "refs of {text:?}");
        n += 1;
    }
    assert!(n > 0);
}

// ---- the failure N6 reported -------------------------------------------------------

#[test]
fn an_unknown_double_quoted_escape_keeps_its_backslash() {
    assert_eq!(
        values("WORK_KEY=\"ab\\qcd\"\n"),
        json!({"WORK_KEY": "ab\\qcd"})
    );
    assert_eq!(
        crate::parse(Format::DotEnv, "WORK_KEY=\"ab\\qcd\"\n").unwrap(),
        json!({"WORK_KEY": "ab\\qcd"})
    );
}

#[test]
fn every_escape_python_dotenv_decodes_and_no_other() {
    let all = "A=\"\\a\\b\\f\\n\\r\\t\\v\\\\ \\' \\\" \\0 \\x41 \\$ \\e\"\n";
    assert_eq!(
        values(all),
        json!({"A": "\u{7}\u{8}\u{c}\n\r\t\u{b}\\ ' \" \\0 \\x41 \\$ \\e"})
    );
    // `\\n` is a backslash and an `n`, not a backslash and a newline.
    assert_eq!(values("A=\"\\\\n\"\n"), json!({"A": "\\n"}));
    // Single quotes decode only `\\` and `\'`.
    assert_eq!(
        values("A='\\\\ \\' \\n \\\"'\n"),
        json!({"A": "\\ ' \\n \\\""})
    );
}

#[test]
fn the_closing_quote_is_found_the_way_the_python_regex_finds_it() {
    // A backslash pair before the quote: the quote closes only when nothing later can.
    assert_eq!(values("A=\"x\\\\\"\nB=y\n"), json!({"A": "x\\", "B": "y"}));
    // With another quote further down, the regex runs on to it and the statement is
    // then not a statement: python-dotenv warns and skips it, so kenari skips it too.
    let both = "A=\"x\\\\\"\nB=\"y\"\n";
    assert_eq!(values(both), json!({}));
    assert!(statements(both).iter().any(|s| s.error));
}

// ---- strict reading and writing ---------------------------------------------------

#[test]
fn dotenv_parses_the_common_shapes() {
    let v = crate::parse(
        Format::DotEnv,
        "# comment\n\nA=1\nexport B = two # trailing\nC=\"x y\\n#z\"\nD='lit $x'\nE=\nF=\"multi\nline\"\n",
    )
    .unwrap();
    assert_eq!(
        v,
        json!({"A":"1","B":"two","C":"x y\n#z","D":"lit $x","E":"","F":"multi\nline"})
    );
}

#[test]
fn dotenv_rejects_garbage_with_a_line_number() {
    let e = crate::parse(Format::DotEnv, "A=1\nnot a pair\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains("line 2"), "{e}");
    assert!(crate::parse(Format::DotEnv, "A=\"open").is_err());
    assert!(crate::parse(Format::DotEnv, "A=\"x\" junk").is_err());
    assert!(crate::parse(Format::DotEnv, "=novalue").is_err());
}

#[test]
fn dotenv_reads_what_python_dotenv_reads_even_when_it_is_odd() {
    // python-dotenv takes these; kenari must not refuse a file the harness accepts.
    let v = crate::parse(Format::DotEnv, "1A=x\nFOO:BAR=7\nBARE\n").unwrap();
    assert_eq!(v, json!({"1A":"x","FOO:BAR":"7","BARE":null}));
}

#[test]
fn dotenv_render_roundtrips_awkward_values() {
    let v = json!({"A":"plain","B":"has space","C":"q\"uote","D":"","E":"line\nbreak","F":"a#b","G":"back\\slash","H":"$HOME","I":"it's","J":"tab\there","K":"x\\"});
    let text = crate::render(Format::DotEnv, &v).unwrap();
    assert_eq!(crate::parse(Format::DotEnv, &text).unwrap(), v);
    assert!(text.contains("A=plain\n"));
    // A backslash alone needs no quoting for python-dotenv, and a quoted value that ends
    // in one is the shape its regex misreads, so a bare one stays bare.
    assert!(text.contains("G=back\\slash\n"), "{text}");
    assert!(text.contains("K=x\\\n"), "{text}");
}

#[test]
fn dotenv_render_converts_scalars_and_rejects_nesting() {
    assert_eq!(
        crate::render(Format::DotEnv, &json!({"N":1,"B":true,"Z":null})).unwrap(),
        "N=1\nB=true\nZ=\n"
    );
    assert!(crate::render(Format::DotEnv, &json!({"A":{"b":1}})).is_err());
    assert!(crate::render(Format::DotEnv, &json!(["x"])).is_err());
    assert!(crate::render(Format::DotEnv, &json!({"bad key":"x"})).is_err());
}

// ---- references (R74) -------------------------------------------------------------

fn names(value: &str) -> Vec<(String, Option<String>)> {
    references(value)
        .into_iter()
        .map(|r| (r.name, r.default))
        .collect()
}

#[test]
fn only_the_braced_forms_are_references() {
    let some = |n: &str, d: Option<&str>| (n.to_string(), d.map(str::to_string));
    assert_eq!(names("${A}"), vec![some("A", None)]);
    assert_eq!(
        names("x${A}y${B:-d}z"),
        vec![some("A", None), some("B", Some("d"))]
    );
    assert_eq!(names("${A:-}"), vec![some("A", Some(""))]);
    // Not expanded by python-dotenv: a bare name, other operators, unclosed forms.
    for text in [
        "$A", "$$A", "${A:+x}", "${A:=x}", "${A", "${", "$", "{A}", "${A:-x",
    ] {
        assert_eq!(names(text), vec![], "{text}");
    }
    // The default ends at the first `}`: a reference inside it is not expanded.
    assert_eq!(names("${A:-${B}}"), vec![some("A", Some("${B"))]);
}

#[test]
fn every_quoting_expands_references() {
    for q in [Quote::Bare, Quote::Single, Quote::Double] {
        assert!(expands(q), "{q:?}");
    }
    let text = "A=${K}\nB='${K}'\nC=\"${K}\"\nD=$K\nE=literal\n";
    let found = referencing_assignments(text);
    let keys: Vec<(&str, Quote, usize)> = found
        .iter()
        .map(|r| (r.key.as_str(), r.quote, r.line))
        .collect();
    assert_eq!(
        keys,
        vec![
            ("A", Quote::Bare, 1),
            ("B", Quote::Single, 2),
            ("C", Quote::Double, 3)
        ]
    );
    assert!(found.iter().all(|r| r.references[0].name == "K"));
}

#[test]
fn a_reference_in_an_escaped_or_decoded_value_is_read_after_decoding() {
    // `\$` is not an escape: the backslash stays and the reference still expands.
    let found = referencing_assignments("A=\"\\${K}\"\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].references[0].name, "K");
    // A commented-out line and an unreadable statement reference nothing.
    assert!(referencing_assignments("# A=${K}\nB=${K} junk\"\nC=1\n").len() <= 1);
    assert!(referencing_assignments("# A=${K}\n").is_empty());
}

#[test]
fn keys_lists_every_spelling_python_dotenv_reads() {
    assert_eq!(
        keys("a=1\nvibe_active_model=x\nVIBE_ACTIVE_MODEL=y\nexport Vibe_Active_Model=z\n# no=1\nBARE\ngarbage here\n"),
        vec!["a", "vibe_active_model", "VIBE_ACTIVE_MODEL", "Vibe_Active_Model", "BARE"]
    );
}

// ---- line-preserving edits (R78) --------------------------------------------------

const MESSY: &str = "\u{feff}# kenari test\r\n\r\n  export  A = \"keep me\"   # note\r\nWORK_KEY=\"ab\\qcd\"\r\nnot a pair\r\nSTALE=old\r\n\r\n'Q K'=5\r\nMULTI=\"one\r\ntwo\"\r\nTAIL=no newline";

#[test]
fn untouched_lines_come_back_byte_for_byte() {
    let out = edit(
        MESSY,
        &[Change::Remove {
            key: "STALE".into(),
        }],
    )
    .unwrap();
    assert_eq!(out, MESSY.replace("STALE=old\r\n", ""));
    let out = edit(
        MESSY,
        &[Change::Set {
            key: "STALE".into(),
            value: "new value".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        out,
        MESSY.replace("STALE=old\r\n", "STALE=\"new value\"\r\n")
    );
    // Nothing to change: the same bytes.
    assert_eq!(edit(MESSY, &[]).unwrap(), MESSY);
    assert_eq!(
        edit(
            MESSY,
            &[Change::Remove {
                key: "ABSENT".into()
            }]
        )
        .unwrap(),
        MESSY
    );
}

#[test]
fn a_replaced_line_keeps_its_indent_export_and_line_ending() {
    let out = edit(
        MESSY,
        &[Change::Set {
            key: "A".into(),
            value: "z".into(),
        }],
    )
    .unwrap();
    assert!(out.contains("\r\n  export  A=z\r\nWORK_KEY"), "{out:?}");
    // The last line has no newline of its own: a replaced one gets the file's.
    let out = edit(
        MESSY,
        &[Change::Set {
            key: "TAIL".into(),
            value: "t".into(),
        }],
    )
    .unwrap();
    assert!(out.ends_with("TAIL=t\r\n"), "{out:?}");
}

#[test]
fn a_new_name_is_appended_after_a_missing_final_newline() {
    let out = edit(
        MESSY,
        &[Change::Set {
            key: "NEW".into(),
            value: "1".into(),
        }],
    )
    .unwrap();
    assert_eq!(out, format!("{MESSY}\r\nNEW=1\r\n"));
    assert_eq!(
        edit(
            "",
            &[Change::Set {
                key: "NEW".into(),
                value: "1".into()
            }]
        )
        .unwrap(),
        "NEW=1\n"
    );
    assert_eq!(
        edit(
            "A=1",
            &[Change::Set {
                key: "B".into(),
                value: "2".into()
            }]
        )
        .unwrap(),
        "A=1\nB=2\n"
    );
}

#[test]
fn a_multi_line_statement_is_removed_whole_and_only_it() {
    let out = edit(
        MESSY,
        &[Change::Remove {
            key: "MULTI".into(),
        }],
    )
    .unwrap();
    assert_eq!(out, MESSY.replace("MULTI=\"one\r\ntwo\"\r\n", ""));
}

#[test]
fn every_assignment_of_a_name_is_replaced_or_removed() {
    let text = "A=1\nB=2\nA=3\n";
    assert_eq!(
        edit(text, &[Change::Remove { key: "A".into() }]).unwrap(),
        "B=2\n"
    );
    assert_eq!(
        edit(
            text,
            &[Change::Set {
                key: "A".into(),
                value: "9".into()
            }]
        )
        .unwrap(),
        "A=9\nB=2\nA=9\n"
    );
}

#[test]
fn a_key_that_is_not_a_name_is_refused_when_written() {
    assert!(edit(
        "",
        &[Change::Set {
            key: "bad key".into(),
            value: "1".into()
        }]
    )
    .is_err());
}

#[test]
fn plan_edits_on_a_dotenv_remove_and_set_by_pointer() {
    let out = apply_edits(
        MESSY,
        &[
            Edit::Remove {
                pointer: "/STALE".into(),
            },
            Edit::Remove {
                pointer: "/NOT_THERE".into(),
            },
            Edit::Set {
                pointer: "/KENARI".into(),
                value: json!("v"),
            },
        ],
    )
    .unwrap();
    assert_eq!(
        out,
        format!("{}\r\nKENARI=v\r\n", MESSY.replace("STALE=old\r\n", ""))
    );
    // A pointer that goes below a name has no dotenv spelling.
    assert!(apply_edits(
        "A=1\n",
        &[Edit::Set {
            pointer: "/A/b".into(),
            value: json!(1)
        }]
    )
    .is_err());
    // Only edits that change something change bytes.
    assert_eq!(
        apply_edits(
            MESSY,
            &[Edit::Remove {
                pointer: "/NOT_THERE".into()
            }]
        )
        .unwrap(),
        MESSY
    );
}

/// R89: a removal names a variable the way a loader that removes NUL bytes reads it
/// (Hermes), so the canonical and the NUL-spelled assignments both go, with their lines.
#[test]
fn a_removal_reaches_every_nul_spelling_of_the_name() {
    let remove = [Edit::Remove {
        pointer: "/HERMES_INFERENCE_MODEL".into(),
    }];
    let both = "A=1\nHERMES_INFERENCE_MODEL=ordinary\nHERMES_INFERENCE_\0MODEL=other\nB=2\n";
    assert_eq!(apply_edits(both, &remove).unwrap(), "A=1\nB=2\n");
    // Only the NUL spelling: there is no canonical key to find, and it still goes.
    let nul_only = "A=1\n\0HERMES_INFERENCE_MODEL=other\nB=2\n";
    assert_eq!(apply_edits(nul_only, &remove).unwrap(), "A=1\nB=2\n");
    // A name that merely contains the removed one is another variable.
    let other = "A=1\nHERMES_INFERENCE_MODEL_X=1\nHERMES_INFERENCE_\0MODEL_X=2\n";
    assert_eq!(apply_edits(other, &remove).unwrap(), other);
    // A removal followed by a set of the same name keeps the set.
    let out = apply_edits(
        both,
        &[
            remove[0].clone(),
            Edit::Set {
                pointer: "/HERMES_INFERENCE_MODEL".into(),
                value: json!("kenari"),
            },
        ],
    )
    .unwrap();
    assert!(out.contains("HERMES_INFERENCE_MODEL=kenari"), "{out}");
}

#[test]
fn the_session_changes_are_written_onto_the_real_file_line_by_line() {
    let real = "# mine\nWORK_KEY=\"ab\\qcd\"\nSTALE=old\nKEEP='x'\n";
    // What kenari wrote into the copy, and what the session did to it.
    let base = values("WORK_KEY=\"ab\\qcd\"\nKEEP='x'\n");
    let session = "WORK_KEY=\"ab\\qcd\"\nKEEP='x'\nLOGIN=\"tok en\"   # saved\n";
    let out = merge_session(real, &base, session).unwrap();
    assert_eq!(
        out,
        "# mine\nWORK_KEY=\"ab\\qcd\"\nSTALE=old\nKEEP='x'\nLOGIN=\"tok en\"   # saved\n"
    );
    // A change to a name the real file has replaces that statement with the session's own.
    let session = "WORK_KEY=\"ab\\qcd\"\nKEEP='y'\n";
    let out = merge_session(real, &base, session).unwrap();
    assert_eq!(out, "# mine\nWORK_KEY=\"ab\\qcd\"\nSTALE=old\nKEEP='y'\n");
    // A name the session removed is removed; one it never saw (STALE) stays.
    let session = "KEEP='x'\n";
    let out = merge_session(real, &base, session).unwrap();
    assert_eq!(out, "# mine\nSTALE=old\nKEEP='x'\n");
}

#[test]
fn a_session_statement_without_a_final_newline_is_appended_on_its_own_line() {
    let out = merge_session("A=1", &values(""), "B=2").unwrap();
    assert_eq!(out, "A=1\nB=2\n");
}

// ---- the check R74 needs -----------------------------------------------------------

#[test]
fn hits_find_a_surviving_assignment_that_would_pick_up_a_name_kenari_sets() {
    // N2 of the verification report: the assignment that defined KENARI_API_KEY is
    // removed, and `MISTRAL_API_KEY` would then expand the process's injected key.
    let text = "KENARI_API_KEY=old-value\nMISTRAL_API_KEY=\"${KENARI_API_KEY}\"\n";
    let found = hits(text, &["KENARI_API_KEY"], &["KENARI_API_KEY"], false);
    assert_eq!(
        found,
        vec![Hit {
            key: "MISTRAL_API_KEY".into(),
            line: 2,
            quote: Quote::Double,
            name: "KENARI_API_KEY".into()
        }]
    );
}

#[test]
fn hits_follow_python_dotenvs_rules_not_a_shells() {
    let watched = ["KENARI_API_KEY"];
    let hit = |text: &str| !hits(text, &[], &watched, false).is_empty();
    // Every quoting expands.
    assert!(hit("A=${KENARI_API_KEY}"));
    assert!(hit("A=\"${KENARI_API_KEY}\""));
    assert!(hit("A='${KENARI_API_KEY}'"));
    assert!(hit("A=pre-${KENARI_API_KEY:-fallback}-post"));
    assert!(hit("A=\"\\${KENARI_API_KEY}\""));
    // A bare $NAME is not expanded, nor is anything but ${..} and ${..:-..}.
    assert!(!hit("A=$KENARI_API_KEY"));
    assert!(!hit("A=${KENARI_API_KEY:+x}"));
    assert!(!hit("A=${KENARI_API_KEY"));
    // The default is not expanded again.
    assert!(!hit("A=${OTHER:-${KENARI_API_KEY}}"));
    // A comment and a name that merely contains it are not references.
    assert!(!hit("# A=${KENARI_API_KEY}\nB=${KENARI_API_KEY_2}"));
    assert!(!hit("A=1 # ${KENARI_API_KEY}"));
}

#[test]
fn hits_skip_assignments_that_are_removed_and_can_ignore_case() {
    let text = "VIBE_ACTIVE_MODEL=${X}\nB=${vibe_active_model}\n";
    assert!(hits(text, &["VIBE_ACTIVE_MODEL"], &["VIBE_ACTIVE_MODEL"], false).is_empty());
    assert_eq!(
        hits(text, &[], &["VIBE_ACTIVE_MODEL"], true).len(),
        1,
        "the case-folded name is found"
    );
    assert!(hits(text, &[], &["VIBE_ACTIVE_MODEL"], false).is_empty());
    // A removed assignment under another spelling is gone for a loader that folds case.
    let text = "vibe_active_model=${X}\n";
    assert!(hits(text, &["VIBE_ACTIVE_MODEL"], &["X"], true).is_empty());
    assert_eq!(hits(text, &["VIBE_ACTIVE_MODEL"], &["X"], false).len(), 1);
}

#[test]
fn hits_never_carry_a_value() {
    let text = "SECRET=\"s3cret-${KENARI_API_KEY}\"\n";
    let found = hits(text, &[], &["KENARI_API_KEY"], false);
    assert!(!format!("{found:?}").contains("s3cret"));
}

#[test]
fn case_folding_is_unicode_lowercasing_as_pydantic_settings_applies_it() {
    // The Kelvin sign lowercases to an ASCII `k`, so a loader that folds case reads
    // `\u{212a}ENARI_API_\u{212a}EY` as `kenari_api_key`.
    let text = "A=${\u{212a}ENARI_API_\u{212a}EY}\n";
    assert_eq!(hits(text, &[], &["KENARI_API_KEY"], true).len(), 1);
    assert!(hits(text, &[], &["KENARI_API_KEY"], false).is_empty());
    assert!(fold_eq("vibe_active_model", "VIBE_ACTIVE_MODEL"));
    assert!(!fold_eq("VIBE_ACTIVE_MODEL", "VIBE_ACTIVE_MODEL_2"));
}

#[test]
fn references_kept_by_detection_filter_to_the_same_hits_later() {
    let text = "OLD=1\nA=\"${KENARI_API_KEY}\"\nB='${OLD}'\nC=${KENARI_API_KEY:-x}\n";
    let facts = all_references(text);
    assert_eq!(facts.len(), 3);
    // The facts round-trip through JSON (detection stores them) and name no value.
    let json = serde_json::to_string(&facts).unwrap();
    assert!(!json.contains("\"x\""), "{json}");
    let back: Vec<Hit> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, facts);
    for (removed, watched) in [
        (&["OLD"][..], &["KENARI_API_KEY"][..]),
        (&["OLD", "A"][..], &["KENARI_API_KEY", "OLD"][..]),
        (&[][..], &["OLD"][..]),
    ] {
        assert_eq!(
            hits_among(&back, removed, watched, false),
            hits(text, removed, watched, false)
        );
    }
}

// R83: the statements python-dotenv cannot read, as the bytes they span.
#[test]
fn unparsed_lists_the_statements_the_reader_skips_byte_for_byte() {
    assert!(unparsed("A=1\nB=\"two\"\n").is_empty());
    let text = "A=1\nthis is not an assignment\nB=\"open\nC=3\n";
    let bad = unparsed(text);
    assert_eq!(bad.len(), 2, "{bad:?}");
    assert!(bad[0].starts_with("this is not an assignment"), "{bad:?}");
    assert!(bad[1].starts_with("B=\"open"), "{bad:?}");
    // The broken statement is gone from the parsed values.
    assert_eq!(values(text)["A"], "1");
    assert!(values(text).get("B").is_none());
    assert_eq!(values(text)["C"], "3");
}
