//! Cline for VS Code. DESIGN.md §13: PatchedFile `~/.cline/data/settings/providers.json`, the
//! child key as a literal in it (docs/m4-spec.md D3).
//!
//! # Facts, checked against Cline 4.1.23 / CLI 3.0.70
//!
//! Source read at `cline/cline` `bf71bf7` (2026-10-09) and the real `cline@3.0.70` CLI run
//! (docs/smoke/cline-vscode.md). The extension and the CLI use the same SDK (`@cline/core`
//! 0.0.92) and so the same file; the extension itself could not be run on this host (no editor).
//!
//! - One file holds every provider, the key included: `<data dir>/settings/providers.json`,
//!   `{"version": 1, "lastUsedProvider": "<id>", "modes": {}, "providers": {"<id>": {"settings":
//!   {...}, "updatedAt": "<ISO>", "tokenSource": "manual"}}}`, written 0600 by Cline through a
//!   temp file and rename. `cline auth kenari -k KEY -m MODEL` produced exactly this shape,
//!   with `"provider": "kenari", "apiKey", "model"` in `settings`.
//! - The extension's data directory is `CLINE_DATA_DIR`, else `CLINE_DIR/data`, else
//!   `~/.cline/data`, from the editor's own environment (`apps/vscode/src/shared/storage/
//!   storage-context.ts`), and it opens `<data>/settings/providers.json` explicitly
//!   (`apps/vscode/src/sdk/provider-migration.ts`). `CLINE_PROVIDER_SETTINGS_PATH` is the CLI's
//!   (`sdk/packages/shared/src/storage/paths.ts`): the extension does not read it, so kenari does
//!   not follow it (M4-22; it warns when it is set). A shell's `CLINE_DIR` reaches the extension
//!   only if the editor was started from that shell; kenari follows it when it is absolute and
//!   says so in a note, and ignores a relative one (the editor's working directory is unknown).
//! - **Cline discards the whole file when anything in it fails its schema**
//!   (`ProviderSettingsManager.read` falls back to an empty state, which is the same as being
//!   logged out of every provider). So nothing is written that the schema may refuse: only the
//!   three capability names it lists, positive limits, the seven reasoning levels, an ISO
//!   `updatedAt`. [`crate::cline::describe_model`] is the one renderer of those fields, shared
//!   with the CLI launch, which smoked them.
//! - `kenari` is a provider Cline already knows (OpenAI-compatible, default base
//!   `https://kenari.id/v1`, a bundled model list that lags the live catalog). The entry sets
//!   `baseUrl` to the gateway kenari is configured for (the same address in production), the
//!   chosen `model` and its limits. Cline's model picker for the provider still shows its
//!   bundled list; the model that kenari writes is used whether the list has it or not.
//! - There is no way to refer to a variable in this file, which is why the key is a literal.
//!
//! # What the plan does
//!
//! `version` and `lastUsedProvider` are set (Kenari becomes the active provider, and `remove`
//! gives back the one the person had). `providers.kenari.settings` is set whole (M4-19): Cline
//! ships `kenari` as a provider, so the person may already have settings for another Kenari
//! model there, and a merge that writes only what the chosen model publishes would leave that
//! model's `maxTokens`, `contextWindow` and `reasoning` under the new model's name (a merge
//! cannot take a key out). The entry is the key, the model, the base URL, the published limits and
//! the capabilities, plus every other key the person had there (`timeout`, headers), carried over
//! and volatile (theirs to change); `remove` gives the original settings back. With no model chosen
//! the entry is merged as before (key and base URL only) and the person's model and limits stay. `updatedAt` is the epoch:
//! Cline only displays it, and a clock value would make every `sync` rewrite the file.
//! `updatedAt` is also the one volatile key (M4-1): the CLI saves the entry on every run and the
//! extension whenever the provider or model is changed, each time setting `updatedAt` to the clock
//! (docs/smoke/cline-vscode.md), so the plan marks `/providers/kenari/updatedAt` and a change to it
//! is not drift: `sync` writes the epoch again, `remove` gives back the person's own stamp. Nothing
//! else in the entry is rewritten by a run (the smoke compared the file byte for byte but the stamp).
//! The entry carries no `X-Kenari-Client` header (M4-5): the child key's label already names the tool
//! and host, and a version in the file would make every kenari upgrade rewrite it.
//! When no model is chosen the entry names none, and Cline starts on its own default for the
//! provider, which a notice says; `kenari configure cline-vscode` chooses one.

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Edit, Format, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, NoticeLevel, Op, OptionSchema, OptionSpec, PlanError, Probe, SecretCopy,
    SharedCx, Strategy, Tier, KEY_PLACEHOLDER,
};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use crate::cline::{describe_model, resolve_effort};
use crate::common::notice;
use crate::gwmodel::{base_url, select, tool_notice};
use crate::persist::{dir_var, path_notices, record_path_notes, relative_dir_note, DirVar};
use crate::vscode;

pub struct ClineVsCode;

/// The extension's id in the VS Code marketplace and Open VSX.
const EXTENSION: &str = "saoudrizwan.claude-dev";

/// The id the provider is stored and selected under: a provider Cline knows by this name.
const PROVIDER_ID: &str = "kenari";

/// What `detect` leaves in `Detection::extra`: the person's `providers.kenari.settings`.
const EARLIER: &str = "earlier_settings";

/// A JSON Pointer reference token (RFC 6901).
fn escape_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// The pointer of every scalar inside `value` (M4-33: a volatile pointer addresses a scalar, never
/// an object or a list, which would hide each edit inside it). An empty object or list has no
/// scalar and adds none.
fn scalar_leaves(pointer: &str, value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                scalar_leaves(&format!("{pointer}/{}", escape_token(key)), inner, out);
            }
        }
        Value::Array(items) => {
            for (i, inner) in items.iter().enumerate() {
                scalar_leaves(&format!("{pointer}/{i}"), inner, out);
            }
        }
        _ => out.push(pointer.to_string()),
    }
}

/// The settings keys that describe the model: whatever of these kenari does not write for the model
/// it chooses is not that model's, so an earlier value is dropped, not carried over.
const MODEL_FIELDS: [&str; 4] = ["maxTokens", "contextWindow", "capabilities", "reasoning"];

/// Cline only displays `updatedAt`, so kenari does not stamp it (see the module doc).
const NOT_STAMPED: &str = "1970-01-01T00:00:00.000Z";

static META: Meta = Meta {
    id: "cline-vscode",
    name: "Cline (VS Code)",
    aliases: &["cline-ide"],
    kind: Kind::Extension,
    lifecycle: Lifecycle::Active,
    tier: Tier::Two,
    homepage: "https://cline.bot",
    provider_docs:
        "https://github.com/cline/cline/blob/main/docs/provider-config/openai-compatible.mdx",
    alternative: None,
    unsupported_reason: None,
};

/// `providers.json` the way the **extension** resolves it (M4-22), and what to tell the person
/// about the environment that moved it, or that kenari left alone.
///
/// The extension builds its settings manager with an explicit `<data dir>/settings/providers.json`
/// (`apps/vscode/src/sdk/provider-migration.ts`), the data directory being `CLINE_DATA_DIR`, else
/// `CLINE_DIR` + `/data`, else `~/.cline/data` (`apps/vscode/src/shared/storage/storage-context.ts`,
/// `resolveDataDir`: the editor's own `process.env`). So those two are followed when they are
/// absolute; `CLINE_PROVIDER_SETTINGS_PATH` is the CLI's (`sdk/packages/shared/src/storage/paths.ts`,
/// `resolveProviderSettingsPath`) and the extension never reads it, so it is not followed. A
/// shell's variable reaches the extension only if the editor was started from that shell, which
/// kenari cannot know, hence the notes. A relative value would be resolved against the editor's
/// working directory: ignored, with a warning.
fn settings_file(
    os: Os,
    env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
) -> (PathBuf, Vec<(NoticeLevel, String)>) {
    let mut notes = Vec::new();
    let default = home.join(".cline/data");
    let mut moved_by = None;
    let mut data = None;
    for (name, tail) in [("CLINE_DATA_DIR", ""), ("CLINE_DIR", "data")] {
        match dir_var(os, env, name) {
            DirVar::Unset => {}
            DirVar::Relative(value) => {
                notes.push(relative_dir_note(name, &value, "~/.cline/data"));
            }
            DirVar::Absolute(dir) => {
                if data.is_none() {
                    data = Some(if tail.is_empty() { dir } else { dir.join(tail) });
                    moved_by = Some(name);
                }
            }
        }
    }
    let data = data.unwrap_or(default);
    let file = data.join("settings/providers.json");
    if let Some(name) = moved_by {
        notes.push((
            NoticeLevel::Info,
            format!(
                "your shell sets {name}, which the Cline extension reads from the environment of the editor, so kenari wrote {}. An editor started from a launcher or the dock without it reads ~/.cline/data/settings/providers.json instead",
                file.display()
            ),
        ));
    }
    if let Some(path) = env("CLINE_PROVIDER_SETTINGS_PATH")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        if Path::new(&path) != file {
            notes.push((
                NoticeLevel::Warning,
                format!(
                    "CLINE_PROVIDER_SETTINGS_PATH ({path}) is the Cline CLI's: the VS Code extension does not read it, so kenari wrote {} instead",
                    file.display()
                ),
            ));
        }
    }
    (file, notes)
}

impl Harness for ClineVsCode {
    fn meta(&self) -> &'static Meta {
        &META
    }

    /// Installed when the extension is in an editor's list. The CLI or the data directory
    /// alone is not the extension: the CLI is `cline`, which kenari runs; the file it shares
    /// is only patched for a person who has the extension.
    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let found = vscode::find_extension(probe, EXTENSION);
        let (file, notes) = settings_file(probe.os(), &|n| probe.env(n), probe.home());
        let mut detection = Detection {
            installed: !found.is_empty(),
            version: found.first().and_then(|f| f.version.clone()),
            config_paths: vec![file.clone()],
            ..Detection::default()
        };
        record_path_notes(&mut detection, &notes);
        // The settings the person already has for `kenari` (M4-19): a plan that writes only what
        // the chosen model publishes would leave the limits of the model before it under the new
        // model's name, so the install has to know what is there.
        if let Some(text) = detection.read(probe, &file) {
            if let Ok(doc) = kenari_edit::parse(Format::Json, &text) {
                if let Some(own) = doc["providers"][PROVIDER_ID]["settings"].as_object() {
                    detection.extra[EARLIER] = json!(own);
                }
            }
        }
        detection
    }

    /// The SDK that reads the file is shared by the extension (4.1.x) and the CLI, whose
    /// 3.0.70 was run; the extension itself was not (no editor on the host).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=4.1.0, <4.2.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[Protocol::OpenAiChat]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::PatchedFile]
    }

    /// `model` and `effort`: one provider entry holds one model, so there is no small model
    /// and no preset to choose.
    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: OptionSchema::default_models()
                .specs
                .into_iter()
                .filter(|s: &OptionSpec| s.key != "small_model" && s.key != "preset")
                .collect(),
        }
    }

    /// A literal copy: `providers.json` has no reference to a variable, and the extension's
    /// own key field writes the same place.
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
        let file = cx
            .detection
            .config_paths
            .first()
            .cloned()
            .unwrap_or_else(|| {
                settings_file(
                    shared.os,
                    &|n| shared.env(n).map(str::to_string),
                    shared.home,
                )
                .0
            });
        let mut plan = InstallPlan::default();
        plan.notices.extend(path_notices(cx.detection));

        let mut settings = Map::new();
        settings.insert("provider".into(), json!(PROVIDER_ID));
        settings.insert("apiKey".into(), json!(KEY_PLACEHOLDER));
        settings.insert(
            "baseUrl".into(),
            json!(base_url(shared.gateway, Protocol::OpenAiChat)),
        );
        match shared.choices.model.as_deref() {
            Some(id) => {
                // The model must be one the catalog has and Cline can speak to.
                select(
                    shared,
                    META.name,
                    self.protocols(),
                    &|_| vec![Protocol::OpenAiChat],
                    &[("model", Some(id))],
                )?;
                let spec = shared.model(id).expect("select checked the catalog");
                settings.insert("model".into(), json!(spec.id));
                let (effort, notes) = resolve_effort(shared, spec, META.name)?;
                describe_model(&mut settings, spec, effort);
                plan.notices.extend(notes);
                plan.notices.extend(tool_notice(META.name, spec));
            }
            None => plan.notices.push(notice(
                NoticeLevel::Info,
                "no Kenari model is chosen, so Cline starts on its own default for Kenari. Choose one in Cline's model picker, or run: kenari configure cline-vscode",
            )),
        }
        if shared.catalog.is_empty() {
            plan.notices.push(notice(
                NoticeLevel::Warning,
                "the Kenari catalog has no model Cline can use (it is empty), so Cline shows its own built-in list for Kenari, which may be out of date. Run: kenari models",
            ));
        }
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Cline's active provider becomes Kenari; `kenari remove cline-vscode` puts back the one it had",
        ));

        // M4-19. With a model chosen, the entry describes that model, and a Merge cannot take a key
        // out: merged over the person's earlier Kenari settings it would keep the limits and the
        // reasoning pin of the model before under the new model's name. So the settings are set
        // whole: kenari's keys, and every other key the person has there (timeout, headers, ...)
        // carried over and left to them (volatile: an edit of it is not drift). The shape depends on
        // the choice and not on what the file holds, so a sync (which reverts to the person's
        // original and applies the plan again) writes what the setup wrote; `remove` gives the
        // original settings back. With no model chosen kenari describes none: it merges its three
        // keys and the person's model and limits stay as they are (the Cline CLI changes `model` when
        // it runs, docs/smoke/m4a-cline.sh).
        let model_chosen = settings.contains_key("model");
        let mut volatile = vec![format!("/providers/{PROVIDER_ID}/updatedAt")];
        let mut edits = vec![
            Edit::Set {
                pointer: "/version".into(),
                value: json!(1),
            },
            Edit::Set {
                pointer: "/lastUsedProvider".into(),
                value: json!(PROVIDER_ID),
            },
        ];
        if model_chosen {
            let kenaris: Vec<String> = settings.keys().cloned().collect();
            let mut whole = settings;
            if let Some(own) = cx.detection.extra[EARLIER].as_object() {
                for (key, value) in own {
                    if kenaris.contains(key) || MODEL_FIELDS.contains(&key.as_str()) {
                        continue;
                    }
                    scalar_leaves(
                        &format!("/providers/{PROVIDER_ID}/settings/{}", escape_token(key)),
                        value,
                        &mut volatile,
                    );
                    whole.insert(key.clone(), value.clone());
                }
            }
            edits.push(Edit::Merge {
                pointer: format!("/providers/{PROVIDER_ID}"),
                value: json!({
                    "updatedAt": NOT_STAMPED,
                    "tokenSource": "manual",
                }),
            });
            edits.push(Edit::Set {
                pointer: format!("/providers/{PROVIDER_ID}/settings"),
                value: Value::Object(whole),
            });
        } else {
            edits.push(Edit::Merge {
                pointer: format!("/providers/{PROVIDER_ID}"),
                value: json!({
                    "settings": Value::Object(settings),
                    "updatedAt": NOT_STAMPED,
                    "tokenSource": "manual",
                }),
            });
        }
        plan.ops.push(Op::Patch {
            path: file.clone(),
            format: Format::Json,
            edits,
            create_if_missing: true,
            // Cline saves the entry on every run and sets `updatedAt` to the clock
            // (docs/smoke/cline-vscode.md): the key is the app's, not drift (M4-1).
            volatile,
        });
        plan.secret_copies.push(SecretCopy {
            path: file,
            description: "the Kenari key for Cline, in providers.json (shared with the Cline CLI)"
                .into(),
        });
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = base_url(cx.gateway, Protocol::OpenAiChat);
        Guide {
            steps: vec![
                "Cline already lists Kenari as a provider, but its built-in model list is a snapshot from the last Cline release, so recent Kenari models are missing from it. Create an API key under API Keys in the Kenari dashboard.".into(),
                "`kenari setup cline-vscode` does the rest: it makes a key for Cline alone and merges a `kenari` entry into ~/.cline/data/settings/providers.json (the file the extension and the Cline CLI share), asking before it stores the key in plain text (mode 0600). `kenari sync cline-vscode` refreshes it and `kenari remove cline-vscode` gives the file back and revokes the key.".into(),
                format!(
                    "By hand, either in Cline's settings (API Provider: Kenari, paste the key) or in that file: under providers.kenari.settings set provider \"kenari\", apiKey, model and baseUrl \"{base}\". `cline auth kenari -k KEY` would also write it, but puts the key on a command line while it runs."
                ),
                "Cline discards the whole file when any value in it is invalid (it then looks as if you were logged out of every provider), so edit it carefully and keep a copy.".into(),
            ],
            links: vec![
                (
                    "Cline OpenAI-compatible providers".into(),
                    "https://github.com/cline/cline/blob/main/docs/provider-config/openai-compatible.mdx".into(),
                ),
                (
                    "Cline configuration".into(),
                    "https://github.com/cline/cline/blob/main/docs/getting-started/config.mdx".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

#[cfg(test)]
mod tests;
