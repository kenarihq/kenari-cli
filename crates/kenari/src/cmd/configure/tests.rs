use serde_json::json;

use super::*;
use crate::prompt::Scripted;

fn harness(id: &str) -> &'static dyn Harness {
    kenari_harnesses::find(id).unwrap()
}

fn model(id: &str, efforts: Option<&[&str]>) -> ModelSpec {
    let mut value = json!({"id": id, "endpoints": ["chat"], "tool_call": true});
    if let Some(levels) = efforts {
        value["reasoning"] = json!({ "efforts": levels });
    }
    serde_json::from_value(value).unwrap()
}

struct Fixed(Vec<ModelSpec>);

impl ModelList for Fixed {
    fn models(&mut self) -> Result<&[ModelSpec]> {
        Ok(&self.0)
    }
}

fn catalog() -> Fixed {
    Fixed(vec![
        model("glm-5-2", Some(&["high", "xhigh"])),
        model("plain", None),
        model("no-reasoning", Some(&[])),
    ])
}

fn fixed(id: &str, effort: Option<&str>) -> Role {
    Role::Model {
        model: id.into(),
        effort: effort.map(str::to_string),
    }
}

fn flags(roles: &[(&'static str, &str)], efforts: &[(&'static str, &str)]) -> Flags {
    Flags::from_pairs(roles, efforts)
}

fn all_native_claude() -> Vec<(&'static str, &'static str)> {
    ["main", "opus", "sonnet", "haiku", "fable", "subagents"]
        .iter()
        .map(|s| (*s, "native"))
        .collect()
}

fn err(r: Result<Roles>) -> String {
    r.unwrap_err().to_string()
}

// ---- --yes ----

#[test]
fn every_claude_role_from_flags_becomes_a_role_and_a_native_one_needs_no_catalog() {
    let roles = roles_from_flags(harness("claude"), &flags(&all_native_claude(), &[])).unwrap();
    assert_eq!(roles.len(), 6);
    assert!(roles.values().all(|r| *r == Role::Native));
    assert!(!routing::routes_to_kenari(&roles));
}

#[test]
fn non_interactive_automation_rejects_partial_roles() {
    let message = err(roles_from_flags(
        harness("codex"),
        &flags(&[("main", "native")], &[]),
    ));
    assert!(
        message.contains("missing --review, --subagents"),
        "{message}"
    );
    let message = err(roles_from_flags(harness("grok"), &flags(&[], &[])));
    assert!(message.contains("missing --main"), "{message}");
    // Grok's subagents follow main, so they are never asked for.
    assert!(!message.contains("subagents"), "{message}");
}

#[test]
fn grok_automation_keeps_only_main_and_accepts_a_matching_subagents_flag() {
    let roles =
        roles_from_flags(harness("grok"), &flags(&[("main", "kenari/glm-5-2")], &[])).unwrap();
    assert_eq!(
        roles,
        Roles::from([("main".into(), fixed("glm-5-2", None))])
    );
    // A command line written for the Node CLI names both, and still works.
    let roles = roles_from_flags(
        harness("grok"),
        &flags(
            &[("main", "kenari/glm-5-2"), ("subagents", "kenari/glm-5-2")],
            &[],
        ),
    )
    .unwrap();
    assert_eq!(roles.keys().collect::<Vec<_>>(), ["main"]);
}

#[test]
fn grok_automation_rejects_a_subagents_flag_that_differs_from_main() {
    let message = err(roles_from_flags(
        harness("grok"),
        &flags(&[("main", "native"), ("subagents", "kenari/glm-5-2")], &[]),
    ));
    assert!(message.contains("inherit the parent model"), "{message}");
}

// A native slot never reaches the gateway, so pinning one is a mistake worth naming.
#[test]
fn configure_pins_effort_per_slot_and_refuses_it_on_a_native_slot() {
    let mut given = all_native_claude();
    given.retain(|(slot, _)| *slot != "sonnet");
    given.push(("sonnet", "kenari/glm-5-2"));
    let roles =
        roles_from_flags(harness("claude"), &flags(&given, &[("sonnet", "xhigh")])).unwrap();
    assert_eq!(roles["sonnet"], fixed("glm-5-2", Some("xhigh")));
    assert_eq!(roles["main"], Role::Native);

    let message = err(roles_from_flags(
        harness("claude"),
        &flags(&all_native_claude(), &[("sonnet", "max")]),
    ));
    assert!(
        message.contains("--sonnet-effort needs --sonnet set to a kenari/<model-id>"),
        "{message}"
    );
    let mut given = all_native_claude();
    given.retain(|(slot, _)| *slot != "sonnet");
    given.push(("sonnet", "kenari/glm-5-2"));
    let message = err(roles_from_flags(
        harness("claude"),
        &flags(&given, &[("sonnet", "  ")]),
    ));
    assert!(
        message.contains("needs a level, for example max"),
        "{message}"
    );
}

#[test]
fn a_slot_value_must_be_one_the_slot_allows() {
    let one = |h: &str, slot: &'static str, value: &str| {
        let mut given: Vec<(&'static str, &str)> = routing::slots(harness(h))
            .iter()
            .map(|s| (s.name, "native"))
            .collect();
        given.retain(|(s, _)| *s != slot);
        given.push((slot, value));
        roles_from_flags(harness(h), &flags(&given, &[]))
    };
    assert_eq!(
        one("codex", "main", "picker").unwrap()["main"],
        Role::Picker
    );
    assert_eq!(
        one("codex", "review", "inherit").unwrap()["review"],
        Role::Inherit
    );
    // The words are per slot: picker is Codex's main only, inherit is not Claude's.
    assert!(
        err(one("codex", "review", "picker")).contains("unsupported codex.review value \"picker\"")
    );
    assert!(err(one("claude", "opus", "inherit")).contains("unsupported claude.opus value"));
    assert!(err(one("claude", "opus", "picker")).contains("unsupported claude.opus value"));
    // `fixed` alone has no model to be fixed to.
    assert!(err(one("claude", "opus", "fixed")).contains("kenari/<model-id>"));
    assert!(err(one("claude", "opus", ""))
        .contains("--opus needs native, inherit, picker, or kenari/<model-id>"));
    assert!(err(one("claude", "opus", "kenari/a b")).contains("not a model id"));
    assert!(err(one("claude", "opus", "kenari/")).contains("not a model id"));
}

// The Node CLI ignored a flag for a role the tool does not have, in silence.
#[test]
fn a_flag_for_a_slot_the_harness_does_not_have_is_an_error() {
    let message = err(roles_from_flags(
        harness("codex"),
        &flags(
            &[
                ("main", "native"),
                ("review", "inherit"),
                ("subagents", "inherit"),
                ("opus", "native"),
            ],
            &[],
        ),
    ));
    assert!(message.contains("codex has no opus role"), "{message}");
    assert!(message.contains("main, review, subagents"), "{message}");
}

// Fails closed: a model the gateway does not list is refused before anything is saved.
#[test]
fn a_fixed_model_the_catalog_does_not_list_is_refused_by_name() {
    let list = catalog().0;
    let roles = Roles::from([
        ("main".into(), fixed("glm-5-2", None)),
        ("review".into(), Role::Inherit),
        ("subagents".into(), fixed("missing", None)),
    ]);
    let message = check_catalog(harness("codex"), &roles, &list)
        .unwrap_err()
        .to_string();
    assert!(message.contains("kenari/missing"), "{message}");
    assert!(message.contains("kenari models"), "{message}");
    let roles = Roles::from([("main".into(), fixed("glm-5-2", None))]);
    assert!(check_catalog(harness("codex"), &roles, &list).is_ok());
    // Native words need no catalog at all.
    let roles = Roles::from([
        ("main".into(), Role::Picker),
        ("review".into(), Role::Inherit),
    ]);
    assert!(check_catalog(harness("codex"), &roles, &[]).is_ok());
}

// ---- the tool picker ----

#[test]
fn configure_target_picker_defaults_to_all_and_maps_every_choice() {
    let installed = ["claude", "codex", "grok"];
    let expected: [&[&str]; 4] = [
        &["claude"],
        &["codex"],
        &["grok"],
        &["claude", "codex", "grok"],
    ];
    for (selection, want) in expected.iter().enumerate() {
        let answer = (selection + 1).to_string();
        let mut prompt = Scripted::new(&[answer.as_str()]);
        let chosen = choose_configure_tools(&installed, &mut prompt).unwrap();
        assert_eq!(&chosen, want);
        let shown = prompt.transcript.join("\n");
        assert!(shown.contains("Configure which tool?"), "{shown}");
        for label in ["1) Claude Code", "2) Codex CLI", "3) Grok Build", "4) All"] {
            assert!(shown.contains(label), "{label} in {shown}");
        }
        assert!(shown.contains("pick [Enter = 4]"), "{shown}");
    }
    // Enter takes the default, which is all of them.
    let mut prompt = Scripted::new(&[""]);
    assert_eq!(
        choose_configure_tools(&installed, &mut prompt).unwrap(),
        ["claude", "codex", "grok"]
    );
}

#[test]
fn configure_target_picker_skips_the_prompt_for_one_detected_tool() {
    let mut prompt = Scripted::new(&[]);
    assert_eq!(
        choose_configure_tools(&["codex"], &mut prompt).unwrap(),
        ["codex"]
    );
    assert!(prompt.transcript.is_empty(), "nothing was asked");
}

// ---- the interactive flows ----

fn flow(id: &str, current: &Roles, answers: &[&str]) -> (Result<Roles>, Scripted) {
    let mut prompt = Scripted::new(answers);
    let result = configure_interactively(harness(id), current, &mut prompt, &mut catalog());
    (result, prompt)
}

#[test]
fn claude_asks_which_roles_then_a_model_and_a_level_for_each() {
    // advanced? no | roles | sonnet: model 1 (glm-5-2), effort max | haiku: model 2 (plain), effort ""
    let (roles, prompt) = flow(
        "claude",
        &Roles::new(),
        &["", "sonnet, haiku", "1", "max", "2", ""],
    );
    let roles = roles.unwrap();
    assert_eq!(roles["sonnet"], fixed("glm-5-2", Some("max")));
    assert_eq!(roles["haiku"], fixed("plain", None));
    assert_eq!(roles["main"], Role::Native);
    assert_eq!(roles["opus"], Role::Native);
    assert_eq!(prompt.left(), 0);
    let shown = prompt.transcript.join("\n");
    assert!(shown.contains("Claude roles to use Kenari (main, opus, sonnet, haiku, fable, subagents) [Enter = none]"), "{shown}");
    assert!(
        shown.contains("claude: sonnet effort [Enter = let the session decide; high, xhigh]"),
        "{shown}"
    );
    assert!(
        shown.contains(
            "claude: haiku effort [Enter = let the session decide; gateway reports no capability]"
        ),
        "{shown}"
    );
}

// Offered per slot because Claude Code's effort is one session-wide setting, which
// cannot express "this level on the delegated slot only". A model with no levels has
// nothing to pin, so it is not asked.
#[test]
fn a_model_that_advertises_no_levels_is_not_asked_for_one() {
    let (roles, prompt) = flow("claude", &Roles::new(), &["", "sonnet", "3"]);
    assert_eq!(roles.unwrap()["sonnet"], fixed("no-reasoning", None));
    assert_eq!(prompt.left(), 0);
    assert!(!prompt.transcript.join("\n").contains("effort ["));
}

#[test]
fn enter_keeps_what_was_chosen_before_and_none_clears_a_pin() {
    let current = Roles::from([
        ("sonnet".into(), fixed("glm-5-2", Some("xhigh"))),
        ("haiku".into(), fixed("plain", None)),
    ]);
    // Enter on the role list keeps sonnet and haiku; Enter on each model keeps it; Enter
    // on the effort keeps the pin of the same model, `none` drops it.
    let (roles, prompt) = flow("claude", &current, &["", "", "", "", "", "none"]);
    let roles = roles.unwrap();
    assert_eq!(roles["sonnet"], fixed("glm-5-2", Some("xhigh")));
    assert_eq!(roles["haiku"], fixed("plain", None));
    assert!(prompt
        .transcript
        .join("\n")
        .contains("[Enter = sonnet,haiku]"));
    // A different model never inherits the old model's pin.
    let (roles, _) = flow("claude", &current, &["", "sonnet", "2", ""]);
    assert_eq!(roles.unwrap()["sonnet"], fixed("plain", None));
    // `none` as the role answer means no role at all.
    let (roles, _) = flow("claude", &current, &["", "none"]);
    assert!(roles.unwrap().values().all(|r| *r == Role::Native));
}

#[test]
fn an_unknown_claude_role_is_named() {
    let (roles, _) = flow("claude", &Roles::new(), &["", "sonnet,wizard"]);
    assert_eq!(
        roles.unwrap_err().to_string(),
        "unknown Claude role \"wizard\""
    );
}

#[test]
fn codex_offers_native_picker_or_a_fixed_model_with_picker_as_the_default() {
    // advanced? no | main: Enter (picker) | independent review and subagents? no
    let (roles, prompt) = flow("codex", &Roles::new(), &["", "", ""]);
    let roles = roles.unwrap();
    assert_eq!(roles["main"], Role::Picker);
    assert_eq!(roles["review"], Role::Inherit);
    assert_eq!(roles["subagents"], Role::Inherit);
    let shown = prompt.transcript.join("\n");
    assert!(
        shown.contains("Codex: add Kenari models to the active model selection?"),
        "{shown}"
    );
    assert!(shown.contains("2) native and Kenari picker"), "{shown}");
    assert!(shown.contains("pick [Enter = 2]"), "{shown}");
}

#[test]
fn codex_can_fix_main_and_then_configure_review_and_subagents_independently() {
    // advanced? no | main: 3 (fixed) -> model 1, effort "" | independent? yes |
    // main: Enter keeps fixed -> model Enter, effort Enter | review: 1 native | subagents: 3 inherit
    let (roles, _) = flow(
        "codex",
        &Roles::new(),
        &["", "3", "1", "", "y", "", "", "", "1", "3"],
    );
    let roles = roles.unwrap();
    assert_eq!(roles["main"], fixed("glm-5-2", None));
    assert_eq!(roles["review"], Role::Native);
    assert_eq!(roles["subagents"], Role::Inherit);
}

#[test]
fn advanced_configuration_asks_every_slot_with_the_words_that_slot_allows() {
    let (roles, prompt) = flow(
        "claude",
        &Roles::new(),
        &["y", "", "", "2", "1", "", "", "", "", ""],
    );
    // advanced yes | main native | opus native | sonnet fixed -> model 1, effort "" | haiku..subagents native
    let roles = roles.unwrap();
    assert_eq!(roles["sonnet"], fixed("glm-5-2", None));
    assert_eq!(roles["main"], Role::Native);
    let shown = prompt.transcript.join("\n");
    assert!(shown.contains("claude: sonnet"), "{shown}");
    assert!(shown.contains("2) fixed Kenari model"), "{shown}");
    assert!(!shown.contains("picker"), "claude has no picker: {shown}");
}

#[test]
fn grok_asks_one_question_and_saves_only_main() {
    let (roles, prompt) = flow("grok", &Roles::new(), &["2", "1", "high"]);
    assert_eq!(
        roles.unwrap(),
        Roles::from([("main".into(), fixed("glm-5-2", Some("high")))])
    );
    let shown = prompt.transcript.join("\n");
    assert!(
        shown.contains("Grok: route the session through Kenari?"),
        "{shown}"
    );
    assert!(!shown.contains("subagents"), "{shown}");
    // Native is the default for a first run, and keeps nothing.
    let (roles, _) = flow("grok", &Roles::new(), &[""]);
    assert_eq!(roles.unwrap(), Roles::from([("main".into(), Role::Native)]));
    // And the default follows what was chosen before.
    let current = Roles::from([("main".into(), fixed("glm-5-2", None))]);
    let (_, prompt) = flow("grok", &current, &["1"]);
    assert!(prompt.transcript.join("\n").contains("pick [Enter = 2]"));
}

#[test]
fn a_model_already_chosen_is_offered_even_when_the_preset_would_hide_it() {
    // `sunset` is not chat-capable, so the agentic preset leaves it out.
    let mut list = Fixed(vec![
        model("glm-5-2", None),
        serde_json::from_value(json!({"id": "legacy", "endpoints": []})).unwrap(),
    ]);
    let current = Roles::from([("main".into(), fixed("legacy", None))]);
    let mut prompt = Scripted::new(&["2", "", ""]);
    let roles = configure_interactively(harness("grok"), &current, &mut prompt, &mut list).unwrap();
    assert_eq!(roles["main"], fixed("legacy", None));
    assert!(prompt.transcript.join("\n").contains("kenari/legacy"));
}

#[test]
fn the_model_list_shows_price_and_context_and_never_a_secret() {
    let spec: ModelSpec = serde_json::from_value(json!({
        "id": "glm-5-2",
        "context": 200000,
        "price": {"input": 13_600_000_000i64, "output": 40_800_000_000i64},
    }))
    .unwrap();
    assert_eq!(
        model_line(&spec),
        "kenari/glm-5-2  Rp13.600 in  Rp40.800 out  200000 context"
    );
    let bare: ModelSpec = serde_json::from_value(json!({"id": "x"})).unwrap();
    assert_eq!(model_line(&bare), "kenari/x  - in  - out  - context");
}

// R49 / F8: the picker offers the models of the preset the harness runs with (its own
// `[harness.<id>] preset`, else `[defaults] preset`), not always the agentic one.
struct Resolved(Fixed, Preset);

impl ModelList for Resolved {
    fn models(&mut self) -> Result<&[ModelSpec]> {
        self.0.models()
    }
    fn preset(&self, _harness: &str) -> Preset {
        self.1.clone()
    }
}

#[test]
fn the_picker_offers_the_models_of_the_resolved_preset() {
    let list = || {
        Fixed(vec![
            model("paid-one", None),
            serde_json::from_value(json!({
                "id": "free-one", "endpoints": ["chat"], "tool_call": true,
                "price": {"free": true}
            }))
            .unwrap(),
        ])
    };
    // The free preset leaves out the paid model: after "route through Kenari? 2", the
    // first model listed is the free one.
    let mut free = Resolved(list(), Preset::Named(kenari_core::model::PresetName::Free));
    let mut prompt = Scripted::new(&["2", "1", ""]);
    let roles =
        configure_interactively(harness("grok"), &Roles::new(), &mut prompt, &mut free).unwrap();
    assert_eq!(roles["main"], fixed("free-one", None));
    let shown = prompt.transcript.join("\n");
    assert!(!shown.contains("kenari/paid-one"), "{shown}");

    // The default preset (agentic) offers both, paid first.
    let mut prompt = Scripted::new(&["2", "1", ""]);
    let mut plain = Fixed(list().0);
    let roles =
        configure_interactively(harness("grok"), &Roles::new(), &mut prompt, &mut plain).unwrap();
    assert_eq!(roles["main"], fixed("paid-one", None));
}

// R56 / AW8: a preset that matches nothing is said plainly. It never silently offers the
// whole catalog; the person may choose to see every chat model.
#[test]
fn an_empty_preset_is_stated_and_the_whole_catalog_is_offered_only_when_asked_for() {
    let paid_only = || Fixed(vec![model("paid-one", None)]);
    let free = || Preset::Named(kenari_core::model::PresetName::Free);

    // Declined: the error names the preset, and nothing is chosen.
    let mut list = Resolved(paid_only(), free());
    let mut prompt = Scripted::new(&["2", "n"]);
    let result = configure_interactively(harness("grok"), &Roles::new(), &mut prompt, &mut list);
    let shown = prompt.transcript.join("\n");
    assert!(shown.contains("no models match preset free"), "{shown}");
    assert!(
        !shown.contains("kenari/paid-one"),
        "not listed unasked: {shown}"
    );
    assert!(err(result).contains("no models match preset free"));

    // Accepted: every chat model is listed and one can be picked.
    let mut list = Resolved(paid_only(), free());
    let mut prompt = Scripted::new(&["2", "y", "1", ""]);
    let roles =
        configure_interactively(harness("grok"), &Roles::new(), &mut prompt, &mut list).unwrap();
    assert_eq!(roles["main"], fixed("paid-one", None));
    let shown = prompt.transcript.join("\n");
    assert!(shown.contains("no models match preset free"), "{shown}");
    assert!(shown.contains("kenari/paid-one"), "{shown}");
}

// ---- harnesses with a default model ----

fn choice(model: Option<&str>, small: Option<&str>, effort: Option<&str>) -> ModelChoice {
    ModelChoice {
        model: model.map(str::to_string),
        small_model: small.map(str::to_string),
        effort: effort.map(str::to_string),
    }
}

fn model_flags(model: Option<&str>, small: Option<&str>, effort: Option<&str>) -> ModelFlags {
    ModelFlags {
        model: model.map(str::to_string),
        small_model: small.map(str::to_string),
        effort: effort.map(str::to_string),
    }
}

#[test]
fn every_harness_that_declares_a_model_can_be_configured_and_the_slot_ones_still_are() {
    for h in kenari_harnesses::all() {
        let id = h.meta().id;
        let expected = routing::is_routed(*h) || routing::declares(*h, "model");
        assert_eq!(find_tool(id).is_ok(), expected, "{id}");
    }
    assert!(find_tool("opencode").is_ok());
    assert!(find_tool("claude").is_ok());
    let message = find_tool("nope").err().unwrap().to_string();
    assert!(message.contains("opencode"), "{message}");
}

#[test]
fn the_tool_picker_offers_the_detected_tools_and_all_of_them_when_none_are() {
    let mut prompt = Scripted::new(&["2"]);
    assert_eq!(
        choose_configure_tools(&["claude", "opencode", "droid"], &mut prompt).unwrap(),
        ["opencode"]
    );
    let shown = prompt.transcript.join("\n");
    assert!(shown.contains("4) All"), "{shown}");
    assert!(!shown.contains("Codex"), "{shown}");
    // Nothing detected: every tool that can be configured is listed.
    let mut prompt = Scripted::new(&[""]);
    let all = choose_configure_tools(&[], &mut prompt).unwrap();
    assert!(all.contains(&"claude") && all.contains(&"qwen"));
}

#[test]
fn flags_replace_only_what_they_name_and_refuse_what_the_harness_lacks() {
    let current = choice(Some("glm-5-2"), None, Some("low"));
    let droid = harness("droid");
    let got = choice_from_flags(droid, &current, &model_flags(None, None, Some("high"))).unwrap();
    assert_eq!(got, choice(Some("glm-5-2"), None, Some("high")));
    let got = choice_from_flags(
        droid,
        &current,
        &model_flags(Some("kenari/plain"), None, None),
    )
    .unwrap();
    assert_eq!(got.model.as_deref(), Some("plain"));
    assert_eq!(got.effort.as_deref(), Some("low"));
    let message = err_choice(choice_from_flags(
        droid,
        &current,
        &model_flags(None, Some("plain"), None),
    ));
    assert!(
        message.contains("--small-model does not apply to droid"),
        "{message}"
    );
    assert!(message.contains("--model, --effort"), "{message}");
    let message = err_choice(choice_from_flags(
        harness("opencode"),
        &ModelChoice::default(),
        &model_flags(None, Some("plain"), None),
    ));
    assert!(message.contains("pass --model"), "{message}");
    let message = err_choice(choice_from_flags(
        droid,
        &ModelChoice::default(),
        &model_flags(Some("a b"), None, None),
    ));
    assert!(message.contains("is not a model id"), "{message}");
    let message = err_choice(choice_from_flags(
        droid,
        &current,
        &model_flags(None, None, Some("  ")),
    ));
    assert!(message.contains("--effort needs a level"), "{message}");
}

fn err_choice(r: Result<ModelChoice>) -> String {
    r.unwrap_err().to_string()
}

#[test]
fn the_flow_asks_only_for_what_the_harness_declares() {
    // OpenCode: a model and a small model, no level.
    let mut prompt = Scripted::new(&["2", "3"]);
    let got = configure_model_harness(
        harness("opencode"),
        &ModelChoice::default(),
        &mut prompt,
        &mut catalog(),
    )
    .unwrap();
    assert_eq!(got, choice(Some("plain"), Some("plain"), None));
    let shown = prompt.transcript.join("\n");
    assert!(shown.contains("opencode: model"), "{shown}");
    assert!(shown.contains("none (let OpenCode decide)"), "{shown}");
    assert!(!shown.contains("effort"), "{shown}");
    assert_eq!(prompt.left(), 0);

    // Droid: a model and a level, no small model; the level is offered from the model.
    let mut prompt = Scripted::new(&["1", "xhigh"]);
    let got = configure_model_harness(
        harness("droid"),
        &ModelChoice::default(),
        &mut prompt,
        &mut catalog(),
    )
    .unwrap();
    assert_eq!(got, choice(Some("glm-5-2"), None, Some("xhigh")));
    let shown = prompt.transcript.join("\n");
    assert!(
        shown.contains("[Enter = let the session decide; high, xhigh]"),
        "{shown}"
    );
    assert!(!shown.contains("small model"), "{shown}");
}

#[test]
fn enter_keeps_the_saved_model_small_model_and_level() {
    let saved = choice(Some("plain"), Some("glm-5-2"), None);
    let mut prompt = Scripted::new(&["", ""]);
    let got =
        configure_model_harness(harness("opencode"), &saved, &mut prompt, &mut catalog()).unwrap();
    assert_eq!(got, saved);
    let saved = choice(Some("glm-5-2"), None, Some("high"));
    let mut prompt = Scripted::new(&["", ""]);
    let got =
        configure_model_harness(harness("droid"), &saved, &mut prompt, &mut catalog()).unwrap();
    assert_eq!(got, saved);
    // A different model does not inherit the old level.
    let mut prompt = Scripted::new(&["2", ""]);
    let got =
        configure_model_harness(harness("droid"), &saved, &mut prompt, &mut catalog()).unwrap();
    assert_eq!(got.model.as_deref(), Some("plain"));
    assert_eq!(got.effort, None);
}

#[test]
fn a_choice_is_written_and_cleared_without_touching_the_keys_a_person_wrote() {
    let mut config = Config::default();
    config
        .harness
        .entry("droid".into())
        .or_default()
        .insert("preset".into(), toml::Value::String("free".into()));
    set_choice(&mut config, "droid", &choice(Some("a"), None, Some("high")));
    let table = &config.harness["droid"];
    assert_eq!(table["model"].as_str(), Some("a"));
    assert_eq!(table["effort"].as_str(), Some("high"));
    assert!(!table.contains_key("small_model"));
    set_choice(&mut config, "droid", &choice(Some("b"), None, None));
    assert!(!config.harness["droid"].contains_key("effort"));
    clear_choice(&mut config, "droid");
    assert_eq!(config.harness["droid"].len(), 1, "preset survives");
    config.harness.get_mut("droid").unwrap().remove("preset");
    set_choice(&mut config, "droid", &ModelChoice::default());
    assert!(!config.harness.contains_key("droid"), "an empty table goes");
}
