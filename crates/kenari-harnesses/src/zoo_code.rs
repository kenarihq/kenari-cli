//! Zoo Code (the Roo Code fork, VS Code extension). DESIGN.md §13: OwnedFile import JSON plus
//! PatchedFile `settings.json` key `zoo-code.autoImportSettingsPath`, the key a literal in the
//! owned file (docs/m4-spec.md D3).
//!
//! # Facts, checked against Zoo Code 3.88.0
//!
//! Source read at `Zoo-Code-Org/Zoo-Code` `09e7326` (2026-10-10); the extension itself could not
//! be run on this host (no editor). What the module writes was checked with the extension's
//! own zod schemas, built from `packages/types` (docs/smoke/zoo-code.md).
//!
//! - Zoo keeps its provider profiles in VS Code's secret storage, which an outside program
//!   cannot write. The way in is the VS Code setting `zoo-code.autoImportSettingsPath`
//!   (`src/package.json`, read in `src/utils/autoImportSettings.ts`): at **every activation**
//!   Zoo reads that file if it exists, validates each profile, and `import`s them over its
//!   own (`src/core/config/importExport.ts`): a profile of the same name is replaced whole,
//!   the others stay, `currentApiConfigName` becomes the imported one (the first valid profile
//!   when the named one is missing), and `modeApiConfigs` are merged. A path starts with `~/`
//!   (the home directory) or is absolute. The file is the export format,
//!   `{"providerProfiles": {"currentApiConfigName", "apiConfigs": {"<name>": {"id", ...}},
//!   "modeApiConfigs"}, "globalSettings": {}}`, and a profile with an invalid field is skipped
//!   with a warning, not the whole file.
//! - Kenari is a provider of its own (`apiProvider: "kenari"`, fields `kenariApiKey`,
//!   `kenariModelId`; `packages/types/src/provider-settings/kenari.ts`). Its address is built
//!   in (`KENARI_BASE_URL = https://kenari.id/v1`, `api/providers/kenari.ts`) and its model list
//!   is fetched live from `/v1/models`, so there is no catalog to render. With kenari pointed
//!   at another gateway the generic provider is used instead (`apiProvider: "openai"` with
//!   `openAiBaseUrl`, `openAiApiKey`, `openAiModelId`, `openAiCustomModelInfo`,
//!   `openAiHeaders`), which needs a model.
//! - Why only a literal key: with the import file set, a key pasted into the profile in the UI
//!   is replaced at the next start by the file's profile, so a paste placement cannot work.
//!
//! # What the plan writes
//!
//! `~/.config/zoo-code/kenari-import.json` (owned, mode 0600, the key in it: a declared secret
//! copy) and, in the `settings.json` of every editor that has the extension, the one key
//! `zoo-code.autoImportSettingsPath` set to `~/.config/zoo-code/kenari-import.json`. A setting
//! that already points at the person's own file is never replaced: the setup stops and says to
//! add the profile there or clear the setting. Zoo imports the profile into its secret
//! storage, which kenari cannot clean: after `remove` the profile `Kenari` stays in Zoo with a
//! key that has been revoked, and a notice says to delete it there.

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_core::{Modality, ModelSpec, Protocol};
use kenari_plan::{
    Depth, Detection, Edit, Format, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, NoticeLevel, Op, OptionSchema, OptionSpec, PlanError, Probe, SecretCopy,
    SharedCx, Strategy, Tier, KEY_PLACEHOLDER,
};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use crate::common::{notice, parse_jsonc};
use crate::gwmodel::{base_url, select, tool_notice};
use crate::vscode;

pub struct ZooCode;

/// The extension's id in the VS Code marketplace and Open VSX.
const EXTENSION: &str = "zoocodeorganization.zoo-code";

/// The VS Code setting that names the file Zoo imports at every start.
const SETTING: &str = "zoo-code.autoImportSettingsPath";

/// Where the owned file is, under the home directory: Zoo-scoped, outside kenari's own
/// directories, and outside `~/.roo`, which Roo and Zoo scan for rules.
const IMPORT_REL: &str = ".config/zoo-code/kenari-import.json";

/// The value of the setting: `~/` is the home directory to Zoo, and survives VS Code's
/// Settings Sync to a machine with another home.
const SETTING_VALUE: &str = "~/.config/zoo-code/kenari-import.json";

/// The name of the profile in Zoo, and its fixed id: a stable id keeps the mode assignments
/// the person makes for the profile across imports.
const PROFILE: &str = "Kenari";
const PROFILE_ID: &str = "kenari0001";

static META: Meta = Meta {
    id: "zoo-code",
    name: "Zoo Code",
    aliases: &["zoo"],
    kind: Kind::Extension,
    lifecycle: Lifecycle::Active,
    tier: Tier::Two,
    homepage: "https://zoocode.dev",
    provider_docs: "https://docs.zoocode.dev/providers/kenari",
    alternative: None,
};

fn import_file(home: &Path) -> PathBuf {
    home.join(IMPORT_REL)
}

impl Harness for ZooCode {
    fn meta(&self) -> &'static Meta {
        &META
    }

    /// Installed when the extension is in an editor's list. `extra` records, for the plan,
    /// which editors' settings files to patch and what each already holds for the setting.
    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let found = vscode::find_extension(probe, EXTENSION);
        let settings = vscode::settings_of(probe, &found);
        let mut auto_import = Map::new();
        if !found.is_empty() {
            for file in &settings {
                let current = probe
                    .read_to_string(file)
                    .and_then(|text| parse_jsonc(&text))
                    .and_then(|doc| doc.get(SETTING).cloned());
                if let Some(value) = current {
                    auto_import.insert(file.display().to_string(), value);
                }
            }
        }
        let mut config_paths = settings.clone();
        config_paths.push(import_file(probe.home()));
        Detection {
            installed: !found.is_empty(),
            version: found.first().and_then(|f| f.version.clone()),
            config_paths,
            extra: if found.is_empty() {
                Value::Null
            } else {
                json!({
                    "settings": settings.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                    "auto_import": auto_import,
                })
            },
            ..Detection::default()
        }
    }

    /// 3.88.0 (released 2026-10-10) is the release whose source the module was written
    /// against and whose schemas checked the file.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=3.88.0, <3.89.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[Protocol::OpenAiChat]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::OwnedFile, Strategy::PatchedFile]
    }

    /// Only `model`: Zoo's Kenari provider reads no small model, reasoning level or preset.
    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: OptionSchema::default_models()
                .specs
                .into_iter()
                .filter(|s: &OptionSpec| s.key == "model")
                .collect(),
        }
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Literal]
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        let shared = &cx.shared;
        if cx.placement != KeyPlacement::Literal {
            return Err(PlanError::Invalid(format!(
                "{} cannot hold the key that way",
                META.name
            )));
        }
        let import = import_file(shared.home);
        let settings = settings_files(cx);
        refuse_a_setting_that_is_theirs(cx, &settings, &import)?;

        let mut plan = InstallPlan::default();
        let model = match shared.choices.model.as_deref() {
            Some(id) => {
                select(
                    shared,
                    META.name,
                    self.protocols(),
                    &|_| vec![Protocol::OpenAiChat],
                    &[("model", Some(id))],
                )?;
                let spec = shared.model(id).expect("select checked the catalog");
                plan.notices.extend(tool_notice(META.name, spec));
                Some(spec)
            }
            None => None,
        };
        let profile = if shared.gateway.origin() == Gateway::default_gateway().origin() {
            kenari_profile(model)
        } else {
            let spec = model.ok_or(PlanError::NeedsModel {
                id: META.id,
                name: META.name,
            })?;
            openai_profile(shared, cx.detection, spec)
        };
        if model.is_none() {
            plan.notices.push(notice(
                NoticeLevel::Info,
                "no Kenari model is chosen, so Zoo Code starts on its own default for Kenari. Choose one in Zoo Code, or run: kenari configure zoo-code",
            ));
        }
        if shared.catalog.is_empty() {
            plan.notices.push(notice(
                NoticeLevel::Warning,
                "the Kenari catalog has no model Zoo Code can use (it is empty); Zoo Code lists the models of the gateway itself. Run: kenari models",
            ));
        }
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Reload the editor window (Developer: Reload Window) so Zoo Code imports the Kenari profile",
        ));
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Zoo Code imports the file every time the editor starts and makes the Kenari profile its current one; clear the setting zoo-code.autoImportSettingsPath, or run: kenari remove zoo-code, to stop that",
        ));
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Zoo Code keeps the imported profile in the editor's secret storage, which kenari cannot clean: after `kenari remove zoo-code` the profile Kenari stays in Zoo Code with a revoked key, delete it in Zoo Code > Settings > Providers",
        ));

        let document = json!({
            "providerProfiles": {
                "currentApiConfigName": PROFILE,
                "apiConfigs": { PROFILE: profile },
            },
            "globalSettings": {},
        });
        plan.ops.push(Op::WriteOwnedFile {
            path: import.clone(),
            contents: serde_json::to_string_pretty(&document).expect("a JSON value serializes")
                + "\n",
            mode: None,
        });
        for file in settings {
            plan.ops.push(Op::Patch {
                path: file,
                format: Format::Jsonc,
                edits: vec![Edit::Set {
                    pointer: format!("/{SETTING}"),
                    value: json!(SETTING_VALUE),
                }],
                create_if_missing: true,
            });
        }
        plan.secret_copies.push(SecretCopy {
            path: import,
            description: "the Kenari key for Zoo Code, in the file it imports its Kenari profile from"
                .into(),
        });
        Ok(plan)
    }

    fn guide(&self, _cx: &SharedCx<'_>) -> Guide {
        Guide {
            steps: vec![
                "Zoo Code lists Kenari as a provider: Settings > Providers > Kenari, paste a key from API Keys in the Kenari dashboard, and choose a model (the list is fetched live from Kenari).".into(),
                "`kenari setup zoo-code` does it from a file instead: it makes a key for Zoo Code alone, writes it with a Kenari profile to ~/.config/zoo-code/kenari-import.json (plain text, mode 0600, after you agree) and sets zoo-code.autoImportSettingsPath in your editor's settings.json to that file. Reload the editor window afterwards; Zoo Code imports the file every time it starts and makes the Kenari profile its current one. `kenari sync zoo-code` refreshes the file and `kenari remove zoo-code` takes the file and the setting away and revokes the key.".into(),
                "Zoo Code keeps the imported profile in the editor's secret storage. After a remove, delete the profile Kenari under Settings > Providers in Zoo Code.".into(),
                "If zoo-code.autoImportSettingsPath already points at a file of yours, kenari will not replace it: add a Kenari profile to that file (apiProvider \"kenari\", kenariApiKey, kenariModelId) or clear the setting, then run the setup again.".into(),
            ],
            links: vec![
                ("Zoo Code Kenari provider".into(), "https://docs.zoocode.dev/providers/kenari".into()),
                ("Zoo Code settings management".into(), "https://docs.zoocode.dev/features/settings-management".into()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The settings files to patch: those detection named (one per editor that has Zoo), else
/// VS Code's own.
fn settings_files(cx: &InstallCx<'_>) -> Vec<PathBuf> {
    let named: Vec<PathBuf> = cx
        .detection
        .extra
        .get("settings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(PathBuf::from)
        .collect();
    if !named.is_empty() {
        return named;
    }
    let shared = &cx.shared;
    vec![vscode::settings_file(
        shared.os,
        shared.home,
        &|n| shared.env(n).map(str::to_string),
        &vscode::EDITORS[0],
    )]
}

/// Stop when a settings file already points `zoo-code.autoImportSettingsPath` somewhere that
/// is not the file kenari makes: replacing it would stop Zoo importing the person's own file.
fn refuse_a_setting_that_is_theirs(
    cx: &InstallCx<'_>,
    settings: &[PathBuf],
    import: &Path,
) -> Result<(), PlanError> {
    let current = cx.detection.extra.get("auto_import");
    for file in settings {
        let Some(value) = current
            .and_then(|c| c.get(file.display().to_string()))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let value = value.trim();
        // Zoo skips the import for a blank path, so a blank one is nobody's file.
        if value.is_empty() || value == SETTING_VALUE || Path::new(value) == import {
            continue;
        }
        return Err(PlanError::Invalid(format!(
            "{} already sets {SETTING} to {value}, a file of yours, and kenari will not replace it. Add a Kenari profile to that file (apiProvider \"kenari\", kenariApiKey, kenariModelId; https://docs.zoocode.dev/features/settings-management describes the format), or clear the setting, then run: kenari setup zoo-code",
            file.display()
        )));
    }
    Ok(())
}

/// The profile for Zoo's own Kenari provider.
fn kenari_profile(model: Option<&ModelSpec>) -> Value {
    let mut profile = Map::new();
    profile.insert("id".into(), json!(PROFILE_ID));
    profile.insert("apiProvider".into(), json!("kenari"));
    profile.insert("kenariApiKey".into(), json!(KEY_PLACEHOLDER));
    if let Some(spec) = model {
        profile.insert("kenariModelId".into(), json!(spec.id));
    }
    Value::Object(profile)
}

/// The profile for the generic OpenAI-compatible provider, for a gateway other than the
/// production one.
fn openai_profile(shared: &SharedCx<'_>, detection: &Detection, spec: &ModelSpec) -> Value {
    let mut profile = Map::new();
    profile.insert("id".into(), json!(PROFILE_ID));
    profile.insert("apiProvider".into(), json!("openai"));
    profile.insert(
        "openAiBaseUrl".into(),
        json!(base_url(shared.gateway, Protocol::OpenAiChat)),
    );
    profile.insert("openAiApiKey".into(), json!(KEY_PLACEHOLDER));
    profile.insert("openAiModelId".into(), json!(spec.id));
    // `contextWindow` and `supportsPromptCache` are required by Zoo's schema: a model with no
    // published context window gets no custom info and Zoo's defaults.
    if let Some(context) = spec.context.filter(|n| *n > 0) {
        let mut info = Map::new();
        if let Some(max) = spec.max_output.filter(|n| *n > 0) {
            info.insert("maxTokens".into(), json!(max));
        }
        info.insert("contextWindow".into(), json!(context));
        info.insert(
            "supportsImages".into(),
            json!(spec.accepts(Modality::Image)),
        );
        info.insert("supportsPromptCache".into(), json!(false));
        profile.insert("openAiCustomModelInfo".into(), Value::Object(info));
    }
    let headers = shared.attribution_headers(META.id, detection);
    if !headers.is_empty() {
        let map: Map<String, Value> = headers.into_iter().map(|(k, v)| (k, json!(v))).collect();
        profile.insert("openAiHeaders".into(), Value::Object(map));
    }
    Value::Object(profile)
}

#[cfg(test)]
mod tests;
