use serde_json::json;

use super::*;
use crate::model::PresetName;

const FULL: &str = include_str!("../../fixtures/config/full.toml");
const LEGACY: &str = include_str!("../../fixtures/legacy-v2/config.json");

fn err(text: &str) -> String {
    Config::parse(text).unwrap_err().to_string()
}

fn parse(text: &str) -> Config {
    Config::parse(text).unwrap().config
}

// ---- v3 parsing

#[test]
fn the_documented_example_parses_into_typed_values() {
    let Parsed { config, warnings } = Config::parse(FULL).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.version, 3);
    assert_eq!(config.defaults.model.as_deref(), Some("glm-5-2"));
    assert_eq!(
        config.defaults.small_model.as_deref(),
        Some("deepseek-v4-1-flash")
    );
    assert_eq!(
        config.defaults.preset,
        Some(Preset::Named(PresetName::Agentic))
    );
    assert_eq!(config.defaults.attribution, Some(true));
    assert_eq!(
        config.harness["opencode"]["model"].as_str(),
        Some("gpt-6-sol")
    );
    let roles = config.roles("claude").unwrap();
    assert_eq!(roles["main"], Role::Native);
    assert_eq!(
        roles["sonnet"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: Some("max".into())
        }
    );
    assert_eq!(roles["haiku"], Role::Native);
    assert_eq!(
        config.profiles["cheap"].preset,
        Some(Preset::Named(PresetName::Free))
    );
    assert!(config.roles("opencode").unwrap().is_empty());
}

#[test]
fn a_minimal_config_is_just_a_version() {
    let config = parse("version = 3\n");
    assert_eq!(config, Config::default());
}

#[test]
fn version_is_required_and_must_match() {
    assert!(err("").contains("version is missing"));
    assert!(err("[defaults]\nmodel = \"a\"\n").contains("version is missing"));
    assert!(err("version = \"3\"").contains("version must be an integer"));
    assert!(err("version = 3.0").contains("version must be an integer"));
    assert!(err("version = 2").contains("version 2 is not supported"));
    let newer = err("version = 4");
    assert!(
        newer.contains("version 4 is newer") && newer.contains("kenari update"),
        "{newer}"
    );
}

#[test]
fn syntax_errors_say_which_line() {
    let message = err("version = 3\n\n[defaults\nmodel = 1\n");
    assert!(message.starts_with("invalid config: line 3"), "{message}");
}

#[test]
fn unknown_top_level_keys_are_errors() {
    let message = err("version = 3\nmodels = [\"a\"]\n");
    assert!(message.contains("unknown key \"models\""), "{message}");
}

#[test]
fn defaults_values_are_checked_and_named() {
    let cases = [
        ("model = 5", "defaults.model must be a string"),
        ("model = \"\"", "defaults.model \"\" is not a model id"),
        (
            "model = \"a b\"",
            "defaults.model \"a b\" is not a model id",
        ),
        (
            "model = \"kenari/glm-5-2\"",
            "drop the prefix and write \"glm-5-2\"",
        ),
        (
            "small_model = [\"a\"]",
            "defaults.small_model must be a string",
        ),
        (
            "attribution = \"yes\"",
            "defaults.attribution must be true or false",
        ),
        (
            "preset = \"cheap\"",
            "defaults.preset: unknown preset \"cheap\"",
        ),
        (
            "preset = []",
            "defaults.preset: a preset list must name at least one model id",
        ),
        (
            "preset = [\"a/b\"]",
            "defaults.preset: \"a/b\" is not a model id",
        ),
        ("preset = 3", "defaults.preset:"),
    ];
    for (line, needle) in cases {
        let message = err(&format!("version = 3\n[defaults]\n{line}\n"));
        assert!(message.contains(needle), "{line}: {message}");
    }
    assert!(err("version = 3\ndefaults = 3").contains("defaults must be a table"));
}

#[test]
fn unknown_defaults_keys_warn_instead_of_failing() {
    // A config written by a newer kenari must still load in this one.
    let text = "version = 3\n[defaults]\nmodel = \"a\"\ntheme = \"dark\"\n[profiles.p]\nmodel = \"b\"\ncolor = 1\n";
    let Parsed { config, warnings } = Config::parse(text).unwrap();
    assert_eq!(config.defaults.model.as_deref(), Some("a"));
    assert_eq!(config.profiles["p"].model.as_deref(), Some("b"));
    assert_eq!(
        warnings,
        [
            "defaults.theme is not a known setting and was ignored",
            "profiles.p.color is not a known setting and was ignored"
        ]
    );
}

#[test]
fn presets_parse_names_and_lists() {
    for (value, expected) in [
        ("\"agentic\"", Preset::Named(PresetName::Agentic)),
        ("\"all\"", Preset::Named(PresetName::All)),
        ("\"free\"", Preset::Named(PresetName::Free)),
        (
            "[\"glm-5-2\", \"gpt-6-sol\"]",
            Preset::Ids(vec!["glm-5-2".into(), "gpt-6-sol".into()]),
        ),
    ] {
        let config = parse(&format!("version = 3\n[defaults]\npreset = {value}\n"));
        assert_eq!(config.defaults.preset, Some(expected), "{value}");
    }
}

#[test]
fn harness_entries_must_be_tables_and_roles_are_validated() {
    assert!(err("version = 3\nharness = 1").contains("harness must be a table"));
    assert!(
        err("version = 3\n[harness]\nopencode = 1").contains("harness.opencode must be a table")
    );
    assert!(err("version = 3\n[harness.claude]\nroles = \"native\"")
        .contains("harness.claude.roles must be a table"));
    // Keys core does not know are the harness's business, not an error here.
    let config = parse("version = 3\n[harness.opencode]\nanything = [1, 2]\n");
    assert!(config.harness["opencode"].contains_key("anything"));
}

#[test]
fn role_values_are_validated_with_the_key_named() {
    let cases = [
        (
            "main = \"nativ\"",
            "harness.claude.roles.main has unknown value \"nativ\"",
        ),
        ("main = 3", "harness.claude.roles.main must be \"native\""),
        (
            "main = true",
            "harness.claude.roles.main must be \"native\"",
        ),
        ("main = {}", "harness.claude.roles.main needs a model"),
        (
            "main = { effort = \"high\" }",
            "harness.claude.roles.main needs a model",
        ),
        (
            "main = { model = 4 }",
            "harness.claude.roles.main.model must be a string",
        ),
        (
            "main = { model = \"kenari/x\" }",
            "harness.claude.roles.main.model \"kenari/x\" is not a model id; drop the prefix",
        ),
        (
            "main = { model = \"a b\" }",
            "harness.claude.roles.main.model \"a b\" is not a model id",
        ),
        (
            "main = { model = \"x\", effort = \"\" }",
            "harness.claude.roles.main.effort must be a non-empty string",
        ),
        (
            "main = { model = \"x\", effort = \"  \" }",
            "harness.claude.roles.main.effort must be a non-empty string",
        ),
        (
            "main = { model = \"x\", effort = 5 }",
            "harness.claude.roles.main.effort must be a non-empty string",
        ),
        (
            "main = { model = \"x\", mode = \"fixed\" }",
            "harness.claude.roles.main has unknown key \"mode\"",
        ),
    ];
    for (line, needle) in cases {
        let message = err(&format!("version = 3\n[harness.claude.roles]\n{line}\n"));
        assert!(message.contains(needle), "{line}: {message}");
    }
}

#[test]
fn role_values_accept_every_form_and_trim_effort() {
    let config = parse(
        "version = 3\n[harness.codex.roles]\nmain = \"picker\"\nreview = \"inherit\"\nsubagents = \"native\"\nextra = { model = \"glm-5-2\", effort = \" minimal \" }\nplain = { model = \"gpt-6-sol\" }\n",
    );
    let roles = config.roles("codex").unwrap();
    assert_eq!(roles["main"], Role::Picker);
    assert_eq!(roles["review"], Role::Inherit);
    assert_eq!(roles["subagents"], Role::Native);
    assert_eq!(
        roles["extra"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: Some("minimal".into())
        }
    );
    assert_eq!(
        roles["plain"],
        Role::Model {
            model: "gpt-6-sol".into(),
            effort: None
        }
    );
    assert!(roles["main"].routes_to_kenari());
    assert!(!roles["review"].routes_to_kenari());
    assert!(!roles["subagents"].routes_to_kenari());
    assert!(roles["plain"].routes_to_kenari());
}

#[test]
fn profiles_are_defaults_shaped_and_checked() {
    assert!(err("version = 3\nprofiles = 1").contains("profiles must be a table"));
    assert!(
        err("version = 3\n[profiles]\ncheap = \"free\"").contains("profiles.cheap must be a table")
    );
    assert!(err("version = 3\n[profiles.cheap]\nmodel = 1")
        .contains("profiles.cheap.model must be a string"));
    assert!(
        err("version = 3\n[profiles.cheap]\npreset = \"nope\"").contains("profiles.cheap.preset:")
    );
}

// ---- load and save

fn temp() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config").join("config.toml");
    (dir, file)
}

#[test]
fn a_missing_file_is_none_not_an_error() {
    let (_dir, file) = temp();
    assert_eq!(Config::load(&file).unwrap(), None);
    assert!(Config::load_with_warnings(&file).unwrap().is_none());
}

#[test]
fn save_then_load_round_trips_every_field() {
    let (_dir, file) = temp();
    let mut config = parse(FULL);
    config.defaults.preset = Some(Preset::Ids(vec!["a".into(), "b".into()]));
    config.profiles.insert("empty".into(), Defaults::default());
    config.set_roles(
        "codex",
        &BTreeMap::from([
            ("main".to_owned(), Role::Picker),
            ("review".to_owned(), Role::Inherit),
        ]),
    );
    config.save(&file).unwrap();
    assert_eq!(Config::load(&file).unwrap(), Some(config));
}

#[test]
fn an_empty_config_round_trips_without_empty_tables() {
    let (_dir, file) = temp();
    Config::default().save(&file).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("version = 3") && !text.contains('['),
        "{text}"
    );
    assert_eq!(Config::load(&file).unwrap(), Some(Config::default()));
}

#[test]
fn the_saved_file_uses_the_documented_spellings() {
    let (_dir, file) = temp();
    parse(FULL).save(&file).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("preset = \"agentic\""), "{text}");
    assert!(text.contains("model = \"glm-5-2\""), "{text}");
    assert!(text.contains("effort = \"max\""), "{text}");
}

#[cfg(unix)]
#[test]
fn save_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, file) = temp();
    Config::default().save(&file).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
}

#[test]
fn save_refuses_an_invalid_config_and_keeps_the_old_file() {
    let (_dir, file) = temp();
    Config::default().save(&file).unwrap();
    let before = std::fs::read(&file).unwrap();

    let mut bad = Config::default();
    bad.defaults.model = Some("kenari/glm".into());
    let message = bad.save(&file).unwrap_err().to_string();
    assert!(message.contains("defaults.model"), "{message}");

    let bad = Config {
        version: 2,
        ..Config::default()
    };
    assert!(bad
        .save(&file)
        .unwrap_err()
        .to_string()
        .contains("version 2"));

    let mut bad = Config::default();
    bad.harness.insert(
        "claude".into(),
        Table::from_iter([("roles".to_owned(), Value::String("x".into()))]),
    );
    assert!(bad
        .save(&file)
        .unwrap_err()
        .to_string()
        .contains("harness.claude.roles"));

    let mut bad = Config::default();
    bad.defaults.preset = Some(Preset::Ids(vec![]));
    assert!(bad.save(&file).is_err());

    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn load_errors_name_the_file_the_key_and_the_way_out() {
    let (_dir, file) = temp();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "version = 3\n[defaults]\nattribution = 1\n").unwrap();
    let message = Config::load(&file).unwrap_err().to_string();
    assert!(message.contains("config.toml"), "{message}");
    assert!(
        message.contains("defaults.attribution must be true or false"),
        "{message}"
    );
    assert!(message.contains("kenari setup"), "{message}");
}

#[test]
fn load_reports_unreadable_files() {
    let (_dir, file) = temp();
    // A directory where the file should be.
    std::fs::create_dir_all(&file).unwrap();
    let message = Config::load(&file).unwrap_err().to_string();
    assert!(message.contains("cannot read"), "{message}");
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
    assert!(Config::load(&file).is_err(), "not UTF-8");
}

#[test]
fn load_with_warnings_surfaces_what_load_hides() {
    let (_dir, file) = temp();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "version = 3\n[defaults]\nfuture = true\n").unwrap();
    assert_eq!(
        Config::load_with_warnings(&file)
            .unwrap()
            .unwrap()
            .warnings
            .len(),
        1
    );
    assert!(Config::load(&file).unwrap().is_some());
}

#[test]
fn set_roles_keeps_the_harnesss_other_keys() {
    let mut config = parse(
        "version = 3\n[harness.claude]\nsmall = \"x\"\n[harness.claude.roles]\nmain = \"native\"\n",
    );
    config.set_roles(
        "claude",
        &BTreeMap::from([("main".to_owned(), Role::Picker)]),
    );
    assert_eq!(config.harness["claude"]["small"].as_str(), Some("x"));
    assert_eq!(config.roles("claude").unwrap()["main"], Role::Picker);
}

#[test]
fn clear_roles_removes_only_the_roles_and_an_emptied_harness_table() {
    let mut config = parse(
        "version = 3\n[harness.claude]\nsmall = \"x\"\n[harness.claude.roles]\nmain = \"native\"\n[harness.codex.roles]\nmain = \"picker\"\n",
    );
    assert!(config.clear_roles("claude"));
    assert!(config.roles("claude").unwrap().is_empty());
    assert_eq!(config.harness["claude"]["small"].as_str(), Some("x"));
    assert!(config.clear_roles("codex"));
    assert!(!config.harness.contains_key("codex"));
    assert!(!config.clear_roles("codex"));
    assert!(!config.clear_roles("grok"));
}

#[test]
fn role_serde_round_trips_through_json() {
    for role in [
        Role::Native,
        Role::Picker,
        Role::Inherit,
        Role::Model {
            model: "glm-5-2".into(),
            effort: None,
        },
        Role::Model {
            model: "glm-5-2".into(),
            effort: Some("max".into()),
        },
    ] {
        let text = serde_json::to_string(&role).unwrap();
        assert_eq!(serde_json::from_str::<Role>(&text).unwrap(), role, "{text}");
    }
    assert!(serde_json::from_str::<Role>("\"fixed\"").is_err());
}

// ---- v2 migration (port of validateConfig and the v2 config tests)

fn v2_roles(tool: &str) -> Json {
    match tool {
        "claude" => json!({
            "main": { "mode": "native" }, "opus": { "mode": "native" }, "sonnet": { "mode": "native" },
            "haiku": { "mode": "native" }, "fable": { "mode": "native" }, "subagents": { "mode": "native" },
        }),
        "grok" => json!({ "main": { "mode": "native" }, "subagents": { "mode": "native" } }),
        _ => {
            json!({ "main": { "mode": "native" }, "review": { "mode": "inherit" }, "subagents": { "mode": "inherit" } })
        }
    }
}

fn convert(value: Json) -> std::result::Result<Config, String> {
    convert_v2(&value)
}

#[test]
fn v2_config_validates_complete_roles_and_converts_them_one_to_one() {
    let mut codex = v2_roles("codex");
    codex["main"] = json!({ "mode": "picker" });
    let mut claude = v2_roles("claude");
    claude["sonnet"] = json!({ "mode": "fixed", "model": "kenari/glm-5-2", "effort": " max " });
    let config = convert(json!({
        "version": 2,
        "tools": { "claude": { "roles": claude }, "codex": { "roles": codex } },
    }))
    .unwrap();
    assert_eq!(config.version, 3);
    let claude = config.roles("claude").unwrap();
    assert_eq!(claude.len(), 6);
    assert_eq!(claude["main"], Role::Native);
    assert_eq!(
        claude["sonnet"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: Some("max".into())
        }
    );
    let codex = config.roles("codex").unwrap();
    assert_eq!(codex["main"], Role::Picker);
    assert_eq!(codex["review"], Role::Inherit);
    assert!(
        !config.harness.contains_key("grok"),
        "tools absent from v2 stay absent"
    );
    // And it is a valid v3 config.
    Config::parse(&toml::to_string_pretty(&config).unwrap()).unwrap();
}

#[test]
fn v2_config_rejects_partial_roles_bad_mode_placement_and_unprefixed_fixed_model() {
    let message = convert(json!({ "version": 2, "tools": { "claude": { "roles": { "main": { "mode": "native" } } } } })).unwrap_err();
    assert!(message.contains("missing role"), "{message}");

    let mut claude = v2_roles("claude");
    claude["main"] = json!({ "mode": "picker" });
    let message =
        convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } })).unwrap_err();
    assert!(message.contains("unsupported mode"), "{message}");

    let mut claude = v2_roles("claude");
    claude["main"] = json!({ "mode": "fixed", "model": "gpt-5" });
    let message =
        convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } })).unwrap_err();
    assert!(message.contains("kenari"), "{message}");
}

#[test]
fn v2_config_accepts_matching_grok_slots_and_rejects_a_subagents_mismatch() {
    let grok = |main: Json, subagents: Json| {
        convert(
            json!({ "version": 2, "tools": { "grok": { "roles": { "main": main, "subagents": subagents } } } }),
        )
    };
    let native = || json!({ "mode": "native" });
    let glm = || json!({ "mode": "fixed", "model": "kenari/glm-5-2" });
    assert!(grok(native(), native()).is_ok());
    let config = grok(glm(), glm()).unwrap();
    assert_eq!(
        config.roles("grok").unwrap()["main"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: None
        }
    );
    // Astra core K1: effort is not part of the comparison (the Node CLI's
    // `validateConfig` never looked at it), and both pins survive the migration.
    let pinned =
        |effort: &str| json!({ "mode": "fixed", "model": "kenari/glm-5-2", "effort": effort });
    let config = grok(pinned("high"), pinned("low")).unwrap();
    let roles = config.roles("grok").unwrap();
    assert_eq!(
        roles["main"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: Some("high".into())
        }
    );
    assert_eq!(
        roles["subagents"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: Some("low".into())
        }
    );
    assert!(
        grok(pinned("high"), glm()).is_ok(),
        "a pin on one side only is still the same model"
    );
    assert!(grok(glm(), pinned("max")).is_ok());
    // A different model is still a mismatch, effort or not.
    assert!(grok(
        pinned("high"),
        json!({ "mode": "fixed", "model": "kenari/other", "effort": "high" })
    )
    .is_err());
    // Grok subagents inherit the parent model, so they cannot differ from main.
    for mismatch in [
        grok(glm(), native()),
        grok(glm(), json!({ "mode": "fixed", "model": "kenari/other" })),
        grok(native(), glm()),
    ] {
        assert!(mismatch.unwrap_err().contains("inherit the parent"));
    }
}

#[test]
fn v2_config_rejects_structural_mistakes_with_the_old_messages() {
    let cases = [
        (json!([]), "root must be an object"),
        (
            json!({ "version": 1, "tools": {} }),
            "unsupported schema version \"1\"",
        ),
        (
            json!({ "tools": {} }),
            "unsupported schema version \"undefined\"",
        ),
        (json!({ "version": 2 }), "tools must be an object"),
        (
            json!({ "version": 2, "tools": [] }),
            "tools must be an object",
        ),
        (
            json!({ "version": 2, "tools": {}, "extra": 1 }),
            "unknown top-level field \"extra\"",
        ),
        (
            json!({ "version": 2, "tools": { "cursor": {} } }),
            "unknown tool \"cursor\"",
        ),
        (
            json!({ "version": 2, "tools": { "grok": { "roles": v2_roles("grok"), "x": 1 } } }),
            "grok must contain only roles",
        ),
        (
            json!({ "version": 2, "tools": { "grok": 3 } }),
            "grok must contain only roles",
        ),
        (
            json!({ "version": 2, "tools": { "grok": {} } }),
            "grok.roles must be an object",
        ),
        (
            json!({ "version": 2, "tools": { "grok": { "roles": { "main": {}, "subagents": {}, "wild": {} } } } }),
            "unknown role \"grok.wild\"",
        ),
    ];
    for (value, needle) in cases {
        let message = convert(value.clone()).unwrap_err();
        assert!(message.contains(needle), "{value}: {message}");
    }
}

#[test]
fn v2_roles_reject_stray_fields_models_and_efforts() {
    let one = |role: Json| {
        let mut claude = v2_roles("claude");
        claude["main"] = role;
        convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } })).unwrap_err()
    };
    assert!(one(json!("native")).contains("claude.main must be an object"));
    assert!(one(json!({ "mode": "native", "color": 1 }))
        .contains("claude.main contains an unknown field"));
    assert!(one(json!({})).contains("has unsupported mode \"undefined\""));
    assert!(one(json!({ "mode": "native", "model": "kenari/x" }))
        .contains("may specify model only in fixed mode"));
    assert!(one(json!({ "mode": "native", "effort": "high" }))
        .contains("may pin effort only in fixed mode"));
    assert!(one(json!({ "mode": "fixed" })).contains("fixed model must use kenari/<model-id>"));
    assert!(one(json!({ "mode": "fixed", "model": "kenari/" })).contains("fixed model must use"));
    assert!(one(json!({ "mode": "fixed", "model": "kenari/a/b" })).contains("fixed model must use"));
    assert!(one(json!({ "mode": "fixed", "model": "kenari/a b" })).contains("fixed model must use"));
    assert!(
        one(json!({ "mode": "fixed", "model": "kenari/x", "effort": " " }))
            .contains("effort must be a non-empty string")
    );
    assert!(
        one(json!({ "mode": "fixed", "model": "kenari/x", "effort": 3 }))
            .contains("effort must be a non-empty string")
    );
}

// R52: a key-shaped effort is a config error, and the error does not echo it.
#[test]
fn a_key_shaped_effort_is_a_config_error_that_does_not_repeat_it() {
    let message = err(
        "version = 3\n[harness.claude.roles]\nmain = { model = \"x\", effort = \"kn-testkey1234abcdWXYZ\" }\n",
    );
    assert!(
        message.contains("harness.claude.roles.main.effort") && message.contains("key"),
        "{message}"
    );
    assert!(!message.contains("testkey1234"), "{message}");

    let mut claude = v2_roles("claude");
    claude["main"] =
        json!({ "mode": "fixed", "model": "kenari/x", "effort": "kn-testkey1234abcdWXYZ" });
    let message =
        convert(json!({ "version": 2, "tools": { "claude": { "roles": claude } } })).unwrap_err();
    assert!(message.contains("claude.main effort"), "{message}");
    assert!(!message.contains("testkey1234"), "{message}");
}

fn legacy_home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.json"), LEGACY).unwrap();
    std::fs::write(
        dir.path().join("credentials.json"),
        "{\"api_key\":\"kn-secret123\"}",
    )
    .unwrap();
    dir
}

/// 2026-10-07T12:34:56Z
const TS: i64 = 1_791_376_496;

/// The sequence callers use: read the legacy config, persist the new one, and only
/// then archive the original. (`config.json` moves; `credentials.json` waits for the
/// credential store.)
fn migrate_v2_at(home: &Path, now: i64) -> Result<Option<Config>> {
    let Some(config) = read_v2(home)? else {
        return Ok(None);
    };
    config.save(&home.join("new").join("config.toml"))?;
    archive_legacy(home, &["config.json"], now)?;
    Ok(Some(config))
}

#[test]
fn v2_migration_converts_the_config_and_moves_the_original_aside() {
    let home = legacy_home();
    let config = migrate_v2_at(home.path(), TS).unwrap().unwrap();
    let roles = config.roles("claude").unwrap();
    assert_eq!(
        roles["main"],
        Role::Model {
            model: "glm-5-2".into(),
            effort: None
        }
    );
    assert_eq!(
        roles["opus"],
        Role::Model {
            model: "claude-fable-5".into(),
            effort: Some("max".into())
        }
    );
    assert_eq!(roles["haiku"], Role::Native);
    assert_eq!(config.roles("codex").unwrap()["main"], Role::Picker);
    assert_eq!(config.roles("codex").unwrap()["review"], Role::Inherit);
    assert!(config.roles("grok").unwrap().is_empty());

    // Moved, never deleted.
    let archive = home.path().join("migrated-20261007T123456Z");
    assert!(!home.path().join("config.json").exists());
    assert_eq!(
        std::fs::read_to_string(archive.join("config.json")).unwrap(),
        LEGACY
    );
    // Credentials wait for the credential store to import them.
    assert!(home.path().join("credentials.json").exists());
    assert!(!archive.join("credentials.json").exists());
}

#[test]
fn v2_migration_runs_once() {
    let home = legacy_home();
    assert!(migrate_v2_at(home.path(), TS).unwrap().is_some());
    assert_eq!(migrate_v2_at(home.path(), TS + 60).unwrap(), None);
    assert_eq!(
        std::fs::read_dir(home.path())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("migrated-"))
            .count(),
        1
    );
}

#[test]
fn v2_migration_without_a_legacy_config_is_none() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read_v2(&dir.path().join("does-not-exist")).unwrap(), None);
    assert_eq!(read_v2(dir.path()).unwrap(), None);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing is created"
    );
}

#[test]
fn an_invalid_v2_config_names_the_key_and_leaves_the_original_in_place() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.json");
    let text = json!({ "version": 2, "tools": { "claude": { "roles": { "main": { "mode": "native" } } } } }).to_string();
    std::fs::write(&file, &text).unwrap();
    let message = migrate_v2_at(home.path(), TS).unwrap_err().to_string();
    assert!(
        message.contains("config.json") && message.contains("missing role \"claude.opus\""),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert_eq!(
        std::fs::read_dir(home.path()).unwrap().count(),
        1,
        "no archive directory"
    );
}

#[test]
fn a_corrupt_v2_config_is_reported_not_swallowed() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.json"), "{ oops").unwrap();
    let message = migrate_v2_at(home.path(), TS).unwrap_err().to_string();
    assert!(
        message.contains("is not valid JSON") && message.contains("Fix or remove it"),
        "{message}"
    );
    assert!(home.path().join("config.json").exists());
}

#[test]
fn read_v2_moves_nothing_so_the_caller_can_save_first() {
    let home = legacy_home();
    let config = read_v2(home.path()).unwrap().unwrap();
    assert!(home.path().join("config.json").exists());
    let target = home.path().join("new").join("config.toml");
    config.save(&target).unwrap();
    let dir = archive_legacy(
        home.path(),
        &["config.json", "credentials.json", "never-existed"],
        TS,
    )
    .unwrap();
    assert!(dir.join("config.json").exists() && dir.join("credentials.json").exists());
    assert!(!dir.join("never-existed").exists());
    assert_eq!(Config::load(&target).unwrap(), Some(config));
}

#[test]
fn archives_in_the_same_second_never_collide() {
    let home = tempfile::tempdir().unwrap();
    let first = archive_legacy(home.path(), &[], TS).unwrap();
    let second = archive_legacy(home.path(), &[], TS).unwrap();
    let third = archive_legacy(home.path(), &[], TS).unwrap();
    assert_ne!(first, second);
    assert_ne!(second, third);
    assert_eq!(first.file_name().unwrap(), "migrated-20261007T123456Z");
    assert_eq!(second.file_name().unwrap(), "migrated-20261007T123456Z-2");
    assert_eq!(third.file_name().unwrap(), "migrated-20261007T123456Z-3");
}

#[cfg(unix)]
#[test]
fn the_archive_directory_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let home = legacy_home();
    let dir = archive_legacy(home.path(), &["credentials.json"], TS).unwrap();
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn a_failed_save_leaves_the_legacy_config_in_place_and_the_migration_retryable() {
    // Astra core R1: the old `migrate_v2` archived config.json before the caller saved,
    // so a failed save left no config anywhere and a retry found nothing.
    let home = legacy_home();
    let config = read_v2(home.path()).unwrap().unwrap();
    #[cfg(unix)]
    {
        let blocked = home.path().join("blocked.toml");
        std::os::unix::fs::symlink(home.path().join("elsewhere"), &blocked).unwrap();
        assert!(
            config.save(&blocked).is_err(),
            "a symlinked destination is refused"
        );
        assert!(
            home.path().join("config.json").exists(),
            "the original did not move"
        );
        assert_eq!(
            read_v2(home.path()).unwrap(),
            Some(config.clone()),
            "and a retry still works"
        );
        assert!(!home.path().join("elsewhere").exists());
    }
    let target = home.path().join("config.toml");
    config.save(&target).unwrap();
    archive_legacy(home.path(), &["config.json"], TS).unwrap();
    assert_eq!(read_v2(home.path()).unwrap(), None);
}

#[test]
fn v2_config_persists_securely_after_migration() {
    let home = legacy_home();
    let config = migrate_v2_at(home.path(), TS).unwrap().unwrap();
    let target = home.path().join("new").join("config.toml");
    assert_eq!(Config::load(&target).unwrap(), Some(config));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
