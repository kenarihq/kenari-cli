//! Junie CLI (JetBrains). DESIGN.md §13: OwnedFile `~/.junie/models/kenari-<model>.json`.
//!
//! Verified against Junie CLI **26.10.5 (build 3579.5)**, installed headless with the
//! official `install.sh` into a throwaway HOME and run on Linux against the fake gateway
//! (`docs/smoke/junie.md`); the schema is the one in
//! <https://junie.jetbrains.com/docs/custom-llm-models.html>.
//!
//! # What Junie reads
//!
//! A custom model is one JSON file, `$JUNIE_HOME/models/<profile>.json`, and the file name
//! (without `.json`) is the profile id: `junie --model custom:<profile>`, or the Custom tab
//! of `/model`. One profile holds one model (`id`), so the plan writes one owned file per
//! model of the catalog, `kenari-<slug>.json` ([`crate::persist::slug`] makes the model id a
//! file name). Fields used: `id`, `displayName`, `providerName`, `baseUrl` (the **full**
//! endpoint URL: a base URL that stops at `/v1` is not completed), `apiType`
//! (`OpenAICompletion`, `OpenAIResponses` or `Anthropic`, the three wires Kenari serves) and
//! `maxContextLength`. Observed: all three wires arrive at `/v1/chat/completions`,
//! `/v1/responses` and `/v1/messages` with the key as `Authorization: Bearer` (also for
//! `Anthropic`, which the gateway accepts on every route).
//!
//! `JUNIE_HOME` is the only thing that moves the directory. Junie is a JVM program and
//! takes its default from the account database (`user.home`), not from `$HOME`: with `HOME`
//! pointing at a throwaway directory it still wrote `/root/.junie`. The plan therefore uses
//! `JUNIE_HOME` from the environment when it is set and `<home>/.junie` otherwise, which is
//! the same place on every normal login.
//!
//! Junie has no field for images, tools or reasoning in a profile, so the renderer has
//! nothing to say about them. A profile without `fasterModel` uses the same model for the
//! helper role.
//!
//! # The key
//!
//! Observed with 26.10.5:
//!
//! - **`apiKey` is a literal or `${NAME}`.** A literal is sent as the bearer. `${NAME}` is
//!   resolved from Junie's environment when the profile loads, and a variable that is not set
//!   fails *that profile only* (`Failed to load custom model profile 'custom:kenari-x':
//!   Environment variable 'NAME' referenced in the model profile is not set`); the other
//!   profiles still work.
//! - There is no secret store, no paste prompt and no file reference: the credential is in
//!   the profile or in the process environment.
//!
//! So the placements are `Literal` (the key in every profile file, mode 0600, one declared
//! copy per file, which is what makes a plain `junie` work from a terminal, an IDE's ACP
//! launcher or cron alike) and `Env("KENARI_JUNIE_KEY")` (the profiles say `${KENARI_JUNIE_KEY}`
//! and the person exports it; `kenari env --harness junie` prints the line). The variable is
//! not `KENARI_API_KEY`: a shell that exports the login key for kenari itself would otherwise
//! hand that key to Junie.
//!
//! # Not done here
//!
//! Junie is not launched through kenari (no router): `--model-location <dir>` would let a
//! launch plan keep the profiles out of `~/.junie`, and is the route for a later `Flags`
//! strategy. `can_launch()` is false until then.
//!
//! `junie --version` writes a two-line log into `~/.junie/logs` on every run (Junie's own
//! behaviour, also with `--help`), which detection cannot avoid: the probe does not set an
//! environment.

use std::path::{Path, PathBuf};

use kenari_core::{ModelSpec, Protocol, UrlStyle};
use kenari_plan::{
    Depth, Detection, EnvKey, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, NoticeLevel, Op, OptionSchema, PlanError, Probe, SecretCopy, SharedCx,
    Strategy, Tier, KEY_PLACEHOLDER, SMALL_OUTPUT,
};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use crate::common::{notice, parse_version};
use crate::gwmodel::{
    expand_home, inert_for, left_out_notice, pretty, published, select, CHAT_FIRST,
};
use crate::persist::{empty_list_notice, env, preset_options, refuse_placement, unique_slugs};

pub struct Junie;

static META: Meta = Meta {
    id: "junie",
    name: "Junie CLI",
    aliases: &["junie-cli"],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::Two,
    homepage: "https://junie.jetbrains.com/",
    provider_docs: "https://junie.jetbrains.com/docs/custom-llm-models.html",
    alternative: None,
    unsupported_reason: None,
};

/// The variable the `Env` placement's profiles name.
pub const KEY_VARIABLE: &str = "KENARI_JUNIE_KEY";

/// What a profile file is called: `kenari-<slug>.json`, and the profile id without `.json`.
const PREFIX: &str = "kenari-";

fn junie_home(home: &Path, get: impl Fn(&str) -> Option<String>) -> PathBuf {
    match get("JUNIE_HOME") {
        Some(dir) => expand_home(&dir, home),
        None => home.join(".junie"),
    }
}

fn api_type(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "OpenAICompletion",
        Protocol::OpenAiResponses => "OpenAIResponses",
        Protocol::AnthropicMessages => "Anthropic",
    }
}

impl Harness for Junie {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let dir = junie_home(probe.home(), |name| env(probe, name));
        let mut detection = Detection {
            config_paths: vec![dir.join("config.json")],
            ..Detection::default()
        };
        // The installer puts the program in `~/.local/bin`, which a GUI session or an
        // IDE's launcher may not have on its PATH.
        let installed = probe.home().join(".local").join("bin").join("junie");
        let Some(binary) = probe
            .which("junie")
            .or_else(|| probe.exists(&installed).then_some(installed))
        else {
            return detection;
        };
        if let Some(output) = probe.output(&binary, &["--version"], SMALL_OUTPUT) {
            (detection.version, detection.version_raw) = parse_version(&output.text);
        }
        detection.installed = true;
        detection.binary = Some(binary);
        detection
    }

    /// 26.10.5, the release the module was run against (`docs/smoke/junie.md`), bounded
    /// below the next minor.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=26.10.0, <26.11.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::OwnedFile]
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
        let dir = junie_home(shared.home, |name| shared.env(name).map(str::to_string));
        let models_dir = dir.join("models");
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_: &ModelSpec| CHAT_FIRST.to_vec(),
            &[],
        )?;
        let slugs = unique_slugs(selection.picked.iter().map(|(m, _)| m.id.as_str()));
        let key = match cx.placement {
            KeyPlacement::Env(variable) => format!("${{{variable}}}"),
            _ => KEY_PLACEHOLDER.to_string(),
        };

        let mut plan = InstallPlan::default();
        for ((spec, protocol), slug) in selection.picked.iter().zip(&slugs) {
            let path = models_dir.join(format!("{PREFIX}{slug}.json"));
            plan.ops.push(Op::WriteOwnedFile {
                path: path.clone(),
                contents: pretty(&render_profile(shared.gateway, spec, *protocol, &key)),
                mode: None,
            });
            if cx.placement == KeyPlacement::Literal {
                plan.secret_copies.push(SecretCopy {
                    path,
                    description: format!(
                        "the Kenari key for Junie, in its profile for {}",
                        spec.id
                    ),
                });
            }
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
                    "choose a Kenari model in Junie with: junie --model custom:{PREFIX}{} (or /model, Custom tab)",
                    slugs[0]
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
        let chat = cx.gateway.base_url(Protocol::OpenAiChat, UrlStyle::Full);
        let steps = vec![
            "Junie reads custom models from ~/.junie/models/<profile>.json (or $JUNIE_HOME/models). One file per model; the file name is the profile id.".to_string(),
            format!(
                "Save, for example, ~/.junie/models/kenari-glm-5-2.json: {{\"id\": \"glm-5-2\", \"providerName\": \"Kenari\", \"baseUrl\": \"{chat}\", \"apiType\": \"OpenAICompletion\", \"apiKey\": \"${{{KEY_VARIABLE}}}\"}}. baseUrl is the full endpoint: /v1/chat/completions for OpenAICompletion, /v1/responses for OpenAIResponses, /v1/messages for Anthropic."
            ),
            format!("Export a key made for Junie as {KEY_VARIABLE} (the one `kenari setup junie --persist` makes, or one from API Keys in the Kenari dashboard; or write it in apiKey), then run: junie --model custom:kenari-glm-5-2"),
            "kenari setup junie --persist writes one profile per Kenari model for you, holding a separate per-tool key you can revoke at any time.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                ("Junie custom models".into(), META.provider_docs.into()),
                (
                    "Junie environment variables".into(),
                    "https://junie.jetbrains.com/docs/environment-variables.html".into(),
                ),
            ],
        }
    }
}

/// One `models/kenari-<slug>.json`.
pub fn render_profile(
    gateway: &kenari_core::endpoint::Gateway,
    spec: &ModelSpec,
    protocol: Protocol,
    api_key: &str,
) -> Value {
    let inert = inert_for(META.id);
    let mut profile = Map::new();
    profile.insert("id".into(), json!(spec.id));
    profile.insert(
        "displayName".into(),
        json!(format!("Kenari {}", inert.display(spec))),
    );
    profile.insert("providerName".into(), json!("Kenari"));
    profile.insert(
        "baseUrl".into(),
        json!(gateway.base_url(protocol, UrlStyle::Full)),
    );
    profile.insert("apiType".into(), json!(api_type(protocol)));
    profile.insert("apiKey".into(), json!(api_key));
    if let Some(context) = published(spec.context) {
        profile.insert("maxContextLength".into(), json!(context));
    }
    Value::Object(profile)
}

#[cfg(test)]
mod tests;
