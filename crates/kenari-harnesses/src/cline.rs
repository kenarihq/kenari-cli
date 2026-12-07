//! Cline CLI. DESIGN.md §13: Env `CLINE_PROVIDER_SETTINGS_PATH` pointing at a generated
//! `providers.json`.
//!
//! Cline 3.x keeps its provider settings in one file, `~/.cline/data/settings/providers.json`,
//! shared by the VS Code extension and the CLI. `CLINE_PROVIDER_SETTINGS_PATH` names the
//! file to read instead, so a launch writes a per-process one with a single provider,
//! `kenari`, which Cline already knows as an OpenAI-compatible provider, and nothing is
//! written to `~/.cline`. Only the Kenari provider exists for that session: the user's other
//! providers and keys are not visible to it, which is also why nothing of theirs can be sent
//! to Kenari.
//!
//! # The credential
//!
//! Cline's settings hold the credential literally (`apiKey`), and `cline auth -k` would put it
//! on a command line, which neither the key nor the stand-in ever is (DESIGN.md §8). Since R90
//! what the file holds is the launch's stand-in, never the Kenari key: the file is a launch
//! temp file whose `apiKey` is `STAND_IN_PLACEHOLDER` and whose `baseUrl` is the router's
//! address (`{{kenari:router-url}}`), both filled in by the executor when it writes the file
//! (0600, inside the 0700 per-process run dir), which it deletes when the session ends. The
//! router alone holds the key and adds the `X-Kenari-Client` header, so the file has no
//! `headers`. Cline itself rewrites that file while it runs, keeping the stand-in in it. No
//! environment variable carries a credential, so the plan has no `EnvValue::StandIn` and no
//! key slot (`key_slots = 0`).
//!
//! # The hub
//!
//! Cline starts a background "hub" daemon on a fixed port the first time it runs, and every
//! later `cline` reuses it. Provider settings are resolved by the hub from the environment
//! it was *started* with, so with a hub already running, `CLINE_PROVIDER_SETTINGS_PATH` is
//! silently ignored and the session runs on whatever provider that hub knows (observed with
//! 3.0.69, docs/smoke/cline.md); a hub started by an earlier `kenari cline` would point at a
//! settings file that no longer exists. `CLINE_SESSION_BACKEND_MODE=local` makes the
//! session run in-process without the hub (and starts none), so the plan sets it.
//!
//! # What the settings carry
//!
//! One provider entry holds one model, so the renderer writes the chosen model only; the
//! rest of the catalog is reachable with `/model`. See [`render_settings`] for the mapping
//! and for which fields were seen to change what Cline sends.

use kenari_core::{ModelSpec, Protocol};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Arg, Depth, Detection, EnvValue, Guide, Harness, Kind, LaunchCx, LaunchPlan, Lifecycle, Meta,
    OptionSchema, OptionSpec, PlanError, Probe, SharedCx, Strategy, TempId, Tier,
    STAND_IN_PLACEHOLDER,
};

use crate::common::{guard_passthrough, override_notice, program, unexpressed_effort, Guard};
use crate::gwmodel::{
    base_url, detect_binary, effort_use, guide_model, pretty, reasons, required_model,
    rfc3339_millis, router_url, select, vision,
};

pub struct Cline;

static META: Meta = Meta {
    id: "cline",
    name: "Cline CLI",
    aliases: &["cline-cli"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://cline.bot",
    provider_docs: "https://github.com/cline/cline/blob/main/docs/cli/cli-reference.mdx",
    alternative: None,
    unsupported_reason: None,
};

const SETTINGS: TempId = TempId("cline-providers");

/// The id the provider is stored and selected under (`-P kenari`).
const PROVIDER_ID: &str = "kenari";

/// R61. Cline CLI 3.0.69 (`cline --help`, `cline auth --help`; commander, no
/// abbreviations): `-P`/`--provider` and `-k`/`--key` override the provider and key of the
/// session for the run, `auth`'s `-b`/`--baseurl` and `-k`/`--apikey` write an endpoint
/// and a key, and `--config`/`--data-dir` move the state the settings are read from.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Cline CLI 3.0.69 `cline --help` and `cline auth --help`",
    flags: &[
        "-P",
        "--provider",
        "-k",
        "--key",
        "--apikey",
        "-b",
        "--baseurl",
        "--config",
        "--data-dir",
    ],
    ..Guard::none("")
};

/// The reasoning levels Cline CLI 3.0.69 sends as they are. Its settings schema accepts
/// seven (these, `minimal` and `max`) and discards the whole file for any other, but
/// sends `minimal` and `max` as `medium` (smoked, docs/smoke/cline.md, R66), so those two
/// are never written: [`sent_level`] maps them.
const SENT_LEVELS: [&str; 5] = ["none", "low", "medium", "high", "xhigh"];

/// The level Cline is given for the one asked for: itself when Cline sends it as is,
/// `low` for `minimal`, `xhigh` for `max`, `None` for any other word.
fn sent_level(asked: &str) -> Option<&'static str> {
    match asked {
        "minimal" => Some("low"),
        "max" => Some("xhigh"),
        other => SENT_LEVELS.iter().copied().find(|l| *l == other),
    }
}

/// The reasoning level a Cline settings file carries for the effort the person asked for,
/// and what to tell them about it: `None` when no effort was asked for, when Cline has no
/// word for the level (a warning, or an error for a level typed on the command line), or when
/// the model cannot take it. Shared by the launch and the VS Code extension's persistent
/// setup, which write the same `reasoning` setting.
pub(crate) fn resolve_effort<'a>(
    shared: &SharedCx<'a>,
    main: &ModelSpec,
    name: &'static str,
) -> Result<(Option<&'a str>, Vec<kenari_plan::Notice>), PlanError> {
    let mut effort_notes = Vec::new();
    let effort = match shared.choices.effort.as_ref().map(|e| e.as_str()) {
        None => None,
        Some(level) => match sent_level(level) {
            None => {
                effort_notes.push(unexpressed_effort(
                    shared,
                    name,
                    level,
                    &format!(
                        "{name} accepts {} (minimal is sent as low, max as xhigh)",
                        SENT_LEVELS.join(", ")
                    ),
                    "Choose one of those, or leave --effort off",
                    format!(
                        "ignoring effort \"{level}\": {name} accepts {} (minimal is sent as low, max as xhigh)",
                        SENT_LEVELS.join(", ")
                    ),
                )?);
                None
            }
            Some(sent) => {
                // Whether the model takes the level asked for is the model's matter;
                // what Cline can be given is the mapping's.
                let used = effort_use(main, level);
                let go = used.sent();
                effort_notes.extend(used.notice());
                if go && sent != level {
                    effort_notes.push(crate::common::notice(
                        kenari_plan::NoticeLevel::Info,
                        format!(
                            "effort {level} is sent to Cline as {sent}: Cline CLI 3.0.69 accepts {level} in its settings but sends it as medium"
                        ),
                    ));
                }
                go.then_some(level)
            }
        },
    };
    Ok((effort, effort_notes))
}

/// Variables that choose a provider or model for the process.
const OVERRIDES: [&str; 2] = ["CLINE_PROVIDER", "CLINE_MODEL"];

impl Harness for Cline {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn model_flags(&self) -> &'static [&'static str] {
        &["--model", "-m"]
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Quick and Full are the same: nothing but the binary and its version decides a
        // launch.
        detect_binary(
            probe,
            "cline",
            vec![probe.home().join(".cline/data/settings/providers.json")],
        )
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[kenari_core::Protocol::OpenAiChat]
    }

    /// The CLI release the module was written and smoke-tested against (npm `cline`
    /// 3.0.69, docs/smoke/cline.md). The canary widens the range.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=3.0.69, <3.1.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        // Env for the settings path, Flags for `-P`/`-m`, Overlay for the settings file,
        // Router for the key (R90).
        &[
            Strategy::Env,
            Strategy::Flags,
            Strategy::Overlay,
            Strategy::Router,
        ]
    }

    /// Cline has one model per session and no small one, and a settings file holds one
    /// provider entry with one model, so neither `small_model` nor `preset` (which model
    /// list to show) is accepted under `[harness.cline]`.
    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: OptionSchema::default_models()
                .specs
                .into_iter()
                .filter(|s: &OptionSpec| s.key != "small_model" && s.key != "preset")
                .collect(),
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let main = required_model(shared, META.id, META.name)?;
        select(
            shared,
            META.name,
            self.protocols(),
            &|_| vec![Protocol::OpenAiChat],
            &[("model", Some(&main.id))],
        )?;
        let (effort, effort_notes) = resolve_effort(shared, main, META.name)?;
        let settings = render_settings(main, effort, shared.now);

        let mut plan = LaunchPlan::new(program(cx.detection, "cline"));
        plan.router = Some(cx.router_spec());
        plan = plan
            .temp(SETTINGS, "providers.json", pretty(&settings), 0)
            .env("CLINE_PROVIDER_SETTINGS_PATH", EnvValue::TempPath(SETTINGS))
            .env_lit("CLINE_SESSION_BACKEND_MODE", "local")
            .arg("-P")
            .arg(PROVIDER_ID)
            .arg("-m")
            .arg(&main.id);
        for name in OVERRIDES {
            plan = plan.unset(name);
        }
        plan.args
            .extend(cx.args.iter().map(|a| Arg::Lit(a.clone())));

        plan.notices.extend(effort_notes);
        plan.notices.push(crate::common::notice(
            kenari_plan::NoticeLevel::Info,
            "Cline runs in local session mode with Kenari as its only provider: its background hub and your other providers are not used in this session",
        ));
        let conflicts: Vec<String> = OVERRIDES
            .iter()
            .filter(|name| shared.env(name).is_some())
            .map(|name| name.to_string())
            .collect();
        plan.notices
            .extend(override_notice(&conflicts, "your environment"));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = base_url(cx.gateway, Protocol::OpenAiChat);
        let model = guide_model(cx);
        Guide {
            steps: vec![
                "Cline already lists Kenari as a provider, but its built-in model list is a snapshot from the last Cline release, so recent Kenari models are missing from it. Create an API key under API Keys in the Kenari dashboard.".into(),
                format!(
                    "Configure it with Cline's own command (this writes the key in plain text to ~/.cline/data/settings/providers.json, shared with the Cline extension, and puts it on the command line while it runs):\n\ncline auth kenari -k kn-... -m {model}"
                ),
                format!(
                    "Or edit that file yourself, so the key never appears on a command line: under providers.kenari.settings set provider \"kenari\", apiKey, model \"{model}\" and baseUrl \"{base}\"."
                ),
                "Cline starts a background hub on first use and resolves provider settings from the environment the hub was started with. If you point CLINE_PROVIDER_SETTINGS_PATH at another file while a hub is running, it is ignored; set CLINE_SESSION_BACKEND_MODE=local to run without the hub.".into(),
                format!(
                    "`kenari run cline --model {model}` does this per session without touching ~/.cline: it writes a one-provider settings file (0600, with a stand-in credential and the address of a local router that holds your key, so your key is never in Cline's files or process) into a temporary directory, points Cline at it, runs without the hub, and deletes the file when Cline exits. (`kenari cline ...` hands every word after `cline` to Cline, so the model is chosen with `kenari run` or in the config.)"
                ),
            ],
            links: vec![
                (
                    "Cline CLI reference".into(),
                    "https://github.com/cline/cline/blob/main/docs/cli/cli-reference.mdx".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The per-model fields of a provider entry: limits, capabilities and the reasoning pin. See
/// [`render_settings`] for what each was seen to do. Shared with the VS Code extension's
/// persistent entry, which is the same record.
pub(crate) fn describe_model(
    settings: &mut Map<String, Value>,
    spec: &ModelSpec,
    effort: Option<&str>,
) {
    // Cline discards the whole file for a limit that is not a positive integer, and the
    // catalog keeps a published 0 (it means no limit is known), so 0 is left out.
    if let Some(max_output) = spec.max_output.filter(|n| *n > 0) {
        settings.insert("maxTokens".into(), json!(max_output));
    }
    if let Some(context) = spec.context.filter(|n| *n > 0) {
        settings.insert("contextWindow".into(), json!(context));
    }
    let mut capabilities = Vec::new();
    if spec.tool_call != Some(false) {
        capabilities.push("tools");
    }
    if reasons(spec) == Some(true) {
        capabilities.push("reasoning");
    }
    if vision(spec) == Some(true) {
        capabilities.push("vision");
    }
    settings.insert("capabilities".into(), json!(capabilities));
    // Only a level Cline sends as written reaches the file, whatever the caller passes.
    if let Some(level) = effort.and_then(sent_level) {
        settings.insert(
            "reasoning".into(),
            json!({ "enabled": true, "effort": level }),
        );
    }
}

/// The `providers.json` of one Cline session.
///
/// The per-model fields come from `spec`:
///
/// | `ModelSpec` | settings key | seen on the wire (3.0.69, local mode) |
/// |---|---|---|
/// | `id` | `model` | yes: the request's `model` |
/// | router (R90) | `baseUrl` | yes: the request goes there |
/// | stand-in (R90) | `apiKey` | yes: `Authorization: Bearer`, which the router replaces with the key |
/// | attribution | none: the router adds `X-Kenari-Client` | |
/// | effort pin | `reasoning.effort`, one of `none low medium high xhigh` | yes: `reasoning_effort` in the body (`none` sends none); `minimal` is written `low` and `max` `xhigh`, because Cline sends both as `medium` (R66); any other level is not written, the file would be discarded |
/// | `context` | `contextWindow` | no observable effect in a one-shot run; a limit of 0 is not written (Cline discards the file) |
/// | `max_output` | `maxTokens` | no: `max_tokens` came from Cline's own catalog or its 32000 default; 0 likewise |
/// | `tool_call` | `capabilities: tools` | no |
/// | `reasoning.supported` | `capabilities: reasoning` | no |
/// | `input` has Image | `capabilities: vision` | no: images are attached whatever it says |
///
/// The unobserved fields are still written: they are the documented schema, and a Cline
/// release that reads them gets the right values. A capability name outside Cline's list
/// (`reasoning`, `tools`, `vision`, `prompt-cache`, `streaming`, `computer-use`, `oauth`,
/// `popular`) makes Cline reject the whole file and fall back to its own account login, so
/// only those three are ever written. Keys whose fact the gateway did not publish are left
/// out (the tri-state rule): `capabilities` lists `tools` unless `tool_call` is `false`,
/// because that is what Cline assumes for Kenari anyway, and `reasoning` and `vision` only
/// when published as true.
pub(crate) fn render_settings(spec: &ModelSpec, effort: Option<&str>, now: i64) -> Value {
    let mut settings = Map::new();
    settings.insert("provider".into(), json!(PROVIDER_ID));
    settings.insert("apiKey".into(), json!(STAND_IN_PLACEHOLDER));
    settings.insert("model".into(), json!(spec.id));
    settings.insert("baseUrl".into(), json!(router_url(Protocol::OpenAiChat)));
    describe_model(&mut settings, spec, effort);
    json!({
        "version": 1,
        "lastUsedProvider": PROVIDER_ID,
        "providers": {
            PROVIDER_ID: {
                "settings": Value::Object(settings),
                "updatedAt": rfc3339_millis(now),
                "tokenSource": "manual",
            }
        }
    })
}

#[cfg(test)]
pub(crate) mod tests;
