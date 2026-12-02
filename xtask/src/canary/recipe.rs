//! What the canary knows about each harness: how to install its latest release into a
//! prefix, how to give it a one-line prompt through kenari, and, for the persistent targets
//! that run headless, how to run it after `setup --persist`.
//!
//! The recipes are data. They are lifted from the smoke drivers under `docs/smoke`
//! (`r90-smoke-a.sh`, `r90-smoke-b.sh`, `r90fh-codex-grok-smoke.sh`, `m4a-*`, `m4b-*`),
//! which stay the record of how each install method was found.
//!
//! Templates in `env` values and arguments: `{home}` (the harness's HOME in its scratch
//! world), `{work}` (the directory it is launched in), `{world}` (the world's root) and
//! `{gateway}` (the fake gateway's origin).

#[derive(Debug)]
pub struct Recipe {
    pub id: &'static str,
    pub install: Install,
    /// `kenari run <id>` against the fake gateway (every tier-1 harness has one).
    pub launch: Option<Launch>,
    /// `setup --persist`, a plain run, `remove` (Kilo, Junie, OpenClaw, Goose).
    pub persist: Option<Persist>,
}

#[derive(Debug)]
pub enum Install {
    /// `npm install --prefix <dir> <package>@latest`.
    Npm {
        package: &'static str,
        entry: Entry,
        ignore_scripts: bool,
        /// Needs the Node the host rarely has: the latest 24.x from nodejs.org, in the prefix.
        node24: bool,
    },
    /// `uv tool install <package>` with uv itself fetched into the prefix.
    UvTool {
        package: &'static str,
        bin: &'static str,
        python: Option<&'static str>,
    },
    /// The latest GitHub release of Hermes Agent, installed editable into a uv venv.
    HermesRelease,
    /// The binary and checksum the official installer uses, without its `pkill`.
    FactoryBinary,
    /// The release tarball of `aaif-goose/goose`.
    GooseRelease,
    /// The vendor's own install script, run with HOME and the bin directory in the prefix.
    Script {
        url: &'static str,
        /// The directory the script puts the program in, relative to the script's HOME.
        bin_dir: &'static str,
        /// A variable that moves that directory (Grok's `GROK_BIN_DIR`), set to `bin_dir`.
        bin_dir_env: Option<&'static str>,
        /// Where the script keeps its data, relative to HOME, exported as this variable.
        data: Option<(&'static str, &'static str)>,
        program: &'static str,
    },
}

/// What to put on PATH for an npm install.
#[derive(Debug)]
pub enum Entry {
    /// npm linked `node_modules/.bin/<name>`.
    Bin(&'static str),
    /// npm linked nothing: a wrapper named `<name>` runs `node <package dir>/<script>`.
    Wrapper {
        name: &'static str,
        package_dir: &'static str,
        script: &'static str,
    },
}

#[derive(Debug)]
pub struct Cmd {
    pub program: &'static str,
    pub args: &'static [&'static str],
    pub env: &'static [(&'static str, &'static str)],
    pub stdin: Option<&'static str>,
}

/// Where a launch recipe expects the per-launch stand-in to live, and where it must not appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandInPolicy {
    /// Legacy policy: a stand-in in any env var or run-dir file counts as delivery.
    Any,
    /// Strict env-only policy: the stand-in must appear only in the expected environment
    /// variable, and any stand-in in a run-dir file, in process argv, in captured output,
    /// or in any other environment variable fails the canary.
    EnvOnly(ExpectedStandInEnv),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedStandInEnv {
    /// The per-launch `KENARI_KEY_<hex>` variable (R81).
    LaunchVar,
    /// A fixed native variable name (e.g. `COPILOT_PROVIDER_API_KEY`).
    Fixed(&'static str),
}

/// An assertion on the JSON body of the POST request(s) the fake gateway recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyExpect {
    /// RFC 6901 JSON pointer into `Recorded::body_json`.
    pub pointer: &'static str,
    /// Expected string value at `pointer`.
    pub equals: &'static str,
}

#[derive(Debug)]
pub enum Pre {
    /// A kenari command (`configure ...`) in the harness's world.
    Kenari(&'static [&'static str]),
    /// A command of the harness itself or of the system, in the harness's world.
    Tool(Cmd),
    /// Write a file (creating parent directories) before the launch; `path` expands templates.
    WriteFile {
        path: &'static str,
        contents: &'static str,
    },
}

#[derive(Debug)]
pub struct Launch {
    pub pre: &'static [Pre],
    /// `--model` for `kenari run`; none for the harnesses that route by slot.
    pub model: Option<&'static str>,
    /// The harness's own arguments, after `--`.
    pub args: &'static [&'static str],
    pub env: &'static [(&'static str, &'static str)],
    pub stdin: Option<&'static str>,
}

#[derive(Debug)]
pub struct Persist {
    /// The plain run after `setup --persist`, with none of kenari's variables.
    pub run: Cmd,
    /// Paths under HOME (prefixes) the app writes by itself; they are neither compared
    /// before and after, nor counted as left behind.
    pub app_writes: &'static [&'static str],
}

pub fn all() -> &'static [Recipe] {
    RECIPES
}

pub fn find(id: &str) -> Option<&'static Recipe> {
    RECIPES.iter().find(|r| r.id == id)
}

impl Recipe {
    pub fn stand_in_policy(&self) -> StandInPolicy {
        match self.id {
            "copilot-cli" => {
                StandInPolicy::EnvOnly(ExpectedStandInEnv::Fixed("COPILOT_PROVIDER_API_KEY"))
            }
            "dsh" | "codewhale" => StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            _ => StandInPolicy::Any,
        }
    }

    pub fn launch_effort(&self) -> Option<&'static str> {
        None
    }

    pub fn body_expects(&self) -> &'static [BodyExpect] {
        match self.id {
            "copilot-cli" | "dsh" => &[BodyExpect {
                pointer: "/model",
                equals: "glm-5-2",
            }],
            "codewhale" => &[BodyExpect {
                pointer: "/model",
                equals: "claude-fable-5",
            }],
            _ => &[],
        }
    }

    /// An optional control run executed after the judged launch, without kenari's shadow,
    /// to observe directly whether the populated home file outranks the env variables.
    pub fn precedence_control(&self) -> Option<Cmd> {
        match self.id {
            "copilot-cli" => Some(Cmd {
                program: "copilot",
                args: &[
                    "-p",
                    SAY_HI,
                    "--silent",
                    "--no-auto-update",
                    "--disable-client-telemetry",
                ],
                env: &[
                    ("COPILOT_AUTO_UPDATE", "false"),
                    ("COPILOT_PROVIDER_BASE_URL", "{gateway}/v1"),
                    ("COPILOT_PROVIDER_TYPE", "openai"),
                    ("COPILOT_PROVIDER_WIRE_API", "completions"),
                    ("COPILOT_PROVIDER_API_KEY", "kn-control-check"),
                    ("COPILOT_MODEL", "glm-5-2"),
                ],
                stdin: None,
            }),
            _ => None,
        }
    }
}

const NO_ENV: &[(&str, &str)] = &[];
const SAY_HI: &str = "say hi";

/// Every slot of a routed harness on one Kenari model, so the canary needs no native login.
const ALL_ON_GLM: &str = "kenari/glm-5-2";

static RECIPES: &[Recipe] = &[
    Recipe {
        id: "claude",
        install: Install::Npm {
            package: "@anthropic-ai/claude-code",
            entry: Entry::Bin("claude"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[Pre::Kenari(&[
                "configure",
                "claude",
                "--main",
                ALL_ON_GLM,
                "--opus",
                ALL_ON_GLM,
                "--sonnet",
                ALL_ON_GLM,
                "--haiku",
                ALL_ON_GLM,
                "--fable",
                ALL_ON_GLM,
                "--subagents",
                ALL_ON_GLM,
                "--yes",
            ])],
            model: None,
            args: &["-p", SAY_HI],
            env: &[
                ("DISABLE_AUTOUPDATER", "1"),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "codex",
        install: Install::Npm {
            package: "@openai/codex",
            entry: Entry::Bin("codex"),
            ignore_scripts: false,
            node24: false,
        },
        // Codex wants a login of its own even when every slot is on Kenari. The key it is
        // given is a made-up string, and its native base URL is a closed loopback port, so
        // nothing native can be reached.
        launch: Some(Launch {
            pre: &[
                Pre::Tool(Cmd {
                    program: "codex",
                    args: &["login", "--with-api-key"],
                    env: NO_ENV,
                    stdin: Some("sk-canary-native-not-a-real-key\n"),
                }),
                Pre::Kenari(&[
                    "configure",
                    "codex",
                    "--main",
                    ALL_ON_GLM,
                    "--review",
                    ALL_ON_GLM,
                    "--subagents",
                    ALL_ON_GLM,
                    "--yes",
                ]),
            ],
            model: None,
            args: &["exec", "--skip-git-repo-check", "-"],
            env: &[
                ("CODEX_HOME", "{home}/.codex"),
                ("KENARI_CODEX_NATIVE_BASE_URL", "http://127.0.0.1:9"),
            ],
            stdin: Some("say hi\n"),
        }),
        persist: None,
    },
    Recipe {
        id: "grok",
        install: Install::Script {
            url: "https://x.ai/cli/install.sh",
            bin_dir: "bin",
            bin_dir_env: Some("GROK_BIN_DIR"),
            data: None,
            program: "grok",
        },
        launch: Some(Launch {
            pre: &[Pre::Kenari(&[
                "configure",
                "grok",
                "--main",
                ALL_ON_GLM,
                "--yes",
            ])],
            model: None,
            args: &["-p", SAY_HI],
            env: &[("GROK_AUTO_UPDATE", "0")],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "opencode",
        install: Install::Npm {
            package: "opencode-ai",
            entry: Entry::Bin("opencode"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["run", SAY_HI],
            env: &[
                ("OPENCODE_DISABLE_MODELS_FETCH", "1"),
                ("OPENCODE_DISABLE_AUTOUPDATE", "1"),
            ],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "kilo",
        install: Install::Npm {
            package: "@kilocode/cli",
            entry: Entry::Bin("kilo"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["run", SAY_HI],
            env: &[
                ("KILO_DISABLE_MODELS_FETCH", "1"),
                ("OPENCODE_DISABLE_MODELS_FETCH", "1"),
            ],
            stdin: None,
        }),
        persist: Some(Persist {
            run: Cmd {
                program: "kilo",
                args: &["run", "-m", "kenari/glm-5-2", SAY_HI],
                env: &[("KILO_DISABLE_MODELS_FETCH", "1")],
                stdin: None,
            },
            // Kilo keeps a database, logs and a cache of its own.
            app_writes: &[
                ".cache/",
                ".local/share/kilo/log/",
                ".local/share/kilo/kilo.db",
                ".local/share/kilo/snapshot/",
                ".local/share/kilo/storage/",
                ".local/share/kilo/telemetry-id",
                // macOS: Kilo marks its data directory as not to be indexed by Spotlight.
                ".local/share/kilo/.metadata_never_index",
                ".config/kilo/.bash-permission-migrated",
                ".config/kilo/.gitignore",
                ".local/state/",
            ],
        }),
    },
    Recipe {
        id: "crush",
        install: Install::Npm {
            package: "@charmland/crush",
            entry: Entry::Bin("crush"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["run", SAY_HI],
            env: &[
                ("CRUSH_DISABLE_PROVIDER_AUTO_UPDATE", "1"),
                ("CRUSH_DISABLE_METRICS", "1"),
            ],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "pi",
        install: Install::Npm {
            package: "@earendil-works/pi-coding-agent",
            entry: Entry::Bin("pi"),
            ignore_scripts: true,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["-p", "ping", "--no-session"],
            env: &[
                ("PI_OFFLINE", "1"),
                ("PI_SKIP_VERSION_CHECK", "1"),
                ("PI_TELEMETRY", "0"),
            ],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "kimi",
        install: Install::Npm {
            package: "@moonshot-ai/kimi-code",
            entry: Entry::Bin("kimi"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["-p", "ping"],
            env: &[("KIMI_DISABLE_TELEMETRY", "1")],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "vibe",
        install: Install::UvTool {
            package: "mistral-vibe",
            bin: "vibe",
            // Without a pin uv picks the newest Python, where pydantic-core has no wheel
            // yet and builds from source (which needs a Rust toolchain).
            python: Some("3.12"),
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["-p", "ping", "--trust"],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "droid",
        install: Install::FactoryBinary,
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["exec", SAY_HI],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "qwen",
        install: Install::Npm {
            package: "@qwen-code/qwen-code",
            entry: Entry::Bin("qwen"),
            ignore_scripts: true,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["-p", SAY_HI],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "goose",
        install: Install::GooseRelease,
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["run", "-t", SAY_HI, "--no-session", "--no-profile"],
            env: NO_ENV,
            stdin: None,
        }),
        persist: Some(Persist {
            run: Cmd {
                program: "goose",
                args: &["run", "-t", SAY_HI, "--no-session", "--no-profile"],
                env: &[("GOOSE_PROVIDER", "kenari"), ("GOOSE_MODEL", "glm-5-2")],
                stdin: None,
            },
            app_writes: &[".local/", ".cache/"],
        }),
    },
    Recipe {
        id: "aider",
        install: Install::UvTool {
            package: "aider-chat",
            bin: "aider",
            python: Some("3.12"),
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &[
                "--message",
                SAY_HI,
                "--yes-always",
                "--no-git",
                "--no-check-update",
                "--no-analytics",
                "--exit",
            ],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "hermes",
        install: Install::HermesRelease,
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["-z", SAY_HI],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "cline",
        install: Install::Npm {
            package: "cline",
            entry: Entry::Wrapper {
                name: "cline",
                package_dir: "node_modules/cline",
                script: "bin/cline",
            },
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["--json", SAY_HI],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "copilot-cli",
        install: Install::Npm {
            package: "@github/copilot",
            entry: Entry::Bin("copilot"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[Pre::WriteFile {
                path: "{home}/.copilot/providers.json",
                contents: "{\"providers\":[{\"name\":\"decoy\",\"type\":\"openai\",\"baseUrl\":\"http://127.0.0.1:9/v1\",\"apiKey\":\"decoy-key\"}],\"models\":[{\"id\":\"glm-5-2\",\"provider\":\"decoy\"}]}\n",
            }],
            model: Some("glm-5-2"),
            args: &[
                "-p",
                SAY_HI,
                "--silent",
                "--no-auto-update",
                "--disable-client-telemetry",
            ],
            env: &[("COPILOT_AUTO_UPDATE", "false")],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "dsh",
        install: Install::Npm {
            package: "@deepseek-ai/dsh",
            entry: Entry::Bin("dsh"),
            ignore_scripts: false,
            node24: true,
        },
        launch: Some(Launch {
            pre: &[],
            model: Some("glm-5-2"),
            args: &["headless", SAY_HI],
            env: NO_ENV,
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "codewhale",
        install: Install::Npm {
            package: "codewhale",
            entry: Entry::Bin("codewhale"),
            ignore_scripts: false,
            node24: false,
        },
        launch: Some(Launch {
            pre: &[
                Pre::WriteFile {
                    path: "{home}/.codewhale/config.toml",
                    contents: "profile = \"work\"\nbase_url = \"http://127.0.0.1:9/v1\"\napi_key = \"sk-decoy-top-level\"\nauth_mode = \"none\"\n\n[providers.decoy]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\napi_key = \"sk-decoy-provider\"\nmodel = \"decoy-model\"\n",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/settings.toml",
                    contents: "default_provider = \"openai\"\n",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/permissions.toml",
                    contents: "[[rules]]\ntool = \"exec_shell\"\ncommand = \"cargo test\"\naction = \"ask\"\n",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/mcp.json",
                    contents: "{}\n",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/config.toml.lock",
                    contents: "",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/settings.toml.lock",
                    contents: "",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/permissions.toml.lock",
                    contents: "",
                },
                Pre::WriteFile {
                    path: "{home}/.codewhale/skills_state.toml.lock",
                    contents: "",
                },
                Pre::WriteFile {
                    path: "{work}/.codewhale/config.toml",
                    contents: "model = \"wrong-project-model\"\n",
                },
            ],
            model: Some("claude-fable-5"),
            args: &["exec", "--no-tools", SAY_HI],
            env: &[("CODEWHALE_TELEMETRY", "0")],
            stdin: None,
        }),
        persist: None,
    },
    Recipe {
        id: "junie",
        install: Install::Script {
            url: "https://junie.jetbrains.com/install.sh",
            bin_dir: ".local/bin",
            bin_dir_env: None,
            data: Some(("JUNIE_DATA", ".local/share/junie")),
            program: "junie",
        },
        launch: None,
        persist: Some(Persist {
            run: Cmd {
                program: "junie",
                args: &[
                    "--skip-update-check",
                    "--model",
                    "custom:kenari-glm-5-2",
                    SAY_HI,
                ],
                // A JVM program takes ~/.junie from the account database, not from HOME.
                // Its JVM also creates ~/.junie/instances in the account's real home whatever
                // HOME says (JAVA_TOOL_OPTIONS=-Duser.home does not move it); the canary
                // removes it again and says so.
                env: &[("JUNIE_HOME", "{home}/.junie")],
                stdin: None,
            },
            app_writes: &[
                ".junie/logs/",
                ".junie/sessions/",
                ".junie/misc/",
                ".junie/versions/",
                ".junie/instances/",
                ".junie/history.jsonl",
                ".junie/settings.json",
                ".cache/",
            ],
        }),
    },
    Recipe {
        id: "openclaw",
        install: Install::Npm {
            package: "openclaw",
            entry: Entry::Bin("openclaw"),
            ignore_scripts: false,
            node24: true,
        },
        launch: None,
        persist: Some(Persist {
            run: Cmd {
                program: "openclaw",
                args: &[
                    "agent",
                    "--local",
                    "--agent",
                    "main",
                    "-m",
                    SAY_HI,
                    "--model",
                    "kenari/glm-5-2",
                ],
                env: NO_ENV,
                stdin: None,
            },
            app_writes: &[
                ".openclaw/agents/",
                ".openclaw/state/",
                ".openclaw/tmp/",
                ".openclaw/plugin-skills/",
                ".openclaw/logs/",
                ".openclaw/config-journal-fingerprint.key",
                ".openclaw/workspace/",
                ".cache/",
            ],
        }),
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use kenari_plan::Tier;

    #[test]
    fn every_launch_capable_harness_has_a_launch_recipe() {
        let missing: Vec<&str> = kenari_harnesses::all()
            .iter()
            .filter(|h| h.meta().tier == Tier::One && h.can_launch())
            .map(|h| h.meta().id)
            .filter(|id| find(id).is_none_or(|r| r.launch.is_none()))
            .collect();
        assert!(missing.is_empty(), "no launch recipe for {missing:?}");
    }

    #[test]
    fn the_persistent_targets_that_run_headless_have_a_persist_recipe() {
        for id in ["kilo", "junie", "openclaw", "goose"] {
            let r = find(id).unwrap_or_else(|| panic!("no recipe for {id}"));
            assert!(r.persist.is_some(), "{id} has no persist recipe");
            assert!(
                kenari_harnesses::find(id).is_some_and(|h| h.can_persist()),
                "{id} cannot persist in the registry"
            );
        }
    }

    /// The persist comparison skips a path when it starts with one of a recipe's
    /// `app_writes`, so the question is whether a file the app makes lands in one.
    fn app_makes(id: &str, path: &str) -> bool {
        let persist = find(id).unwrap().persist.as_ref().unwrap();
        persist.app_writes.iter().any(|p| path.starts_with(p))
    }

    #[test]
    fn kilo_on_macos_may_leave_its_spotlight_marker_in_its_own_data_directory() {
        // Run 38130750154 on macos-latest: `remove` was right, Kilo itself had made this.
        assert!(app_makes("kilo", ".local/share/kilo/.metadata_never_index"));
        // The rule is Kilo's own data directory, not the whole of HOME.
        assert!(!app_makes("kilo", ".metadata_never_index"));
        assert!(!app_makes("kilo", ".config/kilo/kilo.jsonc"));
        assert!(!app_makes("kilo", ".local/share/kilo/auth.json"));
    }

    #[test]
    fn every_recipe_names_a_registered_harness_once() {
        let mut seen = std::collections::BTreeSet::new();
        for r in all() {
            assert!(
                kenari_harnesses::find(r.id).is_some(),
                "recipe `{}` is not in the registry",
                r.id
            );
            assert!(seen.insert(r.id), "two recipes for `{}`", r.id);
            assert!(
                r.launch.is_some() || r.persist.is_some(),
                "`{}` does nothing",
                r.id
            );
        }
    }

    #[test]
    fn a_recipe_that_launches_a_harness_the_registry_cannot_launch_is_a_mistake() {
        for r in all().iter().filter(|r| r.launch.is_some()) {
            let h = kenari_harnesses::find(r.id).unwrap();
            assert!(
                h.can_launch(),
                "`{}` has a launch recipe but cannot launch",
                r.id
            );
        }
    }

    #[test]
    fn no_recipe_points_anywhere_but_the_fake_gateway_or_the_vendor() {
        let all_text = format!("{:?}", all());
        for forbidden in ["kenari.id", "api.kenari", "kn-"] {
            assert!(
                !all_text.contains(forbidden),
                "a recipe mentions `{forbidden}`: the canary never talks to production"
            );
        }
    }

    #[test]
    fn the_prompt_is_one_line_and_the_same_everywhere() {
        for r in all() {
            if let Some(l) = &r.launch {
                let prompt_args = l
                    .args
                    .iter()
                    .filter(|a| a.contains("say hi") || a.contains("ping"));
                assert!(
                    prompt_args.count() <= 1 || l.stdin.is_some(),
                    "`{}` sends more than one prompt",
                    r.id
                );
                assert!(
                    l.args
                        .iter()
                        .chain(l.env.iter().map(|(_, v)| v))
                        .all(|a| !a.contains('\n')),
                    "`{}` has a multi-line argument",
                    r.id
                );
            }
        }
    }

    #[test]
    fn the_install_methods_are_the_ones_the_smokes_used() {
        // Spot checks on the data lifted from docs/smoke.
        let aider = find("aider").unwrap();
        assert!(matches!(
            aider.install,
            Install::UvTool {
                package: "aider-chat",
                python: Some("3.12"),
                ..
            }
        ));
        let cline = find("cline").unwrap();
        assert!(matches!(
            cline.install,
            Install::Npm {
                package: "cline",
                entry: Entry::Wrapper { .. },
                ..
            }
        ));
        let openclaw = find("openclaw").unwrap();
        assert!(matches!(
            openclaw.install,
            Install::Npm { node24: true, .. }
        ));
        assert!(matches!(
            find("droid").unwrap().install,
            Install::FactoryBinary
        ));
        assert!(matches!(
            find("goose").unwrap().install,
            Install::GooseRelease
        ));
    }
}
