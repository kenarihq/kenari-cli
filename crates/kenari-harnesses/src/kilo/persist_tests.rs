//! Kilo's persistent setup (docs/m4-spec.md D3): `~/.config/kilo/kilo.jsonc` patched in place
//! and the key in `auth.json`, for the CLI and for the Kilo Code extensions that read the same
//! files. Detection of the extensions, the plan over the three catalog fixtures, the setup,
//! sync, remove contract on canary HOMEs, drift both ways, and the key rules
//! (docs/m4-platform.md section 6).

use std::path::{Path, PathBuf};

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Detection, Harness, KeyDelivery, KeyPlacement, Op, Strategy};
use serde_json::Value;

use super::*;
use crate::testkit::MarkHome;
use crate::testkit::{catalog, model, FakeProbe, World};

const KEY: &str = "kn-c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
const ID: &str = "kilo";

fn fixture(scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/canary/kilo")
        .join(scenario)
        .join("home")
}

fn canary(scenario: &str) -> Canary {
    Canary::from_fixture(&fixture(scenario))
}

fn world(c: &Canary, catalog_name: &str) -> World {
    World::new(catalog(catalog_name)).at_home(&c.home)
}

fn config(c: &Canary) -> PathBuf {
    c.at(".config/kilo/kilo.jsonc")
}

fn auth(c: &Canary) -> PathBuf {
    c.at(".local/share/kilo/auth.json")
}

fn install_plan(w: &World, placement: KeyPlacement) -> kenari_plan::InstallPlan {
    w.install(&Kilo, placement).expect("a valid plan")
}

fn jsonc(text: &str) -> Value {
    crate::common::parse_jsonc(text).unwrap_or_else(|| panic!("not JSONC:\n{text}"))
}

// ---- detection: the CLI, the extensions and the files they share ----

#[test]
fn the_vs_code_extension_alone_makes_kilo_installed_without_a_binary() {
    let probe = FakeProbe::new().with_file(
        "/home/u/.vscode/extensions/extensions.json",
        r#"[{"identifier":{"id":"kilocode.kilo-code"},"version":"7.8.7"}]"#,
    );
    let found = Kilo.detect(&probe, Depth::Quick);
    assert!(found.installed, "the extension counts");
    assert!(found.binary.is_none());
    assert_eq!(found.version.unwrap().to_string(), "7.8.7");
    // Not a CLI: a launch has nothing to start.
    let w = World::new(catalog("rich")).detection(Kilo.detect(&probe, Depth::Quick));
    let err = w.launch(&Kilo, &[]).unwrap_err().to_string();
    assert!(
        err.contains("Kilo CLI") && err.contains("not on the PATH"),
        "{err}"
    );
}

#[test]
fn the_cli_version_wins_over_the_extensions() {
    let probe = FakeProbe::new()
        .with_binary("kilo")
        .with_output("kilo", "--version", "7.8.8\n")
        .with_file(
            "/home/u/.vscode/extensions/extensions.json",
            r#"[{"identifier":{"id":"kilocode.kilo-code"},"version":"7.8.7"}]"#,
        );
    let found = Kilo.detect(&probe, Depth::Quick);
    assert_eq!(found.version.unwrap().to_string(), "7.8.8");
    assert!(found.binary.is_some());
}

#[test]
fn leftover_config_or_auth_files_do_not_make_kilo_installed() {
    // M4-16: a persistent target is written only where its app is present. A `kilo.jsonc` or an
    // `auth.json` left behind by an uninstalled Kilo (or written by a tool that shares the
    // directory) is not an app: an unnamed `kenari setup` would otherwise store a child key
    // copy for nothing.
    for file in [
        "/home/u/.config/kilo/kilo.jsonc",
        "/home/u/.config/kilo/opencode.json",
        "/home/u/.local/share/kilo/auth.json",
    ] {
        let probe = FakeProbe::new().with_file(file, "{}");
        let found = Kilo.detect(&probe, Depth::Quick);
        assert!(!found.installed, "{file}");
        assert!(found.binary.is_none());
    }
    assert!(!Kilo.detect(&FakeProbe::new(), Depth::Quick).installed);
    // The CLI or an extension is what counts, with the files beside either.
    let cli = FakeProbe::new().with_binary("kilo");
    assert!(Kilo.detect(&cli, Depth::Quick).installed);
}

#[test]
fn the_file_kilo_itself_would_edit_comes_first_and_the_auth_file_is_listed() {
    // Kilo's own `globalConfigFile`: the first of kilo.jsonc, kilo.json, opencode.jsonc,
    // opencode.json, config.json that exists, else kilo.jsonc.
    let probe = FakeProbe::new().with_file("/home/u/.config/kilo/opencode.json", "{}");
    let found = Kilo.detect(&probe, Depth::Quick);
    assert_eq!(
        found.config_paths[0],
        PathBuf::from("/home/u/.config/kilo/opencode.json")
    );
    let both = probe.with_file("/home/u/.config/kilo/kilo.json", "{}");
    assert_eq!(
        Kilo.detect(&both, Depth::Quick).config_paths[0],
        PathBuf::from("/home/u/.config/kilo/kilo.json")
    );
    let found = Kilo.detect(&FakeProbe::new(), Depth::Quick);
    assert_eq!(
        found.config_paths[0],
        PathBuf::from("/home/u/.config/kilo/kilo.jsonc")
    );
    assert!(found
        .config_paths
        .contains(&PathBuf::from("/home/u/.local/share/kilo/auth.json")));
}

#[test]
fn xdg_homes_move_both_files() {
    let probe = FakeProbe::new()
        .with_env("XDG_CONFIG_HOME", "/cfg")
        .with_env("XDG_DATA_HOME", "/data");
    let found = Kilo.detect(&probe, Depth::Quick);
    assert_eq!(found.config_paths[0], PathBuf::from("/cfg/kilo/kilo.jsonc"));
    assert!(found
        .config_paths
        .contains(&PathBuf::from("/data/kilo/auth.json")));
    let w = World::new(catalog("rich"))
        .env("XDG_CONFIG_HOME", "/cfg")
        .env("XDG_DATA_HOME", "/data")
        .detection(found);
    let plan = install_plan(&w, KeyPlacement::Literal);
    let paths = touched(&plan);
    assert!(
        paths.contains(&PathBuf::from("/cfg/kilo/kilo.jsonc")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&PathBuf::from("/data/kilo/auth.json")),
        "{paths:?}"
    );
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

// ---- what the module declares ----

#[test]
fn kilo_launches_and_persists_and_holds_its_key_in_a_file_or_by_paste() {
    assert!(Kilo.can_launch() && Kilo.can_persist());
    assert_eq!(
        Kilo.strategies(None),
        &[
            Strategy::Env,
            Strategy::Overlay,
            Strategy::Router,
            Strategy::PatchedFile
        ]
    );
    assert_eq!(
        Kilo.key_placements(),
        &[KeyPlacement::Literal, KeyPlacement::Paste]
    );
}

#[test]
fn a_placement_the_target_does_not_offer_is_refused() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    let err = w
        .install(&Kilo, KeyPlacement::Env("KENARI_API_KEY"))
        .unwrap_err();
    assert!(
        err.to_string().contains("cannot hold the key that way"),
        "{err}"
    );
}

// ---- plan snapshots over the catalog fixtures ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty"] {
        let c = Canary::empty();
        let mut w = world(&c, name);
        w.detection.version = Some("7.8.8".parse().unwrap());
        if name == "sparse" {
            // Nothing in the sparse fixture is a chat model but glm-5-2 once it is listed.
            w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into()]);
        }
        let home = c.home.display().to_string();
        let shown = |plan: &kenari_plan::InstallPlan| {
            serde_json::to_string_pretty(plan).unwrap().mark_home(&home)
        };
        crate::snapshot_text!(
            format!("literal_{name}"),
            shown(&install_plan(&w, KeyPlacement::Literal))
        );
        crate::snapshot_text!(
            format!("paste_{name}"),
            shown(&install_plan(&w, KeyPlacement::Paste))
        );
    }
}

#[test]
fn the_chosen_models_become_the_default_and_the_small_model() {
    let c = Canary::empty();
    let mut w = world(&c, "live");
    w.choices.model = Some("glm-5-2".into());
    w.choices.small_model = Some("gpt-6-sol".into());
    let plan = install_plan(&w, KeyPlacement::Literal);
    targetkit::install(&c, ID, &plan, KEY);
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert_eq!(doc["model"], "kenari/glm-5-2");
    assert_eq!(doc["small_model"], "kenari/gpt-6-sol");
    // Without a choice Kilo keeps its own default.
    let c = Canary::empty();
    let plan = install_plan(&world(&c, "live"), KeyPlacement::Literal);
    targetkit::install(&c, ID, &plan, KEY);
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert!(doc.get("model").is_none() && doc.get("small_model").is_none());
}

#[test]
fn each_placement_yields_one_delivery_and_literal_declares_exactly_the_auth_file() {
    let c = Canary::empty();
    let w = world(&c, "rich");
    let literal = install_plan(&w, KeyPlacement::Literal);
    assert_eq!(literal.delivery(), KeyDelivery::Literal);
    let copies: Vec<_> = literal
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert_eq!(copies, vec![auth(&c)]);
    // The placeholder is in the auth file's patch and nowhere else.
    for op in &literal.ops {
        let text = serde_json::to_string(op).unwrap();
        let path = touched_one(op);
        assert_eq!(
            text.contains(kenari_plan::KEY_PLACEHOLDER),
            path == auth(&c),
            "{path:?}"
        );
    }
    let paste = install_plan(&w, KeyPlacement::Paste);
    assert!(matches!(paste.delivery(), KeyDelivery::Paste { .. }));
    assert!(paste.secret_copies.is_empty());
    assert!(!serde_json::to_string(&paste)
        .unwrap()
        .contains(kenari_plan::KEY_PLACEHOLDER));
    assert!(paste.ops.iter().any(|op| matches!(op, Op::Instruct { .. })));
    assert!(!touched(&paste).contains(&auth(&c)));
}

fn touched_one(op: &Op) -> PathBuf {
    match op {
        Op::Patch { path, .. } | Op::WriteOwnedFile { path, .. } => path.clone(),
        _ => PathBuf::new(),
    }
}

#[test]
fn the_literal_plan_says_kilo_copies_the_key_into_its_own_database() {
    // M4-23: found by searching every file, binary ones included, after a real `kilo run`.
    let c = Canary::empty();
    let plan = install_plan(&world(&c, "rich"), KeyPlacement::Literal);
    assert!(
        plan.notices.iter().any(|n| n.text.contains("kilo.db")
            && n.text.contains("credential")
            && n.text.contains("revokes")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn the_paste_plan_says_where_kilo_keeps_the_pasted_key_and_how_to_delete_it() {
    // Kilo stores a pasted key in auth.json itself, which kenari did not write and so
    // cannot take back: `remove` revokes the key, and the person deletes Kilo's entry.
    let c = Canary::empty();
    let plan = install_plan(&world(&c, "rich"), KeyPlacement::Paste);
    let text: Vec<&str> = plan.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(
        text.iter()
            .any(|t| t.contains("auth.json") && t.contains("kilo providers logout -p kenari")),
        "{text:?}"
    );
    // A literal copy is kenari's own and `remove` takes it away: no such notice.
    let literal = install_plan(&world(&c, "rich"), KeyPlacement::Literal);
    assert!(literal
        .notices
        .iter()
        .all(|n| !n.text.contains("providers logout")));
}

#[test]
fn an_empty_catalog_lists_no_models_and_says_so() {
    let c = Canary::empty();
    let plan = install_plan(&world(&c, "empty"), KeyPlacement::Literal);
    assert!(
        plan.notices.iter().any(|n| n.text.contains("no model")),
        "{:?}",
        plan.notices
    );
    targetkit::install(&c, ID, &plan, KEY);
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert!(doc["provider"]["kenari"].get("models").is_none());
    assert!(doc["provider"]["kenari"].get("whitelist").is_none());
}

#[test]
fn a_preset_that_selects_nothing_from_a_catalog_with_models_is_refused() {
    let c = Canary::empty();
    let mut w = world(&c, "rich");
    w.choices.preset = kenari_core::Preset::Ids(vec!["not-a-model".into()]);
    let err = w
        .install(&Kilo, KeyPlacement::Literal)
        .unwrap_err()
        .to_string();
    assert!(err.contains("preset selects no Kenari model"), "{err}");
}

// M4-5: a persistent file carries no attribution header, attribution on or off.
#[test]
fn a_persistent_file_carries_no_attribution_header_whatever_the_setting() {
    for attribution in [true, false] {
        let c = Canary::empty();
        let mut w = world(&c, "rich");
        w.detection.version = Some("7.8.8".parse().unwrap());
        w.attribution = attribution;
        let plan = install_plan(&w, KeyPlacement::Literal);
        targetkit::install(&c, ID, &plan, KEY);
        let text = c.read(".config/kilo/kilo.jsonc");
        assert!(!text.contains("X-Kenari-Client"), "{text}");
        let doc = jsonc(&text);
        assert!(doc["provider"]["kenari"]["options"]
            .get("headers")
            .is_none());
    }
}

// ---- the wire and the address of every model ----

#[test]
fn every_model_names_its_own_package_and_the_gateway_not_a_router() {
    let c = Canary::empty();
    let plan = install_plan(&world(&c, "live"), KeyPlacement::Literal);
    targetkit::install(&c, ID, &plan, KEY);
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    let provider = &doc["provider"]["kenari"];
    assert_eq!(provider["options"]["baseURL"], "https://kenari.id/v1");
    assert_eq!(provider["api"], "https://kenari.id/v1");
    // `env: []` switches off the built-in provider's KENARI_API_KEY (M4-15); no key in options.
    assert_eq!(provider["env"], serde_json::json!([]));
    assert!(provider["options"].get("apiKey").is_none());
    let models = provider["models"].as_object().unwrap();
    assert!(!models.is_empty());
    for (id, entry) in models {
        assert_eq!(entry["id"], *id);
        assert_eq!(entry["provider"]["api"], "https://kenari.id/v1", "{id}");
        assert!(entry["provider"]["npm"]
            .as_str()
            .unwrap()
            .starts_with("@ai-sdk/"));
    }
    let whitelist: Vec<_> = provider["whitelist"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let mut listed: Vec<_> = models.keys().cloned().collect();
    listed.sort();
    let mut sorted = whitelist.clone();
    sorted.sort();
    assert_eq!(listed, sorted);
    let text = c.read(".config/kilo/kilo.jsonc");
    assert!(!text.contains("{{kenari:router-url}}") && !text.contains("127.0.0.1"));
}

#[test]
fn catalog_text_reaches_the_file_only_as_data() {
    let mut weird = model("weird-model", None);
    weird.name = Some("{env:HOME} \"quoted\"\nline {file:/etc/passwd}".into());
    let mut w = World::new(vec![weird]);
    let c = Canary::empty();
    w.home = c.home.clone();
    w.choices.preset = kenari_core::Preset::Ids(vec!["weird-model".into()]);
    let plan = install_plan(&w, KeyPlacement::Literal);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    let text = c.read(".config/kilo/kilo.jsonc");
    let doc = jsonc(&text);
    let name = doc["provider"]["kenari"]["models"]["weird-model"]["name"]
        .as_str()
        .unwrap();
    assert!(
        !name.contains("{env:") && !name.contains("{file:"),
        "{name}"
    );
    assert!(
        !text.contains("{env:HOME}") && !text.contains("{file:"),
        "{text}"
    );
}

// ---- setup then remove: byte-identical on the canary HOMEs ----

#[test]
fn literal_setup_then_remove_is_byte_identical_on_a_home_with_the_users_own_providers_and_comments()
{
    let c = canary("existing");
    let plan = install_plan(&world(&c, "rich"), KeyPlacement::Literal);
    let installed = targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    assert!(!installed.0.is_empty());
}

#[test]
fn paste_setup_then_remove_is_byte_identical_and_writes_no_key() {
    let c = canary("existing");
    let plan = install_plan(&world(&c, "rich"), KeyPlacement::Paste);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
    assert!(c.manifest().harnesses[ID]
        .manual_steps()
        .iter()
        .any(|s| s.contains("providers login")));
    targetkit::remove(&c, ID);
}

#[test]
fn a_fresh_home_with_only_kilos_seeded_config_round_trips() {
    for placement in [KeyPlacement::Literal, KeyPlacement::Paste] {
        let c = canary("fresh");
        let plan = install_plan(&world(&c, "sparse"), placement);
        targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    }
}

#[test]
fn a_home_that_never_ran_kilo_round_trips_and_leaves_no_directory_behind() {
    for placement in [KeyPlacement::Literal, KeyPlacement::Paste] {
        let c = Canary::empty();
        let plan = install_plan(&world(&c, "rich"), placement);
        targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    }
}

#[test]
fn an_empty_catalog_round_trips_too() {
    let c = canary("existing");
    let plan = install_plan(&world(&c, "empty"), KeyPlacement::Literal);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
}

#[test]
fn the_legacy_opencode_file_is_the_one_patched_when_it_is_the_only_one() {
    let c = canary("existing-legacy");
    let probe_files = FakeProbe::new();
    let _ = probe_files;
    let detection = Detection {
        installed: true,
        config_paths: vec![c.at(".config/kilo/opencode.json")],
        ..Detection::default()
    };
    let w = world(&c, "rich").detection(detection);
    let plan = install_plan(&w, KeyPlacement::Literal);
    assert!(touched(&plan).contains(&c.at(".config/kilo/opencode.json")));
    assert!(!touched(&plan).contains(&config(&c)));
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    assert!(!config(&c).exists(), "no second config file is made");
    assert!(c
        .read(".config/kilo/opencode.json")
        .contains("sk-not-a-kenari-key"));
}

#[test]
fn the_users_own_content_is_kept_while_kenari_is_set_up() {
    let c = canary("existing");
    let plan = install_plan(&world(&c, "rich"), KeyPlacement::Literal);
    targetkit::install(&c, ID, &plan, KEY);
    let text = c.read(".config/kilo/kilo.jsonc");
    for kept in [
        "// Kilo settings. My own providers, MCP servers and comments.",
        "\"model\": \"mycorp/llama-70b\", // my default, do not touch",
        "\"apiKey\": \"sk-not-a-kenari-key\", // for the proxy",
        "\"theme\": \"tokyonight\"",
        "\"bash\": \"ask\"",
        "https://docs.mycorp.example/mcp",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    let doc = jsonc(&text);
    assert_eq!(doc["provider"]["kenari"]["name"], "Kenari");
    assert_eq!(doc["provider"]["mycorp"]["name"], "MyCorp");
    // The key is in the auth file next to the user's own login, which is untouched.
    let auth_text = c.read(".local/share/kilo/auth.json");
    let auth_doc: Value = serde_json::from_str(&auth_text).unwrap();
    assert_eq!(auth_doc["kenari"]["type"], "api");
    assert_eq!(auth_doc["kenari"]["key"], KEY);
    assert_eq!(auth_doc["openrouter"]["key"], "sk-or-v1-not-a-kenari-key");
    assert_eq!(c.files_holding(KEY), vec![auth(&c)]);
}

// ---- sync and drift (DESIGN 5.6) ----

fn set_up(c: &Canary, catalog_name: &str) -> kenari_plan::InstallPlan {
    let plan = install_plan(&world(c, catalog_name), KeyPlacement::Literal);
    targetkit::install(c, ID, &plan, KEY);
    plan
}

#[test]
fn sync_re_renders_a_new_catalog_over_the_recorded_setup() {
    let c = canary("existing");
    let mut w = world(&c, "live");
    w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into()]);
    let first = install_plan(&w, KeyPlacement::Literal);
    targetkit::install(&c, ID, &first, KEY);
    let before = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert_eq!(
        before["provider"]["kenari"]["models"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    // The catalog grew: a second model is listed.
    w.choices.preset = kenari_core::Preset::Ids(vec!["glm-5-2".into(), "gpt-6-sol".into()]);
    let second = install_plan(&w, KeyPlacement::Literal);
    let report = targetkit::sync(&c, ID, &second, KEY);
    assert!(report.changed());
    let after = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    let models = after["provider"]["kenari"]["models"].as_object().unwrap();
    assert!(models.contains_key("glm-5-2") && models.contains_key("gpt-6-sol"));
    // And it shrank again: the model that left is gone from the file.
    let report = targetkit::sync(&c, ID, &first, KEY);
    assert!(report.changed());
    let back = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    let models = back["provider"]["kenari"]["models"].as_object().unwrap();
    assert!(models.contains_key("glm-5-2") && !models.contains_key("gpt-6-sol"));
    assert_eq!(
        back["provider"]["kenari"]["whitelist"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    targetkit::remove(&c, ID);
    assert!(c
        .read(".config/kilo/kilo.jsonc")
        .contains("sk-not-a-kenari-key"));
}

#[test]
fn sync_to_an_empty_catalog_takes_the_old_list_out_and_a_second_sync_changes_nothing() {
    let c = canary("existing");
    set_up(&c, "rich");
    let empty = install_plan(&world(&c, "empty"), KeyPlacement::Literal);
    let report = targetkit::sync(&c, ID, &empty, KEY);
    assert!(report.changed());
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert!(doc["provider"]["kenari"].get("models").is_none(), "{doc}");
    assert!(
        doc["provider"]["kenari"].get("whitelist").is_none(),
        "{doc}"
    );
    assert_eq!(doc["provider"]["kenari"]["name"], "Kenari");
    assert!(!targetkit::sync(&c, ID, &empty, KEY).changed());
    targetkit::remove(&c, ID);
    assert!(!c.read(".config/kilo/kilo.jsonc").contains("Kenari"));
}

#[test]
fn an_edit_inside_kenaris_keys_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("existing");
    let plan = set_up(&c, "rich");
    let text = std::fs::read_to_string(config(&c)).unwrap();
    std::fs::write(
        config(&c),
        text.replace("\"name\": \"Kenari\"", "\"name\": \"My Kenari\""),
    )
    .unwrap();
    let edited = std::fs::read(config(&c)).unwrap();
    let opts = targetkit::opts_for(&plan);
    let err = install::sync(ID, &plan, KEY, &c.paths, &opts)
        .unwrap_err()
        .to_string();
    assert!(err.contains("/provider/kenari"), "{err}");
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("My Kenari"), "{err}");
    assert_eq!(
        std::fs::read(config(&c)).unwrap(),
        edited,
        "sync wrote nothing"
    );
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("My Kenari"), "{err}");
    assert_eq!(
        std::fs::read(config(&c)).unwrap(),
        edited,
        "remove wrote nothing"
    );
    assert!(
        c.manifest().harnesses.contains_key(ID),
        "and the record stays"
    );
}

#[test]
fn a_different_key_in_the_key_slot_is_the_persons_own_and_sync_and_remove_stop_on_it() {
    // M4-14. A rotation is kenari's own previous key; a key the person pasted over it
    // (`kilo providers login -p kenari` with a key of theirs) is theirs, so neither `sync`
    // nor `remove` overwrites or deletes it.
    let c = canary("existing");
    let plan = set_up(&c, "rich");
    let text = std::fs::read_to_string(auth(&c)).unwrap();
    let other = "kn-e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3";
    let pasted = text.replace(KEY, other);
    std::fs::write(auth(&c), &pasted).unwrap();
    let err = install::sync(ID, &plan, KEY, &c.paths, &targetkit::opts_for(&plan))
        .unwrap_err()
        .to_string();
    assert!(err.contains("is yours"), "{err}");
    let err = install::remove(ID, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("is yours"), "{err}");
    assert_eq!(std::fs::read_to_string(auth(&c)).unwrap(), pasted);
    assert!(c.manifest().harnesses.contains_key(ID));
}

#[test]
fn an_edit_outside_kenaris_keys_survives_sync_and_remove() {
    let c = canary("existing");
    let plan = set_up(&c, "rich");
    let text = std::fs::read_to_string(config(&c)).unwrap();
    std::fs::write(config(&c), text.replace("tokyonight", "gruvbox")).unwrap();
    let again = targetkit::sync(&c, ID, &plan, KEY);
    assert!(!again.changed(), "{:?}", again.changes);
    assert!(c.read(".config/kilo/kilo.jsonc").contains("gruvbox"));
    targetkit::remove(&c, ID);
    let after = c.read(".config/kilo/kilo.jsonc");
    assert!(
        after.contains("gruvbox") && !after.contains("tokyonight"),
        "{after}"
    );
    assert!(!after.contains("Kenari"), "{after}");
}

#[test]
fn rotating_the_key_rewrites_the_copy_and_the_old_one_stays_only_in_a_tracked_backup() {
    let c = canary("existing");
    let plan = set_up(&c, "rich");
    let new_key = "kn-d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2";
    let report = targetkit::sync(&c, ID, &plan, new_key);
    assert!(report.changed());
    assert_eq!(c.files_holding(new_key), vec![auth(&c)]);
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
    let plan = set_up(&c, "rich");
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(auth(&c)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    targetkit::remove(&c, ID);
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
}

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("existing");
    let plan = install_plan(&world(&c, "rich"), KeyPlacement::Literal);
    let before = c.snapshot();
    let err = install::install(ID, &plan, KEY, &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn the_guide_names_the_persistent_setup_and_the_extensions() {
    let w = World::new(Vec::new());
    let text = Kilo.guide(&w.shared()).steps.join("\n");
    assert!(text.contains("kenari setup --persist kilo"), "{text}");
    assert!(text.contains("auth.json") && text.contains("VS Code and JetBrains"));
    assert!(!text.contains("kn-"));
}

// ---- M4-15: Kilo uses the child key and nothing else ----
//
// Verified on the real `@kilocode/cli` 7.8.8 (docs/smoke/kilo-persistent.md, "Which key wins"):
// `options.apiKey` of the provider beats `auth.json`, which beats the variables in the
// provider's `env` list; an empty or null `options.apiKey` is used as it is (no fallthrough).
// So the plan has to empty the `env` list and to replace an `options.apiKey` the person had.

/// A world at `c` whose detection has read the canary's files.
fn detected_world(c: &Canary, catalog_name: &str) -> World {
    let probe = FakeProbe::over_home(&c.home);
    world(c, catalog_name).detection(Kilo.detect(&probe, Depth::Quick))
}

const OWN_KENARI_PROVIDER: &str = r#"{
  "$schema": "https://app.kilo.ai/config.json",
  "provider": {
    "kenari": {
      "options": {
        "apiKey": "{env:KENARI_API_KEY}", // the login key, from my shell
        "timeout": 600000
      }
    }
  }
}
"#;

#[test]
fn the_provider_names_no_environment_variable_in_either_placement() {
    // Kilo's built-in `kenari` provider reads KENARI_API_KEY, which is kenari's own variable
    // for the login key. With `env: []` that read is switched off (real Kilo: a pasted or
    // missing key never falls back to the login key in a shell).
    for placement in [KeyPlacement::Literal, KeyPlacement::Paste] {
        let c = canary("existing");
        let plan = install_plan(&world(&c, "rich"), placement);
        targetkit::install(&c, ID, &plan, KEY);
        let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
        assert_eq!(
            doc["provider"]["kenari"]["env"],
            serde_json::json!([]),
            "{placement:?}"
        );
        targetkit::remove(&c, ID);
    }
}

#[test]
fn an_options_api_key_the_person_had_is_replaced_by_the_child_key_and_given_back() {
    // The person's `{env:KENARI_API_KEY}` is the login key. Kilo prefers it to auth.json, so
    // the child key written there would never be used.
    for own in ["{env:KENARI_API_KEY}", "sk-not-a-kenari-key"] {
        let c = Canary::empty();
        c.write(
            ".config/kilo/kilo.jsonc",
            &OWN_KENARI_PROVIDER.replace("{env:KENARI_API_KEY}", own),
        );
        let w = detected_world(&c, "rich");
        let plan = install_plan(&w, KeyPlacement::Literal);
        targetkit::assert_roundtrip(&c, ID, &plan, KEY);
        targetkit::install(&c, ID, &plan, KEY);
        let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
        let options = &doc["provider"]["kenari"]["options"];
        assert_eq!(options["apiKey"], KEY, "{own}");
        assert_eq!(options["timeout"], 600000, "their other options stay");
        // One copy of the key, in the place Kilo reads first; not a second one in auth.json.
        assert_eq!(c.files_holding(KEY), vec![config(&c)], "{own}");
        assert!(!auth(&c).exists(), "{own}");
        targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
        // sync keeps it, and remove gives the person's value back.
        let again = targetkit::sync(
            &c,
            ID,
            &install_plan(&detected_world(&c, "rich"), KeyPlacement::Literal),
            KEY,
        );
        assert!(!again.changed(), "{:?}", again.changes);
        targetkit::remove(&c, ID);
        let text = c.read(".config/kilo/kilo.jsonc");
        assert!(text.contains(own) && !text.contains(KEY), "{text}");
    }
}

#[test]
fn a_pasted_key_cannot_beat_an_options_api_key_so_the_plan_refuses_and_says_how_to_go_on() {
    let c = Canary::empty();
    c.write(".config/kilo/kilo.jsonc", OWN_KENARI_PROVIDER);
    let err = detected_world(&c, "rich")
        .install(&Kilo, KeyPlacement::Paste)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("options.apiKey") && err.contains("auth.json") && err.contains("kilo.jsonc"),
        "{err}"
    );
}

#[test]
fn no_options_api_key_means_the_key_goes_to_auth_json_as_before() {
    let c = canary("existing");
    let w = detected_world(&c, "rich");
    let plan = install_plan(&w, KeyPlacement::Literal);
    targetkit::install(&c, ID, &plan, KEY);
    assert_eq!(c.files_holding(KEY), vec![auth(&c)]);
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert!(doc["provider"]["kenari"]["options"].get("apiKey").is_none());
    // The person's apiKey on their own provider is not Kenari's and is not touched.
    assert_eq!(
        doc["provider"]["mycorp"]["options"]["apiKey"],
        "sk-not-a-kenari-key"
    );
}

// ---- M4-43: every global config file Kilo merges is looked at ----
//
// Kilo loads config.json, kilo.json, kilo.jsonc, opencode.json and opencode.jsonc from its
// global directory, merged in that order, so a `provider.kenari.options.apiKey` in any of them
// beats the child key in auth.json (a later file's value wins over an earlier file's). kenari
// patches the one file Kilo itself would write and does not edit a second file of the person's:
// a key option in another file refuses the setup, naming it. An explicit `null` is a key
// option (docs/smoke/kilo-persistent.md: "auth + options.apiKey = null": the request is not
// sent), in the file kenari writes it is replaced like a string.

const NO_KEY_CONFIG: &str = "{\n  \"$schema\": \"https://app.kilo.ai/config.json\"\n}\n";

fn provider_with_key(value: &str) -> String {
    format!(
        "{{\n  \"provider\": {{\n    \"kenari\": {{\n      \"options\": {{\n        \"apiKey\": {value}\n      }}\n    }}\n  }}\n}}\n"
    )
}

#[test]
fn a_key_option_in_another_global_config_file_refuses_the_setup_and_names_the_file() {
    for other in [
        "config.json",
        "kilo.json",
        "opencode.json",
        "opencode.jsonc",
    ] {
        for value in ["\"{env:KENARI_API_KEY}\"", "\"sk-theirs\"", "null", "\"\""] {
            for placement in [KeyPlacement::Literal, KeyPlacement::Paste] {
                let c = Canary::empty();
                c.write(".config/kilo/kilo.jsonc", NO_KEY_CONFIG);
                c.write(&format!(".config/kilo/{other}"), &provider_with_key(value));
                let err = detected_world(&c, "rich")
                    .install(&Kilo, placement)
                    .map(|_| ())
                    .expect_err(&format!("{other} {value} {placement:?} was not refused"))
                    .to_string();
                assert!(err.contains(other), "{other}: {err}");
                assert!(err.contains("options.apiKey"), "{other}: {err}");
            }
        }
    }
}

#[test]
fn a_global_config_file_without_a_key_option_does_not_refuse_anything() {
    for other in [
        "config.json",
        "kilo.json",
        "opencode.json",
        "opencode.jsonc",
    ] {
        let c = Canary::empty();
        c.write(".config/kilo/kilo.jsonc", NO_KEY_CONFIG);
        c.write(
            &format!(".config/kilo/{other}"),
            "{\n  \"provider\": {\"kenari\": {\"options\": {\"timeout\": 5}}, \"mycorp\": {\"options\": {\"apiKey\": \"sk-mine\"}}}\n}\n",
        );
        detected_world(&c, "rich")
            .install(&Kilo, KeyPlacement::Literal)
            .unwrap_or_else(|e| panic!("{other}: {e}"));
    }
}

#[test]
fn an_explicit_null_key_option_in_the_written_file_is_replaced_like_a_string() {
    let c = Canary::empty();
    c.write(".config/kilo/kilo.jsonc", &provider_with_key("null"));
    let w = detected_world(&c, "rich");
    let plan = install_plan(&w, KeyPlacement::Literal);
    targetkit::assert_roundtrip(&c, ID, &plan, KEY);
    targetkit::install(&c, ID, &plan, KEY);
    let doc = jsonc(&c.read(".config/kilo/kilo.jsonc"));
    assert_eq!(doc["provider"]["kenari"]["options"]["apiKey"], KEY);
    assert_eq!(c.files_holding(KEY), vec![config(&c)]);
    assert!(!auth(&c).exists(), "a second copy in auth.json");
    targetkit::remove(&c, ID);
    assert!(c.read(".config/kilo/kilo.jsonc").contains("null"));
    // Paste cannot beat it either.
    let err = detected_world(&c, "rich")
        .install(&Kilo, KeyPlacement::Paste)
        .unwrap_err()
        .to_string();
    assert!(err.contains("options.apiKey"), "{err}");
}

// ---- M4-22: a relative XDG directory is ignored ----

#[test]
fn a_relative_xdg_home_is_ignored_and_never_reaches_the_executor_as_a_relative_path() {
    let probe = FakeProbe::new()
        .with_env("XDG_CONFIG_HOME", "cfg")
        .with_env("XDG_DATA_HOME", "data");
    let found = Kilo.detect(&probe, Depth::Quick);
    assert_eq!(
        found.config_paths[0],
        PathBuf::from("/home/u/.config/kilo/kilo.jsonc")
    );
    assert!(found
        .config_paths
        .contains(&PathBuf::from("/home/u/.local/share/kilo/auth.json")));
    let w = World::new(catalog("rich"))
        .env("XDG_CONFIG_HOME", "cfg")
        .env("XDG_DATA_HOME", "data")
        .detection(found);
    let plan = install_plan(&w, KeyPlacement::Literal);
    for path in touched(&plan) {
        // Absolute for the machine the plan is for, which is a Linux one.
        assert!(
            kenari_core::paths::is_absolute_for(
                kenari_core::paths::Os::Linux,
                &crate::testkit::posix(&path)
            ),
            "{path:?}"
        );
    }
}
