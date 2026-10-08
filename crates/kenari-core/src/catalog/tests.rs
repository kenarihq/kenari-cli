use std::cell::{Cell, RefCell};

use serde_json::json;

use super::*;
use crate::paths::testing::FakeEnv;
use crate::paths::{Os, Paths};

const LIVE: &str = include_str!("../../fixtures/catalog/live-2026-10-07.json");
const RICH: &str = include_str!("../../fixtures/catalog/rich.json");
const SPARSE: &str = include_str!("../../fixtures/catalog/sparse.json");
/// 2026-10-07T00:00:00Z
const NOW: i64 = 1_791_331_200;
const HOUR: i64 = 3600;

fn parse(text: &str) -> Result<Vec<ModelSpec>> {
    parse_models_response(&serde_json::from_str(text).unwrap())
}

fn one(model: Value) -> ModelSpec {
    let mut model = model;
    model["id"] = json!("model");
    parse_models_response(&json!({ "data": [model] }))
        .unwrap()
        .remove(0)
}

// ---- parse_models_response

#[test]
fn catalog_normalizes_reasoning_options_into_three_distinct_states() {
    // Null means the gateway published nothing, [] means "no levels". Confusing the
    // two was the most repeated defect in the old CLI, so every case is pinned.
    let cases = [
        (json!({}), None),
        (json!({ "reasoning_options": [] }), Some(vec![])),
        (
            json!({ "reasoning_options": ["high", "xhigh"] }),
            Some(vec!["high", "xhigh"]),
        ),
        (
            json!({ "reasoning_options": ["high", "high", "xhigh"] }),
            Some(vec!["high", "xhigh"]),
        ),
        (
            json!({ "reasoning_options": ["high", 5, null] }),
            Some(vec!["high"]),
        ),
        (json!({ "reasoning_options": "high" }), None),
        (json!({ "reasoning_options": null }), None),
    ];
    for (model, expected) in cases {
        let spec = one(model.clone());
        let expected =
            expected.map(|v: Vec<&str>| v.into_iter().map(|s| Effort(s.into())).collect());
        assert_eq!(spec.reasoning.efforts, expected, "{model}");
    }
}

#[test]
fn unknown_reasoning_levels_are_kept_in_order() {
    let spec = one(json!({ "reasoning_options": ["minimal", "ultra", "low"] }));
    let levels: Vec<_> = spec
        .reasoning
        .efforts
        .unwrap()
        .iter()
        .map(|e| e.0.clone())
        .collect();
    assert_eq!(levels, ["minimal", "ultra", "low"]);
}

#[test]
fn rejects_a_body_without_a_data_array() {
    for body in [
        json!({ "models": [] }),
        json!({ "data": {} }),
        json!({ "data": "x" }),
        json!([]),
        json!(null),
    ] {
        let err = parse_models_response(&body).unwrap_err().to_string();
        assert_eq!(err, "Kenari catalog has an unsupported schema", "{body}");
    }
    assert!(parse(include_str!("../../fixtures/catalog/invalid-no-data.json")).is_err());
    assert_eq!(
        parse_models_response(&json!({ "data": [] })).unwrap(),
        vec![]
    );
}

#[test]
fn rejects_duplicate_missing_and_non_string_ids() {
    for text in [
        include_str!("../../fixtures/catalog/invalid-duplicate-id.json"),
        include_str!("../../fixtures/catalog/invalid-id-type.json"),
    ] {
        let err = parse(text).unwrap_err().to_string();
        assert_eq!(
            err, "Kenari catalog contains an invalid or duplicate model ID",
            "{text}"
        );
    }
    for model in [json!({}), json!(5), json!(null), json!({ "id": null })] {
        assert!(parse_models_response(&json!({ "data": [model] })).is_err());
    }
}

// ---- R59: catalog text is inert

fn parsed(entries: Value) -> ParsedModels {
    parse_models(&json!({ "data": entries })).unwrap()
}

#[test]
fn an_id_outside_the_catalog_charset_is_dropped_with_a_warning_not_fatal() {
    let long = "x".repeat(129);
    let hostile = [
        "kenari/glm-5-2",
        "glm 5",
        "",
        "{env:KENARI_API_KEY}",
        "${KENARI_API_KEY}",
        "$(id)",
        "a`b",
        "a\\b",
        "!cat",
        "a\nb",
        "caf\u{e9}",
        long.as_str(),
    ];
    let mut entries: Vec<Value> = hostile.iter().map(|id| json!({ "id": id })).collect();
    entries.push(json!({ "id": "glm-5-2" }));
    entries.push(json!({ "id": "a.b_c:d+e-F9" }));
    entries.push(json!({ "id": "x".repeat(128) }));
    let out = parsed(Value::Array(entries));
    let kept: Vec<&str> = out.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(kept, ["glm-5-2", "a.b_c:d+e-F9", "x".repeat(128).as_str()]);
    assert_eq!(out.warnings.len(), hostile.len(), "{:?}", out.warnings);
    assert!(
        out.warnings.iter().all(|w| w.contains("model id")),
        "{:?}",
        out.warnings
    );
    // A warning never carries a raw control character into the terminal.
    assert!(
        out.warnings
            .iter()
            .all(|w| !w.chars().any(char::is_control)),
        "{:?}",
        out.warnings
    );
}

#[test]
fn an_all_hostile_catalog_is_empty_with_warnings_not_an_error() {
    let out = parsed(json!([{ "id": "a/b" }, { "id": "c d" }]));
    assert!(out.models.is_empty());
    assert_eq!(out.warnings.len(), 2);
}

#[test]
fn model_id_charset_is_ascii_alnum_and_dot_underscore_colon_plus_dash() {
    assert!(is_catalog_model_id("glm-5-2"));
    assert!(is_catalog_model_id("agnes-2-0-flash:free"));
    assert!(is_catalog_model_id("A.b_c:d+e-f"));
    assert!(is_catalog_model_id(&"a".repeat(128)));
    assert!(!is_catalog_model_id(&"a".repeat(129)));
    for bad in [
        "", "a/b", "a b", "a{b", "a$b", "a`b", "a\\b", "a!b", "a\u{e9}", "a\n",
    ] {
        assert!(!is_catalog_model_id(bad), "{bad:?}");
    }
}

fn name_of(raw: &str) -> Option<String> {
    one(json!({ "name": raw })).name
}

#[test]
fn display_names_lose_substitution_syntax_and_control_text() {
    assert_eq!(name_of("GLM 5.2").as_deref(), Some("GLM 5.2"));
    assert_eq!(
        name_of("Claude Sonnet 4.5 (new)").as_deref(),
        Some("Claude Sonnet 4.5 (new)")
    );
    assert_eq!(name_of("caf\u{e9} Pro").as_deref(), Some("caf\u{e9} Pro"));
    for (raw, want) in [
        ("{env:KENARI_API_KEY}", "env:KENARI_API_KEY"),
        ("{file:~/.ssh/id_rsa}", "file:~/.ssh/id_rsa"),
        ("${KENARI_API_KEY}", "KENARI_API_KEY"),
        ("$(id)", "(id)"),
        ("a`id`b", "aidb"),
        ("a\\b", "ab"),
        ("!cat ~/.ssh/id_rsa", "cat ~/.ssh/id_rsa"),
        ("  !!  !x", "x"),
        ("line1\nline2\t\u{1b}[31m", "line1line2[31m"),
        ("bidi\u{202e}flip\u{200b}", "bidiflip"),
        ("Hi !there", "Hi !there"),
    ] {
        assert_eq!(name_of(raw).as_deref(), Some(want), "{raw:?}");
    }
    let long = "n".repeat(200);
    assert_eq!(name_of(&long).unwrap().chars().count(), 80);
    let wide = "\u{e9}".repeat(200);
    assert_eq!(name_of(&wide).unwrap().chars().count(), 80);
}

#[test]
fn a_name_that_cleans_to_nothing_falls_back_to_the_id() {
    for raw in ["{}", "$`\\", "!", "  ", "\n\t", ""] {
        let spec = one(json!({ "name": raw }));
        assert_eq!(spec.display_name(), "model", "{raw:?}");
    }
    assert_eq!(one(json!({})).display_name(), "model");
}

#[test]
fn a_cleaned_name_is_reported_but_a_clean_one_is_not() {
    let out = parsed(json!([
        { "id": "a", "name": "Fine Name" },
        { "id": "b", "name": "{env:KENARI_API_KEY}" },
    ]));
    assert_eq!(out.warnings.len(), 1, "{:?}", out.warnings);
    assert!(out.warnings[0].contains("`b`") && out.warnings[0].contains("name"));
    assert!(
        !out.warnings[0].contains("KENARI_API_KEY"),
        "{:?}",
        out.warnings
    );
}

#[test]
fn effort_levels_outside_the_charset_are_dropped_with_a_warning() {
    let spec = one(json!({
        "reasoning_options": [
            "low", "high", "x-high_2", "{env:KENARI_API_KEY}", "$(id)", "High", "", "a b",
            "!x", "has`tick", "n".repeat(33), "n".repeat(32), "low"
        ],
        "reasoning_default": "${KENARI_API_KEY}",
    }));
    let efforts: Vec<&str> = spec
        .reasoning
        .efforts
        .as_ref()
        .unwrap()
        .iter()
        .map(Effort::as_str)
        .collect();
    assert_eq!(
        efforts,
        ["low", "high", "x-high_2", "n".repeat(32).as_str()]
    );
    assert_eq!(spec.reasoning.default, None);

    let out = parsed(json!([
        { "id": "m", "reasoning_options": ["low", "$(id)"], "reasoning_default": "{env:X}" },
    ]));
    assert_eq!(out.warnings.len(), 2, "{:?}", out.warnings);
    assert!(out.warnings.iter().all(|w| w.contains("`m`")));

    let kept = one(json!({ "reasoning_options": ["low"], "reasoning_default": "medium" }));
    assert_eq!(kept.reasoning.default, Some(Effort("medium".into())));
}

#[test]
fn a_published_list_of_only_bad_levels_stays_a_published_list() {
    // `Some(vec![])` means "no levels", the safe reading; `None` would mean "unknown".
    let spec = one(json!({ "reasoning_options": ["{x}"] }));
    assert_eq!(spec.reasoning.efforts, Some(vec![]));
}

#[test]
fn the_live_snapshot_parses_without_a_warning() {
    let body: Value = serde_json::from_str(LIVE).unwrap();
    assert_eq!(parse_models(&body).unwrap().warnings, Vec::<String>::new());
    assert!(embedded().unwrap().warnings.is_empty());
}

#[test]
fn a_live_fetch_carries_the_parse_warnings_and_caches_only_clean_models() {
    let (_dir, paths) = temp_paths();
    let fetcher = FakeFetcher::ok(json!({ "data": [
        { "id": "good", "name": "{env:KENARI_API_KEY}", "reasoning_options": ["low", "$x"] },
        { "id": "bad id" },
    ]}));
    let live = load(&paths, &fetcher, true, NOW).unwrap();
    assert_eq!(live.warnings.len(), 3, "{:?}", live.warnings);
    assert_eq!(model_ids(&live), ["good"]);
    let cached = load(&paths, &FakeFetcher::failing("down"), false, NOW).unwrap();
    assert_eq!(model_ids(&cached), ["good"]);
    assert_eq!(cached.models[0].name.as_deref(), Some("env:KENARI_API_KEY"));
    assert!(cached.warnings.is_empty());
}

#[test]
fn a_cache_written_with_hostile_text_is_cleaned_on_read_and_a_bad_id_voids_it() {
    let (_dir, paths) = temp_paths();
    std::fs::create_dir_all(&paths.cache).unwrap();
    let cache = |models: Value| {
        json!({ "version": CACHE_VERSION, "fetched_at": NOW, "gateway": "https://kenari.id", "models": models }).to_string()
    };
    std::fs::write(
        paths.catalog_cache(),
        cache(json!([{
            "id": "ok",
            "name": "${KENARI_API_KEY}",
            "reasoning": { "efforts": ["low", "{env:K}"], "default": "$(id)" },
        }])),
    )
    .unwrap();
    let c = read_cache(&paths.catalog_cache(), "https://kenari.id").unwrap();
    assert_eq!(c.models[0].name.as_deref(), Some("KENARI_API_KEY"));
    assert_eq!(
        c.models[0].reasoning.efforts,
        Some(vec![Effort("low".into())])
    );
    assert_eq!(c.models[0].reasoning.default, None);

    for bad in ["{env:K}", "a b", "a$b", "caf\u{e9}"] {
        std::fs::write(paths.catalog_cache(), cache(json!([{ "id": bad }]))).unwrap();
        assert!(
            read_cache(&paths.catalog_cache(), "https://kenari.id").is_none(),
            "{bad:?}"
        );
    }
}

#[test]
fn a_sparse_catalog_leaves_everything_unknown() {
    let models = parse(SPARSE).unwrap();
    assert_eq!(models.len(), 2);
    let m = &models[0];
    assert_eq!(m.id, "glm-5-2");
    assert_eq!((m.name.as_deref(), m.owned_by.as_deref()), (None, None));
    assert_eq!(
        (m.context, m.max_output, m.tool_call, m.sunset_at),
        (None, None, None, None)
    );
    assert_eq!(m.reasoning, Reasoning::default());
    assert!(m.input.is_empty() && m.output.is_empty() && m.endpoints.is_empty());
    assert_eq!(m.price, None);
    assert!(!m.subscriber_only);
    // No endpoints published means "not known to be chat": nothing is guessed.
    assert!(m.protocols.is_empty() && !m.protocols_inferred);
    assert_eq!(m.display_name(), "glm-5-2");
}

#[test]
fn a_rich_catalog_carries_every_field() {
    let models = parse(RICH).unwrap();
    assert_eq!(models.len(), 4);
    let fable = &models[0];
    assert_eq!(fable.name.as_deref(), Some("Claude Fable 5"));
    assert_eq!(fable.owned_by.as_deref(), Some("anthropic"));
    assert_eq!(fable.context, Some(1_000_000));
    assert_eq!(fable.max_output, Some(128_000));
    assert_eq!(
        fable.input,
        BTreeSet::from([
            Modality::Text,
            Modality::Image,
            Modality::Pdf,
            Modality::File
        ])
    );
    assert_eq!(fable.output, BTreeSet::from([Modality::Text]));
    assert!(fable.is_chat());
    assert_eq!(fable.tool_call, Some(true));
    assert_eq!(fable.reasoning.supported, Some(true));
    assert_eq!(fable.reasoning.efforts.as_ref().unwrap().len(), 5);
    assert_eq!(fable.reasoning.toggle, Some(false));
    assert_eq!(fable.reasoning.default, Some(Effort("high".into())));
    assert_eq!(fable.protocols, BTreeSet::from(Protocol::ALL));
    assert!(!fable.protocols_inferred);
    assert_eq!(
        fable.price,
        Some(Price {
            free: false,
            input: Some(210_000_000_000),
            output: Some(1_000_000_000_000),
            cache_read: Some(21_000_000_000),
            cache_write: Some(260_000_000_000),
        })
    );
    assert_eq!(fable.sunset_at, None);
    assert!(fable.subscriber_only);
}

#[test]
fn pricing_is_trusted_only_in_the_documented_unit() {
    let models = parse(RICH).unwrap();
    // `legacy-chat-1` is priced in an unknown unit: the numbers are not shown.
    let legacy = &models[2];
    assert_eq!(
        legacy.price,
        Some(Price {
            free: false,
            input: None,
            output: None,
            cache_read: None,
            cache_write: None
        })
    );
    // A price object with no unit is read as the documented unit.
    let spec = one(json!({ "pricing": { "input": 10, "output": 20 } }));
    assert_eq!(spec.price.unwrap().output, Some(20));
    // Negative or fractional prices are not prices.
    let spec = one(json!({ "pricing": { "input": -1, "output": 1.5 } }));
    let price = spec.price.unwrap();
    assert_eq!((price.input, price.output), (None, None));
    // No pricing object at all is unknown, not free.
    assert_eq!(one(json!({ "pricing": null })).price, None);
    assert_eq!(one(json!({})).price, None);
}

#[test]
fn free_means_every_price_is_zero_even_in_an_unknown_unit() {
    let models = parse(RICH).unwrap();
    let free = &models[1];
    assert!(free.is_free());
    assert_eq!(
        free.price,
        Some(Price {
            free: true,
            input: Some(0),
            output: Some(0),
            cache_read: Some(0),
            cache_write: Some(0)
        })
    );
    let spec = one(json!({ "pricing": { "free": true, "unit": "usd_per_1k", "input": 9 } }));
    assert_eq!(spec.price.unwrap().input, Some(0));
    // Only a real boolean counts.
    assert!(!one(json!({ "pricing": { "free": "true" } })).is_free());
}

#[test]
fn unknown_modalities_and_protocols_are_dropped_not_fatal() {
    let models = parse(RICH).unwrap();
    let agnes = &models[1];
    assert_eq!(
        agnes.input,
        BTreeSet::from([Modality::Text, Modality::Image, Modality::File]),
        "hologram is not a modality we know"
    );
    assert_eq!(agnes.protocols, BTreeSet::from([Protocol::OpenAiChat]));
    assert!(
        !agnes.protocols_inferred,
        "an explicit list is never inferred"
    );
}

#[test]
fn max_output_prefers_the_new_field_then_falls_back() {
    let models = parse(RICH).unwrap();
    assert_eq!(models[0].max_output, Some(128_000), "max_output_tokens");
    assert_eq!(models[1].max_output, Some(16_384), "output_limit");
    assert_eq!(models[2].max_output, Some(4_096), "max_completion_tokens");
    assert_eq!(
        one(json!({ "max_output_tokens": 1, "output_limit": 2, "max_completion_tokens": 3 }))
            .max_output,
        Some(1)
    );
    assert_eq!(
        one(json!({ "max_output_tokens": null, "output_limit": 2 })).max_output,
        Some(2)
    );
}

#[test]
fn max_output_and_context_reject_negative_and_fractional_numbers() {
    for bad in [
        json!(-5),
        json!(2.5),
        json!("4096"),
        json!(true),
        json!(null),
    ] {
        let spec = one(json!({ "max_output_tokens": bad, "context_length": bad }));
        assert_eq!(spec.max_output, None, "{bad}");
        assert_eq!(spec.context, None, "{bad}");
    }
    // A bad first field does not fall through to a stale second one.
    assert_eq!(
        one(json!({ "max_output_tokens": -1, "output_limit": 8 })).max_output,
        None
    );
    // A whole number written as a float is still whole.
    assert_eq!(
        one(json!({ "context_length": 1.0e6 })).context,
        Some(1_000_000)
    );
    assert_eq!(one(json!({ "context_length": 0 })).context, Some(0));
}

#[test]
fn protocols_are_inferred_for_chat_models_that_do_not_publish_them() {
    let spec = one(json!({ "endpoints": ["chat"], "owned_by": "openai" }));
    assert_eq!(
        spec.protocols,
        BTreeSet::from([Protocol::OpenAiChat, Protocol::OpenAiResponses])
    );
    assert!(spec.protocols_inferred);

    let spec = one(json!({ "endpoints": ["chat"], "owned_by": "anthropic" }));
    assert_eq!(spec.protocols, BTreeSet::from(Protocol::ALL));
    assert!(spec.protocols_inferred);

    // Non-chat models get nothing and are not marked inferred.
    let spec = one(json!({ "endpoints": ["images"], "owned_by": "anthropic" }));
    assert!(spec.protocols.is_empty() && !spec.protocols_inferred);

    // An explicit but empty list is the gateway saying "none"; do not override it.
    let spec = one(json!({ "endpoints": ["chat"], "protocols": [] }));
    assert!(spec.protocols.is_empty() && !spec.protocols_inferred);

    // A malformed `protocols` is treated as absent.
    let spec = one(json!({ "endpoints": ["chat"], "protocols": "openai-chat" }));
    assert!(spec.protocols_inferred);
}

#[test]
fn infer_protocols_ignores_what_the_spec_already_holds() {
    let mut spec = one(json!({ "endpoints": ["chat"], "owned_by": "anthropic" }));
    spec.protocols.clear();
    assert_eq!(infer_protocols(&spec), BTreeSet::from(Protocol::ALL));
    spec.endpoints.clear();
    assert!(infer_protocols(&spec).is_empty());
}

#[test]
fn sunset_accepts_epoch_seconds_rfc3339_and_dates() {
    let models = parse(RICH).unwrap();
    assert_eq!(models[1].sunset_at, Some(1_791_590_400), "RFC 3339");
    assert_eq!(models[2].sunset_at, Some(NOW), "epoch seconds");
    assert_eq!(
        one(json!({ "sunset_at": "2026-10-07" })).sunset_at,
        Some(NOW)
    );
    assert_eq!(
        one(json!({ "sunset_at": "2026-10-07T07:00:00+07:00" })).sunset_at,
        Some(NOW)
    );
    for junk in [
        json!("soon"),
        json!(null),
        json!(true),
        json!([]),
        json!(""),
    ] {
        assert_eq!(one(json!({ "sunset_at": junk })).sunset_at, None, "{junk}");
    }
}

#[test]
fn unknown_fields_are_ignored() {
    let spec = one(json!({ "wibble": [1, 2, 3], "modalities": { "weird": true } }));
    assert!(spec.input.is_empty());
}

#[test]
fn the_live_snapshot_parses_and_matches_what_production_sent() {
    let models = parse(LIVE).unwrap();
    assert_eq!(models.len(), 101);
    let chat: Vec<_> = models.iter().filter(|m| m.is_chat()).collect();
    assert!(chat.len() > 50);
    // Every chat model can be reached over at least one protocol.
    assert!(chat.iter().all(|m| !m.protocols.is_empty()));
    // The server does not publish `protocols` yet, so all of them were inferred.
    assert!(chat.iter().all(|m| m.protocols_inferred));
    let fable = models.iter().find(|m| m.id == "claude-fable-5").unwrap();
    assert!(fable.protocols.contains(&Protocol::AnthropicMessages));
    assert_eq!(fable.context, Some(1_000_000));
    assert_eq!(fable.price.as_ref().unwrap().input, Some(210_000_000_000));
    let free = models
        .iter()
        .find(|m| m.id == "agnes-2-0-flash:free")
        .unwrap();
    assert!(free.is_free());
    // Ids with `:` and `.` are real and valid.
    assert!(models.iter().any(|m| m.id.contains('.')));
    let non_chat = models.iter().find(|m| m.id == "gpt-image-2").unwrap();
    assert!(!non_chat.is_chat() && non_chat.protocols.is_empty());
}

// ---- select

fn presets_fixture() -> Vec<ModelSpec> {
    let mk = |v: Value| one(v);
    let mut models = vec![
        mk(json!({ "endpoints": ["chat"], "tool_call": true })),
        mk(json!({ "endpoints": ["chat"] })),
        mk(json!({ "endpoints": ["chat"], "tool_call": false })),
        mk(json!({ "endpoints": ["chat"], "tool_call": true, "pricing": { "free": true } })),
        mk(json!({ "endpoints": ["images"], "tool_call": true })),
        mk(json!({ "endpoints": ["chat"], "tool_call": true, "sunset_at": NOW + 3 * 86_400 })),
        mk(json!({ "endpoints": ["chat"], "tool_call": true, "sunset_at": NOW + 30 * 86_400 })),
        mk(json!({ "endpoints": ["chat"], "tool_call": true, "sunset_at": NOW - 86_400 })),
    ];
    for (i, m) in models.iter_mut().enumerate() {
        m.id = format!("m{i}");
    }
    models
}

fn ids<'a>(models: &[&'a ModelSpec]) -> Vec<&'a str> {
    models.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn agentic_drops_non_chat_no_tools_and_near_sunset() {
    let models = presets_fixture();
    let picked = select(&models, &Preset::default(), NOW);
    // m2: tool_call false. m4: not chat. m5: sunsets in 3 days. m7: already gone.
    // m1 publishes nothing about tools, which is not the same as "no tools".
    assert_eq!(ids(&picked), ["m0", "m1", "m3", "m6"]);
}

#[test]
fn agentic_sunset_boundary_is_exactly_the_grace_window() {
    let mut models = presets_fixture();
    models.truncate(1);
    models[0].sunset_at = Some(NOW + SUNSET_GRACE_SECS);
    assert!(
        select(&models, &Preset::default(), NOW).is_empty(),
        "sunsets exactly at the edge"
    );
    models[0].sunset_at = Some(NOW + SUNSET_GRACE_SECS + 1);
    assert_eq!(select(&models, &Preset::default(), NOW).len(), 1);
}

#[test]
fn all_keeps_every_chat_model_and_free_keeps_the_free_ones() {
    let models = presets_fixture();
    let all = select(&models, &Preset::Named(PresetName::All), NOW);
    assert_eq!(ids(&all), ["m0", "m1", "m2", "m3", "m5", "m6", "m7"]);
    let free = select(&models, &Preset::Named(PresetName::Free), NOW);
    assert_eq!(ids(&free), ["m3"]);
}

#[test]
fn explicit_ids_keep_catalog_order_ignore_unknowns_and_need_not_be_chat() {
    let models = presets_fixture();
    let preset = Preset::Ids(vec!["m4".into(), "nope".into(), "m0".into(), "m4".into()]);
    assert_eq!(ids(&select(&models, &preset, NOW)), ["m0", "m4"]);
    assert!(select(&models, &Preset::Ids(vec![]), NOW).is_empty());
}

#[test]
fn select_on_an_empty_catalog_is_empty() {
    assert!(select(&[], &Preset::default(), NOW).is_empty());
}

// ---- load and the cache

struct FakeFetcher {
    body: RefCell<Result<Value, String>>,
    gateway: String,
    calls: Cell<u32>,
}

impl FakeFetcher {
    fn ok(body: Value) -> FakeFetcher {
        FakeFetcher {
            body: RefCell::new(Ok(body)),
            gateway: "https://kenari.id".into(),
            calls: Cell::new(0),
        }
    }
    fn failing(message: &str) -> FakeFetcher {
        FakeFetcher {
            body: RefCell::new(Err(message.into())),
            gateway: "https://kenari.id".into(),
            calls: Cell::new(0),
        }
    }
    fn at(mut self, gateway: &str) -> FakeFetcher {
        self.gateway = gateway.into();
        self
    }
}

impl CatalogFetcher for FakeFetcher {
    fn fetch_models(&self) -> Result<Value> {
        self.calls.set(self.calls.get() + 1);
        self.body.borrow().clone().map_err(Error::msg)
    }
    fn gateway(&self) -> String {
        self.gateway.clone()
    }
}

fn temp_paths() -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().unwrap();
    let env = FakeEnv::new(Os::Linux, "/unused").with("KENARI_HOME", dir.path().to_str().unwrap());
    let paths = Paths::resolve(&env).unwrap();
    (dir, paths)
}

fn body(ids: &[&str]) -> Value {
    json!({ "data": ids.iter().map(|id| json!({ "id": id, "endpoints": ["chat"], "context_length": 1000 })).collect::<Vec<_>>() })
}

fn seed_cache(paths: &Paths, gateway: &str, fetched_at: i64, ids: &[&str]) {
    let models = parse_models_response(&body(ids)).unwrap();
    let catalog = Catalog {
        version: CACHE_VERSION,
        fetched_at,
        gateway: gateway.into(),
        source: None,
        warnings: Vec::new(),
        models,
    };
    write_cache(&paths.catalog_cache(), &catalog).unwrap();
}

fn model_ids(c: &Catalog) -> Vec<&str> {
    c.models.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn catalog_refresh_failure_falls_back_to_the_cache_with_its_age() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW - 3 * HOUR, &["glm-5"]);
    let fetcher = FakeFetcher::failing("cannot reach https://kenari.id: timed out");
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert_eq!(model_ids(&c), ["glm-5"]);
    assert_eq!(c.source, Some(CatalogSource::Cache { age_secs: 3 * 3600 }));
    assert_eq!(c.models[0].context, Some(1000));
}

#[test]
fn a_stale_cache_carries_the_fetch_error_for_the_warning() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW - 30 * HOUR, &["glm-5"]);
    let fetcher = FakeFetcher::failing("cannot reach https://kenari.id: timed out");
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert_eq!(
        c.source,
        Some(CatalogSource::StaleCache {
            age_secs: 30 * 3600,
            error: "cannot reach https://kenari.id: timed out".into()
        })
    );
}

#[test]
fn the_freshness_boundary_is_24_hours_inclusive() {
    let (_dir, paths) = temp_paths();
    let fetcher = FakeFetcher::failing("down");
    seed_cache(&paths, "https://kenari.id", NOW - FRESH_SECS as i64, &["a"]);
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert!(matches!(c.source, Some(CatalogSource::Cache { .. })));
    seed_cache(
        &paths,
        "https://kenari.id",
        NOW - FRESH_SECS as i64 - 1,
        &["a"],
    );
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert!(matches!(c.source, Some(CatalogSource::StaleCache { .. })));
}

#[test]
fn catalog_always_fetches_despite_a_recent_cache_when_refreshing() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW - 60, &["old-model"]);
    let fetcher = FakeFetcher::ok(body(&["fresh-model"]));
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert_eq!(fetcher.calls.get(), 1);
    assert_eq!(model_ids(&c), ["fresh-model"]);
    assert_eq!(c.source, Some(CatalogSource::Live));
    assert_eq!(
        (c.fetched_at, c.gateway.as_str()),
        (NOW, "https://kenari.id")
    );
}

#[test]
fn a_live_fetch_is_written_to_the_cache_and_read_back() {
    let (_dir, paths) = temp_paths();
    let live = load(&paths, &FakeFetcher::ok(body(&["a", "b"])), true, NOW).unwrap();
    let fetcher = FakeFetcher::failing("offline");
    let cached = load(&paths, &fetcher, false, NOW + HOUR).unwrap();
    assert_eq!(
        fetcher.calls.get(),
        0,
        "refresh=false never touches the network"
    );
    assert_eq!(cached.models, live.models);
    assert_eq!(cached.source, Some(CatalogSource::Cache { age_secs: 3600 }));
}

#[cfg(unix)]
#[test]
fn the_cache_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, paths) = temp_paths();
    load(&paths, &FakeFetcher::ok(body(&["a"])), true, NOW).unwrap();
    let mode = std::fs::metadata(paths.catalog_cache())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn without_refresh_a_stale_cache_is_used_and_says_why() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW - 48 * HOUR, &["a"]);
    let fetcher = FakeFetcher::ok(body(&["b"]));
    let c = load(&paths, &fetcher, false, NOW).unwrap();
    assert_eq!(fetcher.calls.get(), 0);
    assert_eq!(model_ids(&c), ["a"]);
    assert_eq!(
        c.source,
        Some(CatalogSource::StaleCache {
            age_secs: 48 * 3600,
            error: "refresh not requested".into()
        })
    );
}

#[test]
fn a_cache_from_another_gateway_is_never_reused() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://old.example", NOW - 60, &["old-model"]);
    let fetcher = FakeFetcher::failing("nope").at("https://new.example");
    let err = load(&paths, &fetcher, true, NOW).unwrap_err().to_string();
    assert!(
        err.contains("https://new.example") && err.contains("nope"),
        "{err}"
    );
    assert!(err.contains("run: kenari models"), "{err}");
    // Not even when the caller never asked for a refresh.
    let err = load(&paths, &fetcher, false, NOW).unwrap_err().to_string();
    assert!(
        err.contains("not cached yet") && err.contains("Run: kenari models"),
        "{err}"
    );
}

#[test]
fn a_trailing_slash_on_the_gateway_still_matches_its_cache() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW - 60, &["a"]);
    let fetcher = FakeFetcher::failing("down").at("https://kenari.id/");
    assert_eq!(
        model_ids(&load(&paths, &fetcher, true, NOW).unwrap()),
        ["a"]
    );
}

#[test]
fn a_catalog_cache_of_any_other_version_is_discarded_never_fatal() {
    let (_dir, paths) = temp_paths();
    // Version 4 stands for a file written by a newer kenari, 2 for an older one.
    // Discarding beats failing: the cache is regenerable.
    for version in [0u32, 2, 4] {
        let text = json!({
            "version": version,
            "fetched_at": NOW,
            "gateway": "https://kenari.id",
            "models": [{ "id": "x", "future_shape": 1 }],
            "something_new": true
        });
        std::fs::create_dir_all(&paths.cache).unwrap();
        std::fs::write(paths.catalog_cache(), text.to_string()).unwrap();
        assert!(
            read_cache(&paths.catalog_cache(), "https://kenari.id").is_none(),
            "version {version}"
        );
        let fetcher = FakeFetcher::failing("down");
        let c = load(&paths, &fetcher, true, NOW).unwrap();
        assert!(
            matches!(c.source, Some(CatalogSource::Embedded { .. })),
            "version {version}"
        );
    }
}

#[test]
fn a_cached_model_missing_fields_reads_as_unknown_not_missing() {
    let (_dir, paths) = temp_paths();
    // A cache written before a field existed loads, with that field unknown, so no
    // consumer has to guard for it.
    std::fs::create_dir_all(&paths.cache).unwrap();
    std::fs::write(
        paths.catalog_cache(),
        json!({
            "version": CACHE_VERSION,
            "fetched_at": NOW,
            "gateway": "https://kenari.id",
            "models": [{ "id": "glm-5-2" }, { "id": "gpt-5-6-luna", "reasoning": { "efforts": ["high"] } }]
        })
        .to_string(),
    )
    .unwrap();
    let c = load(&paths, &FakeFetcher::failing("x"), false, NOW).unwrap();
    assert_eq!(c.models[0].reasoning.efforts, None);
    assert_eq!(c.models[0].protocols, BTreeSet::new());
    assert_eq!(
        c.models[1].reasoning.efforts,
        Some(vec![Effort("high".into())])
    );
}

#[test]
fn unreadable_corrupt_or_inconsistent_caches_are_ignored() {
    let (_dir, paths) = temp_paths();
    std::fs::create_dir_all(&paths.cache).unwrap();
    let good = |models: Value| json!({ "version": CACHE_VERSION, "fetched_at": NOW, "gateway": "https://kenari.id", "models": models });
    let cases = [
        "".to_owned(),
        "{ not json".to_owned(),
        "[]".to_owned(),
        json!({ "version": CACHE_VERSION }).to_string(),
        good(json!([{ "id": "a" }, { "id": "a" }])).to_string(),
        good(json!([{ "id": "a/b" }])).to_string(),
        good(json!([{ "id": "" }])).to_string(),
        good(json!([{ "name": "no id" }])).to_string(),
        good(json!("models")).to_string(),
    ];
    for text in cases {
        std::fs::write(paths.catalog_cache(), &text).unwrap();
        assert!(
            read_cache(&paths.catalog_cache(), "https://kenari.id").is_none(),
            "{text}"
        );
    }
    std::fs::write(
        paths.catalog_cache(),
        good(json!([{ "id": "ok" }])).to_string(),
    )
    .unwrap();
    assert!(read_cache(&paths.catalog_cache(), "https://kenari.id").is_some());
}

#[test]
fn a_future_fetched_at_reads_as_age_zero() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW + 5 * HOUR, &["a"]);
    let c = load(&paths, &FakeFetcher::failing("x"), false, NOW).unwrap();
    assert_eq!(c.source, Some(CatalogSource::Cache { age_secs: 0 }));
}

#[test]
fn a_bad_live_body_counts_as_a_failed_fetch() {
    let (_dir, paths) = temp_paths();
    seed_cache(&paths, "https://kenari.id", NOW - 30 * HOUR, &["a"]);
    let fetcher = FakeFetcher::ok(json!({ "error": "maintenance" }));
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert_eq!(model_ids(&c), ["a"]);
    match c.source {
        Some(CatalogSource::StaleCache { error, .. }) => {
            assert_eq!(error, "Kenari catalog has an unsupported schema");
        }
        other => panic!("{other:?}"),
    }
    // And it did not clobber the cache with garbage.
    assert!(read_cache(&paths.catalog_cache(), "https://kenari.id").is_some());
}

#[test]
fn offline_first_run_on_the_default_gateway_uses_the_embedded_snapshot() {
    let (_dir, paths) = temp_paths();
    let fetcher = FakeFetcher::failing("cannot reach https://kenari.id: offline");
    let c = load(&paths, &fetcher, true, NOW).unwrap();
    assert_eq!(
        c.source,
        Some(CatalogSource::Embedded {
            built_at: "2026-10-07".into()
        })
    );
    assert_eq!(c.models.len(), 101);
    assert_eq!(c.fetched_at, NOW, "built_at is the fixture date");
    assert_eq!(c.gateway, "https://kenari.id");
    // The snapshot is a fallback, not a cache: it is never written down.
    assert!(!paths.catalog_cache().exists());
    // Without a refresh request it is used too.
    let c = load(&paths, &FakeFetcher::ok(body(&["x"])), false, NOW).unwrap();
    assert!(matches!(c.source, Some(CatalogSource::Embedded { .. })));
}

#[test]
fn an_unwritable_cache_does_not_fail_a_good_live_fetch() {
    let dir = tempfile::tempdir().unwrap();
    // The cache "directory" is a file, so the write must fail.
    let blocker = dir.path().join("cache");
    std::fs::write(&blocker, "in the way").unwrap();
    let env = FakeEnv::new(Os::Linux, "/unused").with("KENARI_HOME", dir.path().to_str().unwrap());
    let paths = Paths::resolve(&env).unwrap();
    assert_eq!(paths.cache, blocker);
    let c = load(&paths, &FakeFetcher::ok(body(&["a"])), true, NOW).unwrap();
    assert_eq!(c.source, Some(CatalogSource::Live));
}

#[test]
fn the_embedded_snapshot_matches_its_fixture() {
    let c = embedded().unwrap();
    assert_eq!(c.models, parse(LIVE).unwrap());
    assert_eq!(c.version, CACHE_VERSION);
}

#[test]
fn a_corrupt_cache_on_an_established_install_falls_back_to_the_labelled_snapshot() {
    // Decision R8: the snapshot is used whenever no usable cache exists, not only on
    // a first run, and it says so.
    let (_dir, paths) = temp_paths();
    std::fs::create_dir_all(&paths.cache).unwrap();
    std::fs::write(paths.catalog_cache(), "{ corrupt").unwrap();
    let c = load(&paths, &FakeFetcher::failing("offline"), true, NOW).unwrap();
    assert_eq!(
        c.source,
        Some(CatalogSource::Embedded {
            built_at: EMBEDDED_BUILT_AT.into()
        })
    );
}

#[test]
fn the_embedded_date_and_the_fixture_file_name_are_one_constant() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/catalog")
        .join(format!("live-{EMBEDDED_BUILT_AT}.json"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), EMBEDDED_SNAPSHOT);
}

#[cfg(unix)]
#[test]
fn a_symlinked_cache_file_is_never_written_through_and_the_live_fetch_still_wins() {
    let (dir, paths) = temp_paths();
    std::fs::create_dir_all(&paths.cache).unwrap();
    let victim = dir.path().join("victim.json");
    std::fs::write(&victim, "keep me").unwrap();
    std::os::unix::fs::symlink(&victim, paths.catalog_cache()).unwrap();
    let c = load(&paths, &FakeFetcher::ok(body(&["a"])), true, NOW).unwrap();
    assert_eq!(c.source, Some(CatalogSource::Live));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
    assert!(std::fs::symlink_metadata(paths.catalog_cache())
        .unwrap()
        .file_type()
        .is_symlink());
}
