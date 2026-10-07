use super::*;
use crate::testkit::{catalog, model, World};

fn spec(owner: &str, protocols: &[Protocol]) -> ModelSpec {
    let mut m = model("m", None);
    m.owned_by = Some(owner.to_string());
    m.protocols = protocols.iter().copied().collect();
    m
}

const ALL: [Protocol; 3] = Protocol::ALL;

fn find<'a>(models: &'a [ModelSpec], id: &str) -> &'a ModelSpec {
    models.iter().find(|m| m.id == id).unwrap()
}

// ---- protocol: the truth table of the module doc ---------------------------------

#[test]
fn chat_is_preferred_and_anthropic_models_prefer_messages() {
    let all3 = &Protocol::ALL;
    assert_eq!(
        pick_protocol(&spec("openai", all3), &CHAT_FIRST),
        Some(Protocol::OpenAiChat)
    );
    assert_eq!(
        pick_protocol(&spec("anthropic", all3), &CHAT_FIRST),
        Some(Protocol::AnthropicMessages)
    );
    assert_eq!(
        pick_protocol(&spec("Anthropic", all3), &CHAT_FIRST),
        Some(Protocol::AnthropicMessages),
        "the owner is compared without case"
    );
}

#[test]
fn only_published_protocols_are_chosen() {
    // A Responses-only model is not sent Chat requests it would refuse.
    assert_eq!(
        pick_protocol(&spec("openai", &[Protocol::OpenAiResponses]), &CHAT_FIRST),
        Some(Protocol::OpenAiResponses)
    );
    // An Anthropic model the gateway does not offer over Messages stays on Chat.
    assert_eq!(
        pick_protocol(&spec("anthropic", &[Protocol::OpenAiChat]), &CHAT_FIRST),
        Some(Protocol::OpenAiChat)
    );
    // A non-Anthropic model that only has Messages still gets it.
    assert_eq!(
        pick_protocol(&spec("x", &[Protocol::AnthropicMessages]), &CHAT_FIRST),
        Some(Protocol::AnthropicMessages)
    );
}

#[test]
fn the_harness_limits_what_is_chosen_and_orders_what_is_left() {
    let only_chat = [Protocol::OpenAiChat];
    assert_eq!(
        pick_protocol(&spec("anthropic", &Protocol::ALL), &only_chat),
        Some(Protocol::OpenAiChat),
        "Messages is only taken where the harness speaks it"
    );
    assert_eq!(
        pick_protocol(&spec("x", &[Protocol::AnthropicMessages]), &only_chat),
        None
    );
    // The harness's own preference orders the rest (Droid prefers Responses for OpenAI).
    let responses_first = [
        Protocol::OpenAiResponses,
        Protocol::OpenAiChat,
        Protocol::AnthropicMessages,
    ];
    assert_eq!(
        pick_protocol(&spec("openai", &ALL), &responses_first),
        Some(Protocol::OpenAiResponses)
    );
    // The Anthropic rule beats the order.
    assert_eq!(
        pick_protocol(&spec("anthropic", &ALL), &responses_first),
        Some(Protocol::AnthropicMessages)
    );
}

#[test]
fn a_model_the_gateway_lists_no_protocol_for_is_never_chat() {
    // `protocols: []` is the gateway saying "none", not a gap to fill with Chat.
    assert_eq!(pick_protocol(&spec("anthropic", &[]), &ALL), None);
    assert_eq!(
        pick_protocol(&spec("x", &[]), &[Protocol::OpenAiChat]),
        None
    );
    assert!(protocols_of(&spec("x", &[])).is_empty());
}

#[test]
fn a_model_without_a_chat_endpoint_is_never_chat() {
    let rich = catalog("rich");
    let image = find(&rich, "gpt-image-2");
    assert!(protocols_of(image).is_empty());
    assert_eq!(pick_protocol(image, &ALL), None);
    // Even when its protocol list says Chat: an image model is not a conversation.
    let mut forced = image.clone();
    forced.protocols = [Protocol::OpenAiChat].into_iter().collect();
    assert_eq!(pick_protocol(&forced, &ALL), None);
}

#[test]
fn a_chat_model_without_a_published_list_was_inferred_by_the_catalog_and_is_chat() {
    let rich = catalog("rich");
    let legacy = find(&rich, "legacy-chat-1");
    assert!(legacy.protocols_inferred);
    assert_eq!(
        pick_protocol(legacy, &CHAT_FIRST),
        Some(Protocol::OpenAiChat)
    );
}

// ---- selection --------------------------------------------------------------------

fn chat_only() -> impl Fn(&ModelSpec) -> Vec<Protocol> {
    |_| vec![Protocol::OpenAiChat]
}

#[test]
fn a_run_offers_the_presets_usable_models_in_catalog_order() {
    let w = World::new(catalog("rich"));
    let shared = w.shared();
    let order = |_: &ModelSpec| CHAT_FIRST.to_vec();
    let picked = select(&shared, "Pi", &CHAT_FIRST, &order, &[]).unwrap();
    let ids: Vec<&str> = picked.picked.iter().map(|(m, _)| m.id.as_str()).collect();
    // The agentic preset leaves out `legacy-chat-1` (it cannot call tools) and the image
    // model (it is not a chat model).
    assert_eq!(ids, ["claude-fable-5", "agnes-2-0-flash:free"]);
    assert_eq!(
        picked.protocol_of("claude-fable-5"),
        Some(Protocol::AnthropicMessages)
    );
    assert!(picked.left_out.is_empty());
    // Asked for by name, a chat model that published no protocols got them from the
    // catalog and is Chat.
    let named = select(
        &shared,
        "Pi",
        &CHAT_FIRST,
        &order,
        &[("model", Some("legacy-chat-1"))],
    )
    .unwrap();
    assert_eq!(
        named.protocol_of("legacy-chat-1"),
        Some(Protocol::OpenAiChat)
    );
}

#[test]
fn chat_models_with_no_protocol_the_harness_speaks_are_left_out_and_counted() {
    let mut w = World::new(catalog("rich"));
    let mut resp = model("resp-only-1", None);
    resp.protocols = [Protocol::OpenAiResponses].into_iter().collect();
    w.catalog.push(resp);
    let shared = w.shared();
    let order = chat_only();
    let picked = select(&shared, "Aider", &[Protocol::OpenAiChat], &order, &[]).unwrap();
    assert_eq!(picked.left_out.len(), 1);
    assert_eq!(picked.left_out[0].id, "resp-only-1");
    let note = left_out_notice("Aider", &picked.left_out, &[Protocol::OpenAiChat]).unwrap();
    assert!(
        note.text.contains("1 Kenari model left out: resp-only-1"),
        "{}",
        note.text
    );
    assert!(left_out_notice("Aider", &[], &[]).is_none());
}

#[test]
fn a_named_model_outside_the_preset_is_added_where_it_belongs_in_the_catalog() {
    let mut w = World::new(catalog("rich"));
    w.choices.preset = kenari_core::Preset::Ids(vec!["claude-fable-5".into()]);
    let shared = w.shared();
    let order = |_: &ModelSpec| CHAT_FIRST.to_vec();
    let picked = select(
        &shared,
        "Pi",
        &CHAT_FIRST,
        &order,
        &[("model", Some("legacy-chat-1")), ("small model", None)],
    )
    .unwrap();
    assert_eq!(
        picked
            .models()
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["claude-fable-5", "legacy-chat-1"]
    );
}

#[test]
fn a_named_model_must_be_in_the_catalog_and_usable_and_the_error_says_which() {
    let w = World::new(catalog("rich"));
    let shared = w.shared();
    let order = chat_only();
    let speaks = [Protocol::OpenAiChat];
    let err = |id: &str| {
        select(&shared, "Aider", &speaks, &order, &[("model", Some(id))])
            .err()
            .expect("refused")
            .to_string()
    };
    assert_eq!(
        err("nope"),
        "model `nope` is not in Kenari's catalog. Run: kenari models"
    );
    let image = err("gpt-image-2");
    assert!(
        image.contains("model `gpt-image-2` cannot be used with Aider: it is not a chat model"),
        "{image}"
    );
    let mut w = World::new(catalog("rich"));
    let mut resp = model("resp-only-1", None);
    resp.protocols = [Protocol::OpenAiResponses].into_iter().collect();
    w.catalog.push(resp);
    let shared = w.shared();
    let text = select(
        &shared,
        "Aider",
        &speaks,
        &order,
        &[("small model", Some("resp-only-1"))],
    )
    .err()
    .unwrap()
    .to_string();
    assert!(
        text.contains("small model `resp-only-1` cannot be used with Aider: it is served over openai-responses, and Aider speaks openai-chat"),
        "{text}"
    );
    let mut mute = model("mute-1", None);
    mute.protocols.clear();
    let mut w = World::new(vec![mute]);
    w.choices.model = Some("mute-1".into());
    let shared = w.shared();
    let text = select(
        &shared,
        "Aider",
        &speaks,
        &order,
        &[("model", Some("mute-1"))],
    )
    .err()
    .unwrap()
    .to_string();
    assert!(
        text.contains("the gateway lists no protocol for it"),
        "{text}"
    );
}

#[test]
fn a_run_with_nothing_to_offer_is_refused_on_request() {
    let w = World::new(catalog("empty"));
    let shared = w.shared();
    let order = chat_only();
    let picked = select(&shared, "Droid", &[Protocol::OpenAiChat], &order, &[]).unwrap();
    assert!(picked.picked.is_empty());
    let err = picked.require_any("Droid").err().unwrap().to_string();
    assert!(
        err.contains("no Kenari model is available for Droid"),
        "{err}"
    );
}

#[test]
fn a_model_whose_id_is_outside_the_catalog_charset_is_never_offered() {
    let mut w = World::new(vec![
        model("fine-1", None),
        model("{env:KENARI_API_KEY}", None),
    ]);
    w.choices.preset =
        kenari_core::Preset::Ids(vec!["fine-1".into(), "{env:KENARI_API_KEY}".into()]);
    let shared = w.shared();
    let order = chat_only();
    let picked = select(&shared, "Pi", &[Protocol::OpenAiChat], &order, &[]).unwrap();
    assert_eq!(picked.picked.len(), 1);
    let err = select(
        &shared,
        "Pi",
        &[Protocol::OpenAiChat],
        &order,
        &[("model", Some("{env:KENARI_API_KEY}"))],
    )
    .err()
    .unwrap()
    .to_string();
    assert!(err.contains("cannot be used with Pi"), "{err}");
}

// ---- readings ---------------------------------------------------------------------

#[test]
fn image_and_pdf_support_are_unknown_when_no_modality_was_published() {
    let sparse = catalog("sparse");
    assert_eq!(vision(&sparse[0]), None);
    assert_eq!(native_pdf(&sparse[0]), None);
    assert!(!takes_images(&sparse[0]));
    let rich = catalog("rich");
    assert_eq!(vision(find(&rich, "legacy-chat-1")), Some(false));
    let agnes = find(&rich, "agnes-2-0-flash:free");
    assert_eq!(vision(agnes), Some(true));
    assert!(takes_images(agnes));
    // File alone (Kenari converts documents) is not the model reading PDFs.
    assert_eq!(native_pdf(agnes), Some(false));
    assert_eq!(native_pdf(find(&rich, "claude-fable-5")), Some(true));
}

#[test]
fn reasoning_readings_keep_unknown_apart_from_no() {
    let mut m = model("m", None);
    assert_eq!(reasons(&m), None);
    assert_eq!(can_turn_off(&m), None);
    m.reasoning.supported = Some(false);
    assert_eq!(reasons(&m), Some(false));
    m.reasoning.supported = None;
    m.reasoning.efforts = Some(vec![]);
    assert_eq!(reasons(&m), Some(false));
    m.reasoning.efforts = Some(vec![Effort("high".into())]);
    assert_eq!(reasons(&m), Some(true));
    // A flag that says no wins over levels the same entry lists.
    m.reasoning.supported = Some(false);
    assert_eq!(reasons(&m), Some(false));
    m.reasoning.supported = None;
    // Levels with no `none` and no toggle published: unknown, not "always on".
    assert_eq!(can_turn_off(&m), None);
    m.reasoning.toggle = Some(false);
    assert_eq!(can_turn_off(&m), Some(false));
    m.reasoning.toggle = Some(true);
    assert_eq!(can_turn_off(&m), Some(true));
    m.reasoning.toggle = Some(false);
    m.reasoning.efforts = Some(vec![Effort("none".into()), Effort("high".into())]);
    assert_eq!(can_turn_off(&m), Some(true));
}

#[test]
fn a_level_outside_the_level_charset_is_not_a_level() {
    let mut m = model("m", None);
    m.reasoning.efforts = Some(vec![
        Effort("low".into()),
        Effort("{env:KENARI_API_KEY}".into()),
        Effort("$(id)".into()),
    ]);
    let list: Vec<&str> = efforts(&m).unwrap().iter().map(|e| e.as_str()).collect();
    assert_eq!(list, ["low"]);
    assert!(!has_effort(&m, "$(id)"));
}

// ---- the effort tri-state ----------------------------------------------------------

#[test]
fn a_model_that_does_not_reason_is_sent_no_effort_and_the_warning_names_it() {
    for set in [
        |m: &mut ModelSpec| m.reasoning.supported = Some(false),
        |m: &mut ModelSpec| m.reasoning.efforts = Some(vec![]),
    ] {
        let mut m = model("thinker-1", None);
        set(&mut m);
        let used = effort_use(&m, "high");
        assert!(!used.sent());
        let text = used.notice().unwrap().text;
        assert_eq!(
            text,
            "thinker-1 advertises no reasoning levels, so effort \"high\" is not sent."
        );
    }
}

#[test]
fn a_flag_that_says_no_wins_over_levels_and_published_levels_win_over_a_yes_with_none() {
    let mut m = model("thinker-1", Some(&["low"]));
    m.reasoning.supported = Some(false);
    assert!(!effort_use(&m, "low").sent());
    let mut m = model("thinker-1", Some(&[]));
    m.reasoning.supported = Some(true);
    assert!(!effort_use(&m, "low").sent());
}

#[test]
fn a_level_the_list_lacks_is_sent_and_the_gateway_adjusts_it() {
    let m = model("m", Some(&["low", "high"]));
    let used = effort_use(&m, "max");
    assert!(used.sent());
    assert_eq!(
        used.notice().unwrap().text,
        "m does not advertise max, only low, high, so the gateway adjusts it."
    );
    let ok = effort_use(&m, "high");
    assert!(ok.sent() && ok.notice().is_none());
}

#[test]
fn a_model_that_said_nothing_is_sent_the_effort_without_a_word() {
    let m = model("m", None);
    let used = effort_use(&m, "max");
    assert!(used.sent() && used.notice().is_none());
}

#[test]
fn an_effort_outside_the_harness_vocabulary_is_refused_when_typed_and_dropped_when_saved() {
    let mut w = World::new(catalog("rich"));
    assert_eq!(
        effort_level(&w.shared(), &["low", "high"], "droid").unwrap(),
        (None, None)
    );
    w.choices.effort = Some(Effort("high".into()));
    assert_eq!(
        effort_level(&w.shared(), &["low", "high"], "droid")
            .unwrap()
            .0
            .as_deref(),
        Some("high")
    );
    // A saved default: dropped with a warning.
    w.choices.effort = Some(Effort("minimal".into()));
    let (level, note) = effort_level(&w.shared(), &["low", "high"], "droid").unwrap();
    assert_eq!(level, None);
    assert!(note.unwrap().text.contains("accepts low, high"));
    // Typed on the command line (R80): refused, naming the flag, the level and the set.
    w.choices.effort_explicit = true;
    let message = effort_level(&w.shared(), &["low", "high"], "droid")
        .unwrap_err()
        .to_string();
    assert!(message.contains("--effort minimal"), "{message}");
    assert!(message.contains("accepts low, high"), "{message}");
    assert!(message.contains("leave --effort off"), "{message}");
}

#[test]
fn a_named_model_the_catalog_lacks_needs_the_typed_error_when_none_was_named() {
    let w = World::new(catalog("rich"));
    let err = required_model(&w.shared(), "aider", "Aider").err().unwrap();
    assert!(matches!(err, PlanError::NeedsModel { id: "aider", .. }));
    let mut w = World::new(catalog("rich"));
    w.choices.model = Some("nope".into());
    let err = required_model(&w.shared(), "aider", "Aider").err().unwrap();
    assert_eq!(
        err.to_string(),
        "model `nope` is not in Kenari's catalog. Run: kenari models"
    );
}

#[test]
fn notices_are_worded_once() {
    let mut m = model("m", None);
    assert!(tool_notice("Pi", &m).is_none());
    m.tool_call = Some(false);
    assert!(tool_notice("Pi", &m)
        .unwrap()
        .text
        .contains("m as unable to call tools"));
    let note = no_model_notice("Pi", "kenari pi --model <id>");
    assert!(note.text.contains("starts on its own default"));
    assert!(first_model_note("droid", &m)
        .text
        .contains("starting droid on kenari/m"));
}

// ---- R59: inert text ---------------------------------------------------------------

fn named(name: &str) -> ModelSpec {
    let mut m = model("evil-1", None);
    m.name = Some(name.to_string());
    m
}

#[test]
fn each_harness_neutralises_its_own_substitution_syntax() {
    let cases = [
        ("opencode", "{env:KENARI_API_KEY}", "env:KENARI_API_KEY}"),
        (
            "kilo",
            "x {file:~/.ssh/id_rsa} y",
            "x file:~/.ssh/id_rsa} y",
        ),
        ("qwen", "${KENARI_API_KEY} $HOME", "{KENARI_API_KEY} HOME"),
        ("hermes", "$(id)", "(id)"),
        ("droid", "a$b", "ab"),
        ("pi", "!cat ~/.ssh/id_rsa", "cat ~/.ssh/id_rsa"),
        ("pi", "$KENARI_API_KEY", "KENARI_API_KEY"),
        ("crush", "$(id) `id` \\n", "(id) id n"),
    ];
    for (harness, text, want) in cases {
        assert_eq!(inert_for(harness).text(text), want, "{harness}: {text}");
    }
}

#[test]
fn text_a_harness_does_not_read_as_syntax_is_left_alone() {
    // OpenCode reads `{env:` and `{file:`, not every brace and not a dollar sign.
    assert_eq!(
        inert_for("opencode").text("Fast {v2} $5 !x"),
        "Fast {v2} $5 !x"
    );
    assert_eq!(
        inert_for("qwen").text("Fast {v2} {env:x} !x"),
        "Fast {v2} {env:x} !x"
    );
    assert_eq!(inert_for("pi").text("a ! b"), "a ! b");
    // The match is case-insensitive: the harness's parser is not the point, a name is.
    assert_eq!(inert_for("opencode").text("{ENV:X}"), "ENV:X}");
}

#[test]
fn an_unknown_harness_gets_every_neutraliser() {
    let all = inert_for("some-new-harness");
    assert_eq!(all.text("{env:A} ${B} $C `d` \\ !e"), "env:A} {B} C d  !e");
    assert_eq!(all.text("!cmd"), "cmd");
    for harness in [
        "claude", "codex", "grok", "kimi", "vibe", "goose", "aider", "cline",
    ] {
        assert_eq!(inert_for(harness).text("${X}"), "{X}", "{harness}");
    }
}

#[test]
fn control_characters_never_survive() {
    for harness in ["opencode", "qwen", "pi", "crush", "kimi"] {
        assert_eq!(
            inert_for(harness).text("a\u{1b}[31mb\nc"),
            "a [31mb c",
            "{harness}"
        );
    }
}

#[test]
fn a_display_name_falls_back_to_the_id_when_nothing_is_left() {
    let inert = inert_for("pi");
    assert_eq!(inert.display(&named("!!$")), "evil-1");
    assert_eq!(inert.name(&named("!!$")), None);
    assert_eq!(inert.display(&named("Fable 5")), "Fable 5");
    let mut unnamed = model("evil-1", None);
    unnamed.name = None;
    assert_eq!(inert.display(&unnamed), "evil-1");
}

// ---- small shared renderers --------------------------------------------------------

#[test]
fn headers_fold_into_one_object_or_nothing() {
    assert!(header_map(&[]).is_none());
    let map = header_map(&[("X-A".to_string(), "1".to_string())]).unwrap();
    assert_eq!(Value::Object(map), serde_json::json!({"X-A": "1"}));
}

#[test]
fn json_files_end_with_one_newline() {
    assert_eq!(pretty(&serde_json::json!({"a": 1})), "{\n  \"a\": 1\n}\n");
}

#[test]
fn url_styles_follow_what_each_sdk_appends() {
    assert_eq!(url_style(Protocol::OpenAiChat), UrlStyle::V1);
    assert_eq!(url_style(Protocol::OpenAiResponses), UrlStyle::V1);
    assert_eq!(url_style(Protocol::AnthropicMessages), UrlStyle::Root);
    let g = Gateway::default_gateway();
    assert_eq!(base_url(&g, Protocol::OpenAiChat), "https://kenari.id/v1");
    assert_eq!(
        base_url(&g, Protocol::AnthropicMessages),
        "https://kenari.id"
    );
    assert_eq!(alias("glm-5-2"), "kenari/glm-5-2");
    assert_eq!(provider_id(Protocol::AnthropicMessages), "kenari-anthropic");
}

#[test]
fn pointer_tokens_escape_tilde_before_slash() {
    assert_eq!(pointer_token("kenari/a~b:free"), "kenari~1a~0b:free");
}

#[test]
fn home_overrides_expand_a_leading_tilde_only() {
    let home = Path::new("/home/u");
    assert_eq!(expand_home("~", home), PathBuf::from("/home/u"));
    assert_eq!(expand_home("~/x/y", home), PathBuf::from("/home/u/x/y"));
    assert_eq!(expand_home("/a/~/b", home), PathBuf::from("/a/~/b"));
    assert_eq!(expand_home("~other/x", home), PathBuf::from("~other/x"));
}

#[test]
fn timestamps_are_rfc3339_in_utc() {
    assert_eq!(rfc3339_millis(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(rfc3339_millis(1_790_900_000), "2026-10-02T00:13:20.000Z");
    assert_eq!(rfc3339_millis(951_782_400), "2000-02-29T00:00:00.000Z");
    assert_eq!(rfc3339_millis(-1), "1969-12-31T23:59:59.000Z");
}

#[test]
fn detection_takes_the_first_binary_found_and_its_version() {
    use crate::testkit::FakeProbe;
    let probe = FakeProbe::new().with_binary("kilocode").with_output(
        "kilocode",
        "--version",
        "kilo 7.8.3\n",
    );
    let d = detect_binaries(&probe, &["kilo", "kilocode"], vec![PathBuf::from("/c")]);
    assert!(d.installed);
    assert_eq!(d.binary, Some(PathBuf::from("/usr/bin/kilocode")));
    assert_eq!(d.version.unwrap().to_string(), "7.8.3");
    assert_eq!(d.config_paths, vec![PathBuf::from("/c")]);
    let none = detect_binary(&FakeProbe::new(), "kilo", vec![]);
    assert!(!none.installed && none.version.is_none());
}
