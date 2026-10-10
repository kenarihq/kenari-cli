//! Copilot in VS Code: detection of the VS Code builds, the plan over the catalog fixtures,
//! setup then remove on canary HOMEs (one build, two builds, comments, a fresh profile),
//! sync and drift (including what VS Code does to the group when a key is pasted), and the key
//! rules (docs/m4-platform.md, section 6).

use std::path::PathBuf;

use kenari_exec::install::{self, InstallOpts};
use kenari_exec::targetkit::{self, Canary};
use kenari_plan::{Depth, Harness, KeyDelivery, KeyPlacement, KEY_PLACEHOLDER};
use serde_json::Value;

use super::*;
use crate::persist_testkit::{
    assert_no_kenari_key_in_fixtures, canary, each, shown, world, KEY, KEY2,
};
use crate::testkit::{catalog, FakeProbe, World};

const CODE: &str = ".config/Code/User/chatLanguageModels.json";
/// Where the deb package of VS Code keeps the Copilot Chat extension it ships with (checked on the
/// 1.141.0 tarball: `resources/app/extensions/copilot/package.json`).
const BUILTIN: &str = "/usr/share/code/resources/app/extensions/copilot/package.json";
const INSIDERS: &str = ".config/Code - Insiders/User/chatLanguageModels.json";

/// What `detect` sees of a canary HOME: every small file under it.
fn detection_of(c: &Canary) -> Detection {
    Copilot.detect(&FakeProbe::over_home(&c.home), Depth::Quick)
}

fn plan_for(
    c: &Canary,
    catalog_name: &str,
    placement: KeyPlacement,
) -> Result<InstallPlan, PlanError> {
    world(c, catalog_name)
        .detection(detection_of(c))
        .install(&Copilot, placement)
}

fn patches(plan: &InstallPlan) -> Vec<(&PathBuf, &Vec<Edit>)> {
    plan.ops
        .iter()
        .filter_map(|op| match op {
            Op::Patch { path, edits, .. } => Some((path, edits)),
            _ => None,
        })
        .collect()
}

/// The Kenari group of the first patch.
fn group_of(plan: &InstallPlan) -> &Value {
    let (_, edits) = patches(plan).into_iter().next().expect("a patch");
    match &edits[0] {
        Edit::Upsert { value, .. } => value,
        other => panic!("an upsert expected: {other:?}"),
    }
}

fn file(c: &Canary, rel: &str) -> Value {
    kenari_edit::parse(Format::Jsonc, &c.read(rel)).expect("a models file")
}

fn kenari_group(c: &Canary, rel: &str) -> Value {
    file(c, rel)
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == GROUP_NAME)
        .cloned()
        .unwrap_or(Value::Null)
}

// ---- detection ----

#[test]
fn detect_reads_the_version_from_the_first_line_and_names_the_models_file() {
    let probe = FakeProbe::new()
        .with_binary("code")
        .with_file(BUILTIN, "{}")
        .with_output(
            "code",
            "--version",
            "1.141.0\nabcdef0123456789abcdef0123456789abcdef01\nx64\n",
        );
    let found = Copilot.detect(&probe, Depth::Quick);
    assert!(found.installed);
    assert_eq!(found.binary, Some(PathBuf::from("/usr/bin/code")));
    assert_eq!(
        found.version.map(|v| v.to_string()).as_deref(),
        Some("1.141.0")
    );
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from(
            "/home/u/.config/Code/User/chatLanguageModels.json"
        )]
    );
}

#[test]
fn the_builds_with_copilot_chat_are_all_listed_and_an_empty_machine_has_none() {
    let both = FakeProbe::new()
        .with_file("/home/u/.vscode/extensions/extensions.json", LISTED)
        .with_file(
            "/home/u/.vscode-insiders/extensions/extensions.json",
            LISTED,
        );
    let found = Copilot.detect(&both, Depth::Quick);
    assert!(found.installed && found.binary.is_none());
    assert_eq!(
        found.config_paths,
        vec![
            PathBuf::from("/home/u/.config/Code/User/chatLanguageModels.json"),
            PathBuf::from("/home/u/.config/Code - Insiders/User/chatLanguageModels.json")
        ]
    );
    let absent = Copilot.detect(&FakeProbe::new(), Depth::Quick);
    assert!(!absent.installed && absent.binary.is_none() && absent.version.is_none());
    // Nothing found: status still has the stable build's path to show.
    assert_eq!(
        absent.config_paths,
        vec![PathBuf::from(
            "/home/u/.config/Code/User/chatLanguageModels.json"
        )]
    );
}

// M4-16: a persistent target writes only where its app is present. A VS Code build whose user
// directory merely exists (settings.json, keybindings) is not a Copilot Chat install, and a copy of the
// key there would serve no app the person uses.

/// An `extensions.json` that lists Copilot Chat.
const LISTED: &str = r#"[{"identifier":{"id":"GitHub.copilot-chat"},"version":"0.50.0"}]"#;

fn copilot_found(probe: &FakeProbe) -> bool {
    Copilot.detect(probe, Depth::Quick).installed
}

#[test]
fn a_user_directory_without_copilot_chat_is_not_a_copilot_build() {
    let probe = FakeProbe::new()
        .with_file("/home/u/.config/Code/User/settings.json", "{}")
        .with_file("/home/u/.config/Code - Insiders/User/settings.json", "{}")
        .with_file("/home/u/.config/VSCodium/User/keybindings.json", "[]");
    let found = Copilot.detect(&probe, Depth::Quick);
    assert!(!found.installed, "{:?}", found.config_paths);
    // A VS Code on the PATH without the extension is not one either (VSCodium does not ship it).
    assert!(!copilot_found(&FakeProbe::new().with_binary("codium")));
    assert!(!copilot_found(
        &FakeProbe::new().with_binary("code-insiders")
    ));
}

#[test]
fn copilot_chat_is_found_by_what_it_leaves_or_ships() {
    // 1 and 2. What an uninstalled Copilot Chat leaves behind is not the extension (M4-45): a
    //    language-models file, the extension's directory in global storage, a user directory.
    assert!(!copilot_found(&FakeProbe::new().with_file(
        "/home/u/.config/Code/User/chatLanguageModels.json",
        "[]"
    )));
    assert!(!copilot_found(&FakeProbe::new().with_file(
        "/home/u/.config/Code/User/globalStorage/github.copilot-chat/state.json",
        "{}"
    )));
    // The extension is installed in the build that lists it, and only in that one.
    let stable = FakeProbe::new().with_file("/home/u/.vscode/extensions/extensions.json", LISTED);
    let found = Copilot.detect(&stable, Depth::Quick);
    assert!(found.installed);
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from(
            "/home/u/.config/Code/User/chatLanguageModels.json"
        )]
    );
    // 3. It is listed among the installed extensions of the build (VSCodium installs it by hand).
    let listed = r#"[{"identifier":{"id":"GitHub.copilot-chat"},"version":"0.50.0"}]"#;
    let vscodium =
        FakeProbe::new().with_file("/home/u/.vscode-oss/extensions/extensions.json", listed);
    let found = Copilot.detect(&vscodium, Depth::Quick);
    assert!(found.installed);
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from(
            "/home/u/.config/VSCodium/User/chatLanguageModels.json"
        )]
    );
    // 4. VS Code ships it inside the application (1.141.0: resources/app/extensions/copilot).
    //    4a. beside the binary, through the links `code` on the PATH goes through
    let linked = FakeProbe::new()
        .with_binary("code")
        .with_link("/usr/bin/code", "/opt/vsc/bin/code")
        .with_file(
            "/opt/vsc/resources/app/extensions/copilot/package.json",
            "{}",
        );
    assert!(copilot_found(&linked));
    //    4b. the macOS bundle, whose bin directory is inside resources/app
    let mac = FakeProbe::new()
        .with_binary("code")
        .with_link(
            "/usr/bin/code",
            "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
        )
        .with_file(
            "/Applications/Visual Studio Code.app/Contents/Resources/app/extensions/copilot/package.json",
            "{}",
        );
    assert!(copilot_found(&mac));
    //    4c. the packages' usual places, when the binary is not on the PATH
    assert!(copilot_found(&FakeProbe::new().with_file(BUILTIN, "{}")));
    assert!(copilot_found(&FakeProbe::new().with_file(
        "/usr/share/code-insiders/resources/app/extensions/copilot/package.json",
        "{}"
    )));
    // The stable application's extension says nothing about the Insiders build.
    let found = Copilot.detect(&FakeProbe::new().with_file(BUILTIN, "{}"), Depth::Quick);
    assert_eq!(found.config_paths.len(), 1);
    assert!(found.config_paths[0]
        .to_string_lossy()
        .contains("/Code/User/"));
}

#[test]
fn a_build_without_copilot_chat_is_skipped_with_a_note_and_no_key_goes_there() {
    // Stable has Copilot Chat; Insiders is only a user directory with settings.
    let c = Canary::empty();
    c.write(".config/Code/User/chatLanguageModels.json", "[]\n");
    c.write(".config/Code - Insiders/User/settings.json", "{}\n");
    c.write(".config/VSCodium/User/settings.json", "{}\n");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let paths: Vec<&PathBuf> = patches(&plan).into_iter().map(|(p, _)| p).collect();
    assert_eq!(paths, [&c.home.join(CODE)]);
    let copies: Vec<&PathBuf> = plan.secret_copies.iter().map(|s| &s.path).collect();
    assert_eq!(
        copies,
        [&c.home.join(CODE)],
        "one copy, in the build that has Copilot"
    );
    let notes: Vec<&str> = plan.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(
        notes.iter().any(|n| n.contains("Code - Insiders")
            && n.contains("VSCodium")
            && n.contains("GitHub Copilot Chat")),
        "{notes:?}"
    );
    targetkit::assert_roundtrip(&c, "copilot-vscode", &plan, KEY);
    targetkit::install(&c, "copilot-vscode", &plan, KEY);
    assert!(
        !c.at(INSIDERS).exists()
            && !c
                .at(".config/VSCodium/User/chatLanguageModels.json")
                .exists()
    );
    assert_eq!(c.files_holding(KEY), vec![c.at(CODE)]);
}

#[test]
fn the_user_directory_follows_the_system() {
    let home = std::path::Path::new("/Users/u");
    assert_eq!(
        user_dir(Os::MacOs, home, &|_| None, "Code"),
        PathBuf::from("/Users/u/Library/Application Support/Code/User")
    );
    assert_eq!(
        user_dir(
            Os::Windows,
            std::path::Path::new("C:\\Users\\u"),
            &|n| { (n == "APPDATA").then(|| "C:\\Users\\u\\AppData\\Roaming".to_string()) },
            "Code"
        ),
        PathBuf::from("C:\\Users\\u\\AppData\\Roaming")
            .join("Code")
            .join("User")
    );
    assert_eq!(
        user_dir(
            Os::Linux,
            std::path::Path::new("/home/u"),
            &|n| { (n == "XDG_CONFIG_HOME").then(|| "/data/cfg".to_string()) },
            "Code"
        ),
        PathBuf::from("/data/cfg/Code/User")
    );
}

#[test]
fn copilot_is_persistent_only_and_offers_a_copy_or_a_paste() {
    assert!(Copilot.can_persist() && !Copilot.can_launch());
    assert_eq!(Copilot.strategies(None), &[Strategy::PatchedFile]);
    assert_eq!(
        Copilot.key_placements(),
        &[KeyPlacement::Literal, KeyPlacement::Paste]
    );
    assert_eq!(Copilot.meta().kind, Kind::Extension);
    assert_eq!(Copilot.meta().id, "copilot-vscode");
    assert!(Copilot.meta().aliases.contains(&"copilot"));
    let tested = Copilot.tested().unwrap();
    assert!(tested.matches(&"1.141.2".parse().unwrap()));
    assert!(!tested.matches(&"1.142.0".parse().unwrap()));
    assert!(World::new(Vec::new()).launch(&Copilot, &[]).is_err());
}

// ---- the plan ----

#[test]
fn plan_snapshots_over_rich_sparse_and_empty_catalogs() {
    for name in ["rich", "sparse", "empty"] {
        let c = Canary::empty();
        for (label, placement) in [
            ("literal", KeyPlacement::Literal),
            ("paste", KeyPlacement::Paste),
        ] {
            let plan = plan_for(&c, name, placement).unwrap();
            insta::assert_snapshot!(format!("{label}_{name}"), shown(&plan, &c.home));
        }
    }
}

#[test]
fn a_literal_declares_exactly_the_files_that_hold_the_key_and_a_paste_declares_none() {
    let c = canary("copilot-vscode", "existing-both");
    let literal = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    assert_eq!(literal.delivery(), KeyDelivery::Literal);
    let mut holding: Vec<PathBuf> = patches(&literal)
        .into_iter()
        .filter(|(_, edits)| format!("{edits:?}").contains(KEY_PLACEHOLDER))
        .map(|(p, _)| p.clone())
        .collect();
    let mut declared: Vec<PathBuf> = literal
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    holding.sort();
    declared.sort();
    assert_eq!(declared, holding);
    assert_eq!(
        declared.len(),
        2,
        "one per VS Code build that has a user directory"
    );

    let paste = plan_for(&c, "rich", KeyPlacement::Paste).unwrap();
    let KeyDelivery::Paste { into } = paste.delivery() else {
        panic!("a paste")
    };
    assert!(
        into.contains("Kenari CLI") && into.contains("Update API Key"),
        "{into}"
    );
    assert!(paste.secret_copies.is_empty() && paste.env_key.is_none());
    assert!(!serde_json::to_string(&paste)
        .unwrap()
        .contains(KEY_PLACEHOLDER));
    assert!(paste
        .ops
        .iter()
        .any(|op| matches!(op, Op::Instruct { steps } if steps[0].starts_with("Paste the Kenari key into: "))));
}

#[test]
fn a_placement_copilot_does_not_offer_is_refused() {
    let c = Canary::empty();
    assert!(plan_for(&c, "rich", KeyPlacement::Env("X")).is_err());
}

#[test]
fn the_group_is_a_custom_endpoint_upserted_by_name_with_a_full_url_per_model() {
    let c = Canary::empty();
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let (path, edits) = patches(&plan).into_iter().next().unwrap();
    assert_eq!(path, &c.home.join(CODE));
    assert!(matches!(
        &edits[0],
        Edit::Upsert { pointer, key: "name", .. } if pointer.is_empty()
    ));
    let group = group_of(&plan);
    assert_eq!(group["name"], "Kenari CLI");
    assert_eq!(group["vendor"], "customendpoint");
    assert!(
        group.get("apiKey").is_none(),
        "an apiKey is a secret reference in VS Code"
    );
    let models = group["models"].as_array().unwrap();
    let fable = models.iter().find(|m| m["id"] == "claude-fable-5").unwrap();
    assert_eq!(fable["url"], "https://kenari.id/v1/messages");
    assert_eq!(fable["apiType"], "messages");
    assert_eq!(fable["name"], "Claude Fable 5");
    assert_eq!(fable["toolCalling"], true);
    assert_eq!(fable["vision"], true);
    assert_eq!(fable["contextWindow"], 1_000_000);
    assert_eq!(fable["maxOutputTokens"], 128_000);
    assert_eq!(fable["thinking"], true);
    assert_eq!(
        fable["supportsReasoningEffort"],
        serde_json::json!(["low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(fable["reasoningEffortFormat"], "messages");
    let agnes = models
        .iter()
        .find(|m| m["id"] == "agnes-2-0-flash:free")
        .unwrap();
    assert_eq!(agnes["url"], "https://kenari.id/v1/chat/completions");
    assert_eq!(agnes["apiType"], "chat-completions");
    assert!(agnes.get("thinking").is_none() && agnes.get("supportsReasoningEffort").is_none());
}

#[test]
fn only_a_literal_plan_carries_the_key_and_it_goes_in_every_models_authorization_header() {
    let c = Canary::empty();
    let literal = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    for model in group_of(&literal)["models"].as_array().unwrap() {
        assert_eq!(
            model["requestHeaders"],
            serde_json::json!({"Authorization": format!("Bearer {KEY_PLACEHOLDER}")})
        );
    }
    let paste = plan_for(&c, "rich", KeyPlacement::Paste).unwrap();
    for model in group_of(&paste)["models"].as_array().unwrap() {
        assert!(model.get("requestHeaders").is_none(), "{model}");
    }
}

#[test]
fn a_model_with_no_published_limits_gets_the_fields_the_schema_requires_and_the_plan_says_so() {
    let c = Canary::empty();
    let plan = plan_for(&c, "sparse", KeyPlacement::Paste).unwrap();
    let glm = &group_of(&plan)["models"][0];
    assert_eq!(glm["contextWindow"], DEFAULT_CONTEXT);
    assert_eq!(glm["maxOutputTokens"], DEFAULT_OUTPUT);
    assert_eq!(glm["vision"], false, "no modalities published: no images");
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("glm-5-2") && n.text.contains("128000")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn a_published_zero_limit_is_a_missing_one_with_the_default_and_the_notice() {
    // M4-19: 0 means no limit is known. A window of 0 would leave the model no input budget.
    let mut zero = crate::testkit::model("zero-limits", None);
    zero.context = Some(0);
    zero.max_output = Some(0);
    let c = Canary::empty();
    let plan = World::new(vec![zero])
        .at_home(&c.home)
        .install(&Copilot, KeyPlacement::Paste)
        .unwrap();
    let model = &group_of(&plan)["models"][0];
    assert_eq!(model["contextWindow"], DEFAULT_CONTEXT);
    assert_eq!(model["maxOutputTokens"], DEFAULT_OUTPUT);
    assert!(
        plan.notices
            .iter()
            .any(|n| n.text.contains("zero-limits") && n.text.contains("128000")),
        "{:?}",
        plan.notices
    );
}

#[test]
fn a_model_that_cannot_call_tools_says_so() {
    let mut models = catalog("rich");
    models[2].tool_call = Some(false);
    let c = Canary::empty();
    let preset_all = {
        let mut w = World::new(models).at_home(&c.home);
        w.choices.preset = kenari_core::Preset::Named(kenari_core::model::PresetName::All);
        w
    };
    let plan = preset_all.install(&Copilot, KeyPlacement::Paste).unwrap();
    let legacy = group_of(&plan)["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "legacy-chat-1")
        .unwrap()
        .clone();
    assert_eq!(legacy["toolCalling"], false);
}

#[test]
fn an_empty_catalog_changes_no_file_and_says_so() {
    let c = Canary::empty();
    let plan = plan_for(&c, "empty", KeyPlacement::Literal).unwrap();
    assert!(patches(&plan).is_empty() && plan.secret_copies.is_empty());
    assert!(plan.notices.iter().any(|n| n.text.contains("no model")));
}

#[test]
fn the_plan_writes_every_build_that_is_there_and_the_stable_one_when_none_is() {
    let c = canary("copilot-vscode", "existing-both");
    let plan = plan_for(&c, "sparse", KeyPlacement::Paste).unwrap();
    let paths: Vec<&PathBuf> = patches(&plan).into_iter().map(|(p, _)| p).collect();
    assert_eq!(paths, [&c.home.join(CODE), &c.home.join(INSIDERS)]);
    let c = Canary::empty();
    let plan = plan_for(&c, "sparse", KeyPlacement::Paste).unwrap();
    let paths: Vec<&PathBuf> = patches(&plan).into_iter().map(|(p, _)| p).collect();
    assert_eq!(paths, [&c.home.join(CODE)]);
}

#[test]
fn catalog_text_reaches_the_group_only_as_data() {
    let mut models = catalog("rich");
    models[1].name = Some("Evil ${apiKey} `x` $(y)\n\"quoted\"".to_string());
    let c = Canary::empty();
    let plan = World::new(models)
        .at_home(&c.home)
        .install(&Copilot, KeyPlacement::Literal)
        .unwrap();
    for model in group_of(&plan)["models"].as_array().unwrap() {
        let name = model["name"].as_str().unwrap();
        assert!(!name.contains('$') && !name.contains('\n'), "{name:?}");
    }
    // `${apiKey}` in a header would put the key somewhere the plan did not declare.
    assert!(!serde_json::to_string(&plan).unwrap().contains("${apiKey}"));
}

// ---- setup then remove, byte for byte ----

#[test]
fn setup_then_remove_is_byte_identical_for_every_placement_on_every_home() {
    for scenario in ["existing", "existing-jsonc", "existing-both", "fresh"] {
        for (_, placement) in each(Copilot.key_placements()) {
            for catalog_name in ["rich", "sparse", "empty", "live"] {
                let c = canary("copilot-vscode", scenario);
                let plan = plan_for(&c, catalog_name, placement).unwrap();
                targetkit::assert_roundtrip(&c, "copilot-vscode", &plan, KEY);
            }
        }
    }
    // VS Code never started: no user directory at all.
    for (_, placement) in each(Copilot.key_placements()) {
        let c = Canary::empty();
        let plan = plan_for(&c, "live", placement).unwrap();
        targetkit::assert_roundtrip(&c, "copilot-vscode", &plan, KEY);
    }
}

#[test]
fn the_users_own_groups_comments_and_files_are_kept_while_kenari_is_set_up() {
    let c = canary("copilot-vscode", "existing-jsonc");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    targetkit::install(&c, "copilot-vscode", &plan, KEY);
    let text = c.read(CODE);
    for kept in [
        "// My language models. The key of the first one is in the keychain.",
        "\"name\": \"Local Ollama\", // for the laptop",
        "\"apiKey\": \"${input:chat.lm.secret.77be0d41}\",",
        "{ \"id\": \"qwen3-coder\"",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    assert_eq!(kenari_group(&c, CODE)["vendor"], "customendpoint");

    let c = canary("copilot-vscode", "existing");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    targetkit::install(&c, "copilot-vscode", &plan, KEY);
    let groups = file(&c, CODE);
    let names: Vec<&str> = groups
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["OpenRouter", "Local Ollama", "Kenari CLI"]);
    assert_eq!(groups[0]["apiKey"], "${input:chat.lm.secret.3f9a1c2e}");
    assert!(c
        .read(".config/Code/User/settings.json")
        .contains("// My VS Code settings"));
    assert!(c
        .read(".config/Code/User/keybindings.json")
        .contains("chat.open"));
}

#[test]
fn a_group_the_user_made_by_hand_named_kenari_is_left_alone_beside_ours() {
    // Kenari's docs tell a person to call their own group Kenari; ours is `Kenari CLI`, so an
    // upsert by name never writes over theirs (and their apiKey reference stays).
    let c = canary("copilot-vscode", "existing-own-kenari");
    let before_theirs = file(&c, CODE)[0].clone();
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    targetkit::assert_roundtrip(&c, "copilot-vscode", &plan, KEY);
    targetkit::install(&c, "copilot-vscode", &plan, KEY);
    let groups = file(&c, CODE);
    assert_eq!(groups.as_array().unwrap().len(), 2);
    assert_eq!(groups[0], before_theirs);
    assert_eq!(groups[1]["name"], "Kenari CLI");
}

#[test]
fn the_key_is_never_in_settings_json_or_any_file_the_plan_did_not_declare() {
    let c = canary("copilot-vscode", "existing-both");
    let plan = plan_for(&c, "live", KeyPlacement::Literal).unwrap();
    targetkit::install(&c, "copilot-vscode", &plan, KEY);
    targetkit::assert_key_only_in_declared_copies(&c, &plan, KEY);
    assert_eq!(c.files_holding(KEY).len(), 2);
    assert!(!c.read(".config/Code/User/settings.json").contains("kn-"));
}

// ---- sync and drift ----

fn set_up(c: &Canary, catalog_name: &str, placement: KeyPlacement) -> InstallPlan {
    let plan = plan_for(c, catalog_name, placement).unwrap();
    targetkit::install(c, "copilot-vscode", &plan, KEY);
    plan
}

#[test]
fn sync_follows_the_catalog_both_ways_and_remove_still_restores_everything() {
    let c = canary("copilot-vscode", "existing");
    let before = c.snapshot();
    set_up(&c, "live", KeyPlacement::Literal);
    let count = |c: &Canary| {
        kenari_group(c, CODE)["models"]
            .as_array()
            .map_or(0, Vec::len)
    };
    let live = count(&c);
    assert!(live > 50, "{live} models");
    assert!(targetkit::sync(
        &c,
        "copilot-vscode",
        &plan_for(&c, "sparse", KeyPlacement::Literal).unwrap(),
        KEY
    )
    .changed());
    assert_eq!(count(&c), 1);
    // The catalog gone altogether: the group goes, the user's own two stay.
    assert!(targetkit::sync(
        &c,
        "copilot-vscode",
        &plan_for(&c, "empty", KeyPlacement::Literal).unwrap(),
        KEY
    )
    .changed());
    assert!(kenari_group(&c, CODE).is_null());
    assert_eq!(file(&c, CODE).as_array().unwrap().len(), 2);
    targetkit::sync(
        &c,
        "copilot-vscode",
        &plan_for(&c, "live", KeyPlacement::Literal).unwrap(),
        KEY,
    );
    assert_eq!(count(&c), live);
    targetkit::remove(&c, "copilot-vscode");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn an_edit_inside_the_group_stops_sync_and_remove_with_a_diff_and_changes_nothing() {
    let c = canary("copilot-vscode", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let text = c.read(CODE);
    std::fs::write(
        c.at(CODE),
        text.replace("\"name\": \"Claude Fable 5\"", "\"name\": \"My Fable\""),
    )
    .unwrap();
    let edited = c.snapshot();
    let err = install::sync(
        "copilot-vscode",
        &plan,
        KEY,
        &c.paths,
        &targetkit::opts_for(&plan),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("[name=\"Kenari CLI\"]"), "{err}");
    assert!(
        err.contains("before kenari:") && err.contains("kenari wrote:") && err.contains("now:"),
        "{err}"
    );
    assert!(err.contains("My Fable"), "{err}");
    assert!(edited.diff(&c.snapshot()).is_empty(), "sync wrote nothing");
    let err = install::remove("copilot-vscode", &c.paths, &InstallOpts::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("My Fable"), "{err}");
    assert!(
        edited.diff(&c.snapshot()).is_empty(),
        "remove wrote nothing"
    );
    assert!(c.manifest().harnesses.contains_key("copilot-vscode"));
}

#[test]
fn an_edit_in_the_users_own_group_survives_sync_and_remove() {
    let c = canary("copilot-vscode", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Literal);
    let text = c.read(CODE);
    std::fs::write(c.at(CODE), text.replace("Qwen3 Coder", "Qwen3 Coder Plus")).unwrap();
    assert!(!targetkit::sync(&c, "copilot-vscode", &plan, KEY).changed());
    targetkit::remove(&c, "copilot-vscode");
    let after = c.read(CODE);
    assert!(
        after.contains("Qwen3 Coder Plus") && !after.contains("Kenari CLI"),
        "{after}"
    );
}

#[test]
fn pasting_the_key_in_vs_code_rewrites_the_group_and_kenari_reports_it_instead_of_overwriting() {
    // VS Code's "Update API Key" stores the key in its secret storage and writes a reference
    // into the group (`updateLanguageModelsProviderGroupApiKey`). The group is kenari's, so
    // the next sync stops and shows exactly that one added key. This is why `Literal` is
    // offered first: it never touches the group again.
    let c = canary("copilot-vscode", "existing");
    let plan = set_up(&c, "rich", KeyPlacement::Paste);
    let text = c.read(CODE);
    std::fs::write(
        c.at(CODE),
        text.replace(
            "\"vendor\": \"customendpoint\",\n    \"models\"",
            "\"vendor\": \"customendpoint\",\n    \"apiKey\": \"${input:chat.lm.secret.9c0ffee1}\",\n    \"models\"",
        ),
    )
    .unwrap();
    assert!(
        c.read(CODE).contains("9c0ffee1"),
        "the fixture edit applied"
    );
    let edited = c.snapshot();
    let err = install::sync(
        "copilot-vscode",
        &plan,
        KEY,
        &c.paths,
        &targetkit::opts_for(&plan),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("[name=\"Kenari CLI\"]") && err.contains("9c0ffee1"),
        "{err}"
    );
    assert!(edited.diff(&c.snapshot()).is_empty());
}

#[test]
fn rotating_the_key_rewrites_every_copy_and_the_old_key_stays_only_in_tracked_backups() {
    let c = canary("copilot-vscode", "existing-both");
    let plan = set_up(&c, "live", KeyPlacement::Literal);
    assert!(targetkit::sync(&c, "copilot-vscode", &plan, KEY2).changed());
    let mut declared: Vec<PathBuf> = plan.secret_copies.iter().map(|s| s.path.clone()).collect();
    declared.sort();
    assert_eq!(c.files_holding(KEY2), declared);
    let tracked: Vec<PathBuf> = c.manifest().harnesses["copilot-vscode"]
        .secret_copies
        .iter()
        .map(|s| s.path.clone())
        .collect();
    for old in c.files_holding(KEY) {
        assert!(
            old.starts_with(&c.paths.state) && tracked.contains(&old),
            "{old:?}"
        );
    }
    targetkit::remove(&c, "copilot-vscode");
    assert!(c.files_holding(KEY).is_empty() && c.files_holding(KEY2).is_empty());
}

// ---- the key rules ----

#[test]
fn without_the_persons_consent_a_literal_plan_is_not_applied() {
    let c = canary("copilot-vscode", "existing");
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let before = c.snapshot();
    let err = install::install(
        "copilot-vscode",
        &plan,
        KEY,
        &c.paths,
        &InstallOpts::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("plain text"), "{err}");
    assert!(before.diff(&c.snapshot()).is_empty());
}

#[test]
fn a_paste_plan_holds_no_key_anywhere() {
    let c = canary("copilot-vscode", "existing-both");
    set_up(&c, "live", KeyPlacement::Paste);
    assert!(
        c.files_holding(KEY).is_empty(),
        "{:?}",
        c.files_holding(KEY)
    );
}

#[test]
fn the_fixtures_hold_no_kenari_shaped_key() {
    assert_no_kenari_key_in_fixtures("copilot-vscode");
}

#[test]
fn the_guide_has_steps_and_a_link_and_explains_the_secret_storage() {
    let w = World::new(catalog("rich"));
    let guide = Copilot.guide(&w.shared());
    assert!(!guide.steps.is_empty() && !guide.links.is_empty());
    assert!(guide
        .steps
        .iter()
        .any(|s| s.contains("chatLanguageModels.json")));
    assert!(guide.steps.iter().any(|s| s.contains("customendpoint")));
}

// M4-45: "Copilot means the extension is installed". A build whose Copilot Chat was uninstalled
// keeps its `chatLanguageModels.json` and its global storage; a copy of the key written there
// would serve no app the person uses.
#[test]
fn leftovers_of_an_uninstalled_copilot_chat_are_not_an_install_and_get_no_key_copy() {
    let c = Canary::empty();
    c.write(".config/Code/User/chatLanguageModels.json", "[]\n");
    c.write(
        ".config/Code/User/globalStorage/github.copilot-chat/state.json",
        "{}\n",
    );
    c.write(
        ".config/Code - Insiders/User/chatLanguageModels.json",
        "[]\n",
    );
    // The one build that still has the extension.
    c.write(".config/VSCodium/User/settings.json", "{}\n");
    c.write(".vscode-oss/extensions/extensions.json", LISTED);
    let found = detection_of(&c);
    assert!(found.installed);
    assert_eq!(
        found.config_paths,
        vec![c.at(".config/VSCodium/User/chatLanguageModels.json")]
    );
    let plan = plan_for(&c, "rich", KeyPlacement::Literal).unwrap();
    let copies: Vec<&PathBuf> = plan.secret_copies.iter().map(|s| &s.path).collect();
    assert_eq!(
        copies,
        [&c.at(".config/VSCodium/User/chatLanguageModels.json")]
    );

    // With no extension anywhere, leftovers alone are not an install.
    let none = Canary::empty();
    none.write(".config/Code/User/chatLanguageModels.json", "[]\n");
    none.write(
        ".config/Code/User/globalStorage/github.copilot-chat/state.json",
        "{}\n",
    );
    assert!(!detection_of(&none).installed);
    let err = plan_for(&none, "rich", KeyPlacement::Literal);
    assert!(
        err.is_err() || !detection_of(&none).installed,
        "a plan was made for a build without the extension"
    );
}
