//! The four tier-3 manual modules (docs/m5-spec.md D1): where each is seen on a machine, the
//! gateways each can use, and the model ids a step lists. The properties every manual module
//! shares are in `registry_tier3_tests`. Tests only.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_plan::{Depth, Harness, KeyPlacement, Op};

use crate::testkit::{catalog, FakeProbe, World};
use crate::{amp::Amp, cursor::Cursor, jetbrains_ai::JetBrainsAi, warp::Warp, zcode::ZCode};

fn detect(h: &dyn Harness, probe: &FakeProbe) -> kenari_plan::Detection {
    h.detect(probe, Depth::Quick)
}

#[test]
fn a_machine_without_the_tools_has_none_of_them() {
    let probe = FakeProbe::new();
    for h in [&Cursor as &dyn Harness, &JetBrainsAi, &Warp, &Amp, &ZCode] {
        assert!(!detect(h, &probe).installed, "{}", h.meta().id);
    }
}

#[test]
fn cursor_is_seen_by_its_command_its_data_directory_and_reads_its_version() {
    let by_command = FakeProbe::new().with_binary("cursor").with_output(
        "cursor",
        "--version",
        "3.17.19\nabcdef0123\nx64\n",
    );
    let found = detect(&Cursor, &by_command);
    assert!(found.installed);
    assert_eq!(found.version, Some("3.17.19".parse().unwrap()));
    assert!(Cursor
        .tested()
        .unwrap()
        .matches(&"3.17.19".parse().unwrap()));
    assert!(!Cursor.tested().unwrap().matches(&"3.18.0".parse().unwrap()));

    let by_data = FakeProbe::new().with_file(
        "/home/u/.config/Cursor/User/globalStorage/state.vscdb",
        "SQLite format 3",
    );
    let found = detect(&Cursor, &by_data);
    assert!(found.installed && found.binary.is_none() && found.version.is_none());
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.config/Cursor/User")]
    );

    // XDG_CONFIG_HOME is honoured when absolute and ignored when relative (M4-22).
    let moved = FakeProbe::new()
        .with_env("XDG_CONFIG_HOME", "/cfg")
        .with_file("/cfg/Cursor/User/settings.json", "{}");
    assert!(detect(&Cursor, &moved).installed);
    let relative = FakeProbe::new()
        .with_env("XDG_CONFIG_HOME", "cfg")
        .with_file("/home/u/.config/Cursor/User/settings.json", "{}");
    assert!(detect(&Cursor, &relative).installed);
}

#[test]
fn jetbrains_is_seen_by_its_config_root_or_a_launcher_and_never_started() {
    let probe = FakeProbe::new().with_file(
        "/home/u/.config/JetBrains/IntelliJIdea2026.2/options/ide.general.xml",
        "<application/>",
    );
    assert!(detect(&JetBrainsAi, &probe).installed);
    let launcher = FakeProbe::new().with_binary("pycharm");
    let found = detect(&JetBrainsAi, &launcher);
    assert!(found.installed);
    assert!(
        launcher
            .asked
            .borrow()
            .iter()
            .all(|q| !q.starts_with("run ")),
        "an IDE opens a window and takes seconds: {:?}",
        launcher.asked.borrow()
    );
}

#[test]
fn warp_is_seen_by_its_settings_file_or_its_program_per_platform_path() {
    let probe =
        FakeProbe::new().with_file("/home/u/.config/warp-terminal/settings.toml", "[agents]\n");
    let found = detect(&Warp, &probe);
    assert!(found.installed);
    assert_eq!(
        found.config_paths,
        vec![PathBuf::from("/home/u/.config/warp-terminal/settings.toml")]
    );
    assert!(detect(&Warp, &FakeProbe::new().with_binary("warp-terminal")).installed);
    // A different program called `warp` is not Warp.
    assert!(!detect(&Warp, &FakeProbe::new().with_binary("warp")).installed);
}

#[test]
fn amp_is_seen_by_its_program_and_its_version_reads_as_a_prerelease() {
    let probe = FakeProbe::new().with_binary("amp").with_output(
        "amp",
        "--version",
        "0.0.1791633643-g895a91 (released 2026-10-10T12:00:43.000Z, 3h ago)\n",
    );
    let found = detect(&Amp, &probe);
    assert!(found.installed);
    assert_eq!(
        found.version,
        Some("0.0.1791633643-g895a91".parse().unwrap())
    );
    // Dated builds: no range is claimed.
    assert!(Amp.tested().is_none() && Warp.tested().is_none());
    let by_settings = FakeProbe::new().with_file("/home/u/.config/amp/settings.json", "{}");
    assert!(detect(&Amp, &by_settings).installed);
}

#[test]
fn a_tool_that_calls_kenari_from_its_servers_refuses_a_gateway_they_cannot_reach() {
    for gateway in [
        "http://localhost:8080",
        "https://192.168.1.5",
        "https://kenari.lan",
    ] {
        let mut w = World::new(catalog("rich"));
        w.gateway = Gateway::parse(gateway, true).unwrap();
        for h in [&Cursor as &dyn Harness, &Warp, &Amp] {
            let err = w.install(h, KeyPlacement::Paste).unwrap_err().to_string();
            assert!(
                err.contains("public https gateway"),
                "{} {gateway}: {err}",
                h.meta().id
            );
        }
        // The IDE plugin and desktop app call the endpoint from the machine itself.
        assert!(
            w.install(&JetBrainsAi, KeyPlacement::Paste).is_ok(),
            "{gateway}"
        );
        assert!(w.install(&ZCode, KeyPlacement::Paste).is_ok(), "{gateway}");
    }
}

#[test]
fn the_steps_name_the_gateway_the_person_uses() {
    let mut w = World::new(catalog("rich"));
    w.gateway = Gateway::parse("https://gw.example.com", false).unwrap();
    for h in [&Cursor as &dyn Harness, &JetBrainsAi, &Warp, &Amp, &ZCode] {
        let plan = w.install(h, KeyPlacement::Paste).unwrap();
        let text = format!("{:?}", plan.ops);
        assert!(
            text.contains("https://gw.example.com/v1"),
            "{}",
            h.meta().id
        );
        assert!(!text.contains("kenari.id"), "{}", h.meta().id);
    }
}

#[test]
fn a_step_lists_a_few_chat_models_of_the_wire_the_tool_speaks() {
    let w = World::new(catalog("rich"));
    let plan = w.install(&Cursor, KeyPlacement::Paste).unwrap();
    let Op::Instruct { steps } = &plan.ops[0] else {
        panic!("not steps")
    };
    let text = steps.join("\n");
    let listed: Vec<&str> = text
        .split("for example ")
        .nth(1)
        .and_then(|rest| rest.split(" (`kenari models`").next())
        .unwrap()
        .split([',', ' '])
        .filter(|s| !s.is_empty() && *s != "and")
        .collect();
    assert!(
        !listed.is_empty() && listed.len() <= crate::manual::MODELS_SHOWN,
        "{listed:?}"
    );
    for id in listed {
        let model = w
            .catalog
            .iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("{id}"));
        assert!(model.is_chat());
        assert!(model.protocols.contains(&kenari_core::Protocol::OpenAiChat));
    }
}
