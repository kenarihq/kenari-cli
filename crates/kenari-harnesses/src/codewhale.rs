//! Codewhale (`codewhale-hq/Codewhale`, formerly DeepSeek-TUI; npm `codewhale`, binary
//! `codewhale` / `codew`). DESIGN.md §13: Env plus Flags (`--model`) plus ShadowHome over
//! `CODEWHALE_HOME` with `config.toml` merged and lock files owned, and the router (R90).
//!
//! Codewhale reads its configuration from `$CODEWHALE_HOME/config.toml` (default
//! `~/.codewhale/config.toml`) and supports custom `[providers.<name>]` tables with:
//!
//! - `kind`: `"openai-compatible"` (required on every custom provider table).
//! - `wire`: `"openai"` (Chat Completions, `/v1`), `"responses"` (OpenAI Responses, `/v1`),
//!   or `"anthropic"` (Anthropic Messages, root).
//! - `base_url`: the router's address (`{{kenari:router-url}}` plus the protocol suffix;
//!   Codewhale permits loopback HTTP without `allow_insecure_http`, `provider_toml.rs`).
//! - `api_key_env`: this launch's own variable (`SharedCx::key_env`, R81), holding the
//!   launch's stand-in (`EnvValue::StandIn`, R90). No credential is ever written to disk.
//! - `model`, `context_window`, and `model_context_windows`: populated from `ModelSpec`
//!   (checked-converted to `u32`, matching `ProviderConfigToml`).
//!
//! Mirroring `$CODEWHALE_HOME` in a shadow home keeps sessions, receipts, constitutions,
//! plugins, and other settings visible while never editing `~/.codewhale/config.toml`.
//! The shadow's `config.toml` removes top-level routing/credential keys (`profile`,
//! `base_url`, `api_key`, `auth_mode`) and strips literal `api_key` entries from every
//! provider and profile table so the shadow holds no second on-disk copy of a real key,
//! and sets `route_preferences_version = 1` so legacy `settings.toml` `default_provider`
//! cannot override the plan's provider (`apply_saved_selection`). `config.toml.lock` and
//! `settings.toml.lock` are owned as real empty files because Codewhale opens both with
//! `O_NOFOLLOW` and rejects symlinks.
//!
//! Root `--model <id>` is placed before passthrough arguments so it outranks any project
//! overlay (`<workspace>/.codewhale/config.toml` or `.deepseek/config.toml`, R65).
//! Environment variables that override the active provider, model, base URL, profile, auth
//! mode, credential, or config path (`crates/paths/src/lib.rs`,
//! `crates/config/src/env_overrides.rs`, `apply_env_overrides_unlocked`) are removed from
//! the child with a notice.

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, OptionSchema, OptionSpec, OptionValueKind, PlanError, Probe,
    ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{
    guard_passthrough, notice, override_notice, program, unexpressed_effort, Guard, Keyed,
};
use crate::gwmodel::{
    base_url, default_pick, detect_binaries, effort_use, guide_model, left_out_notice,
    pointer_token, probe_home, provider_id, published, real_home, router_url, select, tool_notice,
    CHAT_FIRST,
};

pub struct Codewhale;

static META: Meta = Meta {
    id: "codewhale",
    name: "Codewhale",
    aliases: &["codew", "deepseek", "deepseek-tui"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/codewhale-hq/Codewhale",
    provider_docs: "https://github.com/codewhale-hq/Codewhale/blob/main/docs/PROVIDERS.md",
    alternative: None,
    unsupported_reason: None,
};

const HOME_VAR: &str = "CODEWHALE_HOME";
const HOME_DEFAULT: &str = ".codewhale";

/// Detection extra key listing JSON pointers to literal `api_key` entries in the user's
/// `config.toml` (pointers only, never values) so the shadow merge strips them.
const API_KEY_POINTERS: &str = "api_key_pointers";

/// R61. Codewhale 0.10.4 (48669ad, `crates/cli/src/lib.rs` and
/// `crates/engine/src/runtime_options.rs`, clap): `--config` and `--profile` are long-only
/// (`-c` is `--continue`, `-p` is `--prompt`); `--provider`, `--api-key`, `--base-url`, and
/// `--set` with `provider`, `providers.*`, `base_url`, `api_key`, `auth_mode`, or `profile`
/// override the config file, provider route, credential, or endpoint of this launch.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Codewhale 0.10.4 (48669ad) crates/cli/src/lib.rs & runtime_options.rs: --config, --profile (long-only; -c is --continue, -p is --prompt), --provider, --api-key, --base-url, --set",
    flags: &["--config", "--profile", "--provider", "--api-key", "--base-url"],
    keyed: &[Keyed {
        flags: &["--set"],
        keys: &["provider", "base_url", "api_key", "auth_mode", "profile"],
        prefixes: &["providers."],
        toml: true,
    }],
    ..Guard::none("")
};

/// Reasoning effort values Codewhale accepts for `reasoning_effort` in `config.toml`
/// (`crates/config/src/settings_schema.rs`, `canonical_reasoning_effort`).
const EFFORTS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn wire_effort(level: &str) -> Option<&'static str> {
    match level {
        "none" | "off" => Some("off"),
        other => EFFORTS.iter().copied().find(|l| *l == other),
    }
}

/// Environment overrides (`crates/paths/src/lib.rs`, `crates/config/src/env_overrides.rs`,
/// `crates/runtime/src/config.rs`, `crates/tui/src/lib.rs`) that would override the shadow
/// `config.toml`'s provider, model, base URL, profile, auth mode, credential, or config path.
const OVERRIDE_VARS: [&str; 21] = [
    "CODEWHALE_PROVIDER",
    "DEEPSEEK_PROVIDER",
    "CODEWHALE_MODEL",
    "DEEPSEEK_MODEL",
    "DEEPSEEK_DEFAULT_TEXT_MODEL",
    "CODEWHALE_BASE_URL",
    "DEEPSEEK_BASE_URL",
    "CODEWHALE_API_BASE",
    "CODEWHALE_CONFIG_PATH",
    "DEEPSEEK_CONFIG_PATH",
    "CODEWHALE_PROFILE",
    "DEEPSEEK_PROFILE",
    "CODEWHALE_AUTH_MODE",
    "DEEPSEEK_AUTH_MODE",
    "CODEWHALE_API_KEY",
    "DEEPSEEK_API_KEY",
    "CODEWHALE_CLI_API_KEY",
    "CODEWHALE_CLI_API_KEY_SOURCE",
    "DEEPSEEK_CLI_API_KEY_SOURCE",
    "CODEWHALE_HTTP_HEADERS",
    "DEEPSEEK_HTTP_HEADERS",
];

fn wire_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai",
        Protocol::OpenAiResponses => "responses",
        Protocol::AnthropicMessages => "anthropic",
    }
}

impl Harness for Codewhale {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let home = probe_home(probe, HOME_VAR, HOME_DEFAULT);
        let config_path = home.join("config.toml");
        let mut detection = detect_binaries(
            probe,
            &["codewhale", "codew"],
            vec![config_path.clone(), home.join("settings.toml")],
        );
        if depth == Depth::Full {
            let pointers = detection
                .read(probe, &config_path)
                .as_deref()
                .map(api_key_pointers)
                .unwrap_or_default();
            detection.extra = json!({ API_KEY_POINTERS: pointers });
        }
        detection
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
            Protocol::OpenAiResponses,
        ]
    }

    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.10.4, <0.11.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[
            Strategy::Env,
            Strategy::Flags,
            Strategy::ShadowHome,
            Strategy::Router,
        ]
    }

    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the Kenari model Codewhale starts on (default_text_model and --model)",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models supply context windows in config.toml: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning effort on Responses and Anthropic routes (off, minimal, low, medium, high, xhigh, max, with none mapped to off)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;

        let config_path = real_home(shared, HOME_VAR, HOME_DEFAULT).join("config.toml");
        cx.detection.refuse_if_unread(
            &[config_path.as_path()],
            "literal API keys in other providers",
        )?;

        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| CHAT_FIRST.to_vec(),
            &[("model", shared.choices.model.as_deref())],
        )?
        .require_any(META.name)?;
        let (default, default_protocol, default_note) = default_pick(shared, &selection, META.id)?;

        let mut plan_notices = Vec::new();
        plan_notices.extend(default_note);
        plan_notices.extend(tool_notice(META.name, default));

        let mut edits = vec![
            // Drop legacy top-level keys that could override `[providers.kenari*]`.
            Edit::Remove {
                pointer: "/profile".into(),
            },
            Edit::Remove {
                pointer: "/base_url".into(),
            },
            Edit::Remove {
                pointer: "/api_key".into(),
            },
            Edit::Remove {
                pointer: "/auth_mode".into(),
            },
            // Prevent legacy `settings.toml` `default_provider` from overriding `provider`
            // via `apply_saved_selection` when `route_preferences_version` is absent.
            Edit::Set {
                pointer: "/route_preferences_version".into(),
                value: json!(1),
            },
            Edit::Set {
                pointer: "/provider".into(),
                value: json!(provider_id(default_protocol)),
            },
            Edit::Set {
                pointer: "/default_text_model".into(),
                value: json!(default.id),
            },
        ];

        // Strip literal `api_key` values from every other provider and profile table so
        // the shadow config never holds a second on-disk copy of a real key.
        for pointer in cx.detection.extra[API_KEY_POINTERS]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|p| *p != "/api_key")
        {
            edits.push(Edit::Remove {
                pointer: pointer.to_string(),
            });
        }

        let mut oversized_contexts = Vec::new();
        for protocol in CHAT_FIRST {
            let group: Vec<&ModelSpec> = selection
                .picked
                .iter()
                .filter(|(_, p)| *p == protocol)
                .map(|(spec, _)| *spec)
                .collect();
            if group.is_empty() {
                continue;
            }
            let route_default = if protocol == default_protocol {
                default
            } else {
                group[0]
            };
            edits.push(Edit::Set {
                pointer: format!("/providers/{}", provider_id(protocol)),
                value: render_provider(
                    protocol,
                    route_default,
                    &group,
                    shared.key_env,
                    &mut oversized_contexts,
                ),
            });
        }
        if !oversized_contexts.is_empty() {
            plan_notices.push(notice(
                NoticeLevel::Warning,
                format!(
                    "omitted context window above {} for {} (Codewhale reads context limits as u32)",
                    u32::MAX,
                    oversized_contexts.join(", ")
                ),
            ));
        }

        if let Some(effort) = &shared.choices.effort {
            let level = effort.as_str();
            match wire_effort(level) {
                None => {
                    plan_notices.push(unexpressed_effort(
                        shared,
                        META.name,
                        level,
                        &format!(
                            "{} accepts {} (or none for off) for reasoning_effort",
                            META.name,
                            EFFORTS.join(", ")
                        ),
                        "Choose one of those, or leave --effort off",
                        format!(
                            "ignoring effort \"{level}\": {} accepts {} (or none for off) for reasoning_effort",
                            META.name,
                            EFFORTS.join(", ")
                        ),
                    )?);
                }
                Some(sent) => {
                    let gw_level = if level == "off" { "none" } else { level };
                    let used = effort_use(default, gw_level);
                    if !used.sent() {
                        plan_notices.extend(used.notice());
                    } else if default_protocol == Protocol::OpenAiChat {
                        plan_notices.push(unexpressed_effort(
                            shared,
                            META.name,
                            level,
                            &format!(
                                "Codewhale does not send reasoning_effort for custom providers over Chat Completions ({})",
                                default.id
                            ),
                            "Choose a Responses or Anthropic model, or leave --effort off",
                            format!(
                                "ignoring effort \"{level}\" for {}: Codewhale does not send reasoning_effort for custom providers over Chat Completions",
                                default.id
                            ),
                        )?);
                    } else {
                        edits.push(Edit::Set {
                            pointer: "/reasoning_effort".into(),
                            value: json!(sent),
                        });
                        plan_notices.extend(used.notice());
                    }
                }
            }
        }

        let mut plan = LaunchPlan::new(program(cx.detection, "codewhale"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .env(shared.key_env, EnvValue::StandIn)
            .env(HOME_VAR, EnvValue::ShadowPath(ShadowId("home")));

        let mut conflicts = Vec::new();
        for name in OVERRIDE_VARS {
            plan = plan.unset(name);
            if shared.env(name).is_some() {
                conflicts.push(name.to_string());
            }
        }
        plan_notices.extend(override_notice(&conflicts, "your environment"));

        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: real_home(shared, HOME_VAR, HOME_DEFAULT),
            files: vec![
                ShadowFile {
                    rel: "config.toml".into(),
                    content: ShadowContent::Merge {
                        format: Format::Toml,
                        edits,
                    },
                },
                // Codewhale opens both lock files with O_NOFOLLOW and rejects symlinks
                // (`crates/config/src/config_document.rs`, `crates/runtime/src/settings.rs`).
                ShadowFile {
                    rel: "config.toml.lock".into(),
                    content: ShadowContent::Replace {
                        contents: String::new(),
                        key_slots: 0,
                    },
                },
                ShadowFile {
                    rel: "settings.toml.lock".into(),
                    content: ShadowContent::Replace {
                        contents: String::new(),
                        key_slots: 0,
                    },
                },
            ],
        });

        plan.notices.extend(plan_notices);
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));

        // Pin the model with root `--model` before user arguments so it sets
        // `CODEWHALE_MODEL` and outranks `<workspace>/.codewhale/config.toml` and
        // `.deepseek/config.toml` (R65, `crates/tui/src/lib.rs` `merge_project_config`).
        if !is_help_or_version(cx.args) && !has_model_flag(cx.args) {
            plan = plan.arg("--model").arg(default.id.clone());
        }
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let chat = base_url(cx.gateway, Protocol::OpenAiChat);
        let messages = base_url(cx.gateway, Protocol::AnthropicMessages);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                format!(
                    "Codewhale (formerly DeepSeek-TUI) reads providers from ~/.codewhale/config.toml (or $CODEWHALE_HOME/config.toml). Add Kenari:\n\nprovider = \"kenari\"\ndefault_text_model = \"{model}\"\n\n[providers.kenari]\nkind = \"openai-compatible\"\nwire = \"openai\"\nbase_url = \"{chat}\"\napi_key_env = \"KENARI_API_KEY\"\nmodel = \"{model}\""
                ),
                "Export KENARI_API_KEY in the shell that runs codewhale so no secret is stored in config.toml.".into(),
                format!(
                    "For Anthropic models over the native Messages API, add a [providers.kenari-anthropic] table with kind = \"openai-compatible\", wire = \"anthropic\", and base_url = \"{messages}\" (without /v1). For OpenAI Responses models, use wire = \"responses\" with {chat}."
                ),
                format!(
                    "`kenari codewhale` (or `kenari run codewhale --model {model} -- exec \"say hi\"`) runs this per session in a shadow CODEWHALE_HOME without modifying ~/.codewhale/config.toml, strips literal API keys from other providers in the shadow copy, pins --model ahead of project overlays, and points Codewhale at a local router with a per-launch stand-in credential."
                ),
            ],
            links: vec![
                ("Codewhale providers".into(), META.provider_docs.to_string()),
                ("Codewhale".into(), META.homepage.to_string()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

fn is_help_or_version(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("--help" | "-h" | "--version" | "-V")
    )
}

fn has_model_flag(args: &[String]) -> bool {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "--model" || arg.starts_with("--model=") {
            return true;
        }
    }
    false
}

/// JSON pointers to every literal `api_key` key anywhere in the user's `config.toml`.
/// Pointers only: never retains any value.
fn api_key_pointers(text: &str) -> Vec<String> {
    fn walk(value: &Value, prefix: &str, out: &mut Vec<String>) {
        let Some(table) = value.as_object() else {
            return;
        };
        for (key, child) in table {
            let path = format!("{prefix}/{}", pointer_token(key));
            if key == "api_key" {
                out.push(path);
            } else {
                walk(child, &path, out);
            }
        }
    }
    let Ok(doc) = kenari_edit::parse(Format::Toml, text) else {
        return Vec::new();
    };
    let mut pointers = Vec::new();
    walk(&doc, "", &mut pointers);
    pointers.sort();
    pointers.dedup();
    pointers
}

fn context_u32(spec: &ModelSpec, skipped: &mut Vec<String>) -> Option<u32> {
    let context = published(spec.context)?;
    match u32::try_from(context) {
        Ok(limit) => Some(limit),
        Err(_) => {
            if !skipped.iter().any(|id| id == &spec.id) {
                skipped.push(spec.id.clone());
            }
            None
        }
    }
}

/// One `[providers.<id>]` table for Codewhale (`crates/config/src/provider_toml.rs`).
fn render_provider(
    protocol: Protocol,
    route_default: &ModelSpec,
    models: &[&ModelSpec],
    key_env: &str,
    oversized_contexts: &mut Vec<String>,
) -> Value {
    let mut table = Map::new();
    table.insert("kind".into(), json!("openai-compatible"));
    table.insert("wire".into(), json!(wire_name(protocol)));
    table.insert("base_url".into(), json!(router_url(protocol)));
    table.insert("api_key_env".into(), json!(key_env));
    table.insert("model".into(), json!(route_default.id));
    if let Some(context) = context_u32(route_default, oversized_contexts) {
        table.insert("context_window".into(), json!(context));
    }
    let mut windows = Map::new();
    for spec in models {
        if let Some(context) = context_u32(spec, oversized_contexts) {
            windows.insert(spec.id.clone(), json!(context));
        }
    }
    if !windows.is_empty() {
        table.insert("model_context_windows".into(), Value::Object(windows));
    }
    Value::Object(table)
}

#[cfg(test)]
mod tests;
