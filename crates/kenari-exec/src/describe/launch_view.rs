//! Rendering of plans for `--dry-run` and `--json`.
//!
//! The launch half lives in [`describe_launch`] and [`describe_launch_json`]. Neither
//! takes the key: a plan only ever says "the Kenari key goes here", so the key cannot
//! appear in what they print, whatever a harness put in its plan.

use std::fmt::Write as _;

use kenari_core::redact::redact;
use kenari_plan::{
    Arg, Edit, EnvValue, LaunchPlan, NoticeLevel, Part, Program, ShadowContent, ShadowId, TempId,
};
use serde_json::Value;

/// The plan as JSON, via its `Serialize`. `EnvValue::Key` serializes as
/// `{"kind":"key"}`.
///
/// Redacted (R36): a plan carries literal text a harness copied from the user's own
/// settings, and that can hold a key. The redactor runs over every string and every
/// object member name of the JSON value (R55), with no text round trip: a value nested
/// past the parser's depth limit is still just data.
pub fn describe_launch_json(plan: &LaunchPlan) -> Value {
    redact_value(
        serde_json::to_value(plan).expect("a LaunchPlan is plain data and always serializes"),
    )
}

fn redact_value(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(redact_value).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(name, v)| (redact(&name), redact_value(v)))
                .collect(),
        ),
        other => other,
    }
}

/// What `kenari run <harness> --dry-run` prints: the program, arguments, environment,
/// files and notices of one launch, nothing started and nothing written.
///
/// The whole text passes through the redactor (R36): literals in a plan are text the
/// harness module copied, and a key-shaped one must not reach a terminal.
pub fn describe_launch(plan: &LaunchPlan) -> String {
    // The placeholders a plan writes for values only a running launch has (R90).
    let text = launch_text(plan)
        .replace(kenari_plan::ROUTER_URL_PLACEHOLDER, "<router url>")
        .replace(
            kenari_plan::STAND_IN_PLACEHOLDER,
            "<launch stand-in credential>",
        );
    redact(&text)
}

fn launch_text(plan: &LaunchPlan) -> String {
    let mut out = String::new();
    let program = match &plan.program {
        Program::Path(path) => path.display().to_string(),
        Program::Name(name) => format!("{name} (found on PATH when it runs)"),
    };
    let _ = writeln!(out, "run: {program}");

    if !plan.args.is_empty() {
        let _ = writeln!(out, "arguments:");
        for arg in &plan.args {
            let _ = writeln!(out, "  {}", arg_text(arg));
        }
    }
    if !plan.env_set.is_empty() {
        let _ = writeln!(out, "environment set:");
        for (name, value) in &plan.env_set {
            let _ = writeln!(out, "  {name}={}", env_text(value));
        }
    }
    if !plan.env_remove.is_empty() {
        let _ = writeln!(out, "environment removed: {}", plan.env_remove.join(", "));
    }
    if !plan.temp_files.is_empty() {
        let _ = writeln!(
            out,
            "temporary files (private, deleted when the session ends):"
        );
        for file in &plan.temp_files {
            let _ = writeln!(out, "  {} -> {}", temp_text(file.id), file.name);
            indent_block(&mut out, &file.contents, "    | ");
        }
    }
    for shadow in &plan.shadows {
        let _ = writeln!(
            out,
            "shadow home {}: a mirror of {} made of links",
            shadow.id.0,
            shadow.real.display()
        );
        let _ = writeln!(
            out,
            "  your own files stay visible; the session may save changes back to them"
        );
        for file in &shadow.files {
            match &file.content {
                ShadowContent::Replace { contents, .. } => {
                    let _ = writeln!(out, "  {} is replaced with:", file.rel.display());
                    indent_block(&mut out, contents, "    | ");
                }
                ShadowContent::Merge { format, edits } => {
                    let _ = writeln!(
                        out,
                        "  {} is your file with these {format:?} edits applied:",
                        file.rel.display()
                    );
                    for edit in edits {
                        let _ = writeln!(out, "    {}", edit_text(edit));
                    }
                }
                ShadowContent::MergeBack { format, edits } => {
                    let _ = writeln!(
                        out,
                        "  {} is your file with these {format:?} edits applied (what the session saves in it is kept):",
                        file.rel.display()
                    );
                    for edit in edits {
                        let _ = writeln!(out, "    {}", edit_text(edit));
                    }
                }
                ShadowContent::ShellAppend { append } => {
                    let _ = writeln!(
                        out,
                        "  {} sources your file, then adds:",
                        file.rel.display()
                    );
                    indent_block(&mut out, append, "    | ");
                }
            }
        }
    }
    if let Some(router) = &plan.router {
        let _ = writeln!(
            out,
            "router: {} hooks, forwards Kenari requests to {}",
            router.hooks, router.kenari_base
        );
        if let Some(native) = &router.native_base {
            let _ = writeln!(out, "  other requests go to {native}");
        }
        use kenari_plan::CallerAuth;
        match router.caller_auth {
            CallerAuth::StandIn => {
                let _ = writeln!(
                    out,
                    "  the tool holds a stand-in credential for this run only; the router attaches your key"
                );
            }
            // R93: only the requests that go to Kenari must prove who sent them.
            CallerAuth::KenariStandIn => {
                let _ = writeln!(
                    out,
                    "  requests to Kenari must carry a stand-in credential for this run only; the router attaches your key"
                );
            }
            CallerAuth::KenariCapability => {
                let _ = writeln!(
                    out,
                    "  requests to Kenari must carry a token for this run only; the router attaches your key"
                );
            }
            CallerAuth::Capability => {
                let _ = writeln!(
                    out,
                    "  every request must carry a token for this run only; the router attaches your key to the ones for Kenari"
                );
            }
            CallerAuth::None => {
                let _ = writeln!(
                    out,
                    "  any program on this machine may use the router for Kenari requests: this tool cannot send a credential on them"
                );
            }
        }
        if router.trace {
            let _ = writeln!(out, "  requests are logged locally, redacted");
        }
    }
    for notice in &plan.notices {
        let label = match notice.level {
            NoticeLevel::Info => "note",
            NoticeLevel::Warning => "warning",
        };
        let _ = writeln!(out, "{label}: {}", notice.text);
    }
    out
}

fn arg_text(arg: &Arg) -> String {
    match arg {
        Arg::Lit(text) => quote(text),
        Arg::TempPath(id) => temp_text(*id),
        Arg::ShadowPath(id) => shadow_text(*id),
        Arg::Concat(parts) => concat_text(parts),
    }
}

/// The pieces of a composite value, each shown the way it is shown on its own, run
/// together.
fn concat_text(parts: &[Part]) -> String {
    let joined: String = parts
        .iter()
        .map(|part| match part {
            Part::Lit(text) => text.clone(),
            Part::TempPath(id) | Part::TempPathToml(id) => temp_text(*id),
            Part::ShadowPath(id) => shadow_text(*id),
            Part::RouterUrl { suffix } => format!("<router url>{suffix}"),
            Part::RouterToken => "<router token>".to_string(),
            Part::StandIn => "<launch stand-in credential>".to_string(),
        })
        .collect();
    quote(&joined)
}

fn env_text(value: &EnvValue) -> String {
    match value {
        EnvValue::Lit(text) => quote(text),
        EnvValue::Key => "<your Kenari key>".to_string(),
        EnvValue::TempPath(id) => temp_text(*id),
        EnvValue::ShadowPath(id) => shadow_text(*id),
        EnvValue::RouterUrl { suffix } => format!("<router url>{suffix}"),
        EnvValue::RouterToken => "<router token>".to_string(),
        EnvValue::StandIn => "<random stand-in credential>".to_string(),
        EnvValue::Concat(parts) => concat_text(parts),
    }
}

fn shadow_text(id: ShadowId) -> String {
    format!("<shadow home {}>", id.0)
}

fn temp_text(id: TempId) -> String {
    format!("<temp file {}>", id.0)
}

fn edit_text(edit: &Edit) -> String {
    match edit {
        Edit::Set { pointer, value } => format!("set {pointer} = {value}"),
        Edit::Merge { pointer, value } => format!("merge into {pointer}: {value}"),
        Edit::Remove { pointer } => format!("remove {pointer}"),
        Edit::Upsert {
            pointer,
            key,
            value,
        } => format!("upsert into {pointer} by {key}: {value}"),
    }
}

/// Quote only what a shell would split or interpret, so simple values stay readable.
fn quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
    if plain {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn indent_block(out: &mut String, text: &str, prefix: &str) {
    for line in text.lines() {
        let _ = writeln!(out, "{prefix}{line}");
    }
    if text.is_empty() {
        let _ = writeln!(out, "{prefix}(empty)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kenari_plan::{Format, ShadowFile, ShadowSpec};
    use serde_json::json;

    fn plan() -> LaunchPlan {
        let mut plan = LaunchPlan::new(Program::Name("opencode"))
            .args(["-m", "kenari/glm-5-2", "two words", "it's"])
            .env("KENARI_API_KEY", EnvValue::Key)
            .env(
                "OPENCODE_CONFIG_CONTENT",
                EnvValue::TempPath(TempId("overlay")),
            )
            .env("AUTH", EnvValue::StandIn)
            .env("HOME_OVERRIDE", EnvValue::ShadowPath(ShadowId("pi")))
            .env_lit("MODE", "kenari")
            .unset("ANTHROPIC_API_KEY")
            .temp(
                TempId("overlay"),
                "overlay.json",
                "{\n  \"provider\": 1\n}",
                0,
            )
            .notice(NoticeLevel::Warning, "opencode 2.0 is newer than tested");
        plan.args.push(Arg::TempPath(TempId("overlay")));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("pi"),
            real: "/home/u/.pi/agent".into(),
            files: vec![
                ShadowFile {
                    rel: "models.json".into(),
                    content: ShadowContent::Replace {
                        contents: "{}".into(),
                        key_slots: 0,
                    },
                },
                ShadowFile {
                    rel: "settings.json".into(),
                    content: ShadowContent::Merge {
                        format: Format::Json,
                        edits: vec![
                            Edit::Set {
                                pointer: "/a".into(),
                                value: json!(1),
                            },
                            Edit::Remove {
                                pointer: "/b".into(),
                            },
                        ],
                    },
                },
                ShadowFile {
                    rel: "crushrc".into(),
                    content: ShadowContent::ShellAppend {
                        append: "export A=1".into(),
                    },
                },
                ShadowFile {
                    rel: "crush.json".into(),
                    content: ShadowContent::MergeBack {
                        format: Format::Json,
                        edits: vec![Edit::Remove {
                            pointer: "/models/large".into(),
                        }],
                    },
                },
            ],
        });
        plan
    }

    #[test]
    fn the_human_description_names_every_part_of_the_launch() {
        let text = describe_launch(&plan());
        for expected in [
            "run: opencode (found on PATH when it runs)",
            "  -m\n",
            "  kenari/glm-5-2\n",
            "  'two words'\n",
            "  'it'\\''s'\n",
            "  <temp file overlay>\n",
            "  KENARI_API_KEY=<your Kenari key>\n",
            "  OPENCODE_CONFIG_CONTENT=<temp file overlay>\n",
            "  AUTH=<random stand-in credential>\n",
            "  HOME_OVERRIDE=<shadow home pi>\n",
            "  MODE=kenari\n",
            "environment removed: ANTHROPIC_API_KEY\n",
            "  <temp file overlay> -> overlay.json\n",
            "    |   \"provider\": 1\n",
            "shadow home pi: a mirror of /home/u/.pi/agent made of links\n",
            "  models.json is replaced with:\n",
            "  settings.json is your file with these Json edits applied:\n",
            "    set /a = 1\n",
            "    remove /b\n",
            "  crush.json is your file with these Json edits applied (what the session saves in it is kept):\n",
            "    remove /models/large\n",
            "  crushrc sources your file, then adds:\n",
            "    | export A=1\n",
            "warning: opencode 2.0 is newer than tested\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn composite_values_show_each_piece_as_a_placeholder() {
        let mut plan = LaunchPlan::new(Program::Name("codex")).env(
            "ANTHROPIC_CUSTOM_HEADERS",
            EnvValue::Concat(vec![
                Part::Lit("X-Kenari-Capability: ".into()),
                Part::RouterToken,
            ]),
        );
        plan.args.push(Arg::Concat(vec![
            Part::Lit("base_url=\"".into()),
            Part::RouterUrl { suffix: "/v1" },
            Part::Lit("\"".into()),
        ]));
        plan.args.push(Arg::Concat(vec![
            Part::Lit("model_catalog_json=".into()),
            Part::TempPathToml(TempId("cat")),
        ]));
        let text = describe_launch(&plan);
        for expected in [
            "  'base_url=\"<router url>/v1\"'\n",
            "  'model_catalog_json=<temp file cat>'\n",
            "  ANTHROPIC_CUSTOM_HEADERS='X-Kenari-Capability: <router token>'\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        let json = describe_launch_json(&plan);
        assert_eq!(json["args"][0]["kind"], "concat");
        assert_eq!(json["args"][1]["value"][1]["kind"], "temp-path-toml");
    }

    #[test]
    fn a_resolved_path_and_an_empty_plan_are_described_without_empty_sections() {
        let text = describe_launch(&LaunchPlan::new(Program::Path("/usr/bin/pi".into())));
        assert_eq!(text, "run: /usr/bin/pi\n");
    }

    #[test]
    fn the_router_is_described_when_a_plan_has_one() {
        let mut plan = LaunchPlan::new(Program::Name("claude"));
        plan.router = Some(kenari_plan::RouterSpec {
            native_base: Some("https://api.anthropic.com".into()),
            kenari_base: "https://kenari.id".into(),
            hooks: "claude",
            hooks_config: Value::Null,
            caller_auth: kenari_plan::CallerAuth::Capability,
            trace: true,
        });
        let text = describe_launch(&plan);
        assert!(
            text.contains("router: claude hooks, forwards Kenari requests to https://kenari.id"),
            "{text}"
        );
        assert!(
            text.contains("other requests go to https://api.anthropic.com"),
            "{text}"
        );
        assert!(text.contains("logged locally"), "{text}");
    }

    // R93: a dry run says what the router demands of a caller, and says plainly when it
    // demands nothing.
    #[test]
    fn the_router_says_what_it_demands_of_a_caller_in_every_mode() {
        use kenari_plan::CallerAuth;
        let said = |auth| {
            let mut plan = LaunchPlan::new(Program::Name("codex"));
            plan.router = Some(kenari_plan::RouterSpec {
                native_base: Some("https://chatgpt.com".into()),
                kenari_base: "https://kenari.id".into(),
                hooks: "codex",
                hooks_config: Value::Null,
                caller_auth: auth,
                trace: false,
            });
            describe_launch(&plan)
        };
        assert!(said(CallerAuth::StandIn).contains("stand-in credential for this run only"));
        assert!(said(CallerAuth::KenariStandIn)
            .contains("requests to Kenari must carry a stand-in credential"));
        assert!(said(CallerAuth::KenariCapability)
            .contains("requests to Kenari must carry a token for this run only"));
        assert!(said(CallerAuth::Capability).contains("every request must carry a token"));
        assert!(said(CallerAuth::None).contains("any program on this machine may use the router"));
    }

    #[test]
    fn the_placeholders_for_the_router_address_and_the_stand_in_read_as_words() {
        let plan = LaunchPlan::new(Program::Name("pi"))
            .env_lit(
                "BASE",
                format!("{}/v1", kenari_plan::ROUTER_URL_PLACEHOLDER),
            )
            .temp(
                TempId("c"),
                "c.json",
                format!(
                    "{{\"baseUrl\":\"{}\",\"apiKey\":\"{}\"}}",
                    kenari_plan::ROUTER_URL_PLACEHOLDER,
                    kenari_plan::STAND_IN_PLACEHOLDER
                ),
                0,
            );
        let text = describe_launch(&plan);
        assert!(text.contains("BASE='<router url>/v1'"), "{text}");
        assert!(text.contains("<launch stand-in credential>"), "{text}");
        assert!(!text.contains("{{kenari:"), "{text}");
    }

    // The key is not an input to either function, so the strongest check is that a
    // plan which carries Key everywhere renders the same text for any key: there is
    // nowhere for it to come from.
    #[test]
    fn the_key_is_never_in_either_rendering() {
        let secret = "kn-super-secret-value";
        let plan = plan();
        assert!(!describe_launch(&plan).contains(secret));
        let json = describe_launch_json(&plan);
        assert!(!json.to_string().contains(secret));
        let env = json["env_set"].as_array().unwrap();
        assert_eq!(env[0], json!(["KENARI_API_KEY", {"kind": "key"}]));
    }

    // R36: a plan carries literal text a harness copied from the user's own settings, and
    // the user's own settings can hold a key (a debug header, a pasted variable). Typed
    // placeholders do not help there: every rendering passes through the redactor.
    #[test]
    fn a_key_shaped_literal_anywhere_in_a_plan_is_redacted_in_both_renderings() {
        const LEAK: &str = "kn-testkey1234abcdWXYZ";
        let mut plan = LaunchPlan::new(Program::Name("claude"))
            .arg(format!("--debug={LEAK}"))
            .env_lit("NOTE", format!("see {LEAK}"))
            .env(
                "ANTHROPIC_CUSTOM_HEADERS",
                EnvValue::Concat(vec![
                    Part::Lit(format!("X-Debug: {LEAK}\nX-Kenari-Capability: ")),
                    Part::RouterToken,
                ]),
            )
            .temp(TempId("c"), "c.json", format!("{{\"k\":\"{LEAK}\"}}"), 0)
            .notice(NoticeLevel::Warning, format!("your {LEAK} is in there"));
        plan.args
            .push(Arg::Concat(vec![Part::Lit(format!("a={LEAK}"))]));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: "/home/u".into(),
            files: vec![ShadowFile {
                rel: "s.json".into(),
                content: ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Set {
                        pointer: format!("/p/{LEAK}"),
                        value: json!(LEAK),
                    }],
                },
            }],
        });
        let human = describe_launch(&plan);
        assert!(!human.contains(LEAK), "{human}");
        assert!(human.contains("X-Debug: kn-****"), "{human}");
        let machine = describe_launch_json(&plan).to_string();
        assert!(!machine.contains(LEAK), "{machine}");
        assert!(machine.contains("kn-****"), "{machine}");
    }

    // R55 / N4: redaction walks the JSON value. A value nested past serde_json's parsing
    // depth (128) is still plain data, and rendering it must not panic.
    #[test]
    fn a_plan_value_nested_past_the_parser_depth_is_described_and_redacted() {
        const LEAK: &str = "kn-testkey1234abcdWXYZ";
        let mut deep = json!({ LEAK: LEAK });
        for _ in 0..130 {
            deep = json!([deep]);
        }
        let mut plan = LaunchPlan::new(Program::Name("claude"));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: "/home/u".into(),
            files: vec![ShadowFile {
                rel: "s.json".into(),
                content: ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Set {
                        pointer: "/p".into(),
                        value: deep,
                    }],
                },
            }],
        });
        let machine = describe_launch_json(&plan).to_string();
        assert!(!machine.contains(LEAK), "{machine}");
        assert!(machine.contains("kn-****"));
    }

    // The placeholder is not the key: it is what a plan holds until the executor fills
    // it, and showing it tells the user a copy will be made.
    #[test]
    fn the_key_placeholder_is_shown_as_is() {
        let plan = LaunchPlan::new(Program::Name("x")).temp(
            TempId("c"),
            "c.json",
            "{\"k\":\"{{kenari:api-key}}\"}",
            1,
        );
        assert!(describe_launch(&plan).contains("{{kenari:api-key}}"));
    }

    #[test]
    fn the_json_description_is_the_plan_and_round_trips_through_serde() {
        let json = describe_launch_json(&plan());
        assert_eq!(
            json["program"],
            json!({"kind": "name", "value": "opencode"})
        );
        assert_eq!(json["args"][0], json!({"kind": "lit", "value": "-m"}));
        assert_eq!(json["temp_files"][0]["name"], "overlay.json");
        assert_eq!(json["shadows"][0]["real"], "/home/u/.pi/agent");
        assert_eq!(json["notices"][0]["level"], "warning");
    }

    #[test]
    fn quoting_keeps_plain_values_readable_and_protects_the_rest() {
        assert_eq!(quote("kenari/glm-5-2"), "kenari/glm-5-2");
        assert_eq!(quote("model=\"x\""), "'model=\"x\"'");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("$HOME"), "'$HOME'");
    }
}
