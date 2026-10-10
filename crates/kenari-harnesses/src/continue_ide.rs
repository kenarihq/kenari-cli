//! Continue (VS Code and JetBrains extensions; frozen). DESIGN.md §13: an owned models block
//! `~/.continue/models/kenari-cli.yaml`, the child key a literal in it (docs/m4-spec.md D3).
//!
//! The module is `continue_ide` because `continue` is a Rust keyword; the harness id is
//! `continue`.
//!
//! # Facts, checked against Continue 2.0.0 (the final stable release)
//!
//! Source read at `continuedev/continue` tag `v2.0.0-vscode` (2026-06-18; `core/config` is the
//! same at `main`, 2026-07-20, the repository now read-only). The extension could not be run
//! on this host; the block was run through the extension's own config package
//! (`packages/config-yaml`, built with esbuild), docs/smoke/continue.md.
//!
//! - **Why an owned file and not an edit of `config.yaml`.** kenari's structural editor does
//!   not edit YAML (comments and anchors could not be given back), and DESIGN.md §5.6 says a
//!   YAML target is an owned file. Continue has the mechanism for it: `core/config/yaml/
//!   loadYaml.ts` collects every YAML file in `~/.continue/<type>/` (and the workspace's
//!   `.continue/<type>/`) for each block type (`models`, `rules`, `mcpServers`, `context`,
//!   `docs`, `prompts`, `data`) and injects them into whichever assistant is selected ("This is
//!   how we allow use of blocks locally"). So `~/.continue/models/kenari-cli.yaml` adds Kenari's
//!   models to the person's config without touching `config.yaml`.
//! - A block file is a config of its own: `name`, `version`, `schema: v1`, and a `models` list
//!   of the same entries `config.yaml` takes (`provider`, `model`, `apiBase`, `apiKey`, `roles`,
//!   `capabilities`, `defaultCompletionOptions`, `requestOptions`). The directory is
//!   `CONTINUE_GLOBAL_DIR` or `~/.continue` (`core/util/paths.ts`).
//! - `provider: openai` does not detect tool support or images for models whose names it
//!   does not know (`core/llm/toolSupport.ts` is a name list), so each entry says
//!   `capabilities: [tool_use, image_input]` where the catalog does; `contextLength` and
//!   `maxTokens` are not read from `/v1/models` either, so they are written from the catalog.
//! - A value can use `${{ secrets.NAME }}` and `${{ inputs.NAME }}`, which Continue resolves from
//!   the person's `.env` files and environment. Catalog text is never allowed to spell one
//!   (the display name has `$` dropped, R59).
//! - Key: a literal `apiKey` in the block. Continue can also read it from `~/.continue/.env`
//!   (`${{ secrets.NAME }}`), but kenari's editor does not edit dotenv files and writing a whole
//!   `.env` would overwrite the person's.
//! - **The Continue CLI (`cn`, 1.5.47) does not load the block**: with an empty `config.yaml`
//!   and a block in `~/.continue/models/` it answers "No model specified in headless mode", and
//!   with the same entry in `config.yaml` it reaches the gateway. A notice and the guide say so;
//!   the CLI needs the entry in `config.yaml` by hand.
//!
//! The wire is Chat Completions only: Anthropic's `apiBase` handling in Continue's code path
//! was not verified, and Chat serves every model.

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::{Modality, ModelSpec, Protocol};
use kenari_plan::{
    Depth, Detection, Format, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, NoticeLevel, Op, OptionSchema, OptionSpec, PlanError, Probe, SecretCopy,
    SharedCx, Strategy, Tier, KEY_PLACEHOLDER,
};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use crate::common::notice;
use crate::gwmodel::{base_url, inert_for, select, tool_notice, vision};
use crate::persist::{dir_var, path_notices, record_path_notes, relative_dir_note, DirVar};
use crate::vscode;

pub struct Continue;

/// The extension's id in the VS Code marketplace and Open VSX.
const EXTENSION: &str = "continue.continue";

/// The block's file name: not `kenari.yaml`, which a person who set Kenari up by hand from the
/// docs has most likely already made (an owned file never replaces one of theirs).
const BLOCK_FILE: &str = "kenari-cli.yaml";

static META: Meta = Meta {
    id: "continue",
    name: "Continue",
    aliases: &["continue-dev"],
    kind: Kind::Extension,
    lifecycle: Lifecycle::Archived,
    tier: Tier::Two,
    homepage: "https://continue.dev",
    provider_docs: "https://github.com/continuedev/continue/blob/main/docs/reference.mdx",
    alternative: None,
    unsupported_reason: None,
};

/// `CONTINUE_GLOBAL_DIR` or `~/.continue` (M4-22). Continue's own `core/util/paths.ts` reads the
/// variable from the environment of the editor's extension host, so a shell's value reaches it
/// only if the editor was started from that shell (said in a note), and resolves a relative one
/// against that process's working directory, which kenari does not know: a relative value is
/// ignored, with a warning.
fn global_dir(
    os: Os,
    env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
) -> (PathBuf, Vec<(NoticeLevel, String)>) {
    match dir_var(os, env, "CONTINUE_GLOBAL_DIR") {
        DirVar::Absolute(dir) => {
            let note = (
                NoticeLevel::Info,
                format!(
                    "your shell sets CONTINUE_GLOBAL_DIR, which Continue reads from the environment of the editor, so kenari wrote under {}. An editor started from a launcher or the dock without it reads ~/.continue instead",
                    dir.display()
                ),
            );
            (dir, vec![note])
        }
        DirVar::Relative(value) => (
            home.join(".continue"),
            vec![relative_dir_note(
                "CONTINUE_GLOBAL_DIR",
                &value,
                "~/.continue",
            )],
        ),
        DirVar::Unset => (home.join(".continue"), Vec::new()),
    }
}

impl Harness for Continue {
    fn meta(&self) -> &'static Meta {
        &META
    }

    /// Installed when the extension is in an editor's list. The CLI and `config.yaml` alone
    /// are not: the CLI does not load the block (module doc).
    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let found = vscode::find_extension(probe, EXTENSION);
        let (dir, notes) = global_dir(probe.os(), &|n| probe.env(n), probe.home());
        let mut detection = Detection {
            installed: !found.is_empty(),
            version: found.first().and_then(|f| f.version.clone()),
            config_paths: vec![dir.join("config.yaml"), dir.join("models").join(BLOCK_FILE)],
            ..Detection::default()
        };
        record_path_notes(&mut detection, &notes);
        detection
    }

    /// 2.0.0 is the final stable release; 2.1.0 is a pre-release of the same day.
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=2.0.0, <2.1.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[Protocol::OpenAiChat]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::OwnedFile]
    }

    /// `model` (the one Continue starts on) and `preset` (which models are listed).
    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: OptionSchema::default_models()
                .specs
                .into_iter()
                .filter(|s: &OptionSpec| s.key == "model" || s.key == "preset")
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
        let block = cx
            .detection
            .config_paths
            .get(1)
            .cloned()
            .unwrap_or_else(|| {
                global_dir(
                    shared.os,
                    &|n| shared.env(n).map(str::to_string),
                    shared.home,
                )
                .0
                .join("models")
                .join(BLOCK_FILE)
            });
        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_| vec![Protocol::OpenAiChat],
            &[("model", shared.choices.model.as_deref())],
        )?;
        let mut picked = selection.models();
        if picked.is_empty() && !shared.catalog.is_empty() {
            return Err(PlanError::Invalid(format!(
                "the preset selects no Kenari model {} can use, so its list would be empty. Choose another preset, or run: kenari models",
                META.name
            )));
        }
        // The chosen model first: Continue starts on the first chat model of its list.
        if let Some(id) = shared.choices.model.as_deref() {
            if let Some(at) = picked.iter().position(|m| m.id == id) {
                let chosen = picked.remove(at);
                picked.insert(0, chosen);
            }
        }

        let entries: Vec<Value> = picked.iter().map(|m| entry(shared, m)).collect();
        let document = json!({
            "name": "Kenari",
            "version": "1.0.0",
            "schema": "v1",
            "models": entries,
        });
        let contents = kenari_edit::render(Format::Yaml, &document).map_err(|e| {
            PlanError::Invalid(format!("the models block could not be written: {e}"))
        })?;

        let mut plan = InstallPlan::default();
        plan.notices.extend(path_notices(cx.detection));
        plan.ops.push(Op::WriteOwnedFile {
            path: block.clone(),
            contents,
            mode: None,
        });
        // A block with no model holds no key, so there is no copy to declare and no key to make.
        if !picked.is_empty() {
            plan.secret_copies.push(SecretCopy {
                path: block,
                description: "the Kenari key for Continue, in its models block".into(),
            });
        }
        if let Some(spec) = shared
            .choices
            .model
            .as_deref()
            .and_then(|id| shared.model(id))
        {
            plan.notices.extend(tool_notice(META.name, spec));
        }
        if picked.is_empty() {
            plan.notices.push(notice(
                NoticeLevel::Warning,
                "the Kenari catalog has no model Continue can use (it is empty), so the block lists none. Run: kenari models",
            ));
        }
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Continue is no longer maintained (its repository is read-only); this works with its final release and will not be extended",
        ));
        plan.notices.push(notice(
            NoticeLevel::Info,
            "the Continue CLI (`cn`) does not load ~/.continue/models; to use Kenari there, add the models to its config.yaml by hand (https://github.com/continuedev/continue/blob/main/docs/reference.mdx)",
        ));
        Ok(plan)
    }

    fn guide(&self, cx: &SharedCx<'_>) -> Guide {
        let base = base_url(cx.gateway, Protocol::OpenAiChat);
        Guide {
            steps: vec![
                "Continue is no longer maintained; its final release (2.0.0) keeps working.".into(),
                "`kenari setup continue` makes a key for Continue alone and writes ~/.continue/models/kenari-cli.yaml, a models block Continue adds to your config by itself (plain text, mode 0600, after you agree), with Kenari's models for your preset. `kenari sync continue` refreshes it and `kenari remove continue` deletes it and revokes the key. Your config.yaml and your own blocks are not touched.".into(),
                format!(
                    "By hand, in the extensions: create ~/.continue/models/kenari.yaml\n\nname: Kenari\nversion: 1.0.0\nschema: v1\nmodels:\n  - name: GLM 5.2\n    provider: openai\n    apiBase: {base}\n    model: glm-5-2\n    apiKey: ${{{{ secrets.KENARI_CONTINUE_KEY }}}}\n    roles: [chat, edit, apply]\n    capabilities: [tool_use, image_input]\n    defaultCompletionOptions:\n      contextLength: 200000\n\nand put KENARI_CONTINUE_KEY=<a key made for Continue> in ~/.continue/.env (the editors cannot read your shell's variables; the key is the one `kenari setup continue` makes, or one from API Keys in the Kenari dashboard, never your login key). capabilities is needed: provider openai only knows tool support and images for model names it has a list of."
                ),
                "The Continue CLI (`cn`) does not load ~/.continue/models. Put the same entry under models: in ~/.continue/config.yaml (with `apiKey: ${{ secrets.KENARI_CONTINUE_KEY }}` it reads the variable from your shell).".into(),
            ],
            links: vec![
                (
                    "Continue configuration reference".into(),
                    "https://github.com/continuedev/continue/blob/main/docs/reference.mdx".into(),
                ),
                (
                    "Continue local models, rules and tools".into(),
                    "https://github.com/continuedev/continue/blob/main/docs/guides/configuring-models-rules-tools.mdx".into(),
                ),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// One model as a `models:` entry.
fn entry(shared: &SharedCx<'_>, spec: &ModelSpec) -> Value {
    let mut model = Map::new();
    model.insert("name".into(), json!(inert_for(META.id).display(spec)));
    model.insert("provider".into(), json!("openai"));
    model.insert(
        "apiBase".into(),
        json!(base_url(shared.gateway, Protocol::OpenAiChat)),
    );
    model.insert("model".into(), json!(spec.id));
    model.insert("apiKey".into(), json!(KEY_PLACEHOLDER));
    model.insert("roles".into(), json!(["chat", "edit", "apply"]));
    let mut capabilities = Vec::new();
    if spec.tool_call != Some(false) {
        capabilities.push("tool_use");
    }
    if vision(spec) == Some(true) && spec.accepts(Modality::Image) {
        capabilities.push("image_input");
    }
    if !capabilities.is_empty() {
        model.insert("capabilities".into(), json!(capabilities));
    }
    let mut options = Map::new();
    if let Some(context) = spec.context.filter(|n| *n > 0) {
        options.insert("contextLength".into(), json!(context));
    }
    if let Some(max) = spec.max_output.filter(|n| *n > 0) {
        options.insert("maxTokens".into(), json!(max));
    }
    if !options.is_empty() {
        model.insert("defaultCompletionOptions".into(), Value::Object(options));
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
