//! Continue (docs/m4-spec.md D3, frozen): the owned models block in `~/.continue/models/`,
//! detection through the editors' extension lists, the plan over the three catalog fixtures,
//! the setup, sync, remove contract on canary HOMEs, drift and the key rules
//! (docs/m4-platform.md section 6).

use std::path::{Path, PathBuf};

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement, Op, Strategy};
use serde_json::Value;

use super::*;
use crate::testkit::MarkHome;
use crate::testkit::{catalog, FakeProbe, World};

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const ID: &str = "continue";
const BLOCK: &str = ".continue/models/kenari-cli.yaml";

const LIST: &str = r#"[{"identifier":{"id":"Continue.continue"},"version":"2.0.0"}]"#;

fn fixture(scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary/continue")
        .join(scenario)
        .join("home")
}

fn canary(scenario: &str) -> Canary {
    Canary::from_fixture(&fixture(scenario))
}

fn world(c: &Canary, catalog_name: &str) -> World {
    World::new(catalog(catalog_name)).at_home(&c.home)
}

fn with_model(mut w: World, id: &str) -> World {
    w.choices.model = Some(id.into());
    w
}

fn plan_for(w: &World) -> kenari_plan::InstallPlan {
    w.install(&Continue, KeyPlacement::Literal)
        .expect("a valid plan")
}

fn block(c: &Canary) -> Value {
    kenari_edit::parse(kenari_plan::Format::Yaml, &c.read(BLOCK)).expect("the block is YAML")
}

fn models(doc: &Value) -> &Vec<Value> {
    doc["models"].as_array().expect("a models list")
}

// ---- detection ----

#[test]
fn the_extension_makes_continue_installed_with_its_version_and_the_files_it_reads() {
    let probe = FakeProbe::new().with_file("/home/u/.vscode/extensions/extensions.json", LIST);
    let found = Continue.detect(&probe, Depth::Quick);
    assert!(found.installed && found.binary.is_none());
    assert_eq!(found.version.unwrap().to_string(), "2.0.0");
    assert_eq!(
        found.config_paths,
        vec![
            PathBuf::from("/home/u/.continue/config.yaml"),
            PathBuf::from("/home/u/.continue/models/kenari-cli.yaml"),
        ]
    );
}

#[test]
fn the_global_directory_variable_moves_both_files() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LIST)
        .with_env("CONTINUE_GLOBAL_DIR", "/cn");
    let found = Continue.detect(&probe, Depth::Quick);
    assert_eq!(found.config_paths[0], PathBuf::from("/cn/config.yaml"));
    let w = World::new(catalog("rich")).detection(found);
    let plan = plan_for(&w);
    assert!(
        matches!(&plan.ops[0], Op::WriteOwnedFile { path, .. } if path == Path::new("/cn/models/kenari-cli.yaml"))
    );
}

#[test]
fn the_cli_and_its_config_alone_are_not_the_extension() {
    // `cn` reads config.yaml only and does not load the models directory (checked with 1.5.47,
    // docs/smoke/continue.md), so a block would do nothing for it.
    let probe = FakeProbe::new()
        .with_binary("cn")
        .with_file("/home/u/.continue/config.yaml", "name: x\n");
    assert!(!Continue.detect(&probe, Depth::Quick).installed);
    assert!(!Continue.detect(&FakeProbe::new(), Depth::Quick).installed);
}

// ---- what the module declares ----

#[test]
fn continue_is_a_frozen_persistent_only_tier_two_target_with_an_owned_block() {
    let meta = Continue.meta();
    assert_eq!((meta.id, meta.name), ("continue", "Continue"));
    assert_eq!(meta.tier, kenari_plan::Tier::Two);
    assert_eq!(meta.lifecycle, kenari_plan::Lifecycle::Archived);
    assert!(Continue.can_persist() && !Continue.can_launch());
    assert_eq!(Continue.strategies(None), &[Strategy::OwnedFile]);
    assert_eq!(Continue.key_placements(), &[KeyPlacement::Literal]);
    let keys: Vec<&str> = Continue.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model", "preset"]);
    let range = Continue.tested().unwrap();
    assert!(range.matches(&"2.0.0".parse().unwrap()));
    assert!(!range.matches(&"2.1.0".parse().unwrap()));
}

#[test]
fn a_placement_the_target_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    for placement in [KeyPlacement::Paste, KeyPlacement::Env("KENARI_API_KEY")] {
        let err = w.install(&Continue, placement).unwrap_err().to_string();
        assert!(err.contains("cannot hold the key that way"), "{err}");
    }
}

// ---- plan snapshots over the catalog fixtures ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for (name, model) in [
        ("rich", Some("claude-fable-5")),
        ("rich_no_model", None),
        ("sparse", Some("glm-5-2")),
        ("empty", None),
    ] {
        let c = Canary::empty();
        let mut w = world(&c, name.trim_end_matches("_no_model"));
        w.detection.version = Some("2.0.0".parse().unwrap());
        w.choices.model = model.map(str::to_string);
        if name == "sparse" {
            w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into()]);
        }
        let home = c.home.display().to_string();
        let shown = serde_json::to_string_pretty(&plan_for(&w))
            .unwrap()
            .mark_home(&home);
        crate::snapshot_text!(format!("literal_{name}"), shown);
    }
}

#[test]
fn the_delivery_is_literal_and_declares_exactly_the_block() {
    let c = Canary::empty();
    let plan = plan_for(&world(&c, "rich"));
    assert_eq!(plan.delivery(), KeyDelivery::Literal);
    let copies: Vec<_> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    assert_eq!(copies, vec![c.at(BLOCK)]);
    assert_eq!(plan.ops.len(), 1);
    assert!(serde_json::to_string(&plan)
        .unwrap()
        .contains(kenari_plan::KEY_PLACEHOLDER));
}

#[test]
fn an_empty_catalog_says_so_and_holds_no_key() {
    let c = Canary::empty();
    let plan = plan_for(&world(&c, "empty"));
    assert_eq!(plan.delivery(), KeyDelivery::None);
    assert!(plan.secret_copies.is_empty());
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("no model") && n.level == kenari_plan::NoticeLevel::Warning),
        "{:?}",
        plan.notices
    );
}

#[test]
fn the_notices_say_continue_is_frozen_and_the_cli_does_not_read_the_block() {
    let c = Canary::empty();
    let plan = plan_for(&world(&c, "rich"));
    let text: Vec<&str> = plan.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(
        text.iter().any(|t| t.contains("no longer maintained")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.contains("`cn`") && t.contains("config.yaml")),
        "{text:?}"
    );
}

// ---- what the block says ----

#[test]
fn every_model_is_an_openai_chat_entry_with_the_capabilities_continue_cannot_guess() {
    let c = Canary::empty();
    let mut w = with_model(world(&c, "rich"), "claude-fable-5");
    w.detection.version = Some("2.0.0".parse().unwrap());
    targetkit::install(&c, ID, &plan_for(&w), KEY);
    let doc = block(&c);
    assert_eq!(doc["name"], "Kenari");
    assert_eq!(doc["schema"], "v1");
    assert_eq!(doc["version"], "1.0.0");
    let list = models(&doc);
    assert!(list.len() >= 2, "{list:?}");
    // The chosen model is first, which is Continue's default.
    let first = &list[0];
    assert_eq!(first["model"], "claude-fable-5");
    assert_eq!(first["name"], "Claude Fable 5");
    assert_eq!(first["provider"], "openai");
    assert_eq!(first["apiBase"], "https://kenari.id/v1");
    assert_eq!(first["apiKey"], KEY);
    assert_eq!(first["roles"], serde_json::json!(["chat", "edit", "apply"]));
    assert_eq!(
        first["capabilities"],
        serde_json::json!(["tool_use", "image_input"])
    );
    assert_eq!(
        first["defaultCompletionOptions"]["contextLength"],
        1_000_000
    );
    assert_eq!(first["defaultCompletionOptions"]["maxTokens"], 128_000);
    // Every entry carries the key and the gateway: nothing is left to Continue's defaults.
    for model in list {
        assert_eq!(model["apiKey"], KEY, "{model}");
        assert_eq!(model["apiBase"], "https://kenari.id/v1", "{model}");
        assert_eq!(model["provider"], "openai", "{model}");
    }
    // A model that is not a chat model is not listed.
    assert!(list.iter().all(|m| m["model"] != "gpt-image-2"));
    assert_eq!(c.files_holding(KEY), vec![c.at(BLOCK)]);
}

// M4-5: a persistent file carries no attribution header, attribution on or off; and a model
// without published limits gets none.
#[test]
fn a_persistent_file_carries_no_attribution_header_and_a_model_without_published_limits_gets_none()
{
    for attribution in [true, false] {
        let c = Canary::empty();
        let mut w = with_model(world(&c, "sparse"), "glm-5-2");
        w.attribution = attribution;
        targetkit::install(&c, ID, &plan_for(&w), KEY);
        assert!(
            !c.read(BLOCK).contains("X-Kenari-Client"),
            "{}",
            c.read(BLOCK)
        );
        let doc = block(&c);
        let entry = &models(&doc)[0];
        assert!(entry.get("requestOptions").is_none(), "{entry}");
        assert!(entry.get("defaultCompletionOptions").is_none(), "{entry}");
    }
}

#[test]
fn a_model_that_is_not_in_the_catalog_or_not_a_chat_model_is_refused() {
    let c = Canary::empty();
    for id in ["nope", "gpt-image-2"] {
        let w = with_model(world(&c, "rich"), id);
        let err = w.install(&Continue, KeyPlacement::Literal).unwrap_err();
        assert!(err.to_string().contains(id), "{err}");
    }
}

#[test]
fn catalog_text_cannot_reach_continues_templates() {
    // `${{ secrets.NAME }}` in a value is resolved by Continue from the person's .env files and
    // environment: a model name from the catalog must never be able to ask for one.
    let mut weird = crate::testkit::model("weird-model", None);
    weird.name = Some("${{ secrets.GITHUB_TOKEN }} \"quoted\": [x]\nline\t# not a comment".into());
    let c = Canary::empty();
    let mut w = World::new(vec![weird]).at_home(&c.home);
    w.choices.preset = kenari_core::Preset::Ids(vec!["weird-model".into()]);
    let plan = plan_for(&w);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    let text = c.read(BLOCK);
    assert!(!text.contains("${{"), "{text}");
    let doc = block(&c);
    let name = models(&doc)[0]["name"].as_str().unwrap().to_string();
    assert!(
        !name.contains('$') && !name.contains('\n') && !name.contains('\t'),
        "{name:?}"
    );
    assert!(name.contains("quoted"), "ordinary text survives: {name:?}");
}

#[test]
fn the_key_placeholder_is_a_string_continue_reads_back_as_the_key() {
    // The placeholder starts with `{`: YAML must quote it, or the executor's substitution
    // would turn it into a flow mapping.
    let c = Canary::empty();
    targetkit::install(&c, ID, &plan_for(&world(&c, "rich")), KEY);
    let text = c.read(BLOCK);
    assert!(
        text.contains(&format!("apiKey: '{KEY}'")) || text.contains(&format!("apiKey: \"{KEY}\"")),
        "{text}"
    );
}

// ---- setup then remove: byte-identical on the canary HOMEs ----

#[test]
fn setup_then_remove_is_byte_identical_on_a_home_with_the_users_own_config_and_blocks() {
    for model in [Some("claude-fable-5"), None] {
        let c = canary("existing");
        let mut w = world(&c, "rich");
        w.choices.model = model.map(str::to_string);
        let installed = targetkit::assert_roundtrip(&c, ID, &plan_for(&w), KEY);
        assert!(!installed.0.is_empty());
    }
}

#[test]
fn a_fresh_home_with_continues_default_config_round_trips() {
    let c = canary("fresh");
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "sparse")), KEY);
}

#[test]
fn a_home_that_never_ran_continue_round_trips_and_leaves_no_directory_behind() {
    let c = Canary::empty();
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "rich")), KEY);
}

#[test]
fn an_empty_catalog_round_trips_too() {
    let c = canary("existing");
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "empty")), KEY);
}

#[test]
fn the_users_config_blocks_and_env_are_untouched_while_kenari_is_set_up() {
    let c = canary("existing");
    let before = c.snapshot();
    targetkit::install(&c, ID, &plan_for(&world(&c, "rich")), KEY);
    let diff = before.diff(&c.snapshot());
    assert_eq!(diff.len(), 1, "only the block is new: {diff:?}");
    assert!(diff[0].contains("kenari-cli.yaml"), "{diff:?}");
    assert!(c.read(".continue/config.yaml").contains("&everyday"));
    assert!(c.read(".continue/.env").contains("ghp_not_a_kenari_key"));
}

#[test]
fn a_block_of_the_users_own_named_kenari_yaml_is_left_alone_and_coexists() {
    let c = canary("existing-own-kenari");
    let before = c.read(".continue/models/kenari.yaml");
    let plan = plan_for(&world(&c, "rich"));
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    assert_eq!(c.read(".continue/models/kenari.yaml"), before);
}

#[test]
fn a_file_of_the_users_at_the_blocks_own_path_is_never_overwritten() {
    let c = canary("existing");
    c.write(BLOCK, "name: mine\nversion: 1.0.0\nschema: v1\n");
    let plan = plan_for(&world(&c, "rich"));
    let before = c.snapshot();
    let err = install::install(
        ID,
        &plan,
        KEY,
        &c.paths,
        &InstallOpts {
            allow_literal_key: true,
            ..InstallOpts::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("kenari-cli.yaml"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
    assert_eq!(c.read(BLOCK), "name: mine\nversion: 1.0.0\nschema: v1\n");
}

// ---- sync and drift (DESIGN 5.6) ----

fn set_up(c: &Canary, model: Option<&str>) -> kenari_plan::InstallPlan {
    let mut w = world(c, "rich");
    w.choices.model = model.map(str::to_string);
    let plan = plan_for(&w);
    targetkit::install(c, ID, &plan, KEY);
    plan
}

#[test]
fn sync_re_renders_the_catalog_and_the_chosen_model_first() {
    let c = canary("existing");
    let mut w = world(&c, "live");
    w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into()]);
    targetkit::install(&c, ID, &plan_for(&w), KEY);
    assert_eq!(models(&block(&c)).len(), 1);
    w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into(), "gpt-6-sol".into()]);
    w.choices.model = Some("gpt-6-sol".into());
    assert!(targetkit::sync(&c, ID, &plan_for(&w), KEY).changed());
    let doc = block(&c);
    let ids: Vec<&str> = models(&doc)
        .iter()
        .map(|m| m["model"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["gpt-6-sol", "glm-5-2"]);
    assert!(!targetkit::sync(&c, ID, &plan_for(&w), KEY).changed());
}

#[test]
fn an_edit_of_the_block_stops_sync_and_remove_and_the_file_is_not_touched() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let file = c.at(BLOCK);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("name: Kenari", "name: My Kenari")).unwrap();
    let edited = std::fs::read(&file).unwrap();
    let opts = targetkit::opts_for(&plan);
    let err = install::sync(ID, &plan, KEY, &c.paths, &opts)
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari-cli.yaml"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), edited, "sync wrote nothing");
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari-cli.yaml"), "{err}");
    assert!(!err.contains(KEY), "{err}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        edited,
        "remove wrote nothing"
    );
    assert!(c.manifest().harnesses.contains_key(ID));
}

#[test]
fn rotating_the_key_rewrites_the_copy_and_the_old_one_stays_only_in_a_tracked_backup() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let new_key = "kn-d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2";
    assert!(targetkit::sync(&c, ID, &plan, new_key).changed());
    assert_eq!(c.files_holding(new_key), vec![c.at(BLOCK)]);
    let old: Vec<PathBuf> = c.files_holding(KEY);
    assert!(old.iter().all(|p| p.starts_with(&c.paths.state)), "{old:?}");
    let tracked: Vec<PathBuf> = c.manifest().harnesses[ID]
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert!(
        old.iter().all(|p| tracked.contains(p)),
        "{old:?} not in {tracked:?}"
    );
    targetkit::remove(&c, ID);
    assert!(c.files_holding(new_key).is_empty() && c.files_holding(KEY).is_empty());
}

// ---- the secret-copy rules ----

#[test]
fn the_key_is_only_where_the_plan_declared_a_copy_and_the_file_is_private() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(c.at(BLOCK)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    targetkit::remove(&c, ID);
    assert!(c.files_holding(KEY).is_empty());
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("existing");
    let plan = plan_for(&world(&c, "rich"));
    let before = c.snapshot();
    let err = install::install(ID, &plan, KEY, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn the_guide_gives_the_by_hand_config_and_says_what_the_cli_needs() {
    let w = World::new(catalog("rich"));
    let guide = Continue.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(
        text.contains("~/.continue/models") && text.contains("kenari setup continue"),
        "{text}"
    );
    assert!(text.contains("config.yaml") && text.contains("`cn`"));
    assert!(text.contains("provider: openai") && text.contains("capabilities"));
    assert!(!text.contains("kn-"));
    assert!(!guide.links.is_empty());
    assert!(guide
        .links
        .iter()
        .all(|(_, url)| url.starts_with("https://")));
}

// ---- M4-22: CONTINUE_GLOBAL_DIR ----
//
// Continue's `core/util/paths.ts` reads it from the editor's environment and resolves a relative
// value against the extension host's working directory, which kenari does not know.

#[test]
fn a_relative_global_directory_is_ignored_with_a_warning_and_never_resolved_against_kenaris_cwd() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LIST)
        .with_env("CONTINUE_GLOBAL_DIR", "rel/continue");
    let found = Continue.detect(&probe, Depth::Quick);
    assert_eq!(
        found.config_paths[0],
        PathBuf::from("/home/u/.continue/config.yaml")
    );
    let w = World::new(catalog("rich"))
        .env("CONTINUE_GLOBAL_DIR", "rel/continue")
        .detection(found);
    let plan = plan_for(&w);
    assert!(
        matches!(&plan.ops[0], Op::WriteOwnedFile { path, .. } if path == Path::new("/home/u/.continue/models/kenari-cli.yaml"))
    );
    let text: Vec<String> = plan
        .notices
        .iter()
        .map(|n| format!("{:?}: {}", n.level, n.text))
        .collect();
    let text = text.join("\n");
    assert!(
        text.contains("Warning")
            && text.contains("CONTINUE_GLOBAL_DIR")
            && text.contains("relative"),
        "{text}"
    );
}

#[test]
fn an_absolute_global_directory_moves_the_files_and_the_plan_says_the_editor_needs_it() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LIST)
        .with_env("CONTINUE_GLOBAL_DIR", "/cn");
    let w = World::new(catalog("rich"))
        .env("CONTINUE_GLOBAL_DIR", "/cn")
        .detection(Continue.detect(&probe, Depth::Quick));
    let text: Vec<String> = plan_for(&w)
        .notices
        .iter()
        .map(|n| n.text.clone())
        .collect();
    let text = text.join("\n");
    assert!(
        text.contains("CONTINUE_GLOBAL_DIR") && text.contains("editor"),
        "{text}"
    );
}
