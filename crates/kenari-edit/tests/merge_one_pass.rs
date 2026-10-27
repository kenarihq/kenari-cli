//! M4-6: a structural merge is one pass. A merge of a whole object used to re-read the
//! document for every leaf it touched (a merge of 101 models took 25 to 53 s in a debug
//! build), so its cost grew with the square of the document. These tests pin a 500-model
//! merge under a second in every state the file can be in, and that the text and the record
//! are what the leaf-by-leaf algorithm gave (`tests/fixtures/merge_one_pass.golden.json`,
//! written by the leaf-by-leaf code: `KENARI_BLESS=1 cargo test -p kenari-edit --test
//! merge_one_pass` rewrites it, and the diff must be reviewed by hand). The record
//! (`Applied`) is identical in every scenario, and so is the text in all but two, which were
//! re-blessed on purpose: the one pass lays a container out once, from the document as it
//! was, where the leaf-by-leaf walk re-detected the layout after every leaf. In "a document
//! on one line" that gave nested levels of 3 and 4 spaces (now 2 and 4, like every other
//! document), and in "the provider has some models" new members are appended on the line of
//! a compact object instead of switching to one line each after its first multi-line value.
//! Both are valid JSONC that reverts byte for byte.

mod common;

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::merge;
use kenari_edit::{apply, drifted, parse, revert, Applied};
use kenari_plan::{Edit, Format};
use serde_json::{json, Map, Value};

const MODELS: usize = 500;
/// The budget is there to catch the minutes-long merge that fe13c01 fixed, not to time a
/// fast run. A debug build on a shared hub machine (the msrv job) runs near 1 s, so debug
/// builds get 5 s; a release build keeps 1 s.
const BUDGET: Duration = if cfg!(debug_assertions) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(1)
};

/// A model block of the shape Kilo and OpenCode render: nested objects and arrays, a dozen
/// leaves each. `generation` changes a few leaves, as a catalog refresh does.
fn model(i: usize, generation: usize) -> Value {
    json!({
        "id": format!("model-{i}"),
        "name": format!("Model {i}"),
        "provider": { "npm": "@ai-sdk/openai-compatible", "api": "https://kenari.id/v1" },
        "attachment": i.is_multiple_of(2),
        "modalities": { "input": ["text", "image"], "output": ["text"] },
        "reasoning": i.is_multiple_of(3),
        "tool_call": true,
        "limit": { "context": 200_000 + i + generation, "output": 16_384 },
        "variants": { "low": { "reasoningEffort": "low" }, "high": { "reasoningEffort": "high" } },
    })
}

fn models(range: std::ops::Range<usize>, generation: usize) -> Value {
    let mut map = Map::new();
    for i in range {
        map.insert(format!("model-{i}"), model(i, generation));
    }
    Value::Object(map)
}

fn provider(range: std::ops::Range<usize>, generation: usize) -> Value {
    json!({
        "name": "Kenari",
        "npm": "@ai-sdk/openai-compatible",
        "options": { "baseURL": "https://kenari.id/v1" },
        "whitelist": range.clone().map(|i| format!("model-{i}")).collect::<Vec<_>>(),
        "models": models(range, generation),
    })
}

fn kenari_merge(range: std::ops::Range<usize>, generation: usize) -> Vec<Edit> {
    vec![merge("/provider/kenari", provider(range, generation))]
}

const USERS: &str = "// my kilo config\n{\n  \"$schema\": \"https://app.kilo.ai/config.json\",\n  \"provider\": {\n    // my own\n    \"mine\": { \"name\": \"Mine\", \"models\": { \"m1\": { \"name\": \"M1\" } } },\n  },\n  \"theme\": \"dark\",\n}\n";

/// Run `f` on another thread and fail, rather than wait, when it has not finished in 20 s:
/// the work that took minutes must not hold the suite. `f` returns what it measured.
fn bounded<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(done) => done,
        Err(_) => panic!("{what} did not finish within 20 s (the budget is {BUDGET:?})"),
    }
}

fn within_budget(what: &str, took: Duration) {
    assert!(
        took < BUDGET,
        "{what} took {took:?}, the budget is {BUDGET:?}"
    );
}

fn timed_apply(text: String, edits: Vec<Edit>) -> (String, Applied, Duration) {
    let start = Instant::now();
    let (out, applied) = apply(Format::Jsonc, &text, &edits).unwrap();
    (out, applied, start.elapsed())
}

#[test]
fn a_merge_of_500_models_into_a_file_that_has_none_is_under_a_second() {
    let what = "merging 500 models into a fresh provider";
    let (out, applied, took) = bounded(what, || {
        timed_apply(USERS.to_string(), kenari_merge(0..MODELS, 0))
    });
    within_budget(what, took);
    let doc = parse(Format::Jsonc, &out).unwrap();
    assert_eq!(
        doc["provider"]["kenari"]["models"]
            .as_object()
            .unwrap()
            .len(),
        MODELS
    );
    assert_eq!(
        doc["provider"]["kenari"]["models"]["model-499"],
        model(499, 0)
    );
    assert_eq!(doc["theme"], "dark");
    assert!(
        out.starts_with("// my kilo config\n{"),
        "their comment is kept"
    );
    assert!(out.contains("// my own"));
    assert!(drifted(Format::Jsonc, &out, &applied).unwrap().is_empty());
    // Checking it and undoing it, which is what `sync` and `remove` do, are as fast.
    let (checked, back, took_check, took_revert) =
        bounded("checking and reverting it", move || {
            let start = Instant::now();
            let d = drifted(Format::Jsonc, &out, &applied).unwrap();
            let took_check = start.elapsed();
            let start = Instant::now();
            let back = revert(Format::Jsonc, &out, &applied).unwrap();
            (d.len(), back, took_check, start.elapsed())
        });
    assert_eq!(checked, 0);
    assert_eq!(back, USERS, "byte for byte");
    within_budget("checking 500 models for drift", took_check);
    within_budget("reverting 500 models", took_revert);
}

#[test]
fn reverting_keeps_what_the_person_put_inside_a_container_kenari_made() {
    let small = kenari_merge(0..5, 0);
    let (out, applied) = apply(Format::Jsonc, USERS, &small).unwrap();
    // They add a key to one model (a container kenari made), a sibling to the provider, and
    // change nothing else.
    let edited = out
        .replace("\"id\": \"model-2\"", "\"id\": \"model-2\", \"mine\": true")
        .replacen("\"kenari\"", "\"zzz\": 1, \"kenari\"", 1);
    let after = parse(
        Format::Jsonc,
        &revert(Format::Jsonc, &edited, &applied).unwrap(),
    )
    .unwrap();
    // Their sibling and their key are there; the key sits in the model kenari made and
    // everything kenari wrote around it is gone.
    assert_eq!(after["provider"]["zzz"], 1);
    assert_eq!(
        after["provider"]["kenari"]["models"]["model-2"],
        json!({"mine": true})
    );
    assert_eq!(
        after["provider"]["kenari"]["models"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    assert!(after["provider"]["kenari"].get("name").is_none());
    assert_eq!(after["provider"]["mine"]["name"], "Mine");
    assert_eq!(after["theme"], "dark");
}

#[test]
fn applying_the_same_merge_again_changes_nothing_and_is_under_a_second() {
    let what = "merging 500 models that are all there";
    let (first, again, took) = bounded(what, || {
        let (first, _, _) = timed_apply(USERS.to_string(), kenari_merge(0..MODELS, 0));
        let (again, _, took) = timed_apply(first.clone(), kenari_merge(0..MODELS, 0));
        (first, again, took)
    });
    within_budget(what, took);
    assert_eq!(again, first);
}

#[test]
fn a_merge_that_adds_250_models_and_changes_a_leaf_of_the_other_250_is_under_a_second() {
    let what = "merging 500 models over 250 that are there and changed";
    let (before, after, took) = bounded(what, || {
        let (before, _, _) = timed_apply(USERS.to_string(), kenari_merge(0..250, 0));
        let (after, _, took) = timed_apply(before.clone(), kenari_merge(0..MODELS, 1));
        (before, after, took)
    });
    within_budget(what, took);
    let doc = parse(Format::Jsonc, &after).unwrap();
    let list = &doc["provider"]["kenari"]["models"];
    assert_eq!(list.as_object().unwrap().len(), MODELS);
    assert_eq!(
        list["model-0"],
        model(0, 1),
        "a changed leaf is the new value"
    );
    assert_eq!(list["model-499"], model(499, 1));
    assert_ne!(before, after);
}

// ---- the result is what the leaf-by-leaf algorithm gave ----

fn golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/merge_one_pass.golden.json")
}

/// Small documents in the layouts people have, each merged with a provider block that is
/// partly there: created, filled, replaced, and a scalar in the way.
fn scenarios() -> Vec<(&'static str, String, Vec<Edit>)> {
    let block = |n: usize, generation: usize| provider(0..n, generation);
    let crlf = |s: &str| s.replace('\n', "\r\n");
    let two = "{\n  \"provider\": {\n    \"mine\": { \"name\": \"Mine\" }\n  },\n  \"theme\": \"dark\"\n}\n";
    vec![
        ("empty file", String::new(), vec![merge("/provider/kenari", block(3, 0))]),
        ("empty object", "{}".into(), vec![merge("/provider/kenari", block(3, 0))]),
        ("empty object over two lines", "{\n}\n".into(), vec![merge("/provider/kenari", block(2, 0))]),
        ("two space indent", two.into(), vec![merge("/provider/kenari", block(3, 0))]),
        ("four space indent", two.replace("  ", "    "), vec![merge("/provider/kenari", block(3, 0))]),
        ("tabs", two.replace("  ", "\t"), vec![merge("/provider/kenari", block(3, 0))]),
        ("crlf", crlf(two), vec![merge("/provider/kenari", block(3, 0))]),
        ("trailing commas and comments", USERS.into(), vec![merge("/provider/kenari", block(3, 0))]),
        ("a document on one line", "{\"provider\": {\"mine\": {\"name\": \"Mine\"}}, \"theme\": \"dark\"}".into(), vec![merge("/provider/kenari", block(2, 0))]),
        ("the provider is there and empty", "{\n  \"provider\": {\n    \"kenari\": {}\n  }\n}\n".into(), vec![merge("/provider/kenari", block(2, 0))]),
        ("the provider is there and empty over two lines", "{\n  \"provider\": {\n    \"kenari\": {\n    }\n  }\n}\n".into(), vec![merge("/provider/kenari", block(2, 0))]),
        ("the provider is there with a comment only", "{\n  \"provider\": {\n    \"kenari\": {\n      // mine\n    }\n  }\n}\n".into(), vec![merge("/provider/kenari", block(2, 0))]),
        (
            "the provider has some models and the user's own keys",
            "{\n  \"provider\": {\n    \"kenari\": {\n      \"timeout\": 60000,\n      \"models\": {\n        \"model-1\": { \"name\": \"Mine\", \"extra\": true },\n        \"theirs\": { \"id\": \"theirs\" }\n      }\n    }\n  }\n}\n".into(),
            vec![merge("/provider/kenari", block(4, 1))],
        ),
        (
            "a scalar is in the way of an object, and an object of a scalar",
            "{\n  \"provider\": {\n    \"kenari\": {\n      \"options\": 5,\n      \"name\": { \"x\": 1 }\n    }\n  }\n}\n".into(),
            vec![merge("/provider/kenari", block(2, 0))],
        ),
        (
            "the target path is made, deeper than the file has",
            "{\n  \"a\": 1\n}\n".into(),
            vec![merge("/x/y/z", json!({"k": {"deep": {"er": [1, 2]}}, "s": "t", "e": {}}))],
        ),
        (
            "several edits in a row",
            two.into(),
            vec![
                merge("/provider/kenari", block(2, 0)),
                merge("/provider/kenari/options", json!({"timeout": 5, "headers": {"a": "b"}})),
                merge("/theme2", json!({"light": {"x": 1}})),
            ],
        ),
        (
            "an empty object and an array value",
            "{\n  \"p\": {\n    \"a\": 1\n  }\n}\n".into(),
            vec![merge("/p", json!({"empty": {}, "list": [{"a": 1}, 2], "n": null, "o": {"p": {}}}))],
        ),
    ]
}

#[test]
fn the_text_and_the_record_are_what_the_leaf_by_leaf_algorithm_gave() {
    let mut got = Map::new();
    for (name, text, edits) in scenarios() {
        let (out, applied) = apply(Format::Jsonc, &text, &edits).unwrap();
        let back = revert(Format::Jsonc, &out, &applied).unwrap();
        assert_eq!(back, text, "{name}: revert is byte-identical");
        assert!(
            drifted(Format::Jsonc, &out, &applied).unwrap().is_empty(),
            "{name}: no drift"
        );
        let (again, _) = apply(Format::Jsonc, &out, &edits).unwrap();
        assert_eq!(again, out, "{name}: idempotent");
        got.insert(
            name.to_string(),
            json!({ "text": out, "applied": serde_json::to_value(&applied).unwrap() }),
        );
    }
    let got = Value::Object(got);
    if std::env::var_os("KENARI_BLESS").is_some() {
        std::fs::write(
            golden_path(),
            serde_json::to_string_pretty(&got).unwrap() + "\n",
        )
        .unwrap();
    }
    let want: Value =
        serde_json::from_str(&std::fs::read_to_string(golden_path()).unwrap_or_else(|_| {
            panic!(
                "missing {}; run with KENARI_BLESS=1",
                golden_path().display()
            )
        }))
        .unwrap();
    let different: Vec<&String> = got
        .as_object()
        .unwrap()
        .iter()
        .filter(|(name, value)| *value != &want[name.as_str()])
        .map(|(name, _)| name)
        .collect();
    if !different.is_empty() {
        for name in &different {
            eprintln!(
                "== {name}\n--- leaf by leaf\n{}\n--- one pass\n{}",
                want[name.as_str()]["text"].as_str().unwrap_or(""),
                got[name.as_str()]["text"].as_str().unwrap_or("")
            );
        }
        panic!("different from the leaf-by-leaf algorithm: {different:?}");
    }
    assert_eq!(
        got.as_object().unwrap().len(),
        want.as_object().unwrap().len()
    );
}
