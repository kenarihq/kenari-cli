//! Zoo Code (docs/m4-spec.md D3): the owned import file and the VS Code setting that points
//! Zoo at it. Detection through the editors' extension lists, the plan over the three catalog
//! fixtures, the setup, sync, remove contract on canary HOMEs, drift both ways and the key
//! rules (docs/m4-platform.md section 6).

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement, Op, Strategy};
use serde_json::{json, Value};

use super::*;
use crate::testkit::MarkHome;
use crate::testkit::{catalog, FakeProbe, World};

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const ID: &str = "zoo-code";
const SETTING: &str = "zoo-code.autoImportSettingsPath";
const IMPORT: &str = ".config/zoo-code/kenari-import.json";
const CODE_SETTINGS: &str = ".config/Code/User/settings.json";

const LIST: &str = r#"[{"identifier":{"id":"ZooCodeOrganization.zoo-code"},"version":"3.88.0"}]"#;

fn fixture(scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary/zoo-code")
        .join(scenario)
        .join("home")
}

fn canary(scenario: &str) -> Canary {
    Canary::from_fixture(&fixture(scenario))
}

/// A world at the canary's HOME whose detection is what `detect` finds there, through a probe
/// that sees the same files (the tests read the fixture, not a hand-built detection).
fn world(c: &Canary, catalog_name: &str) -> World {
    let w = World::new(catalog(catalog_name)).at_home(&c.home);
    let detection = detect_at(c);
    w.detection(detection)
}

fn detect_at(c: &Canary) -> kenari_plan::Detection {
    let mut probe = FakeProbe::new();
    probe.home = c.home.clone();
    for entry in walk(&c.home) {
        let text = std::fs::read_to_string(&entry).unwrap_or_default();
        probe.files.insert(entry, text);
    }
    ZooCode.detect(&probe, Depth::Quick)
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
    }
    out
}

fn with_model(mut w: World, id: &str) -> World {
    w.choices.model = Some(id.into());
    w
}

fn plan_for(w: &World) -> kenari_plan::InstallPlan {
    w.install(&ZooCode, KeyPlacement::Literal)
        .expect("a valid plan")
}

fn jsonc(text: &str) -> Value {
    crate::common::parse_jsonc(text).unwrap_or_else(|| panic!("not JSONC:\n{text}"))
}

fn import(c: &Canary) -> Value {
    serde_json::from_str(&c.read(IMPORT)).expect("the import file is JSON")
}

fn touched(plan: &kenari_plan::InstallPlan) -> Vec<PathBuf> {
    plan.ops
        .iter()
        .filter_map(|op| match op {
            Op::Patch { path, .. } | Op::WriteOwnedFile { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

// ---- attribution ----

// M4-5: a persistent file carries no attribution header, attribution on or off.
#[test]
fn a_persistent_file_carries_no_attribution_header_whatever_the_setting() {
    for attribution in [true, false] {
        let c = Canary::empty();
        let mut w = with_model(world(&c, "rich"), "claude-fable-5");
        // The built-in provider takes no header; the OpenAI-compatible profile (another
        // gateway) is where the header used to go.
        w.gateway = Gateway::parse("http://127.0.0.1:4455", true).unwrap();
        w.attribution = attribution;
        targetkit::install(&c, ID, &plan_for(&w), KEY);
        let text = c.read(IMPORT);
        assert!(!text.contains("X-Kenari-Client"), "{text}");
        assert!(!text.contains("openAiHeaders"), "{text}");
    }
}

// ---- detection ----

#[test]
fn the_extension_makes_zoo_installed_with_its_version_and_both_files_it_reads() {
    let probe = FakeProbe::new().with_file("/home/u/.vscode/extensions/extensions.json", LIST);
    let found = ZooCode.detect(&probe, Depth::Quick);
    assert!(found.installed && found.binary.is_none());
    assert_eq!(found.version.unwrap().to_string(), "3.88.0");
    assert_eq!(
        found.config_paths,
        vec![
            PathBuf::from("/home/u/.config/Code/User/settings.json"),
            PathBuf::from("/home/u/.config/zoo-code/kenari-import.json"),
        ]
    );
}

#[test]
fn every_editor_with_zoo_is_listed_and_one_without_it_is_not() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LIST)
        .with_file("/home/u/.cursor/extensions/extensions.json", LIST)
        .with_file(
            "/home/u/.windsurf/extensions/extensions.json",
            r#"[{"identifier":{"id":"kilocode.kilo-code"},"version":"7.8.7"}]"#,
        );
    let found = ZooCode.detect(&probe, Depth::Quick);
    let paths: Vec<_> = found
        .config_paths
        .iter()
        .map(crate::testkit::posix)
        .collect();
    assert_eq!(
        paths,
        [
            "/home/u/.config/Code/User/settings.json",
            "/home/u/.config/Cursor/User/settings.json",
            "/home/u/.config/zoo-code/kenari-import.json",
        ]
    );
    assert!(!ZooCode.detect(&FakeProbe::new(), Depth::Quick).installed);
}

#[test]
fn the_platforms_settings_directory_is_used() {
    let mut probe = FakeProbe::new().with_file("/home/u/.vscode/extensions/extensions.json", LIST);
    probe = probe.with_env("XDG_CONFIG_HOME", "/cfg");
    assert_eq!(
        ZooCode.detect(&probe, Depth::Quick).config_paths[0],
        PathBuf::from("/cfg/Code/User/settings.json")
    );
}

// ---- what the module declares ----

#[test]
fn zoo_is_a_persistent_only_tier_two_target_with_an_owned_file_and_a_patched_setting() {
    let meta = ZooCode.meta();
    assert_eq!((meta.id, meta.name), ("zoo-code", "Zoo Code"));
    assert_eq!(meta.tier, kenari_plan::Tier::Two);
    assert_eq!(meta.kind, kenari_plan::Kind::Extension);
    assert!(ZooCode.can_persist() && !ZooCode.can_launch());
    assert_eq!(
        ZooCode.strategies(None),
        &[Strategy::OwnedFile, Strategy::PatchedFile]
    );
    // Paste cannot work: Zoo imports the file at every start and replaces the profile with
    // the file's, so a key pasted into the profile would be wiped the next time.
    assert_eq!(ZooCode.key_placements(), &[KeyPlacement::Literal]);
    let keys: Vec<&str> = ZooCode.options().specs.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["model"]);
    let range = ZooCode.tested().unwrap();
    assert!(range.matches(&"3.88.0".parse().unwrap()));
    assert!(!range.matches(&"3.87.0".parse().unwrap()));
    assert!(!range.matches(&"3.89.0".parse().unwrap()));
}

#[test]
fn a_placement_the_target_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = World::new(catalog("rich")).at_home(&c.home);
    for placement in [KeyPlacement::Paste, KeyPlacement::Env("KENARI_API_KEY")] {
        let err = w.install(&ZooCode, placement).unwrap_err().to_string();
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
        let c = canary("existing");
        let mut w = world(&c, name.trim_end_matches("_no_model"));
        w.choices.model = model.map(str::to_string);
        let home = c.home.display().to_string();
        let shown = serde_json::to_string_pretty(&plan_for(&w))
            .unwrap()
            .mark_home(&home);
        crate::snapshot_text!(format!("literal_{name}"), shown);
    }
}

#[test]
fn another_gateway_is_reached_through_the_openai_compatible_profile() {
    // Zoo's `kenari` provider has the production address built in. A person who points
    // kenari at another gateway gets the generic provider, which takes a base URL.
    let c = canary("existing");
    let mut w = with_model(world(&c, "rich"), "claude-fable-5");
    w.gateway = Gateway::parse("http://127.0.0.1:4455", true).unwrap();
    let plan = plan_for(&w);
    let home = c.home.display().to_string();
    crate::snapshot_text!(
        "literal_other_gateway",
        serde_json::to_string_pretty(&plan)
            .unwrap()
            .mark_home(&home)
    );
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    let profile = import(&c)["providerProfiles"]["apiConfigs"]["Kenari"].clone();
    assert_eq!(profile["apiProvider"], "openai");
    assert_eq!(profile["openAiBaseUrl"], "http://127.0.0.1:4455/v1");
    assert_eq!(profile["openAiApiKey"], KEY);
    assert_eq!(profile["openAiModelId"], "claude-fable-5");
    assert_eq!(profile["openAiCustomModelInfo"]["contextWindow"], 1_000_000);
    assert!(profile.get("kenariApiKey").is_none());
    // It cannot start without a model.
    let mut none = world(&c, "rich");
    none.gateway = Gateway::parse("http://127.0.0.1:4455", true).unwrap();
    let err = none
        .install(&ZooCode, KeyPlacement::Literal)
        .unwrap_err()
        .to_string();
    assert!(err.contains("needs a Kenari model"), "{err}");
}

#[test]
fn the_delivery_is_literal_and_declares_exactly_the_import_file() {
    let c = canary("existing");
    let plan = plan_for(&world(&c, "rich"));
    assert_eq!(plan.delivery(), KeyDelivery::Literal);
    let copies: Vec<_> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    assert_eq!(copies, vec![c.at(IMPORT)]);
    for op in &plan.ops {
        let text = serde_json::to_string(op).unwrap();
        let path = match op {
            Op::Patch { path, .. } | Op::WriteOwnedFile { path, .. } => path.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            text.contains(kenari_plan::KEY_PLACEHOLDER),
            path == c.at(IMPORT),
            "{path:?}"
        );
    }
    assert!(touched(&plan).contains(&c.at(CODE_SETTINGS)));
}

#[test]
fn the_notices_say_what_zoo_does_with_the_file() {
    let c = canary("existing");
    let plan = plan_for(&world(&c, "rich"));
    let text: Vec<&str> = plan.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(
        text.iter()
            .any(|t| t.contains("Reload") && t.contains("Zoo Code")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.contains("every time") && t.contains("Kenari profile")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|t| t.contains("secret storage") && t.contains("kenari remove")),
        "{text:?}"
    );
    let empty = plan_for(&world(&c, "empty"));
    assert!(empty.notices.iter().any(|n| n.text.contains("no model")));
}

// ---- what the files say ----

#[test]
fn the_import_file_is_what_zoo_reads_and_the_setting_points_at_it() {
    let c = canary("existing");
    let w = with_model(world(&c, "rich"), "claude-fable-5");
    targetkit::install(&c, ID, &plan_for(&w), KEY);
    let doc = import(&c);
    let profiles = &doc["providerProfiles"];
    assert_eq!(profiles["currentApiConfigName"], "Kenari");
    let kenari = &profiles["apiConfigs"]["Kenari"];
    assert_eq!(
        kenari,
        &json!({
            "id": "kenari0001",
            "apiProvider": "kenari",
            "kenariApiKey": KEY,
            "kenariModelId": "claude-fable-5",
        })
    );
    assert_eq!(profiles["apiConfigs"].as_object().unwrap().len(), 1);
    assert_eq!(doc["globalSettings"], json!({}));
    assert_eq!(doc.as_object().unwrap().len(), 2);
    let settings = jsonc(&c.read(".config/Code/User/settings.json"));
    assert_eq!(settings[SETTING], "~/.config/zoo-code/kenari-import.json");
    // The file holds the key and is private; the settings file holds only a path.
    assert_eq!(c.files_holding(KEY), vec![c.at(IMPORT)]);
}

#[test]
fn without_a_chosen_model_the_profile_names_none_and_zoo_uses_its_own_default() {
    let c = canary("existing");
    targetkit::install(&c, ID, &plan_for(&world(&c, "rich")), KEY);
    let kenari = import(&c)["providerProfiles"]["apiConfigs"]["Kenari"].clone();
    assert!(kenari.get("kenariModelId").is_none(), "{kenari}");
}

#[test]
fn a_model_that_is_not_in_the_catalog_or_not_a_chat_model_is_refused() {
    let c = canary("existing");
    for id in ["nope", "gpt-image-2"] {
        let w = with_model(world(&c, "rich"), id);
        let err = w.install(&ZooCode, KeyPlacement::Literal).unwrap_err();
        assert!(err.to_string().contains(id), "{err}");
    }
}

#[test]
fn a_profile_name_or_id_that_is_catalog_text_is_never_used() {
    // Nothing from the catalog but the chosen model id reaches the file, and that is
    // checked to be a catalog model id (no quotes, no control characters).
    let mut weird = crate::testkit::model("evil\"id\n", None);
    weird.name = Some("{\"x\":1}".into());
    let c = canary("existing");
    let mut w = World::new(vec![weird])
        .at_home(&c.home)
        .detection(detect_at(&c));
    w.choices.model = Some("evil\"id\n".into());
    assert!(w.install(&ZooCode, KeyPlacement::Literal).is_err());
}

// ---- setup then remove: byte-identical on the canary HOMEs ----

#[test]
fn setup_then_remove_is_byte_identical_on_a_home_with_the_users_own_settings_and_comments() {
    for model in [Some("claude-fable-5"), None] {
        let c = canary("existing");
        let mut w = world(&c, "rich");
        w.choices.model = model.map(str::to_string);
        let installed = targetkit::assert_roundtrip(&c, ID, &plan_for(&w), KEY);
        assert!(!installed.0.is_empty());
    }
}

#[test]
fn a_fresh_home_with_an_empty_settings_file_round_trips() {
    let c = canary("fresh");
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "sparse")), KEY);
}

#[test]
fn a_home_where_no_editor_ever_ran_round_trips_and_leaves_no_directory_behind() {
    let c = Canary::empty();
    let w = World::new(catalog("rich")).at_home(&c.home);
    targetkit::assert_roundtrip(&c, ID, &plan_for(&w), KEY);
}

#[test]
fn two_editors_with_zoo_are_both_pointed_at_the_one_file_and_both_given_back() {
    let c = canary("two-editors");
    let plan = plan_for(&world(&c, "rich"));
    let files = touched(&plan);
    assert!(
        files.contains(&c.at(".config/Code/User/settings.json")),
        "{files:?}"
    );
    assert!(
        files.contains(&c.at(".config/Cursor/User/settings.json")),
        "{files:?}"
    );
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    for editor in ["Code", "Cursor"] {
        let text = c.read(&format!(".config/{editor}/User/settings.json"));
        assert_eq!(
            jsonc(&text)[SETTING],
            "~/.config/zoo-code/kenari-import.json"
        );
    }
    assert_eq!(c.files_holding(KEY), vec![c.at(IMPORT)]);
}

#[test]
fn an_empty_catalog_round_trips_too() {
    let c = canary("existing");
    targetkit::assert_roundtrip(&c, ID, &plan_for(&world(&c, "empty")), KEY);
}

#[test]
fn the_users_own_settings_files_and_directory_are_kept_while_kenari_is_set_up_and_after() {
    let c = canary("existing");
    targetkit::install(&c, ID, &plan_for(&world(&c, "rich")), KEY);
    let text = c.read(CODE_SETTINGS);
    for kept in [
        "// My editor settings.",
        "\"workbench.colorTheme\": \"Default Dark Modern\", // keep this one",
        "\"editor.defaultFormatter\": \"ms-python.black-formatter\",",
        "\"zoo-code.allowedCommands\": [\"npm test\", \"git log\"]",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    assert!(c.read(".config/zoo-code/my-profiles.json").contains("mine"));
    targetkit::remove(&c, ID);
    assert!(c.at(".config/zoo-code").is_dir(), "their directory stays");
    assert!(!c.at(IMPORT).exists());
}

// ---- the setting is the user's, not ours ----

#[test]
fn a_setting_that_already_points_at_the_users_own_import_file_is_never_replaced() {
    let c = canary("own-import");
    let w = world(&c, "rich");
    let err = w
        .install(&ZooCode, KeyPlacement::Literal)
        .unwrap_err()
        .to_string();
    assert!(err.contains("~/Documents/zoo/team-profiles.json"), "{err}");
    assert!(err.contains("will not replace"), "{err}");
    assert!(err.contains("Kenari profile"), "{err}");
}

#[test]
fn a_setting_that_already_points_at_the_file_kenari_made_is_fine_in_either_spelling() {
    for value in [
        "~/.config/zoo-code/kenari-import.json",
        "<home>/.config/zoo-code/kenari-import.json",
    ] {
        let c = canary("fresh");
        let value = value.replace("<home>", &c.home.display().to_string());
        // As JSON text: a Windows home has backslashes in it.
        let value = serde_json::to_string(&value).unwrap();
        c.write(
            CODE_SETTINGS,
            &format!("{{\n    \"{SETTING}\": {value}\n}}\n"),
        );
        let w = world(&c, "rich");
        let plan = w.install(&ZooCode, KeyPlacement::Literal).expect("ours");
        targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    }
}

#[test]
fn an_empty_setting_is_no_setting_to_zoo_and_to_kenari() {
    // Zoo skips the import for a blank path, so there is no file of the person's to protect.
    for blank in ["", "  "] {
        let c = canary("fresh");
        c.write(
            CODE_SETTINGS,
            &format!("{{\n    \"{SETTING}\": \"{blank}\"\n}}\n"),
        );
        let plan = world(&c, "rich")
            .install(&ZooCode, KeyPlacement::Literal)
            .expect("a blank setting is not theirs");
        targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    }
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
fn sync_follows_the_chosen_model() {
    let c = canary("existing");
    set_up(&c, Some("claude-fable-5"));
    let mut w = world(&c, "rich");
    w.choices.model = Some("agnes-2-0-flash:free".into());
    assert!(targetkit::sync(&c, ID, &plan_for(&w), KEY).changed());
    assert_eq!(
        import(&c)["providerProfiles"]["apiConfigs"]["Kenari"]["kenariModelId"],
        "agnes-2-0-flash:free"
    );
    w.choices.model = None;
    assert!(targetkit::sync(&c, ID, &plan_for(&w), KEY).changed());
    assert!(import(&c)["providerProfiles"]["apiConfigs"]["Kenari"]
        .get("kenariModelId")
        .is_none());
    assert!(!targetkit::sync(&c, ID, &plan_for(&w), KEY).changed());
}

#[test]
fn an_edit_of_the_setting_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let file = c.at(CODE_SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace("kenari-import.json", "kenari-import-mine.json"),
    )
    .unwrap();
    let edited = std::fs::read(&file).unwrap();
    let opts = targetkit::opts_for(&plan);
    let err = install::sync(ID, &plan, KEY, &c.paths, &opts)
        .unwrap_err()
        .to_string();
    assert!(err.contains("zoo-code.autoImportSettingsPath"), "{err}");
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("kenari-import-mine.json"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), edited, "sync wrote nothing");
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari-import-mine.json"), "{err}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        edited,
        "remove wrote nothing"
    );
    assert!(c.manifest().harnesses.contains_key(ID));
    assert!(c.at(IMPORT).exists(), "and the import file is still there");
}

#[test]
fn an_edit_of_the_import_file_stops_remove_and_the_file_is_not_deleted() {
    let c = canary("existing");
    set_up(&c, Some("claude-fable-5"));
    let file = c.at(IMPORT);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("\"Kenari\"", "\"My Kenari\"")).unwrap();
    let edited = std::fs::read(&file).unwrap();
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("kenari-import.json"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), edited);
    assert!(!err.contains(KEY), "{err}");
}

#[test]
fn an_edit_outside_kenaris_keys_survives_sync_and_remove() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let file = c.at(CODE_SETTINGS);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace("\"editor.fontSize\": 14", "\"editor.fontSize\": 16"),
    )
    .unwrap();
    let again = targetkit::sync(&c, ID, &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    targetkit::remove(&c, ID);
    let after = c.read(CODE_SETTINGS);
    assert!(after.contains("\"editor.fontSize\": 16"), "{after}");
    assert!(!after.contains("autoImportSettingsPath"), "{after}");
}

#[test]
fn rotating_the_key_rewrites_the_copy_and_the_old_one_stays_only_in_a_tracked_backup() {
    let c = canary("existing");
    let plan = set_up(&c, Some("claude-fable-5"));
    let new_key = "kn-d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2";
    assert!(targetkit::sync(&c, ID, &plan, new_key).changed());
    assert_eq!(c.files_holding(new_key), vec![c.at(IMPORT)]);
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
        let mode = std::fs::metadata(c.at(IMPORT))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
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
fn the_guide_names_the_setting_the_profile_and_the_cleanup() {
    let w = World::new(Vec::new());
    let guide = ZooCode.guide(&w.shared());
    let text = guide.steps.join("\n");
    assert!(text.contains("zoo-code.autoImportSettingsPath"), "{text}");
    assert!(text.contains("kenari setup zoo-code") && text.contains("Reload"));
    assert!(text.contains("Settings > Providers") || text.contains("Providers"));
    assert!(!text.contains("kn-"));
    assert!(guide
        .links
        .iter()
        .all(|(_, url)| url.starts_with("https://")));
    assert!(!guide.links.is_empty());
}
