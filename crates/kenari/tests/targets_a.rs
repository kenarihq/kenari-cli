//! M4 targets A through the real binary and the fake gateway (docs/m4-spec.md D3, D6): Kilo
//! (the CLI and the extensions that share its files), Cline for VS Code, Zoo Code, Continue and
//! Claude Code Router. `setup` then `sync` then `remove` with the server-side child lifecycle
//! asserted, the files byte for byte, and the grouping `setup` shows.

mod common;

use common::persist::Rig;
use common::{contains, lacks, stdout};
use serde_json::Value;

const KILO_CONFIG: &str = ".config/kilo/kilo.jsonc";
const KILO_AUTH: &str = ".local/share/kilo/auth.json";

fn rig_with(id: &str, scenario: &str) -> Rig {
    let rig = Rig::new();
    rig.use_fixture(id, scenario);
    rig.login();
    rig
}

fn read_json(rig: &Rig, rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(rig.at(rel)).unwrap()).unwrap()
}

// ---- Kilo ----

#[test]
fn kilo_with_only_the_extension_is_configured_in_place_without_asking_for_persist() {
    // The existing fixture has the Kilo Code extension in VS Code's list, a config and an
    // auth file, and no `kilo` program on the PATH: nothing to run through kenari.
    let rig = rig_with("kilo", "existing");
    let before = rig.snapshot();
    let out = rig.kenari(&["setup", "kilo", "--plan"]).assert().success();
    let text = stdout(&out);
    contains(&text, "will be configured in place: Kilo");
    contains(&text, "kilo.jsonc");
    contains(&text, "auth.json");
    assert!(before.diff(&rig.snapshot()).is_empty());

    rig.kenari(&["setup", "kilo", "--yes"]).assert().success();
    let children = rig.gw.children();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].label, "kenari-cli \u{b7} kilo \u{b7} testhost");
    let auth = read_json(&rig, KILO_AUTH);
    assert_eq!(auth["kenari"]["key"], children[0].key.as_str());
    assert_eq!(auth["openrouter"]["key"], "sk-or-v1-not-a-kenari-key");
    let config = std::fs::read_to_string(rig.at(KILO_CONFIG)).unwrap();
    contains(&config, "// Kilo settings. My own providers");
    contains(&config, "\"baseURL\": \"http://127.0.0.1:");
    lacks(&config, &children[0].key);
}

#[test]
fn kilo_setup_sync_remove_through_the_binary_restores_home_and_revokes_the_child() {
    let rig = rig_with("kilo", "existing");
    let before = rig.snapshot();
    rig.kenari(&["setup", "kilo", "--yes"]).assert().success();
    let child = rig.gw.children().remove(0);
    assert!(rig
        .files_holding(&child.key)
        .iter()
        .any(|p| p.ends_with("kilo/auth.json")));

    // A second sync with the same catalog changes nothing and mints nothing.
    let after_setup = rig.snapshot();
    rig.kenari(&["sync", "kilo"]).assert().success();
    assert!(after_setup.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.gw.children().len(), 1);

    // The dashboard revokes the child: sync mints a new one and rewrites the copy.
    rig.gw.revoke_child(&child.id);
    rig.kenari(&["sync", "kilo"]).assert().success();
    let children = rig.gw.children();
    assert_eq!(children.len(), 2);
    let fresh = children.iter().find(|c| c.active).unwrap();
    assert_ne!(fresh.id, child.id);
    assert_eq!(
        read_json(&rig, KILO_AUTH)["kenari"]["key"],
        fresh.key.as_str()
    );

    rig.kenari(&["remove", "kilo"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(
        rig.gw.children().iter().all(|c| !c.active),
        "no active child is left"
    );
    assert!(rig.files_holding(&fresh.key).is_empty());
    assert!(rig.files_holding(&child.key).is_empty());
}

#[test]
fn logout_revokes_kilos_key_names_the_file_that_still_holds_it_and_remove_still_cleans_up() {
    let rig = rig_with("kilo", "existing");
    let before = rig.snapshot();
    rig.kenari(&["setup", "kilo", "--yes"]).assert().success();
    let child = rig.gw.children().remove(0);
    let out = rig.kenari(&["logout"]).assert().success();
    assert!(rig.gw.children().iter().all(|c| !c.active));
    // The dead key is where Kilo reads it, and logout says where.
    assert_eq!(rig.files_holding(&child.key), vec![rig.at(KILO_AUTH)]);
    contains(&common::stderr(&out), "auth.json");
    // `remove` has nothing to revoke any more and still gives the files back.
    rig.kenari(&["remove", "kilo"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.files_holding(&child.key).is_empty());
}

#[test]
fn kenari_kilo_with_only_the_extension_says_there_is_no_cli_to_start() {
    let rig = rig_with("kilo", "existing");
    let out = rig.kenari(&["kilo"]).assert().failure();
    contains(&common::stderr(&out), "not on the PATH");
    assert!(rig.gw.children().is_empty());
}

// ---- Cline for VS Code ----

const CLINE_SETTINGS: &str = ".cline/data/settings/providers.json";

#[test]
fn cline_vscode_setup_sync_remove_through_the_binary_restores_home_and_revokes_the_child() {
    let rig = rig_with("cline-vscode", "existing");
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "cline-vscode", "--plan"])
        .assert()
        .success();
    contains(
        &stdout(&out),
        "will be configured in place: Cline (VS Code)",
    );
    assert!(before.diff(&rig.snapshot()).is_empty());

    rig.kenari(&["setup", "cline-vscode", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    assert_eq!(
        child.label,
        "kenari-cli \u{b7} cline-vscode \u{b7} testhost"
    );
    let doc = read_json(&rig, CLINE_SETTINGS);
    assert_eq!(doc["lastUsedProvider"], "kenari");
    assert_eq!(
        doc["providers"]["kenari"]["settings"]["apiKey"],
        child.key.as_str()
    );
    assert_eq!(
        doc["providers"]["anthropic"]["settings"]["apiKey"],
        "sk-ant-not-a-kenari-key"
    );

    let after_setup = rig.snapshot();
    rig.kenari(&["sync", "cline-vscode"]).assert().success();
    assert!(after_setup.diff(&rig.snapshot()).is_empty());

    // The dashboard revokes the key; sync mints another and rewrites the one copy.
    rig.gw.revoke_child(&child.id);
    rig.kenari(&["sync", "cline-vscode"]).assert().success();
    let fresh = rig.gw.children().into_iter().find(|c| c.active).unwrap();
    assert_ne!(fresh.id, child.id);
    assert_eq!(
        read_json(&rig, CLINE_SETTINGS)["providers"]["kenari"]["settings"]["apiKey"],
        fresh.key.as_str()
    );

    rig.kenari(&["remove", "cline-vscode"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.gw.children().iter().all(|c| !c.active));
    assert!(rig.files_holding(&fresh.key).is_empty() && rig.files_holding(&child.key).is_empty());
}

#[test]
fn cline_vscode_sync_and_remove_go_through_when_cline_restamped_the_entry() {
    // Cline writes a new `updatedAt` whenever it saves the provider (the CLI does on every
    // run). The key is volatile (M4-1): not drift, so sync and remove neither stop nor need
    // `--force`, and remove gives the file back exactly.
    let rig = rig_with("cline-vscode", "existing");
    let before = rig.snapshot();
    rig.kenari(&["setup", "cline-vscode", "--yes"])
        .assert()
        .success();
    let file = rig.at(CLINE_SETTINGS);
    let restamp = |to: &str, from: &str| {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(from), "{text}");
        std::fs::write(&file, text.replace(from, to)).unwrap();
    };
    restamp("2026-10-10T10:52:52.658Z", "1970-01-01T00:00:00.000Z");
    rig.kenari(&["sync", "cline-vscode"]).assert().success();
    contains(
        &std::fs::read_to_string(&file).unwrap(),
        "1970-01-01T00:00:00.000Z",
    );
    restamp("2026-10-11T08:00:00.000Z", "1970-01-01T00:00:00.000Z");
    rig.kenari(&["remove", "cline-vscode"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.gw.children().iter().all(|c| !c.active));
}

#[test]
fn cline_vscode_is_not_offered_for_a_machine_with_only_the_cli_data_directory() {
    let rig = Rig::new();
    rig.login();
    std::fs::create_dir_all(rig.at(".cline/data/settings")).unwrap();
    std::fs::write(rig.at(CLINE_SETTINGS), "{\"version\":1,\"providers\":{}}\n").unwrap();
    let out = rig
        .kenari(&["setup", "cline-vscode", "--plan"])
        .assert()
        .failure();
    contains(&common::stderr(&out), "not installed");
}

// ---- Zoo Code ----

const ZOO_IMPORT: &str = ".config/zoo-code/kenari-import.json";
const ZOO_SETTINGS: &str = ".config/Code/User/settings.json";

#[test]
fn zoo_code_setup_sync_remove_through_the_binary_restores_home_and_revokes_the_child() {
    let rig = rig_with("zoo-code", "existing");
    let before = rig.snapshot();
    // The rig's gateway is a fake on 127.0.0.1, not the address Zoo's Kenari provider has
    // built in, so the profile is the generic OpenAI-compatible one and needs a model.
    let out = rig
        .kenari(&["setup", "zoo-code", "--yes"])
        .assert()
        .failure();
    contains(&common::stderr(&out), "needs a Kenari model");
    assert!(before.diff(&rig.snapshot()).is_empty() && rig.gw.children().is_empty());

    rig.kenari(&["configure", "zoo-code", "--model", "glm-5-2"])
        .assert()
        .success();
    let out = rig
        .kenari(&["setup", "zoo-code", "--yes"])
        .assert()
        .success();
    contains(&stdout(&out), "will be configured in place: Zoo Code");
    let child = rig.gw.children().remove(0);
    assert_eq!(child.label, "kenari-cli \u{b7} zoo-code \u{b7} testhost");
    let profile = read_json(&rig, ZOO_IMPORT)["providerProfiles"]["apiConfigs"]["Kenari"].clone();
    assert_eq!(profile["openAiApiKey"], child.key.as_str());
    assert_eq!(profile["openAiModelId"], "glm-5-2");
    let settings = std::fs::read_to_string(rig.at(ZOO_SETTINGS)).unwrap();
    contains(
        &settings,
        "\"zoo-code.autoImportSettingsPath\": \"~/.config/zoo-code/kenari-import.json\"",
    );
    contains(&settings, "// My editor settings.");
    let in_home: Vec<_> = rig
        .files_holding(&child.key)
        .into_iter()
        .filter(|p| p.starts_with(rig.home()))
        .collect();
    assert_eq!(in_home, vec![rig.at(ZOO_IMPORT)]);

    let after_setup = rig.snapshot();
    rig.kenari(&["sync", "zoo-code"]).assert().success();
    assert!(after_setup.diff(&rig.snapshot()).is_empty());
    rig.gw.revoke_child(&child.id);
    rig.kenari(&["sync", "zoo-code"]).assert().success();
    let fresh = rig.gw.children().into_iter().find(|c| c.active).unwrap();
    assert_eq!(
        read_json(&rig, ZOO_IMPORT)["providerProfiles"]["apiConfigs"]["Kenari"]["openAiApiKey"],
        fresh.key.as_str()
    );

    rig.kenari(&["remove", "zoo-code"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.gw.children().iter().all(|c| !c.active));
    assert!(rig.files_holding(&fresh.key).is_empty() && rig.files_holding(&child.key).is_empty());
}

#[test]
fn zoo_code_setup_stops_before_a_key_is_made_when_the_users_own_import_file_is_set() {
    let rig = rig_with("zoo-code", "own-import");
    rig.kenari(&["configure", "zoo-code", "--model", "glm-5-2"])
        .assert()
        .success();
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "zoo-code", "--yes"])
        .assert()
        .failure();
    let err = common::stderr(&out);
    contains(&err, "will not replace it");
    contains(&err, "~/Documents/zoo/team-profiles.json");
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert!(rig.gw.children().is_empty(), "no key is minted");
}

#[test]
fn zoo_code_in_two_editors_points_both_at_the_one_file_and_gives_both_back() {
    let rig = rig_with("zoo-code", "two-editors");
    let before = rig.snapshot();
    rig.kenari(&["configure", "zoo-code", "--model", "glm-5-2"])
        .assert()
        .success();
    rig.kenari(&["setup", "zoo-code", "--yes"])
        .assert()
        .success();
    for editor in ["Code", "Cursor"] {
        let text = std::fs::read_to_string(rig.at(&format!(".config/{editor}/User/settings.json")))
            .unwrap();
        contains(&text, "zoo-code.autoImportSettingsPath");
    }
    rig.kenari(&["remove", "zoo-code"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
}

// ---- Continue ----

const CONTINUE_BLOCK: &str = ".continue/models/kenari-cli.yaml";

#[test]
fn continue_setup_sync_remove_through_the_binary_restores_home_and_revokes_the_child() {
    let rig = rig_with("continue", "existing");
    let before = rig.snapshot();
    rig.kenari(&["configure", "continue", "--model", "glm-5-2"])
        .assert()
        .success();
    let out = rig
        .kenari(&["setup", "continue", "--plan"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "will be configured in place: Continue");
    contains(&text, "kenari-cli.yaml");
    assert!(before.diff(&rig.snapshot()).is_empty());

    rig.kenari(&["setup", "continue", "--yes"])
        .assert()
        .success();
    let child = rig.gw.children().remove(0);
    assert_eq!(child.label, "kenari-cli \u{b7} continue \u{b7} testhost");
    let block = std::fs::read_to_string(rig.at(CONTINUE_BLOCK)).unwrap();
    contains(&block, &child.key);
    contains(&block, "model: glm-5-2");
    // Nothing of the person's own was touched.
    let diff = before.diff(&rig.snapshot());
    assert_eq!(diff.len(), 1, "{diff:?}");

    let after_setup = rig.snapshot();
    rig.kenari(&["sync", "continue"]).assert().success();
    assert!(after_setup.diff(&rig.snapshot()).is_empty());
    rig.gw.revoke_child(&child.id);
    rig.kenari(&["sync", "continue"]).assert().success();
    let fresh = rig.gw.children().into_iter().find(|c| c.active).unwrap();
    contains(
        &std::fs::read_to_string(rig.at(CONTINUE_BLOCK)).unwrap(),
        &fresh.key,
    );

    rig.kenari(&["remove", "continue"]).assert().success();
    assert!(
        before.diff(&rig.snapshot()).is_empty(),
        "{:?}",
        before.diff(&rig.snapshot())
    );
    assert!(rig.gw.children().iter().all(|c| !c.active));
    assert!(rig.files_holding(&fresh.key).is_empty() && rig.files_holding(&child.key).is_empty());
}

#[test]
fn continue_is_not_offered_when_only_the_cli_config_exists() {
    let rig = Rig::new();
    rig.login();
    std::fs::create_dir_all(rig.at(".continue")).unwrap();
    std::fs::write(
        rig.at(".continue/config.yaml"),
        "name: x\nversion: 1.0.0\nschema: v1\n",
    )
    .unwrap();
    let out = rig
        .kenari(&["setup", "continue", "--plan"])
        .assert()
        .failure();
    contains(&common::stderr(&out), "not installed");
}

// ---- Claude Code Router ----

#[test]
fn ccr_through_the_binary_shows_the_link_and_refuses_a_gateway_it_could_not_import_from() {
    // The rig's gateway is a fake on 127.0.0.1: CCR fetches the manifest itself and never from
    // a local host, so the setup says so before a key is made.
    let rig = rig_with("claude-code-router", "existing");
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "claude-code-router", "--yes"])
        .assert()
        .failure();
    let err = common::stderr(&out);
    contains(
        &err,
        "Claude Code Router fetches the provider description itself",
    );
    contains(&err, "not https");
    assert!(rig.gw.children().is_empty() && before.diff(&rig.snapshot()).is_empty());
}

// ---- an unnamed setup skips a target whose plan fails (M4-2) ----

/// Cline for VS Code and Zoo Code in one editor, Cline with a model chosen. Zoo's plan fails
/// on this gateway (it is not the address Zoo's built-in provider has), because no model is
/// chosen for it: "needs a Kenari model".
fn cline_and_a_zoo_whose_plan_fails() -> Rig {
    let rig = rig_with("cline-vscode", "existing");
    rig.use_fixture("zoo-code", "existing");
    std::fs::write(
        rig.at(".vscode/extensions/extensions.json"),
        r#"[{"identifier":{"id":"saoudrizwan.claude-dev"},"version":"4.1.22"},{"identifier":{"id":"zoocodeorganization.zoo-code"},"version":"3.88.0"}]"#,
    )
    .unwrap();
    rig.kenari(&["configure", "cline-vscode", "--model", "glm-5-2"])
        .assert()
        .success();
    rig
}

#[test]
fn an_unnamed_setup_skips_the_target_whose_plan_fails_says_why_and_sets_up_the_others() {
    let rig = cline_and_a_zoo_whose_plan_fails();
    let out = rig.kenari(&["setup", "--yes"]).assert().code(1);
    let err = common::stderr(&out);
    contains(&err, "skipped Zoo Code:");
    contains(&err, "needs a Kenari model");
    // The others went on: Cline has its key and its record, Zoo has neither.
    let labels: Vec<String> = rig.gw.children().into_iter().map(|c| c.label).collect();
    assert!(
        labels.contains(&"kenari-cli \u{b7} cline-vscode \u{b7} testhost".to_string()),
        "{labels:?}"
    );
    assert!(labels.iter().all(|l| !l.contains("zoo-code")), "{labels:?}");
    let manifest = rig.manifest();
    assert!(manifest["harnesses"].get("cline-vscode").is_some());
    assert!(manifest["harnesses"].get("zoo-code").is_none());
    assert!(!rig.at(ZOO_IMPORT).exists());
    // Once Zoo has a model the same command sets up both and exits 0.
    rig.kenari(&["configure", "zoo-code", "--model", "glm-5-2"])
        .assert()
        .success();
    let out = rig.kenari(&["setup", "--yes"]).assert().success();
    lacks(&common::stderr(&out), "skipped");
    assert!(rig.manifest()["harnesses"].get("zoo-code").is_some());
}

#[test]
fn a_target_the_person_named_still_fails_the_whole_command() {
    let rig = cline_and_a_zoo_whose_plan_fails();
    let before = rig.snapshot();
    let out = rig
        .kenari(&["setup", "cline-vscode", "zoo-code", "--yes"])
        .assert()
        .failure();
    contains(&common::stderr(&out), "needs a Kenari model");
    lacks(&common::stderr(&out), "skipped");
    assert!(rig.gw.children().is_empty());
    assert!(before.diff(&rig.snapshot()).is_empty());
}

// ---- doctor over the real targets ----

#[test]
fn doctor_reads_the_real_targets_clean_after_setup_and_warns_about_drift_without_a_key() {
    let rig = rig_with("kilo", "existing");
    rig.use_fixture("cline-vscode", "existing");
    // One editor with both extensions.
    std::fs::write(
        rig.at(".vscode/extensions/extensions.json"),
        r#"[{"identifier":{"id":"kilocode.kilo-code"},"version":"7.8.7"},{"identifier":{"id":"saoudrizwan.claude-dev"},"version":"4.1.22"}]"#,
    )
    .unwrap();
    rig.kenari(&["configure", "cline-vscode", "--model", "glm-5-2"])
        .assert()
        .success();
    rig.kenari(&["setup", "kilo", "cline-vscode", "--yes"])
        .assert()
        .success();
    let out = rig.kenari(&["doctor", "--json"]).assert().success();
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["counts"]["fail"], 0, "{report}");
    assert_eq!(report["counts"]["warn"], 0, "{report}");
    let text = report.to_string();
    for id in [
        "target:kilo",
        "key:kilo",
        "target:cline-vscode",
        "key:cline-vscode",
    ] {
        assert!(text.contains(id), "{id} in {text}");
    }

    // The user edits inside kenari's keys of Kilo's config: doctor warns, names the key and the command.
    let file = rig.at(KILO_CONFIG);
    let edited = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\"name\": \"Kenari\"", "\"name\": \"Mine\"");
    std::fs::write(&file, edited).unwrap();
    let out = rig.kenari(&["doctor", "kilo", "--json"]).assert().success();
    let text = stdout(&out);
    contains(&text, "you changed what kenari wrote");
    contains(&text, "/provider/kenari/name");
    contains(&text, "kenari sync kilo shows the difference");
    for child in rig.gw.children() {
        lacks(&text, &child.key);
    }
}
