//! Crush. DESIGN.md §13: ShadowHome over `CRUSH_GLOBAL_CONFIG`, with a `crushrc` that
//! `source`s the user's own and then adds Kenari, and a second shadow over the data
//! directory when a model is pinned.
//!
//! Crush's primary config is `crushrc`, a Bash script run by an embedded interpreter whose
//! builtins (`provider add`, `model add`, `model large`) build the config. There is no
//! inline-config variable and no `--config` flag, so the only per-process route is to move
//! the config directory, which hides the user's other files unless it is mirrored. So:
//!
//! - **ShadowHome `home`.** `CRUSH_GLOBAL_CONFIG` points at a mirror of `~/.config/crush` (or
//!   `$XDG_CONFIG_HOME/crush`, or the user's own `CRUSH_GLOBAL_CONFIG`) made of links, with
//!   one owned file: `crushrc`, written with [`ShadowContent::ShellAppend`]. The executor
//!   puts `source '<the user's crushrc>'` first (when there is one) and this module's
//!   commands after it, so the user's providers, MCP servers and permissions stay, and the
//!   Kenari provider is added on top. Legacy `crush.json` and everything else in the
//!   directory stay visible through the links.
//! - **Env.** The launch's stand-in (R90) is this launch's own variable (`SharedCx::key_env`,
//!   R81), and the crushrc says `--api-key "$NAME"`, so even it is never written to a file
//!   (R1, DESIGN.md §8). The Kenari key is not in the process: every provider's `--base-url`
//!   is the router's address (`{{kenari:router-url}}`, filled in by the executor once the
//!   router is up), and the router attaches the key. A `$KENARI_API_KEY` in a config the person
//!   or a repository wrote (a provider with no models that Crush would run discovery against,
//!   say) resolves to nothing. Crush has nothing but the script to read the stand-in from.
//! - **Attribution.** The router adds `X-Kenari-Client` (R90), so the `provider add` lines no
//!   longer carry `--extra-header`.
//! - **ShadowHome `data`, only when a model is pinned (R63).** Crush merges the machine state
//!   in `<data>/crush.json` (the model chosen in its picker, and the keys and logins typed
//!   into its dialogs) *after* the global crushrc, so a model the user once picked there
//!   silently beats the `model large` below. A session that pins a model has to hide it, and
//!   nothing else: `CRUSH_GLOBAL_DATA` points at a mirror of the real data directory whose
//!   `crush.json` is a [`ShadowContent::MergeBack`] that removes only `models.large` and
//!   `models.small`. Providers, keys and OAuth logins the user entered stay visible, and what
//!   the session saves (a refreshed login, a key typed in a dialog, a model picked in the
//!   session) is applied to the real file after it, under the write-back rules. With no model
//!   pinned the data directory is not touched, so Crush's own migrations
//!   (`migrateDisableNotifications` moves a deprecated preference from the global JSON to the
//!   data JSON, and deletes the old one wherever it was) see the real files and lose nothing.
//!   An earlier version pointed `CRUSH_GLOBAL_DATA` at a fresh directory, which made that
//!   migration delete the preference with nowhere to put it, and lost a refreshed login.
//!
//! Facts checked against `charmbracelet/crush` HEAD (2026-10-06) and the real v0.97.1 binary
//! (docs/smoke/crush.md):
//!
//! - `CRUSH_GLOBAL_CONFIG` is a directory: the global JSON is `<dir>/crush.json`, the shell
//!   config is the sibling `<dir>/crushrc` (`internal/config/load.go`).
//! - The data JSON is merged after the global crushrc (`lookupConfigs`), which is why it has to
//!   go.
//! - `provider add` takes `--type`, `--name`, `--base-url`, `--api-key`, `--extra-header KEY
//!   VALUE`, `--discover-models`; `model add` takes `--name`, `--context-window`,
//!   `--default-max-tokens`, `--can-reason`, `--supports-images`; no flag sets reasoning
//!   levels (`internal/shellconfig/{provider,model}.go`). Without levels Crush sends no
//!   reasoning effort on its own, so a pinned effort goes through `model large
//!   --provider-options`.
//! - The Anthropic client (`fantasy` over `anthropic-sdk-go`) appends `v1/messages` to its
//!   base URL, so Messages uses the root URL (docs: a `/v1` here is a 405).
//! - With `default_max_tokens` unset the Anthropic wire sends 4096 (`fantasy`), and a title
//!   request on the chat wire sends `max_tokens: 0` (seen in the smoke), so every model gets
//!   one.
//! - Client/server mode (`CRUSH_CLIENT_SERVER=1`) starts a detached server whose environment
//!   is not this session's, so it is switched off for the launch.
//!
//! ## What the model renderer maps
//!
//! | `ModelSpec` | crushrc flag | when the gateway said nothing |
//! |---|---|---|
//! | `name` | `--name` | the id |
//! | `context` | `--context-window` | omitted (Crush shows no usage bar) |
//! | `max_output` | `--default-max-tokens`, capped at 32000 and at the context: it is what is requested every turn | the cap: Crush sends 0 or 4096 when it is unset |
//! | `reasoning` | `--can-reason` | omitted |
//! | `input` has `Image` | `--supports-images true` | `false` when the gateway listed inputs without it, omitted when it listed none |
//! | `protocols`, `owned_by` | provider `kenari` (openai-compat, `/v1`) or `kenari-anthropic` (anthropic, root) | Chat |
//!
//! Not mapped: documents (`File` and `Pdf`: Crush has no per-model flag for them), prices
//! (IDR micro), reasoning levels (no flag). A model that speaks only Responses is left out,
//! and a notice names how many: Crush's `openai` type picks Responses by model id, not by
//! what the gateway offers.

use kenari_core::{Modality, ModelSpec, Protocol, UrlStyle};
use std::path::{Path, PathBuf};

use semver::{Version, VersionReq};

use kenari_plan::{
    Depth, Detection, Edit, EnvValue, Format, Guide, Harness, Kind, LaunchCx, LaunchPlan,
    Lifecycle, Meta, NoticeLevel, PlanError, Probe, ShadowContent, ShadowFile, ShadowId,
    ShadowSpec, SharedCx, Strategy, Tier,
};

use crate::common::{guard_passthrough, notice, program, put, Guard};
use crate::gwmodel::{
    detect_binary, effort_use, inert_for, left_out_notice, reasons, router_url_in, select,
    Selection, CHAT_FIRST,
};

pub struct Crush;

static META: Meta = Meta {
    id: "crush",
    name: "Crush",
    aliases: &[],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/charmbracelet/crush",
    provider_docs: "https://github.com/charmbracelet/crush/blob/main/docs/config/README.md",
    alternative: None,
    unsupported_reason: None,
};

/// Provider ids as they appear in `crush models` and the model picker.
const CHAT: &str = "kenari";
const MESSAGES: &str = "kenari-anthropic";

/// The shadow of the config directory, and of the data directory (only with a pinned model).
const HOME: ShadowId = ShadowId("home");
const DATA: ShadowId = ShadowId("data");

/// What the per-request token default is capped at: what a coding session should ask for each
/// turn, whatever the model could produce at most. OpenCode's own default is the same number.
const MAX_TOKENS_CAP: u64 = 32_000;

/// R61. Crush 0.97.1 (`internal/cmd/root.go`, cobra): `-D`/`--data-dir` replaces the project
/// data directory (`.crush`), and with it the workspace config that is merged last, so a
/// model pin could be overridden from the command line; `-H`/`--host` connects to a Crush
/// server that was started earlier, with its environment and providers, not this session's.
pub(crate) const GUARD: Guard = Guard {
    reviewed:
        "Crush 0.97.1 internal/cmd/root.go (cobra persistent flags): --data-dir/-D, --host/-H",
    flags: &["--data-dir", "-D", "--host", "-H"],
    ..Guard::none("")
};

/// The wire a model uses in Crush.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    Chat,
    Messages,
}

impl Wire {
    fn provider(self) -> &'static str {
        match self {
            Wire::Chat => CHAT,
            Wire::Messages => MESSAGES,
        }
    }
}

impl Wire {
    fn of(protocol: Protocol) -> Wire {
        match protocol {
            Protocol::AnthropicMessages => Wire::Messages,
            Protocol::OpenAiChat | Protocol::OpenAiResponses => Wire::Chat,
        }
    }
}

/// A word for the shell. Plain text (ids, URLs) stays as it is; anything else is single
/// quoted, so nothing in a model name (it comes from the gateway) can expand or end the
/// command. Control characters become spaces.
fn sq(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    let plain = !clean.is_empty()
        && clean.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '+' | '=')
        });
    if plain && !clean.starts_with('-') {
        return clean.to_string();
    }
    format!("'{}'", clean.replace('\'', r"'\''"))
}

impl Harness for Crush {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let _ = depth;
        let dir = config_dir(
            probe.env("CRUSH_GLOBAL_CONFIG").as_deref(),
            probe.env("XDG_CONFIG_HOME").as_deref(),
            probe.home(),
        );
        detect_binary(
            probe,
            "crush",
            vec![dir.join("crushrc"), dir.join("crush.json")],
        )
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
        ]
    }

    /// 0.97.1 is the release the module and its smoke (docs/smoke/crush.md) ran against.
    /// The canary of 2026-10-10 (`docs/canary/2026-10-10.md`) ran Crush 0.98.1 through every
    /// step, so the range reaches 0.99.0 (the rule of `docs/release.md`, item 8).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.97.1, <0.99.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        // Env for the stand-in, ShadowHome for the config directory and, with a pinned model, the
        // data directory, Router for the key (R90).
        &[Strategy::Env, Strategy::ShadowHome, Strategy::Router]
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let mut notices = Vec::new();

        guard_passthrough(META.name, cx.args, &GUARD)?;
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| CHAT_FIRST.to_vec(),
            &[
                ("model", shared.choices.model.as_deref()),
                ("small model", shared.choices.small_model.as_deref()),
            ],
        )?;
        notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        if selection.picked.is_empty() {
            return Err(PlanError::Invalid(
                "Kenari's model list has no model Crush can use. Run: kenari models".into(),
            ));
        }

        let rc = crushrc(cx, &selection, &mut notices)?;

        let real = config_dir(
            shared.env("CRUSH_GLOBAL_CONFIG"),
            shared.env("XDG_CONFIG_HOME"),
            shared.home,
        );
        let mut plan =
            LaunchPlan::new(program(cx.detection, "crush")).args(cx.args.iter().cloned());
        plan.shadows.push(ShadowSpec {
            id: HOME,
            real,
            files: vec![ShadowFile {
                rel: "crushrc".into(),
                content: ShadowContent::ShellAppend { append: rc },
            }],
        });
        plan.router = Some(cx.router_spec());
        put(&mut plan, shared.key_env, EnvValue::StandIn);
        put(&mut plan, "CRUSH_GLOBAL_CONFIG", EnvValue::ShadowPath(HOME));
        // The data file's model picks beat a pinned model, so they are hidden for a session
        // that pins one (and for no other: see the module doc).
        if shared.choices.model.is_some() || shared.choices.small_model.is_some() {
            plan.shadows.push(ShadowSpec {
                id: DATA,
                real: data_dir(
                    shared.env("CRUSH_GLOBAL_DATA"),
                    shared.env("XDG_DATA_HOME"),
                    shared.env("LOCALAPPDATA"),
                    shared.home,
                    shared.os == kenari_core::paths::Os::Windows,
                ),
                files: vec![ShadowFile {
                    rel: "crush.json".into(),
                    content: ShadowContent::MergeBack {
                        format: Format::Json,
                        edits: vec![
                            Edit::Remove {
                                pointer: "/models/large".into(),
                            },
                            Edit::Remove {
                                pointer: "/models/small".into(),
                            },
                        ],
                    },
                }],
            });
            put(&mut plan, "CRUSH_GLOBAL_DATA", EnvValue::ShadowPath(DATA));
        }

        if shared
            .env("CRUSH_CLIENT_SERVER")
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "t" | "true"))
        {
            plan.env_remove.push("CRUSH_CLIENT_SERVER".into());
            notices.push(notice(
                NoticeLevel::Warning,
                "CRUSH_CLIENT_SERVER is switched off for this session: a Crush server started earlier would not see Kenari's provider or key.",
            ));
        }
        let model_given = cx
            .args
            .iter()
            .any(|a| a == "-m" || a == "--model" || a.starts_with("--model="));
        if shared.choices.model.is_none() && !model_given {
            notices.push(notice(
                NoticeLevel::Info,
                "no default model is set, so Crush picks one itself. Choose with ctrl+l, or set model under [harness.crush] in the kenari config.",
            ));
        }
        plan.notices.extend(notices);
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let _ = cx;
        Guide {
            steps: vec![
                "Sign in to Kenari: kenari login".into(),
                "Start Crush through kenari: kenari crush. kenari points Crush at a local router and gives it a stand-in credential in a variable made for that run (not KENARI_API_KEY), so your Kenari key never enters Crush, and a temporary config directory whose crushrc first sources your own, then adds Kenari's provider and models. Nothing is written to ~/.config/crush.".into(),
                "Choose the model with ctrl+l, or set model under [harness.crush] in the kenari config. Claude models use the Messages API (provider kenari-anthropic), the others Chat Completions (provider kenari).".into(),
                "When kenari pins a model, Crush's data file (~/.local/share/crush/crush.json) is mirrored for the session with your earlier model picks hidden, so they cannot override the one kenari chose. Your provider keys and logins stay, and what you save in the session (a key, a login, a model you pick with ctrl+l) is kept afterwards, as in plain Crush. Without a pinned model that file is not touched.".into(),
                "A .crushrc or crush.json in the project directory, and the project's own .crush/crush.json, still apply on top of this, as they do for plain Crush: one that picks a model beats the one kenari chose.".into(),
                "By hand, without kenari: add this to ~/.config/crush/crushrc, then export KENARI_API_KEY=<your key>: provider add kenari --type openai-compat --base-url https://kenari.id/v1 --api-key \"$KENARI_API_KEY\", then model add kenari/<id> --context-window <n> for each model.".into(),
            ],
            links: vec![
                ("Crush configuration".into(), "https://github.com/charmbracelet/crush/blob/main/docs/config/README.md".into()),
                ("Kenari integrations".into(), "https://kenari.id/en/docs/integrations".into()),
            ],
        }
    }
}

/// Where Crush reads its global config from: its own variable, else `$XDG_CONFIG_HOME/crush`,
/// else `~/.config/crush`.
fn config_dir(own: Option<&str>, xdg: Option<&str>, home: &Path) -> PathBuf {
    match own.filter(|d| !d.trim().is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => match xdg.filter(|d| !d.trim().is_empty()) {
            Some(dir) => PathBuf::from(dir).join("crush"),
            None => home.join(".config").join("crush"),
        },
    }
}

/// Where Crush keeps its machine state (`crush.json` with the model picked in its picker, the
/// keys and logins typed into its dialogs): its own `CRUSH_GLOBAL_DATA` (the directory
/// itself), else `$XDG_DATA_HOME/crush`, else `%LOCALAPPDATA%\crush` on Windows, else
/// `~/.local/share/crush` (`GlobalConfigData`, `internal/config/load.go`).
fn data_dir(
    own: Option<&str>,
    xdg: Option<&str>,
    local_app_data: Option<&str>,
    home: &Path,
    windows: bool,
) -> PathBuf {
    let set = |v: Option<&str>| v.filter(|d| !d.trim().is_empty()).map(PathBuf::from);
    if let Some(dir) = set(own) {
        return dir;
    }
    if let Some(dir) = set(xdg) {
        return dir.join("crush");
    }
    if windows {
        return set(local_app_data)
            .unwrap_or_else(|| home.join("AppData").join("Local"))
            .join("crush");
    }
    home.join(".local").join("share").join("crush")
}

/// The commands appended to the user's crushrc.
fn crushrc(
    cx: &LaunchCx<'_>,
    selection: &Selection<'_>,
    notices: &mut Vec<kenari_plan::Notice>,
) -> Result<String, PlanError> {
    let shared = &cx.shared;
    let mut rc =
        String::from("# Kenari, added by `kenari crush` for this session. Not saved anywhere.\n");
    for wire in [Wire::Chat, Wire::Messages] {
        let of_wire: Vec<&ModelSpec> = selection
            .picked
            .iter()
            .filter(|(_, p)| Wire::of(*p) == wire)
            .map(|(m, _)| *m)
            .collect();
        if of_wire.is_empty() {
            continue;
        }
        let (kind, name, base) = match wire {
            Wire::Chat => (
                "openai-compat",
                "Kenari",
                router_url_in(Protocol::OpenAiChat, UrlStyle::V1),
            ),
            Wire::Messages => (
                "anthropic",
                "Kenari (Messages)",
                router_url_in(Protocol::AnthropicMessages, UrlStyle::Root),
            ),
        };
        // Declared models only: discovery would add the rest of /v1/models with no
        // context size, no images and no reasoning (Crush reads nothing but `id`).
        let discover = match wire {
            Wire::Chat => " --discover-models false",
            Wire::Messages => "",
        };
        rc.push_str(&format!(
            "provider add {} --type {kind} --name {} --base-url {} --api-key \"${}\"{discover}\n",
            wire.provider(),
            sq(name),
            sq(&base),
            shared.key_env,
        ));
        for spec in of_wire {
            rc.push_str(&model_add(spec, wire));
        }
    }

    let effort = shared.choices.effort.as_ref();
    for (slot, id, pin) in [
        ("large", shared.choices.model.as_deref(), effort),
        ("small", shared.choices.small_model.as_deref(), None),
    ] {
        let Some(id) = id else { continue };
        let spec = shared.model(id).expect("selection checked the id");
        let wire = Wire::of(
            selection
                .protocol_of(id)
                .expect("selection checked the model"),
        );
        let mut line = format!("model {slot} {}/{}", wire.provider(), sq(id));
        if let Some(effort) = pin {
            let used = effort_use(spec, effort.as_str());
            if used.sent() {
                // Crush's crushrc has no flag for reasoning levels, so Crush would not
                // send an effort by itself; provider options reach the request as-is.
                let key = match wire {
                    Wire::Chat => "reasoning_effort",
                    Wire::Messages => "effort",
                };
                let json = serde_json::json!({ key: effort.as_str() }).to_string();
                line.push_str(&format!(" --provider-options {}", sq(&json)));
            }
            notices.extend(used.notice());
        }
        line.push('\n');
        rc.push_str(&line);
    }
    Ok(rc)
}

/// `model add` for one model.
fn model_add(spec: &ModelSpec, wire: Wire) -> String {
    let mut line = format!(
        "model add {}/{} --name {}",
        wire.provider(),
        sq(&spec.id),
        sq(&inert_for(META.id).display(spec))
    );
    if let Some(context) = spec.context {
        line.push_str(&format!(" --context-window {context}"));
    }
    // Always set: Crush sends the small model's value as `max_tokens` on its title requests
    // (a 0 there is sent as `max_tokens: 0`), and the Anthropic wire sends 4096 when nothing
    // is set. What is not known becomes the cap, or the context when that is smaller.
    let max = Some(
        spec.max_output
            .unwrap_or(MAX_TOKENS_CAP)
            .min(MAX_TOKENS_CAP)
            .min(spec.context.unwrap_or(u64::MAX)),
    );
    if let Some(max) = max {
        line.push_str(&format!(" --default-max-tokens {max}"));
    }
    let reasoning = reasons(spec);
    if let Some(reasoning) = reasoning {
        line.push_str(&format!(" --can-reason {reasoning}"));
    }
    if !spec.input.is_empty() {
        line.push_str(&format!(
            " --supports-images {}",
            spec.input.contains(&Modality::Image)
        ));
    }
    line.push('\n');
    line
}

#[cfg(test)]
mod tests;
