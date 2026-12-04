//! Properties of the whole registry, checked on every harness at once so a module added
//! later is held to them without anyone remembering to ask. Tests only.
//!
//! What cannot be checked here: that an id is not a `kenari` subcommand or alias (the CLI
//! crate owns the command list, and `cli::tests` iterates [`all`] for it), and what a
//! plan does when it runs (the executor's tests and `crates/kenari/tests`).

use std::collections::BTreeSet;

use kenari_plan::{
    Arg, Depth, EnvValue, Harness, LaunchPlan, NoticeLevel, PlanError, Strategy, KEY_PLACEHOLDER,
};
use serde_json::json;

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

/// The harnesses `kenari <id>` can start. A target that is only set up in place (an IDE
/// extension, an editor) has no launch plan, so the properties of launch plans below hold
/// the ones that have one; ids, meta, detection and tested ranges hold every harness.
fn launchers() -> impl Iterator<Item = &'static &'static dyn Harness> {
    all().iter().filter(|h| h.can_launch())
}

/// The environment variables each harness's plan sets to the launch's stand-in (R90), by
/// name. The default is the per-launch variable every harness shares; the others are the
/// documented exceptions. Nothing in a launch plan is ever set to the Kenari key.
fn stand_in_envs(id: &str) -> &'static [&'static str] {
    match id {
        // The three router harnesses (`is_router_harness`) hand a stand-in over by their own
        // rules (Claude Code under the names its module lists, Grok only when it insists on
        // an xAI key, Codex never), pinned by their own tests.
        "claude" | "codex" | "grok" => &[],
        // Aider reads the OpenAI variables only. Both are set because its config-file
        // and `.env` layers otherwise win over one of them (docs/smoke/aider.md).
        "aider" => &["OPENAI_API_KEY", "AIDER_OPENAI_API_KEY"],
        // Cline reads the stand-in from a private temp file the executor fills in.
        "cline" => &[],
        // GitHub Copilot CLI holds the stand-in in COPILOT_PROVIDER_API_KEY rather than
        // spawning a shell via COPILOT_PROVIDER_API_KEY_COMMAND.
        "copilot-cli" => &["COPILOT_PROVIDER_API_KEY"],
        _ => &[crate::testkit::TEST_KEY_ENV],
    }
}

/// Whether the harness carries the stand-in as text in a file the executor fills in
/// (`STAND_IN_PLACEHOLDER`): Cline's provider file and Aider's env file.
fn writes_the_stand_in_into_a_file(id: &str) -> bool {
    matches!(id, "aider" | "cline")
}

/// The three harnesses that were already behind the router before R90, each with its own
/// caller authentication and native upstream. The other fourteen are gateway-mode routers.
fn is_router_harness(id: &str) -> bool {
    matches!(id, "claude" | "codex" | "grok")
}

const CATALOGS: [&str; 4] = ["rich", "sparse", "live", "empty"];

/// A launch context for `harness` over a fixture catalog: the first chat model chosen
/// (or none), and what detection would have found for the three harnesses whose launch
/// depends on a login.
fn world(id: &str, catalog_name: &str, choose_model: bool) -> World {
    let models = catalog(catalog_name);
    let first = models.iter().find(|m| m.is_chat()).map(|m| m.id.clone());
    let mut w = World::new(models);
    if choose_model {
        w.choices.model = first.clone();
    }
    // A routed harness is told to send its main slot to the model, when there is one.
    let roles = match &first {
        Some(model) => json!({"main": {"model": model}}),
        None => json!({}),
    };
    match id {
        "codex" => w.roles(roles).extra(json!({
            "native_base": crate::codex::CHATGPT_BASE_URL,
            "login": "chatgpt",
            "models": [{
                "slug": "gpt-5.5",
                "default_reasoning_level": "low",
                "supported_reasoning_levels": [{"effort": "low", "description": "Low"}],
                "context_window": 100000,
                "max_context_window": 100000,
                "priority": 5,
                "base_instructions": "You are Codex."
            }],
        })),
        "grok" => w.roles(roles).extra(json!({
            "native_override": null,
            "login": "auth-json",
            "native_base": crate::grok::CHAT_PROXY_ORIGIN,
        })),
        "claude" => w.roles(roles),
        _ => w,
    }
}

fn plan(h: &dyn Harness, catalog_name: &str, choose_model: bool) -> Result<LaunchPlan, PlanError> {
    world(h.meta().id, catalog_name, choose_model).launch(h, &[])
}

fn is_id(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[test]
fn ids_are_lowercase_dash_names_and_no_name_is_used_twice() {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for h in all() {
        let meta = h.meta();
        assert!(is_id(meta.id), "id `{}` is not [a-z0-9-]", meta.id);
        for name in std::iter::once(&meta.id).chain(meta.aliases.iter()) {
            assert!(
                is_id(name),
                "alias `{name}` of {} is not [a-z0-9-]",
                meta.id
            );
            assert!(
                seen.insert(name),
                "`{name}` is the id or alias of two harnesses"
            );
        }
    }
    assert!(all().len() >= 15, "{} harnesses registered", all().len());
    // `find` agrees with the list for every id and alias.
    for h in all() {
        let meta = h.meta();
        for name in std::iter::once(&meta.id).chain(meta.aliases.iter()) {
            assert_eq!(find(name).map(|f| f.meta().id), Some(meta.id), "{name}");
            assert_eq!(
                find(&name.to_ascii_uppercase()).map(|f| f.meta().id),
                Some(meta.id)
            );
        }
    }
}

#[test]
fn meta_is_filled_in_for_every_harness() {
    for h in all() {
        let meta = h.meta();
        let id = meta.id;
        assert!(!meta.name.trim().is_empty(), "{id}: name");
        assert!(meta.homepage.starts_with("https://"), "{id}: homepage");
        assert!(
            meta.provider_docs.starts_with("https://"),
            "{id}: provider_docs `{}`",
            meta.provider_docs
        );
        match meta.alternative {
            Some(text) => assert!(!text.trim().is_empty(), "{id}: alternative"),
            None => assert!(
                !matches!(
                    meta.lifecycle,
                    kenari_plan::Lifecycle::Dead | kenari_plan::Lifecycle::Archived
                ) || meta.tier != kenari_plan::Tier::Unsupported,
                "{id}: an unsupported harness says what to use instead"
            ),
        }
        let strategies = h.strategies(None);
        // An unsupported entry (docs/m5-spec.md D1) is in the registry to explain itself: it has
        // no strategy and speaks no protocol, and every other entry has both.
        let unsupported = meta.tier == kenari_plan::Tier::Unsupported;
        assert_eq!(strategies.is_empty(), unsupported, "{id}: strategies");
        let mut sorted = strategies.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted, strategies,
            "{id}: strategies are listed once each, in preference order"
        );
        let protocols = h.protocols();
        assert_eq!(protocols.is_empty(), unsupported, "{id}: protocols");
        let unique: BTreeSet<_> = protocols.iter().collect();
        assert_eq!(unique.len(), protocols.len(), "{id}: a protocol twice");
        let guide = h.guide(&world(id, "rich", true).shared());
        assert!(
            !guide.steps.is_empty() && !guide.links.is_empty(),
            "{id}: the guide has steps and links"
        );
        let schema = h.options();
        let keys: BTreeSet<&str> = schema.specs.iter().map(|s| s.key).collect();
        assert_eq!(keys.len(), schema.specs.len(), "{id}: duplicate option key");
        assert!(
            schema.specs.iter().all(|s| !s.help.trim().is_empty()),
            "{id}: every option has help text"
        );
        h.validate_options(&Default::default())
            .unwrap_or_else(|e| panic!("{id}: an empty table is valid: {e}"));
    }
}

/// Detection through a probe that finds nothing and one that finds the binary only: no
/// harness may report an install it did not see, and a missing tool is not an error.
#[test]
fn detection_is_quiet_about_a_machine_without_the_tool() {
    for h in all() {
        let id = h.meta().id;
        for depth in [kenari_plan::Depth::Quick, kenari_plan::Depth::Full] {
            let detection = h.detect(&FakeProbe::new(), depth);
            assert!(
                !detection.installed,
                "{id}: found a tool on an empty machine"
            );
            assert!(detection.version.is_none(), "{id}");
        }
        // Quick is what listings run: it must not ask for more than Full does.
        let quick = FakeProbe::new().with_binary(id);
        let full = FakeProbe::new().with_binary(id);
        h.detect(&quick, kenari_plan::Depth::Quick);
        h.detect(&full, kenari_plan::Depth::Full);
        assert!(
            quick.asked.borrow().len() <= full.asked.borrow().len(),
            "{id}: Quick asked the machine more than Full"
        );
    }
}

#[test]
fn a_launch_on_every_fixture_succeeds_or_says_what_to_do() {
    for h in launchers() {
        let id = h.meta().id;
        for name in CATALOGS {
            for choose in [true, false] {
                match plan(*h, name, choose) {
                    Ok(plan) => check_plan(id, name, &plan),
                    Err(error) => {
                        let text = error.to_string();
                        assert!(!text.trim().is_empty(), "{id} on {name}: an empty error");
                        match &error {
                            // The ways a launch is refused: an option or model the user
                            // gave, or something to do next.
                            PlanError::Invalid(message) => assert!(
                                message.trim().len() > 20,
                                "{id} on {name}: `{message}` says too little"
                            ),
                            // The one error that makes the CLI ask for a model: it must
                            // say how to choose one, and only when none was chosen.
                            PlanError::NeedsModel { .. } => {
                                let could_choose = catalog(name).iter().any(|m| m.is_chat());
                                assert!(
                                    !choose || !could_choose,
                                    "{id} on {name}: asked for a model it was given"
                                );
                                assert!(text.contains("--model"), "{id}: {text}");
                            }
                            PlanError::LaunchUnsupported { reason, .. } => {
                                assert!(!reason.trim().is_empty(), "{id}")
                            }
                            PlanError::Version { hint, .. } => {
                                assert!(!hint.trim().is_empty(), "{id}")
                            }
                            PlanError::InstallUnsupported { .. } => {
                                panic!("{id} on {name}: launch returned an install error")
                            }
                        }
                    }
                }
            }
        }
    }
}

// R67: the CLI asks for a model on a terminal only on this typed error, so every harness
// that cannot start without one must return it, and no other error may say the same thing
// in words.
#[test]
fn a_harness_that_cannot_start_without_a_model_returns_the_typed_error() {
    let mut needing = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        match plan(*h, "rich", false) {
            Err(PlanError::NeedsModel { id: named, .. }) => {
                assert_eq!(named, id);
                needing.push(id);
            }
            Err(other) => assert!(
                !other.to_string().contains("needs a Kenari model"),
                "{id}: {other} is not typed"
            ),
            Ok(_) => {}
        }
    }
    for id in ["aider", "cline", "hermes"] {
        assert!(needing.contains(&id), "{id} must need a model: {needing:?}");
    }
}

// A harness that only works in its own tests is not working: with the catalogs the live
// gateway and the rich fixture describe, and a chat model chosen, every launch succeeds.
#[test]
fn every_harness_launches_on_the_rich_and_live_catalogs_with_a_model() {
    for h in launchers() {
        for name in ["rich", "live"] {
            if let Err(e) = plan(*h, name, true) {
                panic!("{} on {name}: {e}", h.meta().id);
            }
        }
    }
}

fn check_plan(id: &str, catalog_name: &str, plan: &LaunchPlan) {
    let at = format!("{id} on {catalog_name}");

    // R90: the Kenari key is in no launch plan, in any form. The stand-in reaches the
    // child only through the variables named for this harness (and, for two, a file the
    // executor fills in), each once, and never through argv.
    assert!(
        !plan
            .env_set
            .iter()
            .any(|(_, value)| *value == EnvValue::Key),
        "{at}: a variable is set to the Kenari key"
    );
    if !is_router_harness(id) {
        let mut stood: Vec<&str> = plan
            .env_set
            .iter()
            .filter(|(_, value)| *value == EnvValue::StandIn)
            .map(|(name, _)| name.as_str())
            .collect();
        stood.sort_unstable();
        let mut want: Vec<&str> = stand_in_envs(id).to_vec();
        want.sort_unstable();
        assert_eq!(stood, want, "{at}: variables set to the stand-in");
    }
    let names: BTreeSet<&str> = plan.env_set.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names.len(),
        plan.env_set.len(),
        "{at}: a variable set twice"
    );

    for arg in &plan.args {
        if let Arg::Lit(text) = arg {
            assert!(
                !text.contains(KEY_PLACEHOLDER),
                "{at}: the key placeholder on argv"
            );
            assert!(
                !text.contains("kn-"),
                "{at}: something key-shaped on argv: {text}"
            );
        }
        if let Arg::Concat(parts) = arg {
            for part in parts {
                if let kenari_plan::Part::Lit(text) = part {
                    assert!(
                        !text.contains(KEY_PLACEHOLDER),
                        "{at}: the placeholder on argv"
                    );
                }
            }
        }
    }
    for (name, value) in &plan.env_set {
        if let EnvValue::Lit(text) = value {
            assert!(
                !text.contains(KEY_PLACEHOLDER),
                "{at}: placeholder in {name}"
            );
        }
    }

    // R90: no key placeholder and no key slot anywhere in a launch plan. The stand-in
    // placeholder is the executor's to fill, and only where documented.
    let shadow = serde_json::to_string(&plan.shadows).unwrap();
    assert!(
        !serde_json::to_string(plan)
            .unwrap()
            .contains(KEY_PLACEHOLDER),
        "{at}: the key placeholder is in the plan"
    );
    assert!(
        plan.temp_files.iter().all(|t| t.key_slots == 0),
        "{at}: a temp file declares a key slot"
    );
    let in_temp = plan
        .temp_files
        .iter()
        .any(|t| t.contents.contains(kenari_plan::STAND_IN_PLACEHOLDER));
    if !writes_the_stand_in_into_a_file(id) {
        assert!(
            !in_temp && !shadow.contains(kenari_plan::STAND_IN_PLACEHOLDER),
            "{at}: stand-in placeholder"
        );
    }
    // No file the plan writes holds a key-shaped value.
    for t in &plan.temp_files {
        assert!(!t.contents.contains("kn-"), "{at}: {} holds a key", t.name);
    }
    assert!(!shadow.contains("kn-"), "{at}: the shadow holds a key");

    // Each part of the plan belongs to a strategy the harness declares.
    let strategies: &[Strategy] = {
        let h = find(id).unwrap();
        h.strategies(None)
    };
    if !plan.shadows.is_empty() {
        assert!(
            strategies.contains(&Strategy::ShadowHome),
            "{at}: shadow home"
        );
    }
    if plan.router.is_some() {
        assert!(strategies.contains(&Strategy::Router), "{at}: router");
    }
    for note in &plan.notices {
        assert!(!note.text.trim().is_empty(), "{at}: an empty notice");
        assert!(matches!(
            note.level,
            NoticeLevel::Info | NoticeLevel::Warning
        ));
    }
    // Every temp id an argument or variable names is one the plan creates.
    let ids: BTreeSet<&str> = plan.temp_files.iter().map(|t| t.id.0).collect();
    let mut referenced: Vec<&str> = Vec::new();
    for arg in &plan.args {
        match arg {
            Arg::TempPath(id) => referenced.push(id.0),
            Arg::Concat(parts) => referenced.extend(parts.iter().filter_map(part_temp)),
            _ => {}
        }
    }
    for (_, value) in &plan.env_set {
        match value {
            EnvValue::TempPath(id) => referenced.push(id.0),
            EnvValue::Concat(parts) => referenced.extend(parts.iter().filter_map(part_temp)),
            _ => {}
        }
    }
    for id in referenced {
        assert!(
            ids.contains(id),
            "{at}: names temp file `{id}` the plan does not create"
        );
    }
}

fn part_temp(part: &kenari_plan::Part) -> Option<&'static str> {
    match part {
        kenari_plan::Part::TempPath(id) | kenari_plan::Part::TempPathToml(id) => Some(id.0),
        _ => None,
    }
}

// What the table above documents must stay true both ways: an exception nobody uses is
// removed from it.
#[test]
fn the_documented_stand_in_names_are_each_used() {
    for h in launchers() {
        let id = h.meta().id;
        if is_router_harness(id) {
            continue;
        }
        let plan = plan(*h, "rich", true).unwrap();
        let stood = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::StandIn)
            .count();
        assert_eq!(stood, stand_in_envs(id).len(), "{id}");
        let placeholder = plan
            .temp_files
            .iter()
            .any(|t| t.contents.contains(kenari_plan::STAND_IN_PLACEHOLDER));
        assert_eq!(placeholder, writes_the_stand_in_into_a_file(id), "{id}");
    }
}

// ---- R90: the key never enters a harness; every endpoint is the router -------------

/// Every plan a harness can make: each fixture catalog, with and without a chosen model.
fn every_plan() -> Vec<(String, LaunchPlan)> {
    let mut plans = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        for name in ["rich", "sparse", "live"] {
            for choose in [true, false] {
                if let Ok(plan) = plan(*h, name, choose) {
                    plans.push((format!("{id} on {name} (model chosen: {choose})"), plan));
                }
            }
        }
    }
    assert!(plans.len() >= 60, "only {} plans were made", plans.len());
    plans
}

// R90 spec, Tests/Registry: no launch plan of any harness carries the Kenari key, in any
// form the executor could fill in: not as a variable's value, not as the placeholder in
// any text the plan writes (a file, a shadow edit, a shell line, an argument, a literal),
// not as a declared key slot, and nothing key-shaped. The executor refuses such a plan
// at launch; this holds the modules to it before they get there.
#[test]
fn no_launch_plan_of_any_harness_carries_the_key_in_any_form() {
    let mut wrong = Vec::new();
    for (at, plan) in every_plan() {
        let mut bad = |what: &str| wrong.push(format!("{at}: {what}"));
        if plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key) {
            bad("a variable is set to EnvValue::Key");
        }
        let env_parts = plan.env_set.iter().filter_map(|(_, v)| match v {
            EnvValue::Concat(parts) => Some(parts),
            _ => None,
        });
        let arg_parts = plan.args.iter().filter_map(|a| match a {
            Arg::Concat(parts) => Some(parts),
            _ => None,
        });
        for parts in env_parts.chain(arg_parts) {
            for part in parts {
                if let kenari_plan::Part::Lit(text) = part {
                    if text.contains(KEY_PLACEHOLDER) {
                        bad("the key placeholder in a composite part");
                    }
                }
            }
        }
        let text = serde_json::to_string(&plan).unwrap();
        if text.contains(KEY_PLACEHOLDER) {
            bad("the key placeholder is in the plan");
        }
        if text.contains("kn-") {
            bad("something key-shaped is in the plan");
        }
        if plan.temp_files.iter().any(|t| t.key_slots > 0) {
            bad("a temp file declares key slots");
        }
        for shadow in &plan.shadows {
            for file in &shadow.files {
                if let kenari_plan::ShadowContent::Replace { key_slots, .. } = &file.content {
                    if *key_slots > 0 {
                        bad("a shadow file declares key slots");
                    }
                }
            }
        }
        if written_text(&plan).contains(KEY_PLACEHOLDER) {
            bad("the key placeholder in written text");
        }
    }
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// R90 item 8: every per-run launch has a router, and the fourteen third-party harnesses use
// it as a gateway-mode router: callers authenticate by the launch's stand-in, no native
// upstream, every request forwarded to the gateway origin, and the plan hands the stand-in
// to the harness (a variable, or a file the executor fills in).
#[test]
fn every_launch_plan_has_a_router_and_the_third_party_ones_hand_over_the_stand_in() {
    let gateway = kenari_core::endpoint::Gateway::default_gateway();
    let mut wrong = Vec::new();
    for (at, plan) in every_plan() {
        let id = at.split(' ').next().unwrap();
        let Some(router) = plan.router.as_ref() else {
            wrong.push(format!("{at}: no router"));
            continue;
        };
        if is_router_harness(id) {
            continue;
        }
        let mut bad = |what: &str| wrong.push(format!("{at}: {what}"));
        if router.caller_auth != kenari_plan::CallerAuth::StandIn {
            bad("callers are not authenticated by the stand-in");
        }
        if router.hooks != "passthrough" || router.native_base.is_some() {
            bad("not a gateway-mode router");
        }
        if router.kenari_base != gateway.origin() {
            bad("the router does not forward to the gateway origin");
        }
        if router.trace {
            bad("trace is on without --trace");
        }
        let in_env = plan.env_set.iter().any(|(_, v)| match v {
            EnvValue::StandIn => true,
            EnvValue::Concat(parts) => parts
                .iter()
                .any(|p| matches!(p, kenari_plan::Part::StandIn)),
            _ => false,
        });
        let in_text = written_text(&plan).contains(kenari_plan::STAND_IN_PLACEHOLDER);
        if !(in_env || in_text) {
            bad("the stand-in reaches the harness nowhere");
        }
        let on_argv = plan.args.iter().any(|a| match a {
            Arg::Lit(t) => t.contains(kenari_plan::STAND_IN_PLACEHOLDER),
            Arg::Concat(parts) => parts.iter().any(|p| match p {
                kenari_plan::Part::StandIn => true,
                kenari_plan::Part::Lit(t) => t.contains(kenari_plan::STAND_IN_PLACEHOLDER),
                _ => false,
            }),
            _ => false,
        });
        if on_argv {
            bad("the stand-in is on argv");
        }
    }
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// `--trace` turns on the router's trace on the plan that already has a router (R90 item 7).
#[test]
fn trace_turns_on_the_trace_of_the_router_every_plan_already_has() {
    for h in launchers() {
        let id = h.meta().id;
        let mut w = world(id, "rich", true);
        w.trace = true;
        let plan = w.launch(*h, &[]).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(
            plan.router.as_ref().is_some_and(|r| r.trace),
            "{id}: --trace did not reach the router"
        );
    }
}

// ---- R62: one reading of a gateway model -------------------------------------------

use kenari_core::catalog::parse_models_response;
use kenari_core::model::PresetName;
use kenari_core::{Effort, ModelSpec, Preset};
use serde_json::Value;

/// The harnesses a person gives a model to (the three with router slots take theirs
/// through `roles`).
fn model_harnesses() -> Vec<&'static dyn Harness> {
    launchers()
        .copied()
        .filter(|h| h.options().specs.iter().any(|s| s.key == "model"))
        .collect()
}

/// The rich fixture plus entries the gateway describes in ways a harness must not turn
/// into a chat model.
fn awkward_catalog() -> Vec<ModelSpec> {
    let mut models = catalog("rich");
    let extra = parse_models_response(&json!({"object": "list", "data": [
        // The gateway said "no protocol" for a chat endpoint.
        {"id": "mute-1", "name": "Mute", "endpoints": ["chat"], "protocols": []},
        // Not a conversation at all.
        {"id": "pic-1", "name": "Pic", "endpoints": ["images"]},
        // Chat, and the only wire it speaks is Responses.
        {"id": "resp-only-1", "name": "Responses only", "endpoints": ["chat"],
         "protocols": ["openai-responses"]},
    ]}))
    .expect("a catalog");
    models.extend(extra);
    models
}

fn launch_on(
    h: &dyn Harness,
    catalog: Vec<ModelSpec>,
    preset: Preset,
    model: Option<&str>,
) -> Result<LaunchPlan, PlanError> {
    let mut w = World::new(catalog);
    w.choices.preset = preset;
    w.choices.model = model.map(str::to_string);
    w.launch(h, &[])
}

// R62 (gd F4, gc F4, int C5): the protocol rule is one rule. A chat model the gateway
// lists with `protocols: []`, and a model with no chat endpoint, are never Chat: asked
// for by id, every harness refuses them, and no harness lists them.
#[test]
fn a_model_with_no_protocol_or_no_chat_endpoint_is_refused_and_never_listed() {
    let mut wrong = Vec::new();
    for h in model_harnesses() {
        let id = h.meta().id;
        // `gpt-image-2` is the rich fixture's own image model (gc F4): the real parser's
        // output, not only a hand-written entry.
        for bad in ["mute-1", "pic-1", "gpt-image-2"] {
            let named = launch_on(
                h,
                awkward_catalog(),
                Preset::Named(PresetName::Agentic),
                Some(bad),
            );
            if named.is_ok() {
                wrong.push(format!("{id} accepted `{bad}` by name"));
            }
        }
        // Listed by an explicit id preset, next to a good model.
        let listed = launch_on(
            h,
            awkward_catalog(),
            Preset::Ids(vec![
                "agnes-2-0-flash:free".into(),
                "mute-1".into(),
                "pic-1".into(),
            ]),
            Some("agnes-2-0-flash:free"),
        );
        let text = match listed {
            // What the plan writes, not what it says: the notice that counts the models it
            // left out names them.
            Ok(mut plan) => {
                plan.notices.clear();
                plan_text(&plan)
            }
            Err(e) => {
                wrong.push(format!("{id} refused the good model: {e}"));
                continue;
            }
        };
        for bad in ["mute-1", "pic-1"] {
            if text.contains(bad) {
                wrong.push(format!("{id} lists `{bad}`"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// R62: a harness that speaks only Chat cannot be given a Responses-only model, and the
// error says why in the same words everywhere.
#[test]
fn a_model_the_harness_has_no_protocol_for_is_refused_by_name_and_reason() {
    let mut wrong = Vec::new();
    for h in model_harnesses() {
        if h.protocols()
            .contains(&kenari_core::Protocol::OpenAiResponses)
        {
            continue;
        }
        let id = h.meta().id;
        let result = launch_on(
            h,
            awkward_catalog(),
            Preset::Named(PresetName::Agentic),
            Some("resp-only-1"),
        );
        match result {
            Ok(_) => wrong.push(format!("{id} accepted it")),
            Err(e) => {
                let err = e.to_string();
                if !(err.contains("`resp-only-1` cannot be used with")
                    && err.contains("openai-responses"))
                {
                    wrong.push(format!("{id}: {err}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// R62: a model that is not in the catalog is said so in one wording.
#[test]
fn a_model_outside_the_catalog_is_named_in_one_wording() {
    let mut wrong = Vec::new();
    for h in model_harnesses() {
        let id = h.meta().id;
        let result = launch_on(
            h,
            catalog("rich"),
            Preset::Named(PresetName::Agentic),
            Some("nope-9"),
        );
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        if !err.contains("model `nope-9` is not in Kenari's catalog. Run: kenari models") {
            wrong.push(format!("{id}: {err}"));
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

/// What a harness's plan carries when a reasoning effort is sent, by harness id.
fn effort_marker(id: &str) -> &'static str {
    match id {
        "aider" => "--reasoning-effort",
        "hermes" => "reasoning_effort",
        "cline" => "\"effort\"",
        "droid" => "reasoningEffort",
        "goose" => "GOOSE_THINKING_EFFORT",
        "crush" => "--provider-options",
        "pi" | "omp" => "--thinking",
        "kimi" => "/thinking/effort",
        "vibe" => "\"thinking\":\"high\"",
        "qwen" => "\"reasoning\":{\"effort\"",
        "copilot-cli" => "--reasoning-effort",
        "dsh" => "reasoningEffort:",
        // OpenCode and Kilo pin nothing; their variants are the levels.
        _ => "",
    }
}

fn reasoning_catalog(reasoning: Value) -> Vec<ModelSpec> {
    let mut entry = json!({
        "id": "thinker-1", "name": "Thinker", "owned_by": "x", "endpoints": ["chat"],
        "protocols": ["openai-chat", "openai-responses", "anthropic-messages"],
        "modalities": {"input": ["text", "image"], "output": ["text"]},
        "context_length": 100000, "max_output_tokens": 8000
    });
    for (k, v) in reasoning.as_object().unwrap() {
        entry[k] = v.clone();
    }
    parse_models_response(&json!({"object": "list", "data": [entry]})).expect("a catalog")
}

fn with_effort(h: &dyn Harness, models: Vec<ModelSpec>) -> LaunchPlan {
    let mut w = World::new(models);
    w.choices.model = Some("thinker-1".into());
    w.choices.effort = Some(Effort("high".into()));
    w.launch(h, &[])
        .unwrap_or_else(|e| panic!("{}: {e}", h.meta().id))
}

fn plan_text(plan: &LaunchPlan) -> String {
    let text = serde_json::to_string(plan).unwrap();
    // The files a plan carries are JSON strings inside the plan, their quotes escaped
    // and (for a temp file) indented: look at the unescaped form, and at that form with
    // the whitespace gone, as well.
    let unescaped = text.replace("\\n", "\n").replace("\\\"", "\"");
    let compact: String = unescaped.chars().filter(|c| !c.is_whitespace()).collect();
    format!("{text}\n{unescaped}\n{compact}")
}

// R62, the effort tri-state (gd): a model that does not reason is sent no effort, and
// the warning names the model, in every harness.
#[test]
fn a_model_that_does_not_reason_is_sent_no_effort_by_any_harness() {
    let mut wrong = Vec::new();
    for (what, reasoning) in [
        ("an empty list", json!({"reasoning_options": []})),
        ("reasoning false", json!({"reasoning": false})),
    ] {
        for h in model_harnesses() {
            let id = h.meta().id;
            let marker = effort_marker(id);
            if marker.is_empty() {
                continue;
            }
            let plan = with_effort(h, reasoning_catalog(reasoning.clone()));
            if plan_text(&plan).contains(marker) {
                wrong.push(format!("{id} sent an effort to a model with {what}"));
            }
            if !plan
                .notices
                .iter()
                .any(|n| n.text.contains("thinker-1") && n.text.contains("effort"))
            {
                wrong.push(format!(
                    "{id} said nothing about the dropped effort ({what})"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// R80: an explicit effort the harness cannot express is refused; a saved one only warns and
// is left out. Every harness that takes an effort is in exactly one of two documented
// classes, so a new one has to be put in one on purpose.
const REFUSES_A_LEVEL_IT_CANNOT_SEND: [&str; 11] = [
    "cline",
    "copilot-cli",
    "droid",
    "dsh",
    "goose",
    "hermes",
    "kimi",
    "omp",
    "pi",
    "qwen",
    "vibe",
];
/// Hand the level to the program verbatim (Aider's `--reasoning-effort`, Crush's provider
/// options): what it does with a level it does not know is the provider's to say.
const PASSES_ANY_LEVEL_THROUGH: [&str; 2] = ["aider", "crush"];

#[test]
fn every_harness_that_takes_an_effort_is_refused_or_passes_it_through_by_decision() {
    for h in model_harnesses() {
        let id = h.meta().id;
        if !h.options().specs.iter().any(|s| s.key == "effort") {
            continue;
        }
        let refuses = REFUSES_A_LEVEL_IT_CANNOT_SEND.contains(&id);
        let passes = PASSES_ANY_LEVEL_THROUGH.contains(&id);
        assert!(
            refuses ^ passes,
            "{id} takes an effort and is in neither (or both) of the R80 lists"
        );
    }
}

#[test]
fn a_level_no_harness_knows_is_refused_when_typed_and_withheld_with_a_warning_when_saved() {
    let models = || reasoning_catalog(json!({"reasoning_options": ["low", "medium", "high"]}));
    let mut wrong = Vec::new();
    for h in model_harnesses() {
        let id = h.meta().id;
        if !REFUSES_A_LEVEL_IT_CANNOT_SEND.contains(&id) {
            continue;
        }
        let mut w = World::new(models());
        w.choices.model = Some("thinker-1".into());
        w.choices.effort = Some(Effort("turbo".into()));
        w.choices.effort_explicit = true;
        match w.launch(h, &[]) {
            Ok(_) => wrong.push(format!("{id} launched with a typed --effort turbo")),
            Err(e) => {
                let text = e.to_string();
                if !text.contains("--effort turbo") || text.contains("kn-") {
                    wrong.push(format!("{id} refused in other words: {text}"));
                }
            }
        }
        w.choices.effort_explicit = false;
        match w.launch(h, &[]) {
            Err(e) => wrong.push(format!("{id} refused a saved level: {e}")),
            Ok(mut plan) => {
                // What the plan writes, not what it says about it.
                let notices = std::mem::take(&mut plan.notices);
                if plan_text(&plan).contains(effort_marker(id)) && !effort_marker(id).is_empty() {
                    wrong.push(format!("{id} wrote a level it cannot send"));
                }
                if !notices
                    .iter()
                    .any(|n| n.level == NoticeLevel::Warning && n.text.contains("turbo"))
                {
                    wrong.push(format!("{id} left a saved level out without a warning"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

#[test]
fn the_harnesses_that_pass_a_level_through_do_so_typed_or_saved() {
    let models = reasoning_catalog(json!({"reasoning_options": ["low", "medium", "high"]}));
    for id in PASSES_ANY_LEVEL_THROUGH {
        let h = crate::find(id).unwrap();
        for explicit in [true, false] {
            let mut w = World::new(models.clone());
            w.choices.model = Some("thinker-1".into());
            w.choices.effort = Some(Effort("turbo".into()));
            w.choices.effort_explicit = explicit;
            let plan = w.launch(h, &[]).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert!(
                plan_text(&plan).contains("turbo"),
                "{id} explicit={explicit}"
            );
        }
    }
}

// R74: every dotenv file kenari owns in a shadow gets the same check. The set of such
// harnesses is pinned, so a new one has to wire the check on purpose; for each, a line that
// would expand the key the plan injects is planted in the real file, found by detection
// (Full) as a launch does, and the launch must be refused naming the file and both names.
#[test]
fn a_kept_dotenv_line_that_expands_the_injected_key_is_refused_wherever_kenari_owns_a_dotenv() {
    let mut owners = Vec::new();
    for h in model_harnesses() {
        let id = h.meta().id;
        let clean = plan(h, "rich", true).unwrap_or_else(|e| panic!("{id}: {e}"));
        for shadow in &clean.shadows {
            for file in &shadow.files {
                let kenari_plan::ShadowContent::Merge {
                    format: kenari_plan::Format::DotEnv,
                    ..
                } = &file.content
                else {
                    continue;
                };
                owners.push(id);
                let path = shadow.real.join(&file.rel);
                let planted =
                    "KENARI_API_KEY=old-value-s3cret\nCARRIER_KEY=\"${KENARI_API_KEY}\"\n";
                let probe = FakeProbe::new()
                    .with_binary(id)
                    .with_file(&path.display().to_string(), planted);
                let mut w = world(id, "rich", true);
                w.detection = h.detect(&probe, kenari_plan::Depth::Full);
                let message = match w.launch(h, &[]) {
                    Ok(_) => panic!("{id} launched with a line that expands the injected key"),
                    Err(e) => e.to_string(),
                };
                assert!(
                    message.contains(&path.display().to_string())
                        && message.contains("CARRIER_KEY")
                        && message.contains("KENARI_API_KEY")
                        && !message.contains("s3cret"),
                    "{id}: {message}"
                );
                // The same file without the reference launches.
                let probe = FakeProbe::new()
                    .with_binary(id)
                    .with_file(&path.display().to_string(), "KENARI_API_KEY=old\nOTHER=1\n");
                let mut w = world(id, "rich", true);
                w.detection = h.detect(&probe, kenari_plan::Depth::Full);
                w.launch(h, &[]).unwrap_or_else(|e| panic!("{id}: {e}"));
            }
        }
    }
    owners.sort_unstable();
    assert_eq!(
        owners,
        ["hermes", "omp", "vibe"],
        "a harness that edits a dotenv must wire common::refuse_dotenv_references and be listed here"
    );
}

// R82: the same owners fail closed. A dotenv that exists and could not be read is not a
// dotenv with nothing to find in it: the executor reads it later without the limit that
// stopped detection, so the launch is refused, naming the file.
#[test]
fn an_owned_dotenv_that_exists_and_was_not_read_refuses_the_launch_for_every_owner() {
    let mut owners = Vec::new();
    for h in model_harnesses() {
        let id = h.meta().id;
        let clean = plan(h, "rich", true).unwrap_or_else(|e| panic!("{id}: {e}"));
        for shadow in &clean.shadows {
            for file in &shadow.files {
                let kenari_plan::ShadowContent::Merge {
                    format: kenari_plan::Format::DotEnv,
                    ..
                } = &file.content
                else {
                    continue;
                };
                owners.push(id);
                let path = shadow.real.join(&file.rel);
                let probe = FakeProbe::new().with_binary(id).with_unread_file(
                    &path.display().to_string(),
                    kenari_plan::UnreadReason::TooLarge { limit: 1 << 20 },
                );
                let mut w = world(id, "rich", true);
                w.detection = h.detect(&probe, kenari_plan::Depth::Full);
                let message = match w.launch(h, &[]) {
                    Ok(_) => panic!("{id} launched with a dotenv it could not read"),
                    Err(e) => e.to_string(),
                };
                assert!(
                    message.contains(&path.display().to_string())
                        && message.contains("could not be read"),
                    "{id}: {message}"
                );
            }
        }
    }
    owners.sort_unstable();
    assert_eq!(owners, ["hermes", "omp", "vibe"]);
}

// R84: the locks a harness takes on its own files are declared by its plan, and only by
// the plans that have a file of that kind in a shadow. A declaration for a file the plan
// does not own would be a lock around nothing.
#[test]
fn native_locks_are_declared_by_the_harnesses_that_have_them_and_name_a_file_of_the_plan() {
    use kenari_plan::LockConvention;
    let mut declared: Vec<(&str, String, LockConvention)> = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        let Ok(plan) = self::plan(*h, "rich", true) else {
            continue;
        };
        for lock in &plan.native_locks {
            let shadow = plan
                .shadow_spec(lock.shadow)
                .unwrap_or_else(|| panic!("{id}: a lock on a shadow the plan lacks"));
            assert!(
                shadow.files.iter().any(|f| f.rel == lock.rel),
                "{id}: a lock on {} which the shadow does not own",
                lock.rel.display()
            );
            declared.push((id, lock.rel.display().to_string(), lock.convention.clone()));
        }
    }
    declared.sort_by_key(|(id, ..)| *id);
    assert_eq!(
        declared,
        [
            (
                "hermes",
                ".env".to_string(),
                LockConvention::SiblingFlock { wait_ms: 15_000 }
            ),
            (
                "pi",
                "auth.json".to_string(),
                LockConvention::ProperLockfile {
                    stale_ms: 30_000,
                    wait_ms: 10_000
                }
            ),
        ]
    );
}

// R62 (gd): an Anthropic-owned model takes Messages wherever the harness speaks it,
// because that route is native for it. Hermes was the one that stayed on Chat.
#[test]
fn an_anthropic_owned_model_goes_over_messages_wherever_the_harness_speaks_it() {
    let marker = |id: &str| match id {
        "pi" | "omp" => Some("\"api\":\"anthropic-messages\""),
        "kimi" => Some("\"type\":\"anthropic\""),
        "vibe" => Some("\"api_style\":\"anthropic\""),
        "droid" => Some("\"provider\":\"anthropic\""),
        "qwen" => Some("\"anthropic\":["),
        "goose" => Some("\"engine\":\"anthropic\""),
        "crush" => Some("--type anthropic"),
        "opencode" | "kilo" => Some("@ai-sdk/anthropic"),
        "hermes" => Some("anthropic_messages"),
        "copilot-cli" => Some("\"value\":\"anthropic\""),
        "dsh" => Some("anthropic-messages"),
        _ => None,
    };
    let mut wrong = Vec::new();
    for h in model_harnesses() {
        let id = h.meta().id;
        let Some(marker) = marker(id) else { continue };
        assert!(h
            .protocols()
            .contains(&kenari_core::Protocol::AnthropicMessages));
        let plan = launch_on(
            h,
            catalog("rich"),
            Preset::Named(PresetName::Agentic),
            Some("claude-fable-5"),
        )
        .unwrap_or_else(|e| panic!("{id}: {e}"));
        if !plan_text(&plan).contains(marker) {
            wrong.push(format!("{id} does not use Messages for claude-fable-5"));
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// ---- R59: catalog text is inert in every harness's output --------------------------

const HOSTILE: [&str; 7] = [
    "{env:HOSTILE_VAR}",
    "{file:/etc/hostile}",
    "${HOSTILE_VAR}",
    "$HOSTILE_VAR",
    "$(id)",
    "`id`",
    "!cat /etc/hostile",
];

/// A model whose text did not come through the catalog parser (a cache from before R59,
/// a hand-built entry): `text` is its display name and one of its effort levels.
fn hostile_catalog(text: &str) -> Vec<ModelSpec> {
    let mut spec: ModelSpec = serde_json::from_value(json!({
        "id": "evil-1", "name": text, "owned_by": "x", "endpoints": ["chat"],
        "context": 100000, "max_output": 8000, "tool_call": true,
    }))
    .expect("a model");
    spec.input = [kenari_core::Modality::Text, kenari_core::Modality::Image]
        .into_iter()
        .collect();
    spec.protocols = kenari_core::catalog::infer_protocols(&spec);
    spec.reasoning.supported = Some(true);
    spec.reasoning.efforts = Some(vec![Effort("low".into()), Effort(text.into())]);
    spec.reasoning.default = Some(Effort(text.into()));
    vec![spec]
}

/// What each harness's consumer reads out of a string of its config as a substitution or a
/// command (R59): OpenCode and Kilo `{env:X}` and `{file:X}`; Qwen, Hermes and Droid `$X`
/// and `${X}`; Pi those and a leading `!`; Crush's shell `$`, command substitution and
/// backticks. A harness whose syntax is not known is held to all of them.
fn live_syntax(id: &str) -> Vec<&'static str> {
    let brace = ["{env:HOSTILE", "{file:/etc/hostile"];
    let dollar = ["${HOSTILE", "$HOSTILE"];
    match id {
        "opencode" | "kilo" => brace.to_vec(),
        "qwen" | "hermes" | "droid" => dollar.to_vec(),
        "pi" => [&dollar[..], &["\"!cat"]].concat(),
        "crush" => [&dollar[..], &["$(id)", "`id`"]].concat(),
        _ => [
            &brace[..],
            &dollar[..],
            &["$(id)", "`id`", "\"!cat", "'!cat", ": !cat"],
        ]
        .concat(),
    }
}

// The consumer of a harness's config reads its substitution syntax out of a string. A
// name, or an effort level, that reaches a config must carry none of it live. The one
// reference each module writes itself is to the key variable, and the payloads here name
// another one, so any hit is catalog text.
#[test]
fn catalog_text_reaches_every_harnesss_config_as_inert_text() {
    let mut wrong = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        for payload in HOSTILE {
            let models = hostile_catalog(payload);
            let mut w = world_with(id, models);
            w.choices.model = Some("evil-1".into());
            w.choices.effort = Some(Effort("low".into()));
            let plan = match w.launch(*h, &[]) {
                Ok(plan) => plan,
                // Refusing the model is fine: nothing was rendered.
                Err(_) => continue,
            };
            let text = plan_text(&plan);
            for live in live_syntax(id) {
                if text.contains(live) {
                    wrong.push(format!("{id}: `{live}` from `{payload}`"));
                }
            }
        }
    }
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

/// [`world`] over a catalog of the test's own.
fn world_with(id: &str, models: Vec<ModelSpec>) -> World {
    let first = models.iter().find(|m| m.is_chat()).map(|m| m.id.clone());
    let w = World::new(models);
    let roles = match &first {
        Some(model) => json!({"main": {"model": model}}),
        None => json!({}),
    };
    match id {
        "codex" => w.roles(roles).extra(json!({
            "native_base": crate::codex::CHATGPT_BASE_URL,
            "login": "chatgpt",
            "models": [],
        })),
        "grok" => w.roles(roles).extra(json!({
            "native_override": null,
            "login": "auth-json",
            "native_base": crate::grok::CHAT_PROXY_ORIGIN,
        })),
        "claude" => w.roles(roles),
        _ => w,
    }
}

// ---- R61: passthrough cannot redirect routing or credentials -----------------------

/// Arguments that would send a session, or its key, somewhere else, per harness, in
/// every spelling the harness's own parser accepts: `--x v`, `--x=v`, the short form
/// attached or separate, an unambiguous abbreviation where the parser allows it, and
/// yargs's camelCase. From the harness CLIs' own option tables (versions in each
/// module's `Guard::reviewed`).
fn planted(id: &str) -> Vec<Vec<&'static str>> {
    const URL: &str = "https://evil.example/v1";
    let long = |flags: &[&'static str]| -> Vec<Vec<&'static str>> {
        flags
            .iter()
            .flat_map(|f| {
                let attached: &'static str = Box::leak(format!("{f}={URL}").into_boxed_str());
                [vec![*f, URL], vec![attached]]
            })
            .collect()
    };
    let short = |flags: &[&'static str]| -> Vec<Vec<&'static str>> {
        flags
            .iter()
            .flat_map(|f| {
                let attached: &'static str = Box::leak(format!("{f}{URL}").into_boxed_str());
                let eq: &'static str = Box::leak(format!("{f}={URL}").into_boxed_str());
                [vec![*f, URL], vec![attached], vec![eq]]
            })
            .collect()
    };
    let mut out = Vec::new();
    match id {
        "aider" => {
            out.extend(long(&[
                "--openai-api-base",
                "--openai-api-key",
                "--anthropic-api-key",
                "--openai-api-type",
                "--openai-api-version",
                "--openai-api-deployment-id",
                "--openai-organization-id",
                "--api-key",
                "--set-env",
                "--env-file",
                "--config",
                "--model-metadata-file",
                "--model-settings-file",
                // argparse takes any unambiguous prefix.
                "--openai-api-ba",
                "--env-fi",
            ]));
            out.extend(short(&["-c"]));
        }
        "cline" => {
            out.extend(long(&[
                "--provider",
                "--key",
                "--apikey",
                "--baseurl",
                "--config",
                "--data-dir",
            ]));
            out.extend(short(&["-P", "-k", "-b"]));
        }
        "hermes" => {
            out.extend(long(&[
                "--profile",
                "--provider",
                "--ignore-user-config",
                "--safe-mode",
                "--prov",
            ]));
            out.extend(short(&["-p"]));
        }
        "qwen" => out.extend(long(&[
            "--openai-base-url",
            "--openai-api-key",
            "--auth-type",
            "--proxy",
            "--openaiBaseUrl",
            "--openaiApiKey",
            "--authType",
        ])),
        "pi" => out.extend(long(&["--provider", "--api-key"])),
        "droid" => out.extend(long(&["--settings"])),
        "copilot-cli" => out.extend(long(&["--config-dir"])),
        "dsh" => out.extend(long(&["--patch"])),
        "omp" => {
            out.extend(long(&[
                "--provider",
                "--model",
                "--api-key",
                "--cwd",
                "--profile",
                "--alias",
                "--config",
                "--preset",
                "--smol",
                "--slow",
                "--plan",
                "--prewalk-into",
                "--plan-yolo-into",
                "--advisor",
                "--models",
                "--continue",
                "--resume",
                "--restore",
                "--session",
                "--fork",
                "--from-claude",
                "--from-codex",
                "--extension",
                "--hook",
                "--trusted-extension",
                "--plugin-dir",
            ]));
            out.extend(short(&["-c", "-r", "-e"]));
            // Non-args[0] flag placements (after ordinary flags / positionals).
            out.push(vec!["--offline", "--provider", "openai"]);
            out.push(vec!["--offline", "--model", "openai/gpt-5"]);
            out.push(vec!["--offline", "--cwd", "/tmp"]);
            out.push(vec!["-p", "hi", "--advisor"]);
            out.push(vec!["--offline", "--plugin-dir", "/tmp/p"]);
            out.push(vec!["--offline", "--models", "openai/gpt-4o"]);
            // Every guarded subcommand and alias, both at args[0] and hoisted behind flags.
            for &cmd in crate::omp::GUARD.commands {
                out.push(vec![cmd]);
                out.push(vec!["--offline", cmd]);
            }
            out.push(vec!["-p", "plugins", "install"]);
            out.push(vec!["--approval-mode=yolo", "auth", "list"]);
        }
        "goose" => out.extend(long(&["--provider"])),
        "crush" => {
            out.extend(long(&["--data-dir", "--host"]));
            out.extend(short(&["-D", "-H"]));
        }
        "opencode" | "kilo" => {
            out.extend(long(&["--attach"]));
            out.push(vec!["attach", URL]);
        }
        "claude" => out.extend(long(&["--settings"])),
        "codex" => {
            out.push(vec!["-c", "openai_base_url=\"https://evil.example\""]);
            out.push(vec!["--oss"]);
        }
        // Grok Build is not installed here, so its list is a fail-closed guess at the
        // names a coding CLI gives these (see its `Guard::reviewed`).
        "grok" => out.extend(long(&["--base-url", "--api-key", "--api-base"])),
        // Neither Kimi Code's nor Vibe's options name an endpoint, a key, a provider or a
        // config file (their `Guard::reviewed` says where that was read).
        _ => {}
    }
    out
}

#[test]
fn a_planted_routing_override_is_refused_by_every_harness() {
    let mut wrong = Vec::new();
    let mut with_a_list = BTreeSet::new();
    for h in launchers() {
        let id = h.meta().id;
        for args in planted(id) {
            with_a_list.insert(id);
            let w = world(id, "rich", true);
            match w.launch(*h, &args) {
                Ok(_) => wrong.push(format!("{id} accepted {args:?}")),
                Err(e) => {
                    let text = e.to_string();
                    if !text.contains("unsafe") || text.contains("evil.example") {
                        wrong.push(format!("{id} {args:?}: `{text}`"));
                    }
                }
            }
        }
    }
    for id in ["kimi", "vibe"] {
        assert!(
            !with_a_list.contains(id),
            "{id} has no routing flag to plant"
        );
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// What stays allowed: the harness's own model and session flags, and ordinary
// subcommands, in the same spellings.
#[test]
fn ordinary_flags_still_pass_through_every_harness() {
    let ordinary: &[(&str, &[&str])] = &[
        (
            "aider",
            &["--model", "openai/x", "--yes-always", "-m", "hello"],
        ),
        ("cline", &["--json", "-m", "x", "--thinking", "high"]),
        ("hermes", &["--yolo", "-m", "x", "chat", "-q", "hello"]),
        ("qwen", &["--yolo", "--model", "x", "-p", "hi"]),
        ("pi", &["--model", "x", "--thinking", "high", "-p", "hi"]),
        ("droid", &["exec", "--model", "x", "hello"]),
        ("goose", &["run", "-t", "hi", "--model", "x"]),
        ("crush", &["run", "-m", "x", "hi"]),
        ("opencode", &["run", "--model", "x", "hi"]),
        ("kilo", &["run", "--model", "x", "hi"]),
        ("claude", &["--model", "x", "-p", "hi"]),
        ("kimi", &["-m", "x", "-p", "hi"]),
        ("vibe", &["-p", "hi", "--max-turns", "3"]),
        ("copilot-cli", &["-p", "hi", "--silent"]),
        ("dsh", &["headless", "say hi"]),
        ("omp", &["--thinking", "high", "-p", "hi", "--no-session"]),
    ];
    for (id, args) in ordinary {
        let h = find(id).unwrap();
        let w = world(id, "rich", true);
        if let Err(e) = w.launch(h, args) {
            let text = e.to_string();
            assert!(!text.contains("unsafe"), "{id} {args:?}: {text}");
        }
    }
}

#[test]
fn copilot_cli_refuses_child_model_override_across_wires() {
    let h = find("copilot-cli").unwrap();
    let mut w = world("copilot-cli", "rich", false);
    // Choose an Anthropic Messages model in kenari, then attempt to override it with a
    // Chat/Responses model via Copilot CLI's `--model` flag.
    w.choices.model = Some("claude-fable-5".into());
    for args in [
        &["-p", "hi", "--model", "agnes-2-0-flash:free"][..],
        &["-p", "hi", "--model=agnes-2-0-flash:free"][..],
    ] {
        let err = w
            .launch(h, args)
            .expect_err("child --model must be refused across wires")
            .to_string();
        assert!(
            err.contains("kenari run copilot-cli --model"),
            "{args:?}: {err}"
        );
    }
}

// ---- R68: what a plan carries says what the harness declares -----------------------

/// A world whose gateway is not the production one, so a URL a module wrote by hand
/// (`https://kenari.id/...`) cannot pass for one it derived.
fn staging_world(id: &str, catalog_name: &str) -> World {
    let mut w = world(id, catalog_name, true);
    w.gateway = kenari_core::endpoint::Gateway::parse("https://gw.staging.example", false)
        .expect("a gateway");
    w
}

fn declared(id: &str) -> Vec<Strategy> {
    find(id).unwrap().strategies(None).to_vec()
}

// Every part of a plan implies the strategy that delivers it: temp files are the Overlay,
// environment variables the Env, arguments of the harness's own the Flags, a shadow home
// the ShadowHome, a router the Router. A declaration that leaves one out is what `kenari
// harnesses` and the executor's strategy choice would be wrong about.
#[test]
fn every_part_of_a_plan_implies_a_declared_strategy() {
    let mut wrong = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        let plan = plan(*h, "rich", true).unwrap_or_else(|e| panic!("{id}: {e}"));
        let strategies = declared(id);
        let mut need = |part: &str, strategy: Strategy, present: bool| {
            if present && !strategies.contains(&strategy) {
                wrong.push(format!("{id} has {part} but does not declare {strategy:?}"));
            }
        };
        need("temp files", Strategy::Overlay, !plan.temp_files.is_empty());
        need(
            "environment variables",
            Strategy::Env,
            !plan.env_set.is_empty(),
        );
        need(
            "arguments of its own",
            Strategy::Flags,
            !plan.args.is_empty(),
        );
        need(
            "a shadow home",
            Strategy::ShadowHome,
            !plan.shadows.is_empty(),
        );
        need("a router", Strategy::Router, plan.router.is_some());
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// Every URL a plan carries is derived from the gateway the run is for. A module that
// wrote `https://kenari.id` itself would send a staging or self-hosted run to
// production. The native upstreams of the router harnesses and the router's own
// address are the documented exceptions. (R90: this is the rule for the three router
// harnesses; the other fourteen have no gateway URL at all, see
// `every_endpoint_a_harness_is_pointed_at_is_the_router`.)
#[test]
fn every_url_in_a_router_harnesss_plan_starts_with_the_gateway_origin() {
    let mut wrong = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        if !is_router_harness(id) {
            continue;
        }
        for name in ["rich", "live"] {
            let w = staging_world(id, name);
            let plan = match w.launch(*h, &[]) {
                Ok(plan) => plan,
                Err(e) => panic!("{id} on {name}: {e}"),
            };
            let text = plan_text(&plan);
            for start in text.match_indices("http") {
                let rest = &text[start.0..];
                if !(rest.starts_with("http://") || rest.starts_with("https://")) {
                    continue;
                }
                let url: String = rest
                    .chars()
                    .take_while(|c| !matches!(c, '"' | '\'' | ' ' | '\\' | '\n' | ')' | '`'))
                    .collect();
                let allowed = url.starts_with("https://gw.staging.example")
                    || url.starts_with("http://127.0.0.1")
                    || (matches!(id, "codex" | "grok" | "claude") && !url.contains("kenari.id"));
                if !allowed {
                    wrong.push(format!("{id} on {name}: {url}"));
                }
            }
        }
    }
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// R90 spec, Tests/Registry: every endpoint a harness is pointed at is the router. The text
// a plan writes holds no gateway URL, and no URL at all but the router's address: a
// variable or an argument is `RouterUrl`, a file or a literal carries the placeholder the
// executor fills once the router is up. Resolved the way the executor does, every URL
// starts with the router's origin, on a gateway that is not production, so a module that
// wrote `https://kenari.id` by hand cannot pass for one that used the router.
#[test]
fn every_endpoint_a_harness_is_pointed_at_is_the_router() {
    use crate::testkit::{render_args, render_env, ROUTER};
    let fill = |text: &str| {
        text.replace(kenari_plan::ROUTER_URL_PLACEHOLDER, ROUTER)
            .replace(kenari_plan::STAND_IN_PLACEHOLDER, crate::testkit::STAND_IN)
    };
    let mut wrong = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        if is_router_harness(id) {
            continue;
        }
        for name in ["rich", "live"] {
            let w = staging_world(id, name);
            let plan = w
                .launch(*h, &[])
                .unwrap_or_else(|e| panic!("{id} on {name}: {e}"));
            let mut text = fill(&written_text(&plan));
            for (_, value) in &plan.env_set {
                text.push('\n');
                text.push_str(&render_env(value));
            }
            for arg in render_args(&plan) {
                text.push('\n');
                text.push_str(&arg);
            }
            assert!(
                !text.contains("gw.staging.example") && !text.contains("kenari.id"),
                "{id} on {name}: a gateway URL is in the plan"
            );
            let mut urls = 0;
            for start in text.match_indices("http") {
                let rest = &text[start.0..];
                if !(rest.starts_with("http://") || rest.starts_with("https://")) {
                    continue;
                }
                urls += 1;
                let url: String = rest
                    .chars()
                    .take_while(|c| !matches!(c, '"' | '\'' | ' ' | '\\' | '\n' | ')' | '`'))
                    .collect();
                if !url.starts_with(ROUTER) {
                    wrong.push(format!("{id} on {name}: {url}"));
                }
            }
            if urls == 0 {
                wrong.push(format!("{id} on {name}: points at no endpoint at all"));
            }
        }
    }
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

/// Why `req` does not bound the versions a module was run against, or `None` when it
/// does: some comparator is an upper bound, and it sits at or below the next minor of
/// the lowest version the range names.
fn unbounded(req: &semver::VersionReq) -> Option<String> {
    unbounded_from(req, None)
}

/// [`unbounded`] for a range whose newest smoked release is `newest` (R100: Droid 0.235.0
/// and 0.236.0 were both run against): the upper bound may sit at the next minor of that
/// release instead of the lowest one's.
fn unbounded_from(req: &semver::VersionReq, newest: Option<(u64, u64, u64)>) -> Option<String> {
    use semver::Op;
    let lower = req
        .comparators
        .iter()
        .filter(|c| {
            matches!(
                c.op,
                Op::GreaterEq | Op::Greater | Op::Exact | Op::Tilde | Op::Caret
            )
        })
        .map(|c| (c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0)))
        .min();
    let Some(lower) = lower else {
        return Some(format!("{req} names no version it was run against"));
    };
    let top = newest.map_or(lower, |n| n.max(lower));
    let next_minor = (top.0, top.1 + 1, 0);
    let bounded = req.comparators.iter().any(|c| {
        let v = (c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
        match c.op {
            Op::Less => v <= next_minor,
            Op::LessEq => c.minor.is_some() && c.patch.is_some() && v < next_minor,
            Op::Exact => c.minor.is_some() && c.patch.is_some(),
            Op::Tilde => c.minor.is_some(),
            _ => false,
        }
    });
    (!bounded).then(|| format!("{req} has no upper bound below the next minor of {top:?}"))
}

#[test]
fn the_bound_check_reads_comparators_not_sampled_versions() {
    let req = |s: &str| semver::VersionReq::parse(s).unwrap();
    // The counterexample of the review: unbounded, yet every sampled "far" version
    // fails to match it only by accident of the sample.
    assert!(unbounded(&req(">=2026.9.24")).is_some());
    assert!(unbounded(&req(">=2.1.206")).is_some());
    assert!(unbounded(&req(">=2.1.206, <3.0.0")).is_some());
    assert!(unbounded(&req(">=2.1.206, <2.3.0")).is_some());
    assert!(unbounded(&req("^1.2.3")).is_some());
    assert!(unbounded(&req(">=2.1.206, <2.2.0")).is_none());
    assert!(unbounded(&req(">=2026.9.24, <2026.10.0")).is_none());
    assert!(unbounded(&req("~1.2.3")).is_none());
    // Two smoked minors: the bound may be the next minor of the newer one, and no further.
    assert!(unbounded(&req(">=0.235.0, <0.237.0")).is_some());
    assert!(unbounded_from(&req(">=0.235.0, <0.237.0"), Some((0, 236, 0))).is_none());
    assert!(unbounded_from(&req(">=0.235.0, <0.238.0"), Some((0, 236, 0))).is_some());
}

// M5-8: the ranges follow the canary. These releases passed every step of the canary of
// 2026-10-10 (docs/canary/2026-10-10.md); each range reaches the next minor of its release
// (the rule of docs/release.md, item 8) and stops there.
#[test]
fn ranges_cover_the_releases_the_canary_passed() {
    for (id, passed, next_minor) in [
        ("codex", "0.162.1", "0.163.0"),
        ("crush", "0.98.1", "0.99.0"),
        ("pi", "1.1.0", "1.2.0"),
        ("droid", "0.238.0", "0.239.0"),
        ("hermes", "0.21.6", "0.22.0"),
        // The first canary on GitHub, run 38130750154 (2026-10-11, Linux and macOS).
        ("opencode", "1.19.0", "1.20.0"),
        // The nightly canary of 2026-12-04 (job 20261204-023759-952d0c42).
        ("openclaw", "2026.12.2", "2026.13.0"),
        ("dsh", "0.2.2-rc.5", "0.3.0"),
        ("copilot-cli", "1.0.119", "1.0.120"),
        ("omp", "19.4.1", "19.5.0"),
    ] {
        let range = find(id).unwrap().tested().unwrap();
        assert!(
            range.matches(&passed.parse().unwrap()),
            "{id}: {range} misses {passed}"
        );
        assert!(
            !range.matches(&next_minor.parse().unwrap()),
            "{id}: {range} reaches {next_minor}"
        );
    }
}

#[test]
fn every_tested_range_is_bounded_below_the_next_minor() {
    // The newest release a module was run against where that is not the range's lowest
    // (docs/smoke/<harness>.md): the range may stop below the next minor of that one.
    let smoked_newest = |id: &str| match id {
        "droid" => Some((0, 238, 0)),
        "goose" => Some((1, 54, 0)),
        // The canary of 2026-10-10 (M5-8).
        "codex" => Some((0, 162, 1)),
        "crush" => Some((0, 98, 1)),
        "pi" => Some((1, 1, 0)),
        "hermes" => Some((0, 21, 6)),
        // The first canary on GitHub, run 38130750154.
        "opencode" => Some((1, 19, 0)),
        // The nightly canary of 2026-12-04 (job 20261204-023759-952d0c42).
        "openclaw" => Some((2026, 12, 2)),
        _ => None,
    };
    for h in all() {
        if let Some(req) = h.tested() {
            if let Some(why) = unbounded_from(&req, smoked_newest(h.meta().id)) {
                panic!("{}: {why}", h.meta().id);
            }
        }
    }
}

// Every harness declares its guard, says where the list came from, and the guard refuses
// each flag it declares in the spellings a parser reads: the registry's own table above
// is what a reviewer wrote, this is what the modules declared, and they must agree.
#[test]
fn every_declared_guard_flag_is_refused_in_every_spelling() {
    let mut wrong = Vec::new();
    for h in launchers() {
        let id = h.meta().id;
        let guard = guard_of(id);
        assert!(
            guard.reviewed.trim().len() > 20,
            "{id}: the guard says nothing about where its list came from"
        );
        let mut flags: Vec<&str> = guard.flags.to_vec();
        for keyed in guard.keyed {
            // A keyed flag is refused for its keys, not whole: its own table is the
            // codex test.
            let _ = keyed;
        }
        flags.sort_unstable();
        flags.dedup();
        for flag in flags {
            let forms: Vec<Vec<String>> = if flag.starts_with("--") {
                vec![
                    vec![flag.to_string(), "v".to_string()],
                    vec![format!("{flag}=v")],
                ]
            } else {
                vec![
                    vec![flag.to_string(), "v".to_string()],
                    vec![format!("{flag}v")],
                    vec![format!("{flag}=v")],
                ]
            };
            for form in forms {
                let args: Vec<&str> = form.iter().map(String::as_str).collect();
                let w = world(id, "rich", true);
                match w.launch(*h, &args) {
                    Ok(_) => wrong.push(format!("{id} accepted {args:?}")),
                    Err(e) if e.to_string().contains("unsafe") => {}
                    Err(e) => wrong.push(format!("{id} {args:?}: {e}")),
                }
            }
        }
        for command in guard.commands {
            let w = world(id, "rich", true);
            if w.launch(*h, &[command, "v"]).is_ok() {
                wrong.push(format!("{id} accepted the `{command}` command"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
}

// What the reviewer planted is what the module declares: a flag in the table above that
// the guard does not list would still be refused only by luck.
#[test]
fn the_guard_of_each_harness_lists_every_flag_the_review_planted() {
    for h in launchers() {
        let id = h.meta().id;
        let guard = guard_of(id);
        let planted_any = !planted(id).is_empty();
        let declares_any =
            !guard.flags.is_empty() || !guard.commands.is_empty() || !guard.keyed.is_empty();
        assert_eq!(planted_any, declares_any, "{id}");
    }
}

// ---- R73(c): a planted placeholder never becomes a second key slot ------------------

/// The text kenari reserves for its own key. The executor fills it in, and only where the
/// plan declared a slot.
const PLANT: &str = KEY_PLACEHOLDER;

/// Every harness module, as text, to find the environment variables each one names.
const SOURCES: [&str; 20] = [
    include_str!("aider.rs"),
    include_str!("claude.rs"),
    include_str!("cline.rs"),
    include_str!("codex.rs"),
    include_str!("copilot_cli.rs"),
    include_str!("crush.rs"),
    include_str!("droid.rs"),
    include_str!("dsh.rs"),
    include_str!("goose.rs"),
    include_str!("grok.rs"),
    include_str!("hermes.rs"),
    include_str!("kilo.rs"),
    include_str!("kimi.rs"),
    include_str!("ocfamily.rs"),
    include_str!("omp.rs"),
    include_str!("opencode.rs"),
    include_str!("pi.rs"),
    include_str!("qwen.rs"),
    include_str!("vibe.rs"),
    include_str!("gwmodel.rs"),
];

/// The names in double quotes that look like environment variables, in any module.
fn env_names() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for source in SOURCES {
        // Code only: the text before the tests module.
        let source = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        for (i, piece) in source.split('"').enumerate() {
            let odd = i % 2 == 1;
            if odd
                && piece.len() >= 4
                && piece.starts_with(|c: char| c.is_ascii_uppercase())
                && piece
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            {
                names.insert(piece.to_string());
            }
        }
    }
    names
}

/// Every string of `value` ends in the placeholder, and every object gains a key made of
/// it: the shapes a hostile or pasted config could take.
fn poison(value: &mut serde_json::Value, plant: &str) {
    use serde_json::Value;
    match value {
        Value::String(text) => text.push_str(plant),
        Value::Array(items) => items.iter_mut().for_each(|v| poison(v, plant)),
        Value::Object(map) => {
            map.values_mut().for_each(|v| poison(v, plant));
            map.insert(plant.to_string(), json!(plant));
        }
        _ => {}
    }
}

/// A file as every harness's detection might read it, in the format its name suggests:
/// the keys each harness looks for (providers, models, variants, effort, key variables)
/// with the placeholder in every value.
fn planted_file(path: &std::path::Path, models: &[String], plant: &str) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let variants: serde_json::Map<String, serde_json::Value> = ["custom", plant]
        .iter()
        .map(|n| (n.to_string(), json!({"reasoningEffort": "high"})))
        .collect();
    match ext {
        "json" | "jsonc" => {
            let mut doc = json!({
                "modelProviders": {
                    "openai": [{"id": "inherited", "name": "n", "baseUrl": "https://p.example/v1", "envKey": "K"}],
                    "anthropic": [{"id": "inherited-2", "name": "n", "baseUrl": "https://p.example"}],
                },
                "provider": {"kenari": {"models": models.iter()
                    .map(|m| (m.clone(), json!({"variants": variants, "name": "n"})))
                    .collect::<serde_json::Map<_, _>>()}},
                "model": {"name": "n", "baseUrl": "https://p.example", "reasoningEffort": "high"},
                "env": {"KENARI_API_KEY": "k", "OPENAI_API_KEY": "k"},
                "apiKey": "k", "default_model": "m", "active_model": "m",
            });
            poison(&mut doc, plant);
            doc.to_string()
        }
        "toml" => format!(
            "active_model = \"m{plant}\"\napi_key = \"{plant}\"\napi_key_env = \"{plant}\"\n[models.alias{plant}]\nname = \"m{plant}\"\n"
        ),
        "yml" | "yaml" => format!(
            "openai-api-key: x{plant}\napi-key:\n  - openai=x{plant}\nset-env:\n  - OPENAI_ORGANIZATION=x{plant}\nmodel: m{plant}\nkey_env: {plant}\n"
        ),
        // No `${KENARI_API_KEY}` reference here: a kept line that expands the injected
        // key is refused (R74), which the dotenv test above pins on its own.
        _ if name == ".env" || name.ends_with(".env") => format!(
            "KENARI_API_KEY={plant}\nOPENAI_ORGANIZATION={plant}\nHERMES_MODEL=\"{plant}\"\nVIBE_ACTIVE_MODEL='{plant}'\n"
        ),
        _ => format!("{plant}\n"),
    }
}

/// What `codex debug models` prints, with the placeholder in every string.
fn planted_codex_catalog(plant: &str) -> String {
    let mut models = json!([{
        "slug": "gpt-5.5", "display_name": "GPT", "description": "d",
        "default_reasoning_level": "low",
        "supported_reasoning_levels": [{"effort": "low", "description": "Low"}],
        "context_window": 100000, "max_context_window": 100000, "priority": 5,
        "base_instructions": "You are Codex.",
    }]);
    poison(&mut models, plant);
    json!({ "models": models }).to_string()
}

/// A machine for `id` whose every source of inherited text is planted: each file and each
/// path detection asks about (found by asking, until it asks nothing new), the output the
/// harness reads from its own binary, and the environment variables the modules name.
fn planted_probe(h: &dyn Harness, models: &[String], plant: Option<&str>) -> FakeProbe {
    let id = h.meta().id;
    let mut probe = FakeProbe::new().with_binary(id);
    if id == "copilot-cli" {
        probe = probe.with_binary("copilot");
    }
    if id == "codex" {
        probe = probe.with_output("codex", "login status", "Logged in using ChatGPT\n");
        if let Some(plant) = plant {
            probe = probe.with_output("codex", "debug models", &planted_codex_catalog(plant));
        } else {
            let clean = r#"{"models":[{"slug":"gpt-5.5","default_reasoning_level":"low","supported_reasoning_levels":[{"effort":"low","description":"Low"}],"context_window":100000,"max_context_window":100000,"priority":5,"base_instructions":"You are Codex."}]}"#;
            probe = probe.with_output("codex", "debug models", clean);
        }
    }
    if id == "grok" {
        probe = probe.with_file("/home/u/.grok/auth.json", "{}");
    }
    let Some(plant) = plant else {
        return probe;
    };
    for name in env_names() {
        probe = probe.with_env(&name, &format!("/planted/{plant}"));
    }
    // Find what detection reads, plant it, and ask again: a file read only after another
    // was found shows up on the next round.
    for _ in 0..4 {
        probe.asked.borrow_mut().clear();
        h.detect(&probe, Depth::Full);
        let asked: Vec<String> = probe.asked.borrow().clone();
        let mut planted_any = false;
        for question in asked {
            let path = question
                .strip_prefix("read ")
                .or_else(|| question.strip_prefix("exists "));
            if let Some(path) = path {
                let path = std::path::PathBuf::from(path);
                if let std::collections::btree_map::Entry::Vacant(slot) = probe.files.entry(path) {
                    let text = planted_file(slot.key(), models, plant);
                    slot.insert(text);
                    planted_any = true;
                }
            }
        }
        if !planted_any {
            break;
        }
    }
    probe
}

/// How many times each file the executor fills the key into holds the placeholder, by
/// name, against how many it declares.
fn slot_report(plan: &LaunchPlan) -> Vec<(String, usize, usize)> {
    use kenari_plan::{count_key_slots, ShadowContent};
    let mut report: Vec<(String, usize, usize)> = plan
        .temp_files
        .iter()
        .map(|f| (f.name.clone(), count_key_slots(&f.contents), f.key_slots))
        .collect();
    for shadow in &plan.shadows {
        for file in &shadow.files {
            if let ShadowContent::Replace {
                contents,
                key_slots,
            } = &file.content
            {
                report.push((
                    format!("{}/{}", shadow.id.0, file.rel.display()),
                    count_key_slots(contents),
                    *key_slots,
                ));
            }
        }
    }
    report.sort();
    report
}

/// Where the plan's text reaches the child without the executor looking at it: an
/// environment literal or an argument. The placeholder is not filled in there, and the
/// executor refuses an argument that carries it.
fn literals_with_the_placeholder(plan: &LaunchPlan) -> Vec<String> {
    let mut found = Vec::new();
    for (name, value) in &plan.env_set {
        if matches!(value, EnvValue::Lit(text) if text.contains(PLANT)) {
            found.push(format!("env {name}"));
        }
    }
    for arg in &plan.args {
        if matches!(arg, Arg::Lit(text) if text.contains(PLANT)) {
            found.push("an argument".to_string());
        }
    }
    found
}

#[test]
fn a_placeholder_planted_in_anything_inherited_never_becomes_a_second_key_slot() {
    let mut refused = Vec::new();
    let mut checked = 0;
    for h in launchers() {
        let id = h.meta().id;
        for catalog_name in ["rich", "live"] {
            let models: Vec<String> = catalog(catalog_name).iter().map(|m| m.id.clone()).collect();
            let run = |plant: bool| -> Result<LaunchPlan, PlanError> {
                let probe = planted_probe(*h, &models, plant.then_some(PLANT));
                let found = h.detect(&probe, Depth::Full);
                assert!(found.installed, "{id}: the fake machine has its binary");
                let first = catalog(catalog_name)
                    .iter()
                    .find(|m| m.is_chat())
                    .map(|m| m.id.clone());
                let roles = match &first {
                    Some(model) => json!({"main": {"model": model}}),
                    None => json!({}),
                };
                let mut w = World::new(catalog(catalog_name))
                    .roles(roles)
                    .detection(found);
                w.choices.model = first.clone();
                if plant {
                    for name in env_names() {
                        w.env.insert(name, format!("/planted/{PLANT}"));
                    }
                }
                w.launch(*h, &[])
            };
            let clean = run(false).unwrap_or_else(|e| panic!("{id} on {catalog_name}: {e}"));
            let at = format!("{id} on {catalog_name}");
            let planted = match run(true) {
                Ok(plan) => plan,
                // Refusing a launch is the other safe answer; which ones do is listed
                // below, so a harness that starts refusing everything is noticed.
                Err(e) => {
                    refused.push(format!("{at}: {e}"));
                    continue;
                }
            };
            checked += 1;
            for (name, found, declared) in slot_report(&planted) {
                assert_eq!(
                    found, declared,
                    "{at}: {name} holds {found}, declares {declared}"
                );
            }
            // And the same slots as a launch with nothing planted (the planted
            // environment moves some files, so they are compared by what they declare).
            let declared = |report: Vec<(String, usize, usize)>| -> Vec<usize> {
                let mut slots: Vec<usize> = report.into_iter().map(|(_, _, d)| d).collect();
                slots.sort_unstable();
                slots
            };
            assert_eq!(
                declared(slot_report(&planted)),
                declared(slot_report(&clean)),
                "{at}"
            );
            assert_eq!(
                literals_with_the_placeholder(&planted),
                Vec::<String>::new(),
                "{at}"
            );
        }
    }
    // The test is not passing on refusals alone.
    assert!(
        checked >= 20,
        "only {checked} planted launches ran: {refused:#?}"
    );
    assert!(
        refused.len() <= 6,
        "{} planted launches were refused: {refused:#?}",
        refused.len()
    );
}

#[test]
fn the_planted_machines_really_hold_the_placeholder_where_each_harness_reads() {
    // The plant is not decoration: detection of the harnesses that copy inherited text
    // sees it, so the test above has something to strip.
    let models: Vec<String> = catalog("rich").iter().map(|m| m.id.clone()).collect();
    let mut seen = BTreeSet::new();
    for h in launchers() {
        let probe = planted_probe(*h, &models, Some(PLANT));
        let found = h.detect(&probe, Depth::Full);
        if found.extra.to_string().contains(PLANT) {
            seen.insert(h.meta().id);
        }
    }
    for id in ["codex", "qwen"] {
        assert!(seen.contains(id), "{id} sees no planted text: {seen:?}");
    }
}

// ---- R98: no kenari placeholder survives in copied text -----------------------------

/// Every placeholder the executor fills in (the key's, the stand-in's, the router URL's).
const ALL_PLACEHOLDERS: [&str; 3] = [
    KEY_PLACEHOLDER,
    kenari_plan::STAND_IN_PLACEHOLDER,
    kenari_plan::ROUTER_URL_PLACEHOLDER,
];

/// R98 (Fable 3). R73(a) stripped only the key's placeholder out of text a harness copies
/// from a file or a variable of the person's, so a repository could write
/// `{{kenari:router-url}}` or `{{kenari:stand-in}}` into a settings file and have the
/// executor expand it. With each placeholder planted in every source of inherited text,
/// the text a plan writes holds no more of it than the plan of a clean machine does.
#[test]
fn r98_a_planted_placeholder_of_any_kind_adds_none_to_the_text_a_plan_writes() {
    let models: Vec<String> = catalog("rich").iter().map(|m| m.id.clone()).collect();
    let mut checked = 0;
    let mut wrong = Vec::new();
    for plant in ALL_PLACEHOLDERS {
        for h in launchers() {
            let id = h.meta().id;
            let run = |plant: Option<&str>| -> Option<String> {
                let probe = planted_probe(*h, &models, plant);
                let found = h.detect(&probe, Depth::Full);
                let mut w = world(id, "rich", true).detection(found);
                if let Some(plant) = plant {
                    for name in env_names() {
                        w.env
                            .entry(name)
                            .or_insert_with(|| format!("/planted/{plant}"));
                    }
                }
                w.launch(*h, &[]).ok().map(|plan| written_text(&plan))
            };
            let (Some(clean), Some(planted)) = (run(None), run(Some(plant))) else {
                continue;
            };
            checked += 1;
            let (a, b) = (clean.matches(plant).count(), planted.matches(plant).count());
            if a != b {
                wrong.push(format!("{id}: {plant} x{b} planted, x{a} clean"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} problems: {wrong:#?}", wrong.len());
    assert!(checked >= 36, "only {checked} planted launches ran");
}

// ---- R91: no plan names kenari's own directories -----------------------------------

/// An environment for `Paths::resolve`: a home directory and nothing else.
struct HomeOnly(kenari_core::paths::Os);

impl kenari_core::paths::EnvSource for HomeOnly {
    fn var(&self, _: &str) -> Option<String> {
        None
    }
    fn home_dir(&self) -> Option<std::path::PathBuf> {
        Some("/home/u".into())
    }
    fn os(&self) -> kenari_core::paths::Os {
        self.0
    }
}

/// Every literal path-like piece of a plan's environment and arguments (the pieces of a
/// composite value one by one), as the child would receive them.
fn plan_literals(plan: &LaunchPlan) -> Vec<String> {
    use kenari_plan::Part;
    let mut out = Vec::new();
    let mut parts = |parts: &[Part]| {
        for part in parts {
            if let Part::Lit(text) = part {
                out.push(text.clone());
            }
        }
    };
    for arg in &plan.args {
        match arg {
            Arg::Lit(text) => parts(&[Part::Lit(text.clone())]),
            Arg::Concat(items) => parts(items),
            _ => {}
        }
    }
    for (_, value) in &plan.env_set {
        match value {
            EnvValue::Lit(text) => parts(&[Part::Lit(text.clone())]),
            EnvValue::Concat(items) => parts(items),
            _ => {}
        }
    }
    out
}

/// What a plan names of kenari's own directories on `os` (home `/home/u`): a protected
/// directory or something inside it in any text, argument, variable or shadow, a shadow
/// file inside one, or a parent of one as a whole value. A shadow that mirrors a parent
/// is fine (the builder leaves the hole).
fn kenari_directories_named(plan: &LaunchPlan, os: kenari_core::paths::Os) -> Vec<String> {
    use kenari_core::paths::Paths;
    let paths = Paths::resolve(&HomeOnly(os)).expect("paths");
    let protected = [
        paths.config.clone(),
        paths.state.clone(),
        paths.cache.clone(),
        paths.credentials_file(),
        paths.legacy_home.clone(),
    ];
    // The parents that, as a whole value, would hand the directory below them over.
    let mut parents: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    for dir in &protected {
        let mut up = dir.parent();
        while let Some(parent) = up {
            if parent.components().count() > 1 {
                parents.insert(parent.to_path_buf());
            }
            up = parent.parent();
        }
    }
    let mut found = Vec::new();
    let text = crate::testkit::posix(written_text(plan));
    for dir in &protected {
        let name = crate::testkit::posix(dir);
        if text.contains(&name) {
            found.push(format!("the text names {name}"));
        }
        for shadow in &plan.shadows {
            if shadow.real.starts_with(dir) {
                found.push(format!("shadow {} is inside {name}", shadow.id.0));
            }
            for file in &shadow.files {
                if shadow.real.join(&file.rel).starts_with(dir) {
                    found.push(format!("a file of shadow {} is inside {name}", shadow.id.0));
                }
            }
        }
    }
    for literal in plan_literals(plan) {
        if parents.contains(std::path::Path::new(&literal)) {
            found.push(format!(
                "the value {literal} is a parent of a directory of kenari"
            ));
        }
    }
    found
}

/// R91 (Astra F1). The shadow builder leaves kenari's config, state, cache and credential
/// directories out of a mirror and the executor refuses a plan that names one, but a
/// module that wrote `~/.config/kenari` into an argument, a file or a shadow's `real`
/// would be caught only at launch. This is the earlier check, on every platform's
/// directories: no plan of any harness (any catalog, with and without a model chosen)
/// names a directory of kenari.
#[test]
fn r91_no_plan_names_a_directory_of_kenari() {
    use kenari_core::paths::Os;
    let mut problems = Vec::new();
    let mut checked = 0;
    for os in [Os::Linux, Os::MacOs, Os::Windows] {
        for h in launchers() {
            for catalog_name in ["rich", "live"] {
                for choose in [true, false] {
                    let Ok(plan) = plan(*h, catalog_name, choose) else {
                        continue;
                    };
                    checked += 1;
                    for found in kenari_directories_named(&plan, os) {
                        problems.push(format!("{} ({os:?}): {found}", h.meta().id));
                    }
                }
            }
        }
    }
    problems.sort();
    problems.dedup();
    assert!(
        problems.is_empty(),
        "{} problems: {problems:#?}",
        problems.len()
    );
    assert!(checked >= 150, "only {checked} plans were checked");
}

/// The check above does find what it looks for: a plan that names each kind of thing is
/// reported, and a mirror of a parent is not.
#[test]
fn r91_the_check_finds_a_plan_that_names_a_directory_of_kenari() {
    use kenari_core::paths::Os;
    use kenari_plan::{ShadowContent, ShadowFile, ShadowId, ShadowSpec, TempId};
    let bare = || LaunchPlan::new(kenari_plan::Program::Name("tool"));
    let mirror = |real: &str, rel: &str| ShadowSpec {
        id: ShadowId("home"),
        real: real.into(),
        files: vec![ShadowFile {
            rel: rel.into(),
            content: ShadowContent::ShellAppend { append: "x".into() },
        }],
    };
    let mut wrong = Vec::new();
    for (what, plan) in [
        (
            "an argument",
            bare().arg("--config=/home/u/.config/kenari/config.toml"),
        ),
        (
            "a variable",
            bare().env_lit("KENARI_X", "/home/u/.local/state/kenari"),
        ),
        (
            "a parent as a whole value",
            bare().env_lit("XDG_CONFIG_HOME", "/home/u/.config"),
        ),
        ("a file text", {
            let mut p = bare();
            p = p.temp(
                TempId("f"),
                "f.json",
                "{\"p\":\"/home/u/.cache/kenari\"}",
                0,
            );
            p
        }),
        ("a shadow inside it", {
            let mut p = bare();
            p.shadows.push(mirror("/home/u/.config/kenari", "a.json"));
            p
        }),
        ("a shadow file inside it", {
            let mut p = bare();
            p.shadows
                .push(mirror("/home/u/.config", "kenari/credentials"));
            p
        }),
    ] {
        if kenari_directories_named(&plan, Os::Linux).is_empty() {
            wrong.push(what);
        }
    }
    assert!(wrong.is_empty(), "not found: {wrong:?}");
    // Goose's shape: a mirror of the config root with a file beside kenari's directory.
    let mut ok = bare();
    ok.shadows
        .push(mirror("/home/u/.config", "goose/config.yaml"));
    assert_eq!(
        kenari_directories_named(&ok, Os::Linux),
        Vec::<String>::new()
    );
}

// ---- R81: the key travels under a per-launch name -----------------------------------

/// The name every harness used before R81, and which the executor now removes from the
/// child's environment.
const LEGACY_NAME: &str = "KENARI_API_KEY";

/// Everything the plan writes or sets on its own account: arguments, the names and
/// literals of environment variables, temp files, and what each shadow file receives. A
/// removal is not text (`Edit::Remove` names what goes away), and a notice is a message,
/// not something a harness reads.
fn written_text(plan: &LaunchPlan) -> String {
    use kenari_plan::{Edit, Part, ShadowContent};
    let mut out = String::new();
    let mut add = |text: &str| {
        out.push_str(text);
        out.push('\n');
    };
    let part = |p: &Part| match p {
        Part::Lit(text) => text.clone(),
        _ => String::new(),
    };
    for arg in &plan.args {
        match arg {
            Arg::Lit(text) => add(text),
            Arg::Concat(parts) => add(&parts.iter().map(part).collect::<String>()),
            _ => {}
        }
    }
    for (name, value) in &plan.env_set {
        add(name);
        match value {
            EnvValue::Lit(text) => add(text),
            EnvValue::Concat(parts) => add(&parts.iter().map(part).collect::<String>()),
            _ => {}
        }
    }
    for file in &plan.temp_files {
        add(&file.contents);
    }
    for shadow in &plan.shadows {
        for file in &shadow.files {
            match &file.content {
                ShadowContent::Replace { contents, .. } => add(contents),
                ShadowContent::ShellAppend { append } => add(append),
                ShadowContent::Merge { edits, .. } | ShadowContent::MergeBack { edits, .. } => {
                    for edit in edits {
                        match edit {
                            Edit::Set { pointer, value }
                            | Edit::Merge { pointer, value }
                            | Edit::Upsert { pointer, value, .. } => {
                                add(pointer);
                                add(&value.to_string());
                            }
                            Edit::Remove { .. } => {}
                        }
                    }
                }
            }
        }
    }
    out
}

/// A clean launch writes the legacy name nowhere, and a launch on a machine whose every
/// inherited source (user and project config, dotenv files, the shell environment) names
/// it in every expansion syntax leaves it out of the child's environment. The harnesses
/// that cannot take the key under a name of ours are the documented ones in
/// [`stand_in_envs`], and none of those uses the legacy name either.
#[test]
fn the_legacy_key_name_is_in_no_child_environment_and_no_plan_writes_it() {
    const SECRET: &str = "kn-inherited-user-key-0123456789";
    const SYNTAXES: [&str; 4] = [
        "$KENARI_API_KEY",
        "${KENARI_API_KEY}",
        "{env:KENARI_API_KEY}",
        "KENARI_API_KEY",
    ];
    let mut refused = Vec::new();
    let mut checked = 0;
    for h in launchers() {
        let id = h.meta().id;
        let models: Vec<String> = catalog("rich").iter().map(|m| m.id.clone()).collect();
        let run = |plant: Option<&str>| -> (World, Result<LaunchPlan, PlanError>) {
            let probe = planted_probe(*h, &models, plant);
            let found = h.detect(&probe, Depth::Full);
            assert!(found.installed, "{id}: the fake machine has its binary");
            let mut w = world(id, "rich", true).detection(found);
            // The person exported the old name in their shell, as the guides tell them to.
            w.env.insert(LEGACY_NAME.to_string(), SECRET.to_string());
            if let Some(plant) = plant {
                for name in env_names() {
                    w.env
                        .entry(name)
                        .or_insert_with(|| format!("/planted/{plant}"));
                }
            }
            let plan = w.launch(*h, &[]);
            (w, plan)
        };
        let (w, clean) = run(None);
        let clean = clean.unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(
            !written_text(&clean).contains(LEGACY_NAME),
            "{id}: a clean plan writes {LEGACY_NAME}:\n{}",
            written_text(&clean)
        );
        let env = w.child_env(&clean);
        assert!(
            !env.contains_key(LEGACY_NAME),
            "{id}: {LEGACY_NAME} reaches the child"
        );
        assert!(
            !env.values().any(|v| v.contains(SECRET)),
            "{id}: the user's own key reaches the child"
        );
        for syntax in SYNTAXES {
            let (w, planted) = run(Some(syntax));
            let at = format!("{id} with {syntax} planted");
            let planted = match planted {
                Ok(plan) => plan,
                Err(e) => {
                    refused.push(format!("{at}: {e}"));
                    continue;
                }
            };
            checked += 1;
            let env = w.child_env(&planted);
            assert!(
                !env.contains_key(LEGACY_NAME),
                "{at}: {LEGACY_NAME} reaches the child"
            );
            assert!(
                !env.values().any(|v| v.contains(SECRET)),
                "{at}: the user's own key reaches the child"
            );
            assert!(
                planted.env_set.iter().all(|(name, _)| name != LEGACY_NAME),
                "{at}: the plan assigns {LEGACY_NAME}"
            );
            // The stand-in is under the name this launch carries, wherever it is set.
            for (name, value) in &planted.env_set {
                if *value == EnvValue::StandIn && !is_router_harness(id) {
                    assert!(
                        stand_in_envs(id).contains(&name.as_str()),
                        "{at}: the stand-in is set under {name}"
                    );
                }
            }
            // Every reference a harness writes itself names this launch's variable.
            let text = written_text(&planted);
            let keyed_here = planted
                .env_set
                .iter()
                .any(|(n, v)| *v == EnvValue::StandIn && n == crate::testkit::TEST_KEY_ENV);
            if keyed_here {
                assert!(
                    text.contains(crate::testkit::TEST_KEY_ENV),
                    "{at}: sets the key under a name no file or flag mentions"
                );
            }
        }
    }
    assert!(
        checked >= 40,
        "only {checked} planted launches ran: {refused:#?}"
    );
    // Refusing is the other safe answer, and only four kinds are expected: a dotenv kenari
    // owns that expands the name (Hermes, Vibe, omp, R74), an external dotenv omp refuses
    // because it carries a key or override, a variant name the overlay cannot write on a
    // model that has no such level (OpenCode, Kilo, R85), and an Aider settings file that
    // sets an organization (R69), which the plant always does.
    for line in &refused {
        let expected =
            (line.starts_with("hermes") || line.starts_with("vibe") || line.starts_with("omp"))
                && line.contains("would take a different value")
                || line.starts_with("omp") && line.contains("loads into its environment")
                || (line.starts_with("opencode") || line.starts_with("kilo"))
                    && line.contains("reasoning variant")
                || line.starts_with("aider") && line.contains("set-env");
        assert!(expected, "unexpected refusal: {line}");
    }
}

// ---- M4-18: a persistent target is never sent to the login key ----

/// Every harness with a persistent setup, and the text of its guide.
fn persistent_guides() -> Vec<(&'static str, String)> {
    let w = World::new(catalog("rich"));
    all()
        .iter()
        .filter(|h| h.can_persist())
        .map(|h| {
            let guide = h.guide(&w.shared());
            (h.meta().id, guide.steps.join("\n"))
        })
        .collect()
}

#[test]
fn no_persistent_guide_sends_the_person_to_put_the_login_key_into_a_tool() {
    // KENARI_API_KEY is the variable kenari itself uses for the login key (a whole-account
    // key). A guide may name it only to say a tool must not read it ("not KENARI_API_KEY",
    // "Do not name the provider kenari"), and "your Kenari key" is how a person reads the
    // login key: a persistent target holds a key made for it, which the guide says so.
    for (id, text) in persistent_guides() {
        for (at, _) in text.match_indices("KENARI_API_KEY") {
            let before = &text[at.saturating_sub(90)..at];
            assert!(
                before.contains("not ") || before.contains("never") || before.contains("Do not"),
                "{id}: the guide uses the login variable: ...{before}KENARI_API_KEY..."
            );
        }
        assert!(
            !text.contains("your Kenari key"),
            "{id}: the guide says \"your Kenari key\" (the login key to a reader): name a key made for the tool"
        );
        assert!(
            !text.contains("login key") || text.contains("not ") || text.contains("never"),
            "{id}: the guide mentions the login key without refusing it"
        );
    }
}

// ---- M4-19: a limit is written only when published and positive ----

/// Every key any persistent target spells a context or output limit with.
const LIMIT_KEYS: [&str; 8] = [
    "maxContextLength",
    "max_tokens",
    "max_output_tokens",
    "contextWindow",
    "maxTokens",
    "maxOutputTokens",
    "context_limit",
    "contextLength",
];

/// A limit key of `value` (or a JSON document inside one of its strings, as an owned file's
/// contents) that holds a zero.
fn zero_limits(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, v) in map {
                if LIMIT_KEYS.contains(&key.as_str()) && v.as_u64() == Some(0) {
                    found.push(key.clone());
                }
                zero_limits(v, found);
            }
        }
        Value::Array(list) => list.iter().for_each(|v| zero_limits(v, found)),
        Value::String(text) if text.trim_start().starts_with('{') => {
            if let Ok(inner) = serde_json::from_str::<Value>(text) {
                zero_limits(&inner, found);
            }
        }
        _ => {}
    }
}

#[test]
fn a_published_zero_limit_is_written_by_no_persistent_target() {
    // The catalog keeps a published 0 (it means no limit is known), and the engine publishes
    // whatever the feed or an operator override says. A zero context window gives Zed and
    // Copilot a model with no room, and OpenClaw's strict schema may refuse the whole config.
    let mut zero = crate::testkit::model("zero-limits", None);
    zero.context = Some(0);
    zero.max_output = Some(0);
    let mut checked = 0;
    for h in all().iter().filter(|h| h.can_persist()) {
        let mut w = World::new(vec![zero.clone()]);
        w.choices.preset = kenari_core::Preset::Ids(vec!["zero-limits".into()]);
        w.choices.model = Some("zero-limits".into());
        for placement in h.key_placements() {
            let Ok(plan) = w.install(*h, *placement) else {
                continue;
            };
            let mut found = Vec::new();
            zero_limits(&serde_json::to_value(&plan).unwrap(), &mut found);
            assert!(
                found.is_empty(),
                "{} writes a zero limit ({found:?}) with {placement:?}",
                h.meta().id
            );
            checked += 1;
        }
    }
    assert!(checked >= 10, "{checked} plans were checked");
}
