//! The R90 review round, executor side: kenari's own directories (R91), the key as a substring
//! of anything a child gets (R92), the stand-in and the capability token as the callers'
//! authenticators (R93), loopback never proxied (R94), and a placeholder in the person's own
//! arguments (R99).

#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use kenari_core::ModelSpec;
use kenari_plan::{CallerAuth, Edit, Format, RouterSpec};
use serde_json::json;

use super::router::{last_router_url, port_is_closed, upstream, waiting_harness};
use super::*;

const KEY: &str = "kn-testkey1234abcdWXYZ";

fn gateway_router() -> RouterSpec {
    RouterSpec::gateway("http://127.0.0.1:9", false)
}

/// `plan` with the gateway-shaped router and the one variable that hands over the stand-in
/// it demands (R90), so a test is about what it says and not about that.
fn routed(mut plan: LaunchPlan) -> LaunchPlan {
    plan.router = Some(gateway_router());
    plan.env("KENARI_TEST_STAND_IN", EnvValue::StandIn)
}

/// A routed plan whose harness writes the value of each variable of `vars`, one per line, to
/// `out`. A variable that is not set is an empty line.
fn dump(out: &Path, vars: &[&str]) -> LaunchPlan {
    let lines: String = vars
        .iter()
        .map(|v| format!("printf '%s\\n' \"${{{v}-<unset>}}\""))
        .collect::<Vec<_>>()
        .join("; ");
    routed(sh(&format!("{{ {lines}; }} > {}", out.display())))
}

fn inputs(harness: &str) -> RouterInputs<'_> {
    RouterInputs {
        harness,
        ..RouterInputs::default()
    }
}

/// Run as `harness` and return the refusal; nothing may have started or been created.
fn refuse(sb: &Sandbox, plan: LaunchPlan, key: Option<&str>, router: RouterInputs<'_>) -> String {
    let mut host = sb.host();
    host.router = router;
    let mut diag = Vec::new();
    let err = launch_with(&plan, key, &host, &mut diag)
        .expect_err("the launch must be refused")
        .to_string();
    assert!(
        !sb.runtime.exists(),
        "the run directory was created: {:?}",
        sb.leftovers()
    );
    err
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_string)
        .collect()
}

// =================================================================================
// R91: kenari's own directories
// =================================================================================

/// A home with kenari's directories laid out as `Paths` would, and the sandbox told to
/// protect them.
struct Home {
    config: PathBuf,
    state: PathBuf,
}

fn protect(sb: &mut Sandbox) -> Home {
    let home = Home {
        config: sb.path("home/.config/kenari"),
        state: sb.path("home/.local/state/kenari"),
    };
    for d in [&home.config, &home.state, &sb.path("home/.config/goose")] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(
        home.config.join("credentials"),
        format!("{{\"key\":\"{KEY}\"}}"),
    )
    .unwrap();
    sb.protected = Protected::new(&[&home.config, &home.state], Os::Linux);
    home
}

fn names_a_directory(sb: &Sandbox, home: &Home) -> Vec<(&'static str, LaunchPlan)> {
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    let base = || routed(sh(&touch));
    let config = home.config.display().to_string();
    let parent = home.config.parent().unwrap().display().to_string();
    let mut shadow_of_it = base();
    shadow_of_it.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: home.config.clone(),
        files: vec![],
    });
    let mut arg = base();
    arg.args
        .push(Arg::Lit(format!("--config-dir={config}/sub")));
    let mut part = base();
    part.args.push(Arg::Concat(vec![
        Part::Lit("--dir=".into()),
        Part::Lit(config.clone()),
    ]));
    vec![
        (
            "an env literal that is the directory",
            base().env_lit("D", &config),
        ),
        (
            "an env literal inside it",
            base().env_lit("D", format!("{config}/credentials")),
        ),
        (
            "an env literal that holds the directory in a longer text",
            base().env_lit("D", format!("cd '{config}' && ls")),
        ),
        (
            "an env literal that is a parent of it (XDG_CONFIG_HOME)",
            base().env_lit("XDG_CONFIG_HOME", &parent),
        ),
        (
            "a part of a composite value",
            base().env(
                "D",
                EnvValue::Concat(vec![Part::Lit("x=".into()), Part::Lit(config.clone())]),
            ),
        ),
        ("an argument", arg),
        ("a part of a composite argument", part),
        ("a shadow home that is the directory", shadow_of_it),
        ("a shell append", {
            let mut p = base();
            p.shadows.push(ShadowSpec {
                id: ShadowId("home"),
                real: sb.path("elsewhere"),
                files: vec![ShadowFile {
                    rel: "rc".into(),
                    content: ShadowContent::ShellAppend {
                        append: format!("cat {config}/credentials"),
                    },
                }],
            });
            p
        }),
    ]
}

#[test]
fn r91_a_plan_that_names_kenaris_directory_is_refused_before_anything_exists() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let home = protect(&mut sb);
    let marker = sb.path("started");
    for (what, plan) in names_a_directory(&sb, &home) {
        let err = refuse(&sb, plan, Some(KEY), inputs("goose"));
        assert!(err.contains("goose"), "{what}: {err}");
        assert!(err.contains("bug in kenari"), "{what}: {err}");
        assert!(!err.contains(KEY), "{what}: {err}");
        assert!(!marker.exists(), "{what}: the harness started");
    }
}

#[test]
fn r91_names_that_only_look_alike_are_not_refused() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let home = protect(&mut sb);
    let out = sb.path("out");
    let config = home.config.display().to_string();
    let plan = dump(&out, &["D"])
        .env_lit("D", format!("{config}-backup"))
        .arg(format!("{config}2"));
    let code = sb.run_ok(plan, Some(KEY));
    assert_eq!(code, 0);
    assert_eq!(lines(&out)[0], format!("{config}-backup"));
}

#[test]
fn r91_a_goose_like_launch_hands_the_harness_a_config_mirror_without_kenari() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let home = protect(&mut sb);
    let xdg = home.config.parent().unwrap().to_path_buf();
    fs::create_dir_all(xdg.join("other")).unwrap();
    fs::write(xdg.join("other/a"), "a").unwrap();
    fs::write(xdg.join("goose/config.yaml"), "x: 1").unwrap();
    let out = sb.path("listing");
    let mut plan = routed(sh(&format!(
        "ls -A \"$XDG_CONFIG_HOME\" > {out}; ls -A \"$XDG_CONFIG_HOME/goose\" >> {out}",
        out = out.display()
    )))
    .env("XDG_CONFIG_HOME", EnvValue::ShadowPath(ShadowId("home")))
    .env("S", EnvValue::StandIn);
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real: xdg,
        files: vec![ShadowFile {
            rel: "goose/custom_providers/kenari.json".into(),
            content: ShadowContent::Replace {
                contents: "{}".into(),
                key_slots: 0,
            },
        }],
    });
    let (result, diag) = sb.run(plan, Some(KEY));
    assert_eq!(result.unwrap(), 0, "{diag}");
    let listing = lines(&out);
    assert!(listing.contains(&"other".to_string()), "{listing:?}");
    assert!(listing.contains(&"goose".to_string()), "{listing:?}");
    assert!(
        !listing.contains(&"kenari".to_string()),
        "kenari's directory is in the mirror: {listing:?}"
    );
    assert!(listing.contains(&"config.yaml".to_string()), "{listing:?}");
    // Nothing of the session is left behind.
    assert!(sb.leftovers().is_empty());
    // And the real credentials are as they were.
    assert!(fs::read_to_string(home.config.join("credentials"))
        .unwrap()
        .contains(KEY));
}

// =================================================================================
// R92: the key as a substring
// =================================================================================

fn env_with(sb: &mut Sandbox, pairs: &[(&str, &str)]) {
    for (name, value) in pairs {
        sb.env.insert((*name).into(), (*value).into());
    }
}

#[test]
fn r92_an_inherited_variable_that_contains_the_key_is_dropped_with_a_notice() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let embedded = [
        ("PREFIXED", format!("Authorization: Bearer {KEY}")),
        ("SUFFIXED", format!("https://u:p@host/?token={KEY}")),
        ("MIDDLE", format!("a{KEY}b")),
        ("QUOTED", format!("\"{KEY}\"")),
        ("MULTILINE", format!("one\ntwo {KEY}\nthree")),
        ("WHOLE", KEY.to_string()),
    ];
    for (name, value) in &embedded {
        sb.env.insert((*name).into(), value.into());
    }
    env_with(&mut sb, &[("INNOCENT", "kn-short"), ("KEEP", "kept")]);
    let out = sb.path("out");
    let mut names: Vec<&str> = embedded.iter().map(|(n, _)| *n).collect();
    names.extend(["INNOCENT", "KEEP"]);
    let (result, diag) = sb.run(dump(&out, &names), Some(KEY));
    assert_eq!(result.unwrap(), 0, "{diag}");
    let seen = lines(&out);
    for (i, (name, _)) in embedded.iter().enumerate() {
        assert_eq!(seen[i], "<unset>", "{name} reached the child");
    }
    assert_eq!(
        seen[embedded.len()],
        "kn-short",
        "a short kn- value is not the key"
    );
    assert_eq!(seen[embedded.len() + 1], "kept");
    for (name, _) in &embedded {
        assert!(
            diag.lines()
                .any(|l| l.starts_with("note:") && l.contains(name)),
            "no notice for {name}: {diag}"
        );
    }
    // Names only, never a value.
    assert!(!diag.contains(KEY), "{diag}");
    assert!(!diag.contains("Bearer"), "{diag}");
}

#[test]
fn r92_a_variable_the_key_never_travels_in_is_dropped_silently_and_without_a_key_nothing_is() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    env_with(
        &mut sb,
        &[("KENARI_API_KEY", KEY), ("OTHER", &format!("x{KEY}"))],
    );
    let out = sb.path("out");
    let (result, diag) = sb.run(dump(&out, &["KENARI_API_KEY", "OTHER"]), Some(KEY));
    assert_eq!(result.unwrap(), 0);
    assert_eq!(lines(&out), ["<unset>", "<unset>"]);
    // The legacy name is always dropped and is not news; the other one is.
    assert!(!diag.contains("KENARI_API_KEY"), "{diag}");
    assert!(diag.contains("OTHER"), "{diag}");
    // Not logged in: there is no key to look for.
    let out2 = sb.path("out2");
    let mut sb2 = Sandbox::new();
    env_with(&mut sb2, &[("OTHER", &format!("x{KEY}"))]);
    let mut plan = dump(&out2, &["OTHER"]);
    // A router that also has a native upstream needs no login (R93).
    plan.router = Some(mixed(
        CallerAuth::KenariStandIn,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    ));
    let (result, diag) = sb2.run(plan, None);
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert_eq!(lines(&out2), [format!("x{KEY}")]);
}

#[test]
fn r92_a_value_that_is_not_unicode_is_searched_too() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    let mut bytes = vec![0xff, 0xfe, b'='];
    bytes.extend_from_slice(KEY.as_bytes());
    bytes.push(0xff);
    sb.env.insert("BINARY".into(), OsString::from_vec(bytes));
    sb.env.insert(
        "BINARY_OK".into(),
        OsString::from_vec(vec![0xff, 0xfe, b'o', b'k']),
    );
    let out = sb.path("out");
    let (result, diag) = sb.run(
        routed(sh(&format!(
            "{{ [ -z \"${{BINARY+x}}\" ] && echo gone || echo present; [ -z \"${{BINARY_OK+x}}\" ] && echo gone || echo present; }} > {}",
            out.display()
        )))
        .env("S", EnvValue::StandIn),
        Some(KEY),
    );
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert_eq!(lines(&out), ["gone", "present"]);
    assert!(diag.contains("BINARY"), "{diag}");
}

#[test]
fn r92_a_plan_value_that_contains_the_key_refuses_the_launch() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    let base = || routed(sh(&touch));
    let plans: Vec<(&str, LaunchPlan, &str)> = vec![
        (
            "a literal",
            base().env_lit("HDRS", format!("Authorization: Bearer {KEY}")),
            "HDRS",
        ),
        (
            "a composite value",
            base().env(
                "HDRS",
                EnvValue::Concat(vec![
                    Part::Lit("x-api-key: ".into()),
                    Part::Lit(KEY.into()),
                    Part::Lit("\n".into()),
                ]),
            ),
            "HDRS",
        ),
        (
            "a key cut in two literals",
            base().env(
                "HDRS",
                EnvValue::Concat(vec![Part::Lit(KEY[..8].into()), Part::Lit(KEY[8..].into())]),
            ),
            "HDRS",
        ),
    ];
    for (what, plan, name) in plans {
        let err = refuse(&sb, plan, Some(KEY), inputs("claude"));
        assert!(err.contains("claude"), "{what}: {err}");
        assert!(err.contains(name), "{what}: {err}");
        assert!(err.contains("bug in kenari"), "{what}: {err}");
        assert!(!err.contains(KEY), "{what}: {err}");
        assert!(!marker.exists(), "{what}: the harness started");
    }
}

#[test]
fn r92_a_file_the_plan_writes_that_contains_the_key_refuses_the_launch() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    let base = || routed(sh(&touch));
    let in_shadow = |content: ShadowContent, rel: &str| {
        let mut p = base();
        p.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: sb.path("nohome"),
            files: vec![ShadowFile {
                rel: rel.into(),
                content,
            }],
        });
        p
    };
    let plans: Vec<(&str, LaunchPlan)> = vec![
        (
            "a temp file",
            base().temp(
                TempId("cfg"),
                "settings.json",
                format!("{{\"k\":\"{KEY}\"}}"),
                0,
            ),
        ),
        (
            "a replaced shadow file",
            in_shadow(
                ShadowContent::Replace {
                    contents: format!("k = {KEY}"),
                    key_slots: 0,
                },
                "a.toml",
            ),
        ),
        (
            "a merge edit",
            in_shadow(
                ShadowContent::Merge {
                    format: Format::Json,
                    edits: vec![Edit::Set {
                        pointer: "/k".into(),
                        value: json!(format!("Bearer {KEY}")),
                    }],
                },
                "a.json",
            ),
        ),
        (
            "a shell append",
            in_shadow(
                ShadowContent::ShellAppend {
                    append: format!("export K={KEY}"),
                },
                "rc",
            ),
        ),
    ];
    for (what, plan) in plans {
        let err = refuse(&sb, plan, Some(KEY), inputs("pi"));
        assert!(err.contains("pi"), "{what}: {err}");
        assert!(err.contains("bug in kenari"), "{what}: {err}");
        assert!(!err.contains(KEY), "{what}: {err}");
        assert!(!marker.exists(), "{what}: the harness started");
    }
}

// R102. The scan reads what a plan writes, all of it: an object key is text the harness
// reads like a value (Hermes writes each catalog model id as a key of `models`), and so are
// the pointer an edit addresses and the field an upsert matches on.
#[test]
fn r102_a_key_in_an_object_key_a_pointer_or_an_upsert_field_refuses_the_launch() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    let touch = format!("touch {}", marker.display());
    let base = || routed(sh(&touch));
    let in_shadow = |content: ShadowContent| {
        let mut p = base();
        p.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: sb.path("nohome"),
            files: vec![ShadowFile {
                rel: "a.json".into(),
                content,
            }],
        });
        p
    };
    let merge = |edits: Vec<Edit>| ShadowContent::Merge {
        format: Format::Json,
        edits,
    };
    let plans: Vec<(&str, LaunchPlan)> = vec![
        (
            "an object key of a set value",
            in_shadow(merge(vec![Edit::Set {
                pointer: "/providers/p".into(),
                value: json!({ "models": { KEY: { "context_length": 1 } } }),
            }])),
        ),
        (
            "an object key, nested in an array",
            in_shadow(merge(vec![Edit::Merge {
                pointer: "/p".into(),
                value: json!({ "list": [ { "deep": [ { format!("x-{KEY}-y"): 1 } ] } ] }),
            }])),
        ),
        (
            "an object key of an upserted element",
            in_shadow(merge(vec![Edit::Upsert {
                pointer: "/models".into(),
                key: "id",
                value: json!({ "id": "m", KEY: true }),
            }])),
        ),
        (
            "a pointer segment",
            in_shadow(merge(vec![Edit::Set {
                pointer: format!("/providers/kenari/models/{KEY}"),
                value: json!(1),
            }])),
        ),
        (
            "a removal pointer",
            in_shadow(ShadowContent::MergeBack {
                format: Format::Json,
                edits: vec![Edit::Remove {
                    pointer: format!("/{KEY}"),
                }],
            }),
        ),
        (
            "the field an upsert matches on",
            in_shadow(merge(vec![Edit::Upsert {
                pointer: "/models".into(),
                key: KEY,
                value: json!({ "id": "m" }),
            }])),
        ),
    ];
    for (what, plan) in plans {
        let err = refuse(&sb, plan, Some(KEY), inputs("hermes"));
        assert!(err.contains("hermes"), "{what}: {err}");
        assert!(err.contains("bug in kenari"), "{what}: {err}");
        assert!(!err.contains(KEY), "{what}: {err}");
        assert!(!marker.exists(), "{what}: the harness started");
    }
}

#[test]
fn r92_a_file_of_the_persons_own_is_theirs_and_is_not_refused() {
    // The user's own config can hold their key (a manual setup from the guides). kenari
    // does not write that key: the shadow merges the person's text, which was theirs.
    let _guard = serial();
    let sb = Sandbox::new();
    let real = sb.path("home");
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("a.json"), format!("{{\"theirs\":\"{KEY}\"}}")).unwrap();
    let out = sb.path("out");
    let mut plan = routed(sh(&format!("cat \"$H/a.json\" > {}", out.display())))
        .env("H", EnvValue::ShadowPath(ShadowId("home")))
        .env("S", EnvValue::StandIn);
    plan.shadows.push(ShadowSpec {
        id: ShadowId("home"),
        real,
        files: vec![ShadowFile {
            rel: "a.json".into(),
            content: ShadowContent::Merge {
                format: Format::Json,
                edits: vec![Edit::Set {
                    pointer: "/ours".into(),
                    value: json!(true),
                }],
            },
        }],
    });
    let (result, diag) = sb.run(plan, Some(KEY));
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert!(fs::read_to_string(&out).unwrap().contains("ours"));
}

#[test]
fn r92_a_key_inside_a_longer_argument_is_refused() {
    let _guard = serial();
    let sb = Sandbox::new();
    let plan = routed(sh("true")).arg(format!("--header=Authorization: Bearer {KEY}"));
    let err = refuse(&sb, plan, Some(KEY), inputs("aider"));
    assert!(err.contains("command line"), "{err}");
    assert!(!err.contains(KEY), "{err}");
}

// =================================================================================
// R93 (executor): what a plan hands over for the caller authentication it declared
// =================================================================================

fn mixed(auth: CallerAuth, native: &str, kenari: &str) -> RouterSpec {
    RouterSpec {
        native_base: Some(native.to_string()),
        kenari_base: kenari.to_string(),
        hooks: "passthrough",
        hooks_config: serde_json::Value::Null,
        caller_auth: auth,
        trace: false,
    }
}

#[test]
fn r93_a_router_that_wants_the_stand_in_or_the_token_must_hand_it_over() {
    let _guard = serial();
    let sb = Sandbox::new();
    for (auth, what) in [
        (CallerAuth::KenariStandIn, "stand-in"),
        (CallerAuth::KenariCapability, "capability token"),
        (CallerAuth::Capability, "capability token"),
    ] {
        let mut plan = sh("true");
        plan.router = Some(mixed(auth, "http://127.0.0.1:9", "http://127.0.0.1:9"));
        let err = refuse(&sb, plan, Some(KEY), inputs("codex"));
        assert!(err.contains("codex"), "{auth:?}: {err}");
        assert!(err.contains(what), "{auth:?}: {err}");
        assert!(err.contains("bug in kenari"), "{auth:?}: {err}");
    }
}

#[test]
fn r93_the_token_is_never_on_a_command_line() {
    let _guard = serial();
    let sb = Sandbox::new();
    let mut plan = sh("true").env("T", EnvValue::RouterToken);
    plan.args.push(Arg::Concat(vec![
        Part::Lit("--header=x-kenari-capability: ".into()),
        Part::RouterToken,
    ]));
    plan.router = Some(mixed(
        CallerAuth::KenariCapability,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    ));
    let err = refuse(&sb, plan, Some(KEY), inputs("codex"));
    assert!(err.contains("command line"), "{err}");
    assert!(err.contains("bug in kenari"), "{err}");
}

#[test]
fn r93_a_native_only_launch_needs_no_key_with_either_mixed_mode() {
    // Codex or Grok with every slot native has no login to Kenari; the router still runs
    // for the native requests, and nothing of Kenari's is needed.
    let _guard = serial();
    for auth in [CallerAuth::KenariCapability, CallerAuth::KenariStandIn] {
        let sb = Sandbox::new();
        let out = sb.path("out");
        let mut plan = routed(sh(&format!("printf '%s' \"$X\" > {}", out.display())));
        plan = if auth == CallerAuth::KenariStandIn {
            plan.env("X", EnvValue::StandIn)
        } else {
            plan.env("X", EnvValue::RouterToken)
        };
        plan.router = Some(mixed(auth, "http://127.0.0.1:9", "http://127.0.0.1:9"));
        let (result, diag) = sb.run(plan, None);
        assert_eq!(result.unwrap(), 0, "{auth:?}: {diag}");
        assert!(!fs::read_to_string(&out).unwrap().is_empty(), "{auth:?}");
    }
    // The gateway-shaped router, which sends everything to Kenari, still wants a login.
    let sb = Sandbox::new();
    let plan = routed(sh("true")).env("X", EnvValue::StandIn);
    let (result, _) = sb.run(plan, None);
    assert!(matches!(result, Err(Error::LoginRequired)));
}

#[test]
fn r93_a_codex_like_launch_authenticates_its_kenari_requests_with_the_token_from_a_variable() {
    let _guard = serial();
    let sb = Sandbox::new();
    let gateway = upstream();
    let native = upstream();
    let (out, ready, go) = (sb.path("vars"), sb.path("ready"), sb.path("go"));
    let mut plan = waiting_harness(&out, &ready, &go, &["U", "KENARI_TEST_TOKEN"])
        .env("U", EnvValue::RouterUrl { suffix: "" })
        .env("KENARI_TEST_TOKEN", EnvValue::RouterToken);
    plan.router = Some(mixed(
        CallerAuth::KenariCapability,
        &native.url,
        &gateway.url,
    ));
    let catalog: Vec<ModelSpec> = vec![serde_json::from_value(json!({ "id": "glm-5-2" })).unwrap()];
    std::thread::scope(|scope| {
        let launched = scope.spawn(|| {
            sb.run_routed(
                plan,
                Some(KEY),
                RouterInputs {
                    catalog: &catalog,
                    ..RouterInputs::default()
                },
            )
        });
        wait_for(&ready);
        let text = fs::read_to_string(&out).unwrap();
        let mut it = text.lines();
        let (url, token) = (it.next().unwrap(), it.next().unwrap());
        let body = r#"{"model":"kenari/glm-5-2"}"#;
        let (status, _) = post_at(url, "", body);
        assert_eq!(status, 403, "a Kenari request without the token");
        let (status, _) = post_at(url, &format!("x-kenari-capability: {token}\r\n"), body);
        assert_eq!(status, 200, "with it");
        // A native request needs nothing and is not given the key.
        let (status, _) = post_at(
            url,
            "authorization: Bearer native-login\r\n",
            r#"{"model":"gpt-5-6-luna"}"#,
        );
        assert_eq!(status, 200);
        fs::write(&go, "").unwrap();
        let (result, diag) = launched.join().unwrap();
        assert_eq!(result.unwrap(), 0, "{diag}");
    });
    let seen = gateway.seen.lock().unwrap();
    assert_eq!(
        seen.len(),
        1,
        "only the authenticated request reached Kenari"
    );
    assert!(
        seen[0].0.contains(&format!("Bearer {KEY}")),
        "{}",
        seen[0].0
    );
    let native_seen = native.seen.lock().unwrap();
    assert_eq!(native_seen.len(), 1);
    assert!(!native_seen[0].0.contains(KEY));
    assert!(native_seen[0].0.contains("Bearer native-login"));
    assert!(port_is_closed(&last_router_url()));
}

fn post_at(url: &str, extra: &str, body: &str) -> (u16, String) {
    super::router::post(url, "/v1/messages", extra, body)
}

// =================================================================================
// R94: loopback is never proxied
// =================================================================================

fn no_proxy_of(sb: &Sandbox, plan: LaunchPlan) -> (String, String) {
    let out = sb.path("proxy-out");
    let _ = fs::remove_file(&out);
    let plan = plan; // the plan prints its own copy of both names
    let (result, diag) = sb.run(plan, Some(KEY));
    assert_eq!(result.unwrap(), 0, "{diag}");
    let seen = lines(&out);
    (seen[0].clone(), seen[1].clone())
}

fn proxy_plan(sb: &Sandbox) -> LaunchPlan {
    dump(&sb.path("proxy-out"), &["NO_PROXY", "no_proxy"])
}

const LOOPBACK: &str = "127.0.0.1,localhost,::1";

#[test]
fn r94_a_router_launch_adds_loopback_to_both_no_proxy_names() {
    let _guard = serial();
    // Nothing set: both names are exactly the loopback list.
    let sb = Sandbox::new();
    assert_eq!(
        no_proxy_of(&sb, proxy_plan(&sb)),
        (LOOPBACK.to_string(), LOOPBACK.to_string())
    );
}

#[test]
fn r94_the_persons_entries_are_kept_first_whichever_name_holds_them() {
    let _guard = serial();
    let cases: Vec<(Vec<(&str, &str)>, &str)> = vec![
        (
            vec![("NO_PROXY", "corp.example,.internal")],
            "corp.example,.internal,127.0.0.1,localhost,::1",
        ),
        (
            vec![("no_proxy", "corp.example")],
            "corp.example,127.0.0.1,localhost,::1",
        ),
        (
            vec![("NO_PROXY", "a.example"), ("no_proxy", "b.example")],
            "a.example,b.example,127.0.0.1,localhost,::1",
        ),
        // Spaces and empty entries are tidied; an entry that is already there is not doubled,
        // whatever its case.
        (
            vec![("NO_PROXY", " a.example , ,LOCALHOST, b.example,")],
            "a.example,LOCALHOST,b.example,127.0.0.1,::1",
        ),
        (vec![("NO_PROXY", "*")], "*,127.0.0.1,localhost,::1"),
        (
            vec![("NO_PROXY", "127.0.0.1,localhost,::1")],
            "127.0.0.1,localhost,::1",
        ),
        (vec![("NO_PROXY", "")], "127.0.0.1,localhost,::1"),
    ];
    for (env, expected) in cases {
        let mut sb = Sandbox::new();
        for (name, value) in &env {
            sb.env.insert((*name).into(), (*value).into());
        }
        let got = no_proxy_of(&sb, proxy_plan(&sb));
        assert_eq!(got, (expected.to_string(), expected.to_string()), "{env:?}");
    }
}

#[test]
fn r94_the_other_proxy_variables_are_left_as_they_are() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    env_with(
        &mut sb,
        &[
            ("HTTP_PROXY", "http://proxy.corp:3128"),
            ("https_proxy", "http://proxy.corp:3128"),
            ("ALL_PROXY", "socks5://p:1"),
        ],
    );
    let out = sb.path("proxy-out");
    let (result, diag) = sb.run(
        dump(&out, &["HTTP_PROXY", "https_proxy", "ALL_PROXY"]),
        Some(KEY),
    );
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert_eq!(
        lines(&out),
        [
            "http://proxy.corp:3128",
            "http://proxy.corp:3128",
            "socks5://p:1"
        ]
    );
}

#[test]
fn r94_a_value_the_plan_assigns_is_extended_too() {
    let _guard = serial();
    let sb = Sandbox::new();
    let plan = proxy_plan(&sb).env_lit("NO_PROXY", "plan.example");
    let (a, b) = no_proxy_of(&sb, plan);
    assert_eq!(a, format!("plan.example,{LOOPBACK}"));
    assert_eq!(b, a);
}

// =================================================================================
// R99: a placeholder in the person's own arguments
// =================================================================================

#[test]
fn r99_a_placeholder_in_a_user_argument_is_the_persons_mistake_and_says_so() {
    let _guard = serial();
    let sb = Sandbox::new();
    let marker = sb.path("started");
    for placeholder in [
        kenari_plan::KEY_PLACEHOLDER,
        kenari_plan::STAND_IN_PLACEHOLDER,
        kenari_plan::ROUTER_URL_PLACEHOLDER,
        "{{kenari:something-later}}",
    ] {
        let user = vec![
            "--message".to_string(),
            format!("what does {placeholder} mean"),
        ];
        let mut plan = routed(sh(&format!("touch {}", marker.display())));
        for a in &user {
            plan = plan.arg(a.clone());
        }
        let err = refuse(
            &sb,
            plan,
            Some(KEY),
            RouterInputs {
                harness: "aider",
                user_args: &user,
                ..RouterInputs::default()
            },
        );
        assert!(err.contains("argument 2"), "{placeholder}: {err}");
        assert!(
            err.to_lowercase().contains("remove"),
            "{placeholder}: {err}"
        );
        assert!(err.contains("aider"), "{placeholder}: {err}");
        assert!(
            !err.contains("bug in kenari"),
            "{placeholder}: a user's mistake is not a bug: {err}"
        );
        assert!(!err.contains(KEY), "{err}");
        assert!(!marker.exists(), "the harness started");
    }
}

#[test]
fn r99_user_arguments_without_a_placeholder_pass_through_untouched() {
    let _guard = serial();
    let sb = Sandbox::new();
    let out = sb.path("out");
    let user = vec!["{ \"json\": true }".to_string(), "{{ jinja }}".to_string()];
    let mut plan = routed(sh(&format!(
        "printf '%s\\n' \"$1\" \"$2\" > {}",
        out.display()
    )))
    .arg("sh");
    for a in &user {
        plan = plan.arg(a.clone());
    }
    let (result, diag) = sb.run_routed(
        plan.env("S", EnvValue::StandIn),
        Some(KEY),
        RouterInputs {
            user_args: &user,
            ..RouterInputs::default()
        },
    );
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert_eq!(lines(&out), user);
}

#[test]
fn r99_a_placeholder_the_plan_made_is_still_a_bug() {
    // The user arguments are named by the caller; an argument the plan made is not one.
    let _guard = serial();
    let sb = Sandbox::new();
    let plan = routed(sh("true")).arg(kenari_plan::KEY_PLACEHOLDER);
    let err = refuse(
        &sb,
        plan,
        Some(KEY),
        RouterInputs {
            harness: "aider",
            user_args: &[],
            ..RouterInputs::default()
        },
    );
    assert!(err.contains("bug in kenari"), "{err}");
}

#[test]
fn the_notes_of_a_launch_use_the_callers_words() {
    let _guard = serial();
    let mut sb = Sandbox::new();
    sb.env
        .insert("LEAKY".into(), format!("Bearer {KEY}").into());
    let out = sb.path("out");
    let mut plan = dump(&out, &["KEEP"]);
    plan.notices.push(kenari_plan::Notice {
        level: NoticeLevel::Info,
        text: "from the module".into(),
    });
    plan.notices.push(kenari_plan::Notice {
        level: NoticeLevel::Warning,
        text: "also from the module".into(),
    });
    let words = LaunchWords {
        note: "catatan".into(),
        warning: "peringatan".into(),
        dropped_env: "catatan: {name} tidak diteruskan ke {who}".into(),
        trace_at: "catatan: trace sesi ini: {path}".into(),
    };
    let router = RouterInputs {
        harness: "opencode",
        words: Some(&words),
        ..RouterInputs::default()
    };
    let (result, diag) = sb.run_routed(plan.clone(), Some(KEY), router);
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert!(
        diag.contains("catatan: LEAKY tidak diteruskan ke opencode\n"),
        "{diag}"
    );
    assert!(diag.contains("catatan: from the module\n"), "{diag}");
    assert!(
        diag.contains("peringatan: also from the module\n"),
        "{diag}"
    );
    assert!(
        !diag.contains("warning:") && !diag.contains("note:"),
        "{diag}"
    );
    // The same launch with no words says it in English, as it always did.
    let (result, diag) = sb.run_routed(plan, Some(KEY), inputs("opencode"));
    assert_eq!(result.unwrap(), 0, "{diag}");
    assert!(
        diag.contains("note: not passing LEAKY to opencode:"),
        "{diag}"
    );
    assert!(diag.contains("note: from the module\n"), "{diag}");
    assert!(diag.contains("warning: also from the module\n"), "{diag}");
}
