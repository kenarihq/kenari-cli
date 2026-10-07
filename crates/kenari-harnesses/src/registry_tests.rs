//! Properties of the whole registry, checked on every harness at once so a module added
//! later is held to them without anyone remembering to ask. Tests only.
//!
//! What cannot be checked here: that an id is not a `kenari` subcommand or alias (the CLI
//! crate owns the command list, and `cli::tests` iterates [`all`] for it), and what a
//! plan does when it runs (the executor's tests and `crates/kenari/tests`).

use std::collections::BTreeSet;

use kenari_plan::{
    Arg, EnvValue, Harness, LaunchPlan, NoticeLevel, PlanError, Strategy, KEY_PLACEHOLDER,
};
use serde_json::json;

use super::*;
use crate::testkit::{catalog, FakeProbe, World};

/// The environment variables each harness's plan may set to the Kenari key, by name. The
/// default is the one every harness shares; the others are the documented exceptions.
fn allowed_key_envs(id: &str) -> &'static [&'static str] {
    match id {
        // The router holds the key; the harness sees stand-ins.
        "claude" | "codex" | "grok" => &[],
        // Aider reads the OpenAI variables only. Both are set because its config-file
        // and `.env` layers otherwise win over one of them (docs/smoke/aider.md).
        "aider" => &["OPENAI_API_KEY", "AIDER_OPENAI_API_KEY"],
        // Cline reads the key from a private temp file the executor fills in.
        "cline" => &[],
        _ => &["KENARI_API_KEY"],
    }
}

/// Whether the harness may carry [`KEY_PLACEHOLDER`] in a temp file the executor
/// substitutes (0600, deleted with the run): Cline's provider file and Aider's env file.
fn may_use_the_placeholder(id: &str) -> bool {
    matches!(id, "aider" | "cline")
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
        assert!(!strategies.is_empty(), "{id}: no strategies");
        let mut sorted = strategies.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted, strategies,
            "{id}: strategies are listed once each, in preference order"
        );
        let protocols = h.protocols();
        assert!(!protocols.is_empty(), "{id}: no protocols");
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
    for h in all() {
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
    for h in all() {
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
    for h in all() {
        for name in ["rich", "live"] {
            if let Err(e) = plan(*h, name, true) {
                panic!("{} on {name}: {e}", h.meta().id);
            }
        }
    }
}

fn check_plan(id: &str, catalog_name: &str, plan: &LaunchPlan) {
    let at = format!("{id} on {catalog_name}");

    // The key reaches the child only through the variables named for this harness, each
    // once, and never through argv.
    let mut keyed: Vec<&str> = plan
        .env_set
        .iter()
        .filter(|(_, value)| *value == EnvValue::Key)
        .map(|(name, _)| name.as_str())
        .collect();
    keyed.sort_unstable();
    let mut want: Vec<&str> = allowed_key_envs(id).to_vec();
    want.sort_unstable();
    assert_eq!(keyed, want, "{at}: variables set to the key");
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

    // The placeholder is the executor's to fill, and only where documented.
    let shadow = serde_json::to_string(&plan.shadows).unwrap();
    let in_temp = plan
        .temp_files
        .iter()
        .any(|t| t.contents.contains(KEY_PLACEHOLDER));
    if !may_use_the_placeholder(id) {
        assert!(
            !in_temp && !shadow.contains(KEY_PLACEHOLDER),
            "{at}: placeholder"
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
fn the_documented_key_exceptions_are_each_used() {
    for h in all() {
        let id = h.meta().id;
        let plan = plan(*h, "rich", true).unwrap();
        let keyed = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::Key)
            .count();
        assert_eq!(keyed, allowed_key_envs(id).len(), "{id}");
        let placeholder = plan
            .temp_files
            .iter()
            .any(|t| t.contents.contains(KEY_PLACEHOLDER));
        assert_eq!(placeholder, may_use_the_placeholder(id), "{id}");
    }
}
