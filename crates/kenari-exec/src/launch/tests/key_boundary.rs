//! R90: on a per-run launch the Kenari key never enters the harness process. The executor
//! refuses a plan that would hand it over (item 5), hands every variable that names it the
//! one stand-in of the launch (item 6), refuses the stand-in on a command line (R67), and
//! the router, which alone holds the key, forwards what carries the stand-in and nothing
//! else. These tests run with the key boundary enforced (`Sandbox::host`).

#![cfg(unix)]

use kenari_plan::{
    CallerAuth, Edit, Format, Notice, RouterSpec, KEY_PLACEHOLDER, ROUTER_URL_PLACEHOLDER,
    STAND_IN_PLACEHOLDER,
};
use serde_json::json;

use super::router::{
    last_router_url, port_is_closed, post, upstream, wait_for_file, waiting_harness,
};
use super::*;

const KEY: &str = "kn-testkey1234abcdWXYZ";

/// A router in gateway mode: what a third-party harness's plan declares.
fn gateway_router() -> RouterSpec {
    RouterSpec::gateway("http://127.0.0.1:9", false)
}

fn routed(mut plan: LaunchPlan) -> LaunchPlan {
    plan.router = Some(gateway_router());
    plan
}

/// Run `plan` as `opencode` and return the refusal. Nothing may have started, and the run
/// directory must not exist.
fn refused(sb: &Sandbox, plan: LaunchPlan, marker: &Path) -> String {
    let mut host = sb.host();
    host.router = RouterInputs {
        harness: "opencode",
        ..RouterInputs::default()
    };
    let mut diag = Vec::new();
    let err = launch_with(&plan, Some(KEY), &host, &mut diag)
        .expect_err("the launch must be refused")
        .to_string();
    assert!(!marker.exists(), "the harness started");
    assert!(
        !sb.runtime.exists(),
        "the run directory was created: {:?}",
        sb.leftovers()
    );
    assert!(diag.is_empty(), "nothing was printed: {:?}", diag);
    err
}

// ---- item 5: the plans that are refused ----

fn forbidden_plans(touch: &str, sb: &Sandbox) -> Vec<(&'static str, LaunchPlan)> {
    let base = || routed(sh(touch));
    let mut shadow_slot = base();
    shadow_slot.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![ShadowFile {
            rel: "a.json".into(),
            content: ShadowContent::Replace {
                contents: format!("{{\"k\":\"{KEY_PLACEHOLDER}\"}}"),
                key_slots: 1,
            },
        }],
    });
    let mut shadow_text = base();
    shadow_text.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![ShadowFile {
            rel: "a.json".into(),
            content: ShadowContent::Replace {
                contents: format!("a {KEY_PLACEHOLDER}"),
                key_slots: 0,
            },
        }],
    });
    let mut merged = base();
    merged.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![ShadowFile {
            rel: "a.json".into(),
            content: ShadowContent::Merge {
                format: Format::Json,
                edits: vec![Edit::Set {
                    pointer: "/k".into(),
                    value: json!(KEY_PLACEHOLDER),
                }],
            },
        }],
    });
    let mut shell = base();
    shell.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![ShadowFile {
            rel: "rc".into(),
            content: ShadowContent::ShellAppend {
                append: format!("export K={KEY_PLACEHOLDER}"),
            },
        }],
    });
    let mut in_arg = base();
    in_arg.args.push(Arg::Lit(KEY_PLACEHOLDER.into()));
    let mut in_concat = base();
    in_concat.args.push(Arg::Concat(vec![
        Part::Lit("--k=".into()),
        Part::Lit(KEY_PLACEHOLDER.into()),
    ]));
    let in_notice = {
        let mut plan = base();
        plan.notices.push(Notice {
            level: NoticeLevel::Info,
            text: format!("see {KEY_PLACEHOLDER}"),
        });
        plan
    };
    vec![
        ("no router", sh(touch)),
        ("EnvValue::Key", base().env("K", EnvValue::Key)),
        (
            "EnvValue::Key under another name",
            base().env("KENARI_KEY_0123456789ABCDEF", EnvValue::Key),
        ),
        (
            "a placeholder in an env literal",
            base().env_lit("K", KEY_PLACEHOLDER),
        ),
        (
            "a placeholder in a composite env value",
            base().env(
                "K",
                EnvValue::Concat(vec![
                    Part::Lit("Bearer ".into()),
                    Part::Lit(KEY_PLACEHOLDER.into()),
                ]),
            ),
        ),
        ("a placeholder in an argument", in_arg),
        ("a placeholder in a composite argument", in_concat),
        (
            "a temp file with a declared slot",
            base().temp(
                TempId("cfg"),
                "settings.json",
                format!("{{\"apiKey\":\"{KEY_PLACEHOLDER}\"}}"),
                1,
            ),
        ),
        (
            "a temp file with a declared slot and no placeholder",
            base().temp(TempId("cfg"), "settings.json", "{}", 1),
        ),
        (
            "a placeholder in a temp file that declares none",
            base().temp(TempId("cfg"), "settings.json", KEY_PLACEHOLDER, 0),
        ),
        ("a replaced shadow file with a declared slot", shadow_slot),
        (
            "a placeholder in a replaced shadow file that declares none",
            shadow_text,
        ),
        ("a placeholder in a merge edit", merged),
        ("a placeholder in a shell append", shell),
        ("a placeholder in a notice", in_notice),
    ]
}

#[test]
fn every_plan_shape_that_would_hand_over_the_key_is_refused_before_the_run_dir_exists() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    for (what, plan) in forbidden_plans(&touch, &sb) {
        let err = refused(&sb, plan, &marker);
        assert!(err.contains("opencode"), "{what}: {err}");
        assert!(err.contains("bug in kenari"), "{what}: {err}");
        assert!(err.contains("Kenari key"), "{what}: {err}");
        // The refusal never prints the key or the placeholder.
        assert!(
            !err.contains(KEY) && !err.contains(KEY_PLACEHOLDER),
            "{what}: {err}"
        );
    }
}

#[test]
fn the_refusal_names_the_program_when_the_caller_names_no_harness() {
    let _guard = serial();
    let sb = Sandbox::new();
    let (result, _) = sb.run_as_is(sh("exit 0"), Some(KEY));
    let err = result.unwrap_err().to_string();
    assert!(err.contains("sh"), "{err}");
    assert!(err.contains("no router"), "{err}");
}

#[test]
fn a_plan_with_a_router_and_the_stand_in_only_is_not_refused() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("seen");
    let plan = routed(
        sh(&format!("printf '%s' \"$S\" > {}", out.display()))
            .env("S", EnvValue::StandIn)
            .temp(TempId("cfg"), "settings.json", "{}", 0),
    );
    let (result, diag) = sb.run_as_is(plan, Some(KEY));
    assert_eq!(result.unwrap_or_else(|e| panic!("{e}\n{diag}")), 0);
}

// ---- item 6: one stand-in per launch ----

#[test]
fn a_stand_in_reaches_every_variable_part_and_file_that_names_it() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("seen");
    let mut plan = routed(
        sh(&format!(
            "printf '%s\\n' \"$S1\" \"$S2\" \"$AUTH\" \"$(cat \"$CFG\")\" \"$(cat \"$HOME_DIR/owned.json\")\" \"$(cat \"$HOME_DIR/merged.json\")\" > {}",
            out.display()
        ))
        .env("S1", EnvValue::StandIn)
        .env("S2", EnvValue::StandIn)
        .env(
            "AUTH",
            EnvValue::Concat(vec![Part::Lit("Bearer ".into()), Part::StandIn]),
        )
        .env("CFG", EnvValue::TempPath(TempId("cfg")))
        .env("HOME_DIR", EnvValue::ShadowPath(ShadowId("home")))
        .temp(
            TempId("cfg"),
            "settings.json",
            format!("{{\"apiKey\":\"{STAND_IN_PLACEHOLDER}\"}}"),
            0,
        ),
    );
    let user_file = sb.path("real-home");
    fs::create_dir(&user_file).unwrap();
    // The user's own file holds the placeholder text: it is theirs, so it is not filled in.
    fs::write(
        user_file.join("merged.json"),
        format!("{{\"theirs\":\"{STAND_IN_PLACEHOLDER}\"}}"),
    )
    .unwrap();
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: user_file,
        files: vec![
            ShadowFile {
                rel: "owned.json".into(),
                content: ShadowContent::Replace {
                    contents: format!("owned={STAND_IN_PLACEHOLDER}"),
                    key_slots: 0,
                },
            },
            ShadowFile {
                rel: "merged.json".into(),
                content: ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Set {
                        pointer: "/added".into(),
                        value: json!(1),
                    }],
                },
            },
        ],
    });
    let (result, diag) = sb.run_as_is(plan.clone(), Some(KEY));
    assert_eq!(result.unwrap_or_else(|e| panic!("{e}\n{diag}")), 0);
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let stand_in = lines[0];
    assert!(
        kenari_core::endpoint::is_stand_in_shaped(stand_in),
        "{stand_in}"
    );
    assert!(!stand_in.starts_with("kn-"));
    assert_ne!(stand_in, KEY);
    assert_eq!(lines[1], stand_in, "a second variable agrees");
    assert_eq!(lines[2], format!("Bearer {stand_in}"), "a composite part");
    assert_eq!(
        lines[3],
        format!("{{\"apiKey\":\"{stand_in}\"}}"),
        "a temp file"
    );
    assert_eq!(
        lines[4],
        format!("owned={stand_in}"),
        "a replaced shadow file"
    );
    let merged = lines[5..].join("\n");
    assert!(
        merged.contains(STAND_IN_PLACEHOLDER) && !merged.contains(stand_in),
        "the user's merged file is not filled in: {merged}"
    );
    // A new launch gets a new one.
    let (result, _) = sb.run_as_is(plan, Some(KEY));
    result.unwrap();
    let again = fs::read_to_string(&out).unwrap();
    assert_ne!(again.lines().next().unwrap(), stand_in);
}

// ---- the router's address, known only once the router is up ----

#[test]
fn the_router_address_reaches_every_text_the_plan_writes_and_no_text_of_the_user() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("seen");
    let url = ROUTER_URL_PLACEHOLDER;
    let mut plan = routed(
        sh(&format!(
            "printf '%s\\n' \"$LIT\" \"$CAT\" \"$0\" \"$(cat \"$CFG\")\" \"$(cat \"$HOME_DIR/owned.json\")\" \"$(cat \"$HOME_DIR/merged.json\")\" \"$(cat \"$HOME_DIR/rc\")\" \"$S\" > {}",
            out.display()
        ))
        .env_lit("LIT", format!("{url}/v1"))
        .env(
            "CAT",
            EnvValue::Concat(vec![
                Part::Lit(format!("{url}/a")),
                Part::Lit("|".into()),
                Part::RouterUrl { suffix: "/b" },
            ]),
        )
        .env("S", EnvValue::StandIn)
        .env("CFG", EnvValue::TempPath(TempId("cfg")))
        .env("HOME_DIR", EnvValue::ShadowPath(ShadowId("home")))
        .temp(
            TempId("cfg"),
            "settings.json",
            format!("{{\"baseUrl\":\"{url}/v1\"}}"),
            0,
        ),
    );
    // `$0` is the first argument after the script: a literal argument holds the address too.
    plan.args.push(Arg::Lit(format!("{url}/arg")));
    let real = sb.path("real-home");
    fs::create_dir(&real).unwrap();
    fs::write(
        real.join("merged.json"),
        format!("{{\"theirs\":\"{url}\"}}"),
    )
    .unwrap();
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real,
        files: vec![
            ShadowFile {
                rel: "owned.json".into(),
                content: ShadowContent::Replace {
                    contents: format!("base={url}/v1;"),
                    key_slots: 0,
                },
            },
            ShadowFile {
                rel: "merged.json".into(),
                content: ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![
                        Edit::Set {
                            pointer: "/provider/baseUrl".into(),
                            value: json!(format!("{url}/v1")),
                        },
                        Edit::Merge {
                            pointer: "/nested".into(),
                            value: json!({ "list": [format!("{url}/x")], "n": 1 }),
                        },
                    ],
                },
            },
            ShadowFile {
                rel: "rc".into(),
                content: ShadowContent::ShellAppend {
                    append: format!("export BASE={url}/rc"),
                },
            },
        ],
    });
    let (result, diag) = sb.run_as_is(plan, Some(KEY));
    assert_eq!(result.unwrap_or_else(|e| panic!("{e}\n{diag}")), 0);
    let base = last_router_url();
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], format!("{base}/v1"), "an env literal");
    assert_eq!(lines[1], format!("{base}/a|{base}/b"), "a composite value");
    assert_eq!(lines[2], format!("{base}/arg"), "an argument literal");
    assert_eq!(
        lines[3],
        format!("{{\"baseUrl\":\"{base}/v1\"}}"),
        "a temp file"
    );
    assert_eq!(
        lines[4],
        format!("base={base}/v1;"),
        "a replaced shadow file"
    );
    let rest = lines[5..].join("\n");
    assert!(
        rest.contains(&format!("\"baseUrl\": \"{base}/v1\"")),
        "a set edit: {rest}"
    );
    assert!(
        rest.contains(&format!("{base}/x")),
        "a merge edit, inside an array: {rest}"
    );
    assert!(
        rest.contains(&format!("export BASE={base}/rc")),
        "a shell append: {rest}"
    );
    // The user's own text keeps whatever it said.
    assert!(rest.contains(&format!("\"theirs\": \"{url}\"")), "{rest}");
    assert!(!rest.contains(&format!("\"theirs\": \"{base}")), "{rest}");
    assert!(!text.contains(KEY));
}

#[test]
fn the_router_is_up_before_any_file_is_written_so_a_failing_router_leaves_no_run_dir() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let mut plan = routed(sh(&format!("touch {}", marker.display())).env("S", EnvValue::StandIn));
    plan.router.as_mut().unwrap().kenari_base = "not a url".into();
    let (result, _) = sb.run_as_is(plan, Some(KEY));
    assert!(result.is_err());
    assert!(!marker.exists());
    assert!(!sb.runtime.exists(), "{:?}", sb.leftovers());
}

// ---- R67 for the stand-in ----

#[test]
fn the_stand_in_on_a_command_line_is_refused_like_the_key() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    let mut as_part = routed(sh(&touch)).env("S", EnvValue::StandIn);
    as_part.args.push(Arg::Concat(vec![
        Part::Lit("--api-key=".into()),
        Part::StandIn,
    ]));
    let as_placeholder = routed(sh(&touch))
        .env("S", EnvValue::StandIn)
        .arg(format!("--api-key={STAND_IN_PLACEHOLDER}"));
    for (what, plan) in [("a part", as_part), ("the placeholder", as_placeholder)] {
        let err = refused(&sb, plan, &marker);
        assert!(err.contains("command line"), "{what}: {err}");
        assert!(err.contains("stand-in"), "{what}: {err}");
        assert!(err.contains("opencode"), "{what}: {err}");
    }
}

#[test]
fn a_router_that_demands_the_stand_in_needs_a_plan_that_hands_it_over() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let plan = routed(sh(&format!("touch {}", marker.display())));
    let err = refused(&sb, plan, &marker);
    assert!(err.contains("stand-in"), "{err}");
    assert!(err.contains("opencode"), "{err}");
}

#[test]
fn a_router_that_forwards_with_the_key_cannot_start_without_one() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let plan = routed(sh(&format!("touch {}", marker.display())).env("S", EnvValue::StandIn));
    let (result, _) = sb.run_as_is(plan, None);
    assert!(matches!(result.unwrap_err(), Error::LoginRequired));
    assert!(!marker.exists());
    assert!(!sb.runtime.exists());
}

// ---- the key is in no child environment value, no argument and no file ----

#[test]
fn the_real_key_appears_in_no_child_environment_value_argument_or_file_under_the_run_dir() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    // The key is in kenari's own environment, in the usual place and in a copy.
    sb.env.insert("KENARI_API_KEY".into(), KEY.into());
    sb.env.insert("MY_COPY".into(), KEY.into());
    let (out, files, procs) = (
        sb.path("env.out"),
        sb.path("files.out"),
        sb.path("proc.out"),
    );
    // The pattern is in a file: the key would be on the shell's own command line otherwise.
    let pattern = sb.path("pattern");
    fs::write(&pattern, KEY).unwrap();
    let script = format!(
        "env > {out}; printf '%s\\n' \"$@\" >> {out}; grep -rlFf '{pattern}' '{runtime}' > {files} 2>/dev/null; \
         if [ -r /proc/$$/environ ]; then cat /proc/$$/environ /proc/$$/cmdline; else ps -ww -E -o command= -p $$; fi > {procs} 2>/dev/null; true",
        out = out.display(),
        files = files.display(),
        runtime = sb.runtime.display(),
        procs = procs.display(),
        pattern = pattern.display(),
    );
    let mut plan = routed(
        sh(&script)
            .arg("argv-zero")
            .arg("an-ordinary-argument")
            .env("S", EnvValue::StandIn)
            .env("CFG", EnvValue::TempPath(TempId("cfg")))
            .env("H", EnvValue::ShadowPath(ShadowId("home")))
            .temp(
                TempId("cfg"),
                "settings.json",
                format!("{{\"apiKey\":\"{STAND_IN_PLACEHOLDER}\"}}"),
                0,
            ),
    );
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: sb.path("nohome"),
        files: vec![
            ShadowFile {
                rel: "models.json".into(),
                content: ShadowContent::Replace {
                    contents: format!("{{\"token\":\"{STAND_IN_PLACEHOLDER}\"}}"),
                    key_slots: 0,
                },
            },
            ShadowFile {
                rel: "settings.json".into(),
                content: ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Set {
                        pointer: "/baseUrl".into(),
                        value: json!("http://127.0.0.1:1"),
                    }],
                },
            },
        ],
    });
    let (result, diag) = sb.run_as_is(plan, Some(KEY));
    assert_eq!(result.unwrap_or_else(|e| panic!("{e}\n{diag}")), 0);
    let env = fs::read_to_string(&out).unwrap();
    assert!(
        !env.contains(KEY),
        "the key is in the child's environment or argv:\n{env}"
    );
    assert!(!env.contains("KENARI_API_KEY"), "{env}");
    assert!(env.contains("an-ordinary-argument"), "{env}");
    assert!(
        env.contains("kenari-router-"),
        "the stand-in is there:\n{env}"
    );
    assert_eq!(
        fs::read_to_string(&files).unwrap(),
        "",
        "a file under the run directory holds the key"
    );
    let raw = fs::read(&procs).unwrap();
    assert!(
        !raw.is_empty(),
        "the child's environment and command line were read (/proc, or ps on macOS)"
    );
    assert!(
        !raw.windows(KEY.len()).any(|w| w == KEY.as_bytes()),
        "the key is in the child's environment or command line"
    );
}

// ---- through the router: the key is attached there and nowhere else ----

#[test]
fn through_the_router_a_request_leaves_with_the_key_and_a_wrong_stand_in_never_reaches_the_gateway()
{
    let _guard = serial();
    let sb = Sandbox::new();
    let gateway = upstream();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan = waiting_harness(&out, &ready, &go, &["U", "S"])
        .env(
            "U",
            EnvValue::router_url(
                kenari_core::endpoint::Protocol::OpenAiChat,
                kenari_core::endpoint::UrlStyle::V1,
            ),
        )
        .env("S", EnvValue::StandIn);
    plan.router = Some(RouterSpec::gateway(gateway.url.clone(), false));
    let attribution = vec![(
        "X-Kenari-Client".to_string(),
        "kenari/0.1.0 opencode/1.18.35".to_string(),
    )];
    let inputs = RouterInputs {
        attribution: &attribution,
        harness: "opencode",
        ..RouterInputs::default()
    };
    std::thread::scope(|scope| {
        let launched = scope.spawn(|| sb.run_routed(plan, Some(KEY), inputs));
        wait_for_file(&ready);
        let text = fs::read_to_string(&out).unwrap();
        let mut lines = text.lines();
        let url = lines.next().unwrap();
        let stand_in = lines.next().unwrap();
        assert!(!text.contains(KEY), "the harness held the key: {text}");
        let base = url.strip_suffix("/v1").expect("the style's suffix");
        assert!(base.starts_with("http://127.0.0.1:"), "{base}");

        // A caller that does not hold this launch's stand-in gets a 401 and nothing is forwarded.
        for header in [
            "authorization: Bearer kenari-router-ffffffffffffffffffffffffffffffffffffffffffffffff\r\n".to_string(),
            format!("authorization: Bearer {KEY}\r\n"),
            String::new(),
        ] {
            let (status, body) = post(base, "/v1/chat/completions", &header, r#"{"model":"glm-5-2"}"#);
            assert_eq!(status, 401, "{header}: {body}");
        }
        assert!(
            gateway.seen.lock().unwrap().is_empty(),
            "a refused request was forwarded"
        );

        // The one that does is forwarded with the key, and the stand-in stays here.
        let (status, _) = post(
            base,
            "/v1/chat/completions?stream=false",
            &format!("authorization: Bearer {stand_in}\r\n"),
            r#"{"model":"glm-5-2","messages":[]}"#,
        );
        assert_eq!(status, 200);
        std::fs::write(&go, "").unwrap();
        let (result, diag) = launched.join().unwrap();
        assert_eq!(result.unwrap(), 0, "{diag}");
    });
    let seen = gateway.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let head = seen[0].0.to_ascii_lowercase();
    assert!(
        head.starts_with("post /v1/chat/completions?stream=false "),
        "{head}"
    );
    assert!(
        head.contains(&format!(
            "authorization: bearer {}",
            KEY.to_ascii_lowercase()
        )),
        "{head}"
    );
    assert!(
        !head.contains("kenari-router-"),
        "the stand-in was forwarded: {head}"
    );
    assert!(
        head.contains("x-kenari-client: kenari/0.1.0 opencode/1.18.35"),
        "{head}"
    );
    assert_eq!(head.matches("x-kenari-client").count(), 1, "{head}");
    // Gone with the session.
    let url = last_router_url();
    assert!(port_is_closed(&url), "the router still listens on {url}");
}

// ---- R81 under the boundary ----

// The old name is removed from the child whatever the plan assigns to it.
#[test]
fn the_legacy_key_name_is_removed_even_when_the_plan_assigns_it_a_literal() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("env.out");
    let plan = sh(&format!(
        "echo \"legacy=[$KENARI_API_KEY] launch=[$KENARI_KEY_0123456789ABCDEF]\" > {}",
        out.display()
    ))
    .env_lit("KENARI_API_KEY", "kn-literal-copy123456")
    .env("KENARI_KEY_0123456789ABCDEF", EnvValue::StandIn);
    assert_eq!(sb.run_ok(plan, Some("kn-ambient123456789")), 0);
    let text = fs::read_to_string(&out).unwrap();
    assert!(
        text.starts_with("legacy=[] launch=[kenari-router-"),
        "{text}"
    );
}

#[test]
fn temp_files_are_private_filled_with_the_stand_in_and_gone_after_exit() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("report");
    let plan = sh(&format!(
        "d=\"$(dirname \"$CFG\")\"; printf '%s\\n%s\\n%s\\n' \"$(cat \"$CFG\")\" \"$(ls -ld \"$CFG\" | cut -c1-10)\" \"$(ls -ld \"$d\" | cut -c1-10)\" > {}",
        out.display()
    ))
    .env("CFG", EnvValue::TempPath(TempId("cfg")))
    .temp(
        TempId("cfg"),
        "settings.json",
        format!("{{\"apiKey\":\"{STAND_IN_PLACEHOLDER}\"}}"),
        0,
    );
    assert_eq!(sb.run_ok(plan, Some(KEY)), 0);
    let text = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].starts_with("{\"apiKey\":\"kenari-router-"),
        "{text}"
    );
    assert!(!text.contains(KEY));
    assert_eq!(&lines[1..], ["-rw-------", "drwx------"]);
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
    let _ = fs::metadata(&sb.runtime).unwrap().permissions().mode();
}

#[test]
fn the_gateway_router_is_what_a_module_declares() {
    // What `LaunchCx::router_spec` builds: no native upstream, the pass-through hooks,
    // stand-in callers.
    let spec = RouterSpec::gateway("https://kenari.id", true);
    assert_eq!(spec.native_base, None);
    assert_eq!(spec.kenari_base, "https://kenari.id");
    assert_eq!(spec.hooks, "passthrough");
    assert_eq!(spec.caller_auth, CallerAuth::StandIn);
    assert!(spec.trace);
}

// R100 (Astra F7): the refusal for a key on a command line used to say the harness gets the
// key through its environment or a private file, which R90 made false.
#[test]
fn r100_the_command_line_refusal_does_not_promise_the_tool_the_key() {
    let _guard = serial();
    let sb = Sandbox::new();
    let plan = routed(sh("true"))
        .env("S", EnvValue::StandIn)
        .arg(format!("--token={KEY}"));
    let marker = sb.path("never");
    let err = refused(&sb, plan, &marker);
    assert!(err.contains("command line"), "{err}");
    assert!(
        !err.contains("gets the key"),
        "it still says the tool gets the key: {err}"
    );
    assert!(err.contains("stand-in"), "{err}");
    assert!(err.contains("remove it"), "{err}");
}
