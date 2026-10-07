//! Golden files: real-world configs edited the way the harnesses will edit them.
//! `KENARI_BLESS=1 cargo test -p kenari-edit --test golden` rewrites the `.expected`
//! files; review the diff by hand before committing it.

mod common;

use std::path::PathBuf;

use common::set;
use kenari_edit::{apply, drifted, parse, revert};
use kenari_plan::{Edit, Format};
use serde_json::{json, Value};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

struct Case {
    name: &'static str,
    fixture: &'static str,
    format: Format,
    edits: Vec<Edit>,
}

fn check(case: Case) {
    let input = std::fs::read_to_string(dir().join(case.fixture)).unwrap();
    let (out, applied) = apply(case.format, &input, &case.edits).unwrap();

    let expected_path = dir().join(format!("{}.expected", case.name));
    if std::env::var_os("KENARI_BLESS").is_some() {
        std::fs::write(&expected_path, &out).unwrap();
    }
    let expected = std::fs::read_to_string(&expected_path).unwrap_or_else(|_| {
        panic!(
            "missing {}; run with KENARI_BLESS=1",
            expected_path.display()
        )
    });
    assert_eq!(
        out, expected,
        "{}: output differs from golden file",
        case.name
    );

    // The edited file still parses, and kenari's keys are in it.
    let doc = parse(case.format, &out).unwrap();
    for ch in &applied.changes {
        if ch.written != Value::Null {
            assert!(doc.pointer(&ch.pointer).is_some(), "{} missing", ch.pointer);
        }
    }

    // Applying again changes nothing.
    let (again, _) = apply(case.format, &out, &case.edits).unwrap();
    assert_eq!(again, out, "{}: not idempotent", case.name);

    assert!(drifted(case.format, &out, &applied).unwrap().is_empty());

    // Revert brings the original back byte for byte.
    assert_eq!(
        revert(case.format, &out, &applied).unwrap(),
        input,
        "{}: revert is not byte-identical",
        case.name
    );
}

#[test]
fn opencode_jsonc_adds_the_kenari_provider() {
    check(Case {
        name: "opencode.provider",
        fixture: "opencode.jsonc",
        format: Format::Jsonc,
        edits: vec![
            set(
                "/provider/kenari",
                json!({
                    "npm": "@ai-sdk/openai-compatible",
                    "name": "Kenari",
                    "options": {"baseURL": "https://kenari.id/v1", "apiKey": "{env:KENARI_API_KEY}"},
                    "models": {"glm-5-2": {"name": "GLM 5.2", "limit": {"context": 200000, "output": 32000}}}
                }),
            ),
            set("/model", json!("kenari/glm-5-2")),
        ],
    });
}

#[test]
fn opencode_jsonc_merge_keeps_user_keys_in_the_same_object() {
    check(Case {
        name: "opencode.merge",
        fixture: "opencode.jsonc",
        format: Format::Jsonc,
        edits: vec![Edit::Merge {
            pointer: "/provider".into(),
            value: json!({"anthropic": {"options": {"timeout": 600000, "baseURL": "https://kenari.id"}}}),
        }],
    });
}

#[test]
fn zed_settings_keep_trailing_commas_and_header_comments() {
    check(Case {
        name: "zed.openai_compatible",
        fixture: "zed-settings.json",
        format: Format::Jsonc,
        edits: vec![
            set(
                "/language_models/openai_compatible/kenari",
                json!({
                    "api_url": "https://kenari.id/v1",
                    "available_models": [
                        {"name": "glm-5-2", "max_tokens": 200000, "max_output_tokens": 32000}
                    ]
                }),
            ),
            set(
                "/agent/default_model",
                json!({"provider": "kenari", "model": "glm-5-2"}),
            ),
        ],
    });
}

#[test]
fn vscode_settings_keep_crlf_four_space_indent_and_escaped_keys() {
    check(Case {
        name: "vscode.chat_models",
        fixture: "vscode-settings.json",
        format: Format::Jsonc,
        edits: vec![
            set(
                "/github.copilot.chat.customOAIModels/kenari-glm",
                json!({"name": "GLM", "url": "https://kenari.id/v1", "toolCalling": true}),
            ),
            // The key is "**/.git": '/' is written ~1 in a pointer.
            set("/files.exclude/**~1.git", json!(false)),
        ],
    });
}

#[test]
fn codex_toml_adds_provider_and_replaces_the_model_in_place() {
    check(Case {
        name: "codex.provider",
        fixture: "codex-config.toml",
        format: Format::Toml,
        edits: vec![
            set("/model", json!("glm-5-2")),
            set("/model_provider", json!("kenari")),
            // A table is added by merging into its parent, never by replacing it.
            Edit::Merge {
                pointer: "/model_providers".into(),
                value: json!({"kenari": {"name": "Kenari", "base_url": "https://kenari.id/v1", "env_key": "KENARI_API_KEY", "wire_api": "responses"}}),
            },
        ],
    });
}
