//! Crush. DESIGN.md §13: ShadowHome over `CRUSH_GLOBAL_CONFIG`, with a `crushrc` that
//! `source`s the user's own and then adds Kenari.
//!
//! Crush's primary config is `crushrc`, a Bash script run by an embedded interpreter whose
//! builtins (`provider add`, `model add`, `model large`) build the config. There is no
//! inline-config variable and no `--config` flag, so the only per-process route is to move
//! the config directory, which hides the user's other files unless it is mirrored. So:
//!
//! - **ShadowHome.** `CRUSH_GLOBAL_CONFIG` points at a mirror of `~/.config/crush` (or
//!   `$XDG_CONFIG_HOME/crush`, or the user's own `CRUSH_GLOBAL_CONFIG`) made of links, with
//!   one owned file: `crushrc`, written with [`ShadowContent::ShellAppend`]. The executor
//!   puts `source '<the user's crushrc>'` first (when there is one) and this module's
//!   commands after it, so the user's providers, MCP servers and permissions stay, and the
//!   Kenari provider is added on top. Legacy `crush.json` and everything else in the
//!   directory stay visible through the links.
//! - **Env.** The key is `KENARI_API_KEY`, and the crushrc says `--api-key
//!   "$KENARI_API_KEY"`, so it is never written to a file (R1, DESIGN.md §8). This is the one
//!   place the plan carries `EnvValue::Key` besides OpenCode and Kilo: Crush has nothing but
//!   the script to read it from.
//! - **Data isolation.** `CRUSH_GLOBAL_DATA` points at a fresh directory under the run
//!   directory. Crush merges the machine state in `<data>/crush.json` (the model chosen in
//!   its picker, keys typed in its dialogs) *after* the global crushrc, so a model the user
//!   once picked there silently beats the `model large` below. A session that pins a model
//!   has to hide it. The cost is that what the session itself saves there (a model switched
//!   in the picker) ends with the session. Crush creates the directory (`MkdirAll`) when it
//!   first writes, so only a path inside the run directory is needed.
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
    Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    NoticeLevel, Part, PlanError, Probe, ShadowContent, ShadowFile, ShadowId, ShadowSpec, SharedCx,
    Strategy, TempId, Tier, SMALL_OUTPUT,
};

use crate::common::{notice, override_notice, parse_version, program, put};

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
};

/// Provider ids as they appear in `crush models` and the model picker.
const CHAT: &str = "kenari";
const MESSAGES: &str = "kenari-anthropic";

/// The temp file whose name anchors the data directory (`<run>/crush-data.d`).
const DATA_ANCHOR: TempId = TempId("crush-data");

/// What the per-request token default is capped at: what a coding session should ask for each
/// turn, whatever the model could produce at most. OpenCode's own default is the same number.
const MAX_TOKENS_CAP: u64 = 32_000;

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

/// Messages for Anthropic-owned models that speak it (native thinking, prompt caching), Chat
/// for the rest. None for a model Crush cannot use: one that speaks only Responses.
fn wire_for(spec: &ModelSpec) -> Option<Wire> {
    let has = |p| spec.protocols.contains(&p);
    let anthropic = spec.owned_by.as_deref() == Some("anthropic");
    if anthropic && has(Protocol::AnthropicMessages) {
        Some(Wire::Messages)
    } else if has(Protocol::OpenAiChat) || spec.protocols.is_empty() {
        Some(Wire::Chat)
    } else if has(Protocol::AnthropicMessages) {
        Some(Wire::Messages)
    } else {
        None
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

    fn detect(&self, probe: &dyn Probe, depth: Depth) -> Detection {
        let _ = depth;
        let dir = config_dir(
            probe.env("CRUSH_GLOBAL_CONFIG").as_deref(),
            probe.env("XDG_CONFIG_HOME").as_deref(),
            probe.home(),
        );
        let mut detection = Detection {
            config_paths: vec![dir.join("crushrc"), dir.join("crush.json")],
            ..Detection::default()
        };
        let Some(binary) = probe.which("crush") else {
            return detection;
        };
        if let Some(output) = probe
            .output(&binary, &["--version"], SMALL_OUTPUT)
            .map(|o| o.text)
        {
            (detection.version, detection.version_raw) = parse_version(&output);
        }
        detection.installed = true;
        detection.binary = Some(binary);
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
        ]
    }

    /// 0.97.1 is the release the module and its smoke (docs/smoke/crush.md) ran against.
    /// Initial range, widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=0.97.1, <0.98.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::Env, Strategy::ShadowHome]
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        let mut notices = Vec::new();

        let mut models = shared.models();
        let mut skipped = Vec::new();
        models.retain(|m| match wire_for(m) {
            Some(_) => true,
            None => {
                skipped.push(m.id.as_str());
                false
            }
        });
        for (what, id) in [
            ("model", shared.choices.model.as_deref()),
            ("small_model", shared.choices.small_model.as_deref()),
        ] {
            let Some(id) = id else { continue };
            if models.iter().any(|m| m.id == id) {
                continue;
            }
            match shared.model(id) {
                Some(spec) if wire_for(spec).is_some() => models.push(spec),
                Some(_) => {
                    return Err(PlanError::Invalid(format!(
                        "Crush {what} \"{id}\" speaks only the Responses API, which Crush cannot use through Kenari. Choose another model: kenari models --harness crush"
                    )))
                }
                None => {
                    return Err(PlanError::Invalid(format!(
                        "Crush {what} \"{id}\" is not in Kenari's model list. Run: kenari models"
                    )))
                }
            }
        }
        if !skipped.is_empty() {
            notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "{} Kenari model{} left out: {} only {} the Responses API, which Crush cannot use through Kenari.",
                    skipped.len(),
                    if skipped.len() == 1 { "" } else { "s" },
                    skipped.join(", "),
                    if skipped.len() == 1 { "speaks" } else { "speak" },
                ),
            ));
        }
        if models.is_empty() {
            return Err(PlanError::Invalid(
                "Kenari's model list has no model Crush can use. Run: kenari models".into(),
            ));
        }

        let rc = crushrc(cx, &models, &mut notices)?;

        let real = config_dir(
            shared.env("CRUSH_GLOBAL_CONFIG"),
            shared.env("XDG_CONFIG_HOME"),
            shared.home,
        );
        let mut plan =
            LaunchPlan::new(program(cx.detection, "crush")).args(cx.args.iter().cloned());
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real,
            files: vec![ShadowFile {
                rel: "crushrc".into(),
                content: ShadowContent::ShellAppend { append: rc },
            }],
        });
        plan = plan.temp(
            DATA_ANCHOR,
            "crush-data",
            "kenari: this file only names the directory next to it, crush-data.d, which is this session's Crush data directory (CRUSH_GLOBAL_DATA). It is removed with the session.\n",
        );
        put(&mut plan, "KENARI_API_KEY", EnvValue::Key);
        put(
            &mut plan,
            "CRUSH_GLOBAL_CONFIG",
            EnvValue::ShadowPath(ShadowId("home")),
        );
        put(
            &mut plan,
            "CRUSH_GLOBAL_DATA",
            EnvValue::Concat(vec![Part::TempPath(DATA_ANCHOR), Part::Lit(".d".into())]),
        );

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
        notices.extend(override_notice(
            &["CRUSH_GLOBAL_DATA"]
                .into_iter()
                .filter(|name| shared.env(name).is_some())
                .map(str::to_string)
                .collect::<Vec<_>>(),
            "your environment",
        ));
        let model_given = cx
            .args
            .iter()
            .any(|a| a == "-m" || a == "--model" || a.starts_with("--model="));
        if shared.choices.model.is_none() && !model_given {
            notices.push(notice(
                NoticeLevel::Info,
                "no default model is set, so Crush picks one itself. Choose with ctrl+l, or set model under [harness.crush] in the kenari config. What you pick in the session is not kept after it.",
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
                "Start Crush through kenari: kenari crush. kenari gives Crush your key as KENARI_API_KEY and a temporary config directory whose crushrc first sources your own, then adds Kenari's provider and models. Nothing is written to ~/.config/crush.".into(),
                "Choose the model with ctrl+l, or set model under [harness.crush] in the kenari config. Claude models use the Messages API (provider kenari-anthropic), the others Chat Completions (provider kenari).".into(),
                "Crush's own data directory is replaced for the session, so a model you pick inside it is not kept, and a model you picked in Crush before cannot override the one kenari chose.".into(),
                "A .crushrc or crush.json in the project directory still applies on top of this, as it does for plain Crush.".into(),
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

/// The commands appended to the user's crushrc.
fn crushrc(
    cx: &LaunchCx<'_>,
    models: &[&ModelSpec],
    notices: &mut Vec<kenari_plan::Notice>,
) -> Result<String, PlanError> {
    let shared = &cx.shared;
    let gateway = shared.gateway;
    let headers: Vec<String> = shared
        .attribution_headers("crush", cx.detection)
        .iter()
        .map(|(k, v)| format!(" --extra-header {} {}", sq(k), sq(v)))
        .collect();
    let headers = headers.concat();

    let mut rc =
        String::from("# Kenari, added by `kenari crush` for this session. Not saved anywhere.\n");
    for wire in [Wire::Chat, Wire::Messages] {
        let of_wire: Vec<&&ModelSpec> = models
            .iter()
            .filter(|m| wire_for(m) == Some(wire))
            .collect();
        if of_wire.is_empty() {
            continue;
        }
        let (kind, name, base) = match wire {
            Wire::Chat => (
                "openai-compat",
                "Kenari",
                gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1),
            ),
            Wire::Messages => (
                "anthropic",
                "Kenari (Messages)",
                gateway.base_url(Protocol::AnthropicMessages, UrlStyle::Root),
            ),
        };
        // Declared models only: discovery would add the rest of /v1/models with no
        // context size, no images and no reasoning (Crush reads nothing but `id`).
        let discover = match wire {
            Wire::Chat => " --discover-models false",
            Wire::Messages => "",
        };
        rc.push_str(&format!(
            "provider add {} --type {kind} --name {} --base-url {} --api-key \"$KENARI_API_KEY\"{discover}{headers}\n",
            wire.provider(),
            sq(name),
            sq(&base),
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
        let wire = wire_for(spec).expect("selection checked the wire");
        let mut line = format!("model {slot} {}/{}", wire.provider(), sq(id));
        if let Some(effort) = pin {
            match spec.reasoning.efforts.as_ref() {
                Some(list) if list.is_empty() => notices.push(notice(
                    NoticeLevel::Warning,
                    format!(
                        "{id} advertises no reasoning levels, so the effort \"{}\" is not sent.",
                        effort.as_str()
                    ),
                )),
                advertised => {
                    if let Some(list) = advertised.filter(|l| !l.contains(effort)) {
                        notices.push(notice(
                            NoticeLevel::Warning,
                            format!(
                                "{id} does not advertise {}, only {}, so the gateway adjusts it.",
                                effort.as_str(),
                                list.iter()
                                    .map(|e| e.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        ));
                    }
                    // Crush's crushrc has no flag for reasoning levels, so Crush would not
                    // send an effort by itself; provider options reach the request as-is.
                    let key = match wire {
                        Wire::Chat => "reasoning_effort",
                        Wire::Messages => "effort",
                    };
                    let json = serde_json::json!({ key: effort.as_str() }).to_string();
                    line.push_str(&format!(" --provider-options {}", sq(&json)));
                }
            }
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
        sq(spec.display_name())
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
    let reasoning = spec.reasoning.supported.or_else(|| {
        spec.reasoning
            .efforts
            .as_ref()
            .filter(|e| !e.is_empty())
            .map(|_| true)
    });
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
