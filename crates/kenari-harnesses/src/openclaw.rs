//! OpenClaw. DESIGN.md §13: a patched `openclaw.json` that includes owned provider files.
//!
//! Verified against OpenClaw **2026.9.9** (`npm install openclaw` into a throwaway prefix, Node
//! 24.21, Linux), run headless as `openclaw agent --local --model kenari/<id>` against the fake
//! gateway; the docs are the ones the package ships (`docs/gateway/config-tools/custom-providers.md`,
//! `config-secrets-env.md`, `help/environment.md`). Evidence: `docs/smoke/openclaw.md`.
//!
//! # What OpenClaw reads
//!
//! Custom providers live under `models.providers.<id>` in `openclaw.json`, a **JSON5** file
//! (the app itself writes plain two-space JSON and keeps `${VAR}` references as written). A
//! provider has a default wire, `api` (`openai-completions`, `openai-responses`,
//! `anthropic-messages`), a `baseUrl`, an `apiKey` and a `models` list of `{id, name, reasoning,
//! input, contextWindow, maxTokens}`. A model may override the provider's `api` and `baseUrl`
//! (OpenClaw 2026.9.9 `ModelDefinitionSchema`: "Optional API adapter override for this model",
//! "Optional base URL override for this model"; observed: a Claude model with
//! `api: "anthropic-messages"` and the origin as `baseUrl` reached `/v1/messages`, the others
//! `/v1/chat/completions`, all under one provider). So there is **one provider, `kenari`**,
//! whose default is Chat Completions at `<origin>/v1`, and a model served over another wire
//! carries its own `api` and `baseUrl` (Messages: the origin, which OpenClaw completes to
//! `/v1/messages`; Responses: `<origin>/v1`). Every model is `kenari/<id>`:
//! `openclaw models set kenari/<id>` or `openclaw agent --model kenari/<id>`.
//!
//! # Why an include, and what kenari writes
//!
//! `openclaw.json` is the file a person edits and shares, and a model list of seventy entries
//! plus a key does not belong in it. OpenClaw's own `$include` takes an object from another file
//! (the file must sit inside the config's directory): `models.providers.kenari` is
//! `{ "$include": "./kenari-provider.json" }` and the provider itself, with its models and its
//! key, lives in that **owned** file. Verified on 2026.9.9: a config with
//! `models: { providers: { kenari: { $include: "./kenari-provider.json" } } }` lists the models
//! (`openclaw models list --provider kenari`) and runs them. Consequences:
//!
//! - the user's `openclaw.json` gets one `Merge` of one small object, which the structural
//!   editor keeps byte for byte outside and reverts exactly; a sync that changes the model list
//!   rewrites the owned file only;
//! - the key is never in the user's file. It is in the owned provider file (mode 0600), or
//!   named there by a variable (`Env`).
//!
//! OpenClaw merges keys written *next to* an `$include` over the included file's, and merges the
//! `models` lists (observed: `{ "$include": "./kenari-provider.json", "baseUrl": "https://mine/v1",
//! "models": [..] }` listed the models of both and kept the user's `baseUrl`, with the `apiKey`
//! of the included file). A provider of the person's own called `kenari` would therefore send
//! the Kenari key to their address, so detection records whether `models.providers.kenari`
//! holds anything besides `$include`, and setup and every later sync refuse until it is renamed.
//!
//! The edit goes through kenari's JSON-with-comments editor, which keeps comments, trailing
//! commas and layout but does not read **JSON5 proper** (unquoted keys, single-quoted strings).
//! A file written that way is refused with the two ways forward (detection records
//! `extra.syntax` = `json5`); the `OPENCLAW_CONFIG_PATH` profile the spec sketched as a fallback
//! would not be seen by a plain `openclaw`, so it is not offered.
//!
//! # The key
//!
//! `apiKey` is a literal or `${NAME}` (uppercase names only), resolved from the process
//! environment, then `.env` in the state directory, then the config's `env` block. OpenClaw also
//! has SecretRefs (`env`, `file`, `exec`) and per-agent auth profiles, none of which kenari can
//! write for the person. So the placements are `Literal` (the key in the owned provider files,
//! which makes a plain `openclaw agent` and a gateway service started by systemd or launchd work
//! alike) and `Env("KENARI_OPENCLAW_KEY")` (the files say `${KENARI_OPENCLAW_KEY}`; the person
//! puts the variable in `~/.openclaw/.env` or the service's environment, because a gateway
//! started by a service does not see a shell's exports). The variable is not `KENARI_API_KEY`: a
//! shell that exports the login key for kenari must not hand it to OpenClaw. A `.env` file would
//! be the natural place for the key, but kenari's editor does not edit dotenv files in place.
//! Observed: with a literal, nothing else on disk holds the key (OpenClaw's own state does not
//! copy it).
//!
//! The paths follow OpenClaw: `OPENCLAW_CONFIG_PATH`, else `OPENCLAW_STATE_DIR` or
//! `OPENCLAW_PROFILE` (`~/.openclaw-<name>`) or `<OPENCLAW_HOME or home>/.openclaw`, plus
//! `openclaw.json`. A gateway that is already running watches `openclaw.json` (hot reload); the
//! plan tells the person to restart it if the models do not appear.
//!
//! Volatile keys (M4-1): none. OpenClaw left the file byte for byte what kenari wrote after two agent runs and
//! `models list` (docs/smoke/openclaw.md).
//!
//! **The advice to choose a model copies no key** (M4-20; OpenClaw 2026.9.9 on Node 24.21,
//! `docs/smoke/m4f-openclaw-models-set.sh`). The plan tells the person to run `openclaw models
//! set kenari/<id>`, which rewrites `openclaw.json`. It was unchecked whether OpenClaw's writer
//! keeps the `$include` or writes the resolved tree (provider and key) inline. It keeps it:
//! after the command the file differs from kenari's only by `agents.defaults.model.primary`,
//! `agents.defaults.models` and `meta.migrations` (OpenClaw's own keys), `models.providers.kenari`
//! is still `{ "$include": "./kenari-provider.json" }`, the key is in `kenari-provider.json` and
//! nowhere else under HOME (`grep -a` over every file, binary ones included), the
//! `openclaw.json.bak` it leaves holds the file as it was before (no key), and `sync` says up to
//! date while `remove` revokes the key and takes the provider file and the include away. So the
//! advice stays, and kenari does not set the default model itself.

use std::path::{Path, PathBuf};

use kenari_core::{ModelSpec, Protocol, UrlStyle};
use kenari_plan::{
    Depth, Detection, Edit, EnvKey, Format, Guide, Harness, InstallCx, InstallPlan, KeyPlacement,
    Kind, Lifecycle, Meta, NoticeLevel, Op, OptionSchema, PlanError, Probe, SecretCopy, SharedCx,
    Strategy, Tier, KEY_PLACEHOLDER, SMALL_OUTPUT,
};
use semver::{Version, VersionReq};
use serde_json::{json, Value};

use crate::common::{notice, parse_version};
use crate::gwmodel::{
    expand_home, inert_for, left_out_notice, pretty, published, reasons, select, takes_images,
    CHAT_FIRST,
};
use crate::persist::{empty_list_notice, env, preset_options, refuse_placement};

pub struct OpenClaw;

static META: Meta = Meta {
    id: "openclaw",
    name: "OpenClaw",
    aliases: &[],
    kind: Kind::Daemon,
    lifecycle: Lifecycle::Active,
    tier: Tier::Two,
    homepage: "https://openclaw.ai/",
    provider_docs: "https://docs.openclaw.ai/gateway/config-tools/custom-providers",
    alternative: None,
    unsupported_reason: None,
};

/// The variable the `Env` placement's provider files name.
pub const KEY_VARIABLE: &str = "KENARI_OPENCLAW_KEY";

/// The files OpenClaw reads, from the environment the way OpenClaw resolves it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    /// The active config file.
    config: PathBuf,
}

fn layout(home: &Path, get: impl Fn(&str) -> Option<String>) -> Layout {
    let base = get("OPENCLAW_HOME")
        .map(|h| expand_home(&h, home))
        .unwrap_or_else(|| home.to_path_buf());
    let state = match (get("OPENCLAW_STATE_DIR"), get("OPENCLAW_PROFILE")) {
        (Some(dir), _) => expand_home(&dir, &base),
        (None, Some(profile)) if profile != "default" => base.join(format!(".openclaw-{profile}")),
        _ => base.join(".openclaw"),
    };
    let config = match get("OPENCLAW_CONFIG_PATH") {
        Some(path) => expand_home(&path, &base),
        None => state.join("openclaw.json"),
    };
    Layout { config }
}

impl Harness for OpenClaw {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let at = layout(probe.home(), |name| env(probe, name));
        let mut detection = Detection {
            config_paths: vec![at.config.clone()],
            ..Detection::default()
        };
        let mut own_provider = false;
        let syntax = match detection.read(probe, &at.config) {
            None => "absent",
            Some(text) => match kenari_edit::parse(Format::Jsonc, &text) {
                Ok(value) => {
                    // A provider named like ours that has more than the include in it: see
                    // [`own_provider_error`].
                    own_provider = value["models"]["providers"][PROVIDER_ID]
                        .as_object()
                        .is_some_and(|p| p.keys().any(|k| k != "$include"));
                    "jsonc"
                }
                Err(_) => "json5",
            },
        };
        detection.extra = json!({"syntax": syntax, "own_provider": own_provider});
        let Some(binary) = probe.which("openclaw") else {
            return detection;
        };
        if let Some(output) = probe.output(&binary, &["--version"], SMALL_OUTPUT) {
            (detection.version, detection.version_raw) = parse_version(&output.text);
        }
        detection.installed = true;
        detection.binary = Some(binary);
        detection
    }

    /// The module and its smoke (`docs/smoke/openclaw.md`) ran against 2026.9.9. The first
    /// canary on GitHub (run 38130750154, 2026-10-11, Linux and macOS) ran 2026.10.1, and the
    /// nightly canary of 2026-12-04 ran 2026.12.2 through every step once `.openclaw/client/`
    /// was recognized as OpenClaw's own state, so the range reaches 2026.13.0 (the rule of
    /// `docs/release.md`, item 8).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2026.9.0, <2026.13.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::OwnedFile, Strategy::PatchedFile]
    }

    fn options(&self) -> OptionSchema {
        preset_options()
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Literal, KeyPlacement::Env(KEY_VARIABLE)]
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        if !self.key_placements().contains(&cx.placement) {
            return Err(refuse_placement(META.name));
        }
        let shared = &cx.shared;
        let at = layout(shared.home, |name| shared.env(name).map(str::to_string));
        cx.detection
            .refuse_if_unread(&[at.config.as_path()], "where to add its providers")?;
        if cx.detection.extra["syntax"] == "json5" {
            return Err(json5_error(&at.config));
        }
        if cx.detection.extra["own_provider"] == true {
            return Err(own_provider_error(&at.config));
        }
        let dir = at.config.parent().unwrap_or(Path::new("."));
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_: &ModelSpec| CHAT_FIRST.to_vec(),
            &[],
        )?;
        let key = match cx.placement {
            KeyPlacement::Env(variable) => format!("${{{variable}}}"),
            _ => KEY_PLACEHOLDER.to_string(),
        };

        let mut plan = InstallPlan::default();
        if !selection.picked.is_empty() {
            let path = dir.join(PROVIDER_FILE);
            plan.ops.push(Op::WriteOwnedFile {
                path: path.clone(),
                contents: pretty(&render_provider(shared, &selection.picked, &key)),
                mode: None,
            });
            if cx.placement == KeyPlacement::Literal {
                plan.secret_copies.push(SecretCopy {
                    path,
                    description: "the Kenari key for OpenClaw, in its Kenari provider file".into(),
                });
            }
            // The user's file last: it never names a file that is not there yet.
            plan.ops.push(Op::Patch {
                path: at.config.clone(),
                format: Format::Jsonc,
                edits: vec![Edit::Merge {
                    pointer: format!("/models/providers/{PROVIDER_ID}"),
                    value: json!({"$include": format!("./{PROVIDER_FILE}")}),
                }],
                create_if_missing: true,
                volatile: Vec::new(),
            });
        }
        if let KeyPlacement::Env(variable) = cx.placement {
            plan.env_key = Some(EnvKey {
                variable: variable.to_string(),
            });
        }
        if selection.picked.is_empty() {
            plan.notices.push(empty_list_notice(META.name));
        } else {
            plan.notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "choose a Kenari model in OpenClaw with: openclaw models set kenari/{} (or openclaw agent --model kenari/<id>). A gateway that is already running reads openclaw.json by itself; if the models do not appear, run: openclaw daemon restart",
                    selection.picked[0].0.id
                ),
            ));
        }
        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let origin = cx.gateway.origin();
        let steps = vec![
            "OpenClaw reads custom providers from models.providers in ~/.openclaw/openclaw.json (JSON5; OPENCLAW_CONFIG_PATH moves it). Add Kenari like this (api \"openai-completions\" with baseUrl <origin>/v1; a model served over another wire sets its own api and baseUrl, \"anthropic-messages\" with baseUrl <origin>, \"openai-responses\" with <origin>/v1):".to_string(),
            format!(
                "  {{ models: {{ providers: {{ kenari: {{ baseUrl: \"{origin}/v1\", apiKey: \"${{{KEY_VARIABLE}}}\", api: \"openai-completions\", models: [{{ id: \"glm-5-2\", name: \"GLM 5.2\", contextWindow: 200000 }}] }} }} }} }} }}"
            ),
            format!("Put {KEY_VARIABLE}=<a key made for OpenClaw> in ~/.openclaw/.env (or the gateway service's environment: a service does not see a shell's exports), then run: openclaw models set kenari/glm-5-2"),
            "With a long model list, keep the provider in its own file and include it: { models: { providers: { kenari: { $include: \"./kenari-provider.json\" } } } }. The file must sit in the same directory as openclaw.json. kenari setup openclaw --persist does exactly that, and holds a separate per-tool key you can revoke at any time.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                (
                    "OpenClaw custom providers".into(),
                    META.provider_docs.into(),
                ),
                (
                    "OpenClaw environment".into(),
                    "https://docs.openclaw.ai/help/environment".into(),
                ),
            ],
        }
    }
}

/// The provider's id in `models.providers`, and the owned file that holds it.
const PROVIDER_ID: &str = "kenari";
const PROVIDER_FILE: &str = "kenari-provider.json";

fn json5_error(config: &Path) -> PlanError {
    PlanError::Invalid(format!(
        "{} is written in JSON5 (unquoted keys or single-quoted strings), which kenari cannot edit in place and give back byte for byte. Nothing was changed. Save the file as JSON with comments (kenari keeps comments and trailing commas) and run kenari again, or add the provider yourself: put \"$include\": \"./{PROVIDER_FILE}\" under models.providers.{PROVIDER_ID} and write the provider in that file (fields: {})",
        config.display(),
        META.provider_docs
    ))
}

/// OpenClaw merges the keys written next to an `$include` *over* the included file's, and
/// merges the `models` lists. A provider of the person's own called `kenari`, with a `baseUrl`
/// (observed on 2026.9.9: theirs wins, the models of both are listed, and the `apiKey` of ours
/// is used) would send the Kenari key to their address. So kenari does not write the include
/// next to keys that are not its own, at setup and at every sync after.
fn own_provider_error(config: &Path) -> PlanError {
    PlanError::Invalid(format!(
        "{} already has a provider called {PROVIDER_ID} with keys of its own. OpenClaw merges those over the file kenari would include, so the Kenari key could be sent to the address you wrote there. Rename your provider (for example {PROVIDER_ID}-mine) or remove it, then run kenari again. Nothing was changed",
        config.display()
    ))
}

/// The body of the owned provider file: Chat Completions by default, and a model on another
/// wire says so itself.
fn render_provider(
    shared: &SharedCx<'_>,
    picked: &[(&ModelSpec, Protocol)],
    api_key: &str,
) -> Value {
    json!({
        "baseUrl": shared.gateway.base_url(DEFAULT_WIRE.0, DEFAULT_WIRE.2),
        "apiKey": api_key,
        "api": DEFAULT_WIRE.1,
        "models": picked
            .iter()
            .map(|(m, p)| render_model(shared, m, *p))
            .collect::<Vec<_>>(),
    })
}

/// The wire the provider speaks unless a model says otherwise: protocol, OpenClaw's name for
/// it, and the style of its base URL.
const DEFAULT_WIRE: (Protocol, &str, UrlStyle) =
    (Protocol::OpenAiChat, "openai-completions", UrlStyle::V1);

/// OpenClaw's `api` for a wire and the base URL it wants.
fn wire(protocol: Protocol) -> (&'static str, UrlStyle) {
    match protocol {
        Protocol::OpenAiChat => ("openai-completions", UrlStyle::V1),
        Protocol::OpenAiResponses => ("openai-responses", UrlStyle::V1),
        Protocol::AnthropicMessages => ("anthropic-messages", UrlStyle::Root),
    }
}

/// One `models` entry. Only what the catalog publishes: a missing context or output limit is
/// left out (OpenClaw fills its own), a model with no modalities is text only, and
/// `reasoning` is set only for a model that says it reasons.
fn render_model(shared: &SharedCx<'_>, spec: &ModelSpec, protocol: Protocol) -> Value {
    let mut model = serde_json::Map::new();
    model.insert("id".into(), json!(spec.id));
    model.insert("name".into(), json!(inert_for(META.id).display(spec)));
    if reasons(spec) == Some(true) {
        model.insert("reasoning".into(), json!(true));
    }
    let input = if takes_images(spec) {
        json!(["text", "image"])
    } else {
        json!(["text"])
    };
    model.insert("input".into(), input);
    if let Some(context) = published(spec.context) {
        model.insert("contextWindow".into(), json!(context));
    }
    if let Some(max) = published(spec.max_output) {
        model.insert("maxTokens".into(), json!(max));
    }
    if protocol != DEFAULT_WIRE.0 {
        let (api, style) = wire(protocol);
        model.insert("api".into(), json!(api));
        model.insert(
            "baseUrl".into(),
            json!(shared.gateway.base_url(protocol, style)),
        );
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
