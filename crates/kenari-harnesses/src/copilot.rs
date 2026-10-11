//! GitHub Copilot in VS Code. DESIGN.md §13: PatchedFile `chatLanguageModels.json` (vendor
//! `customendpoint`), the key a literal `Authorization` header copy (with consent) or a paste.
//!
//! Read against VS Code **1.141** (`microsoft/vscode` at the commit of 2026-10-10; stable
//! 1.141.0 was released 2026-10-07): `src/vs/workbench/contrib/chat/common/languageModels.ts`,
//! `.../browser/languageModelsConfigurationService.ts`, `extensions/copilot/package.json` (the
//! `customendpoint` vendor schema) and `extensions/copilot/src/extension/byok/vscode-node/`.
//! VS Code was **not run**: the Copilot chat is a window, and a Custom Endpoint needs the
//! extension host, a profile and the chat view. `docs/smoke/copilot-vscode.md` says what was
//! and was not checked; the file-level canary is what the spec asks of a GUI-only target.
//!
//! # What VS Code reads
//!
//! `chatLanguageModels.json` in the user-data directory of the build (`Code`,
//! `Code - Insiders`, `VSCodium`): `~/.config/<build>/User` on Linux (`$XDG_CONFIG_HOME`),
//! `~/Library/Application Support/<build>/User` on macOS, `%APPDATA%\<build>\User` on Windows.
//! Every build **that has Copilot Chat installed** gets the group (M4-16, M4-45; a build with only a
//! user directory, or only what an uninstalled extension left, is skipped with a note: a copy of the
//! key there would serve no app the person uses). `detect` sees the extension two ways: the build's
//! `extensions.json` lists `github.copilot-chat`, or the application itself holds it. A
//! `chatLanguageModels.json`, a `User/globalStorage/github.copilot-chat` directory or a user
//! directory alone does **not** count: they stay behind when the extension or the editor is
//! removed. Since 1.141 Microsoft's VS Code ships it built in: the 1.141.0 Linux tarball has
//! `resources/app/extensions/copilot/package.json` (its `product.json` names `GitHub.copilot-chat`
//! among the built-in extensions), so `detect` looks for that file beside the `code` binary
//! (through its links: `/usr/bin/code` to `<root>/bin/code`, and on macOS `<bundle>/Contents/Resources/app/bin/code`)
//! and in the packages' usual places. VSCodium does not ship Copilot Chat. When no build
//! has it, Copilot is not installed and `setup` says so; a named profile has its own copy under `User/profiles/<id>/`, which is the person's
//! (the default profile is the file edited). The file is a JSON array of provider *groups*;
//! the Custom Endpoint group is `{ name, vendor: "customendpoint", apiKey?, apiType?, models }`
//! and a model is `{ id, name, url, apiType, toolCalling, vision, contextWindow or
//! maxInputTokens, maxOutputTokens, thinking, supportsReasoningEffort, reasoningEffortFormat,
//! requestHeaders }` (required: `id name url toolCalling vision maxOutputTokens`). The
//! group's `apiKey` is not required by the schema.
//!
//! - `url` is the **full endpoint** when it contains `/chat/completions`, `/responses` or
//!   `/messages` (`resolveCustomEndpointUrl`), so each model carries `<origin>/v1/<path>` and its
//!   `apiType` (`chat-completions`, `responses`, `messages`), one group serving all three wires.
//! - A provider-level `url` would make VS Code ask the endpoint for `GET {url}/models`, but the
//!   Custom Endpoint provider does not override `resolveModelCapabilities`, so what it finds
//!   has no capabilities and is skipped (`abstractLanguageModelChatProvider.ts`). Always an
//!   explicit `models` array, which `sync` refreshes.
//! - `contextWindow` replaces `maxInputTokens` (the input limit is `contextWindow -
//!   maxOutputTokens`), so a model with unknown limits gets `128000` and `16384`, stated in a
//!   notice, and an output limit not below the window is halved.
//! - A model without `toolCalling` is hidden from the agent picker, so the flag is the
//!   catalog's `tool_call` (unknown: true).
//!
//! # The key, and why `Literal` comes first
//!
//! `apiKey` is a *secret property*: VS Code stores the key in its secret storage (the OS
//! keyring behind `ISecretStorageService`) and writes a reference, `${input:chat.lm.secret.<hash>}`,
//! into the group. A literal in `apiKey` is read as the *name* of a secret
//! (`decodeSecretKey` takes the text after the first `:` minus its last character), finds none
//! and resolves to nothing, so a file-only writer cannot set `apiKey`. Two ways remain:
//!
//! - **`Literal`: a header.** `CustomEndpointOAIEndpoint` lets a model's `requestHeaders` carry
//!   `Authorization` (it overrides the reserved list for this vendor), and any such header
//!   suppresses the default one (`x-api-key` on `messages`, `Authorization: Bearer` on the
//!   others). So each model gets `requestHeaders: { "Authorization": "Bearer <child key>" }`,
//!   the key is in the file in plain text (mode 0600, one declared copy per build), and the
//!   gateway accepts Bearer on every route. The language-model file is not one of the resources
//!   Settings Sync uploads (`userDataSync/common` has no such resource).
//! - **`Paste`: VS Code's secret storage.** The plan writes no key; the person runs
//!   `Chat: Manage Language Models`, opens the group and chooses *Update API Key*. But that
//!   action writes `apiKey` into the group, which is kenari's whole element (it is upserted by
//!   `name`), so the next `sync` or `remove` reports that one added key as an edit inside
//!   kenari's keys and stops (`--force` replaces the group and drops the reference, so the key
//!   must be pasted again). The spec made the paste the default; because of this the order is
//!   `[Literal, Paste]`: a person who agrees to the copy gets a group VS Code never touches
//!   again, and one who declines gets the paste with that caveat in the plan.
//!
//! The group never carries the key outside `requestHeaders`: no `apiKey`, and a `${apiKey}`
//! interpolation in a header would be the secret-storage key the person pasted, not ours.
//!
//! # Not done here
//!
//! The deprecated `customoai` vendor, the old `github.copilot.chat.customOAIModels` setting,
//! inline completions (BYOK does not cover them), Copilot Business's organization policy
//! ("Bring Your Own Language Model Key in VS Code" must be on; the guide says so), and
//! `chat.utilityModel`, which a signed-out BYOK session needs for titles and commit messages.
//!
//! Volatile keys (M4-1): none. The group is an element of an array, which a volatile pointer cannot name; VS Code
//! writes into it only when the person pastes the key (an `apiKey` reference), which is an edit of kenari's entry
//! that `sync` reports, not a routine rewrite (docs/smoke/copilot-vscode.md).

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use kenari_plan::{
    Depth, Detection, Edit, Format, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, NoticeLevel, Op, OptionSchema, PasteKey, PlanError, Probe, SecretCopy,
    SharedCx, Strategy, Tier, KEY_PLACEHOLDER, SMALL_OUTPUT,
};
use semver::{Version, VersionReq};
use serde_json::{json, Value};

use crate::common::{notice, parse_version};
use crate::gwmodel::{
    efforts, inert_for, left_out_notice, published, reasons, select, takes_images, CHAT_FIRST,
};
use crate::persist::{empty_list_notice, env, preset_options, refuse_placement};

pub struct Copilot;

static META: Meta = Meta {
    id: "copilot-vscode",
    name: "GitHub Copilot in VS Code",
    aliases: &["copilot", "github-copilot"],
    kind: Kind::Extension,
    lifecycle: Lifecycle::Active,
    tier: Tier::Two,
    homepage: "https://code.visualstudio.com/docs/copilot/overview",
    provider_docs: "https://code.visualstudio.com/docs/agent-customization/language-models",
    alternative: None,
    unsupported_reason: None,
};

/// The name of the provider group kenari owns in `chatLanguageModels.json`, and the identity
/// the upsert finds it by. Not `Kenari`: that is what Kenari's own docs tell a person to call a
/// group they make by hand, and an upsert replaces the whole group it finds, so a group of theirs
/// with the same name would be written over (and its `apiKey` reference lost).
pub const GROUP_NAME: &str = "Kenari CLI";
/// The context window written for a model that publishes none.
pub const DEFAULT_CONTEXT: u64 = 128_000;
/// The output limit written for a model that publishes none: the schema requires one.
pub const DEFAULT_OUTPUT: u64 = 16_384;

/// The user-data directory names of the VS Code builds that share the file format.
const VARIANTS: [(&str, &[&str]); 3] = [
    ("Code", &["code"]),
    ("Code - Insiders", &["code-insiders"]),
    ("VSCodium", &["codium", "vscodium"]),
];

/// The build's name in `extensions.json` lookups (`vscode::EDITORS`) and the application
/// directories where Microsoft's builds put `resources/app`, by system. VSCodium ships no Copilot.
fn app_roots(
    os: Os,
    home: &Path,
    get: &dyn Fn(&str) -> Option<String>,
    variant: &str,
) -> Vec<PathBuf> {
    let insiders = variant == "Code - Insiders";
    match (os, variant) {
        (_, "VSCodium") => Vec::new(),
        (Os::Linux, _) => {
            let (share, opt, snap) = if insiders {
                (
                    "/usr/share/code-insiders",
                    "/opt/visual-studio-code-insiders",
                    "/snap/code-insiders/current/usr/share/code-insiders",
                )
            } else {
                (
                    "/usr/share/code",
                    "/opt/visual-studio-code",
                    "/snap/code/current/usr/share/code",
                )
            };
            [share, opt, snap]
                .iter()
                .map(|root| Path::new(root).join("resources/app"))
                .collect()
        }
        (Os::MacOs, _) => {
            let bundle = if insiders {
                "Visual Studio Code - Insiders.app"
            } else {
                "Visual Studio Code.app"
            };
            let inner = Path::new("Contents/Resources/app");
            vec![
                Path::new("/Applications").join(bundle).join(inner),
                home.join("Applications").join(bundle).join(inner),
            ]
        }
        (Os::Windows, _) => {
            let name = if insiders {
                "Microsoft VS Code Insiders"
            } else {
                "Microsoft VS Code"
            };
            let mut roots = Vec::new();
            if let Some(local) = get("LOCALAPPDATA") {
                roots.push(
                    Path::new(&local)
                        .join("Programs")
                        .join(name)
                        .join("resources/app"),
                );
            }
            if let Some(files) = get("ProgramFiles") {
                roots.push(Path::new(&files).join(name).join("resources/app"));
            }
            roots
        }
    }
}

/// Whether the Copilot Chat extension is there in build `variant` (see the module doc).
fn has_copilot_chat(
    probe: &dyn Probe,
    get: &dyn Fn(&str) -> Option<String>,
    variant: &str,
    binary: Option<&Path>,
) -> bool {
    // The extension, not what it leaves behind (M4-45): a `chatLanguageModels.json` and a
    // `globalStorage/github.copilot-chat` outlive an uninstall, and the user directory too.
    if crate::vscode::find_extension(probe, COPILOT_CHAT_ID)
        .iter()
        .any(|found| found.editor.product == variant)
    {
        return true;
    }
    let builtin = |app: &Path| probe.exists(&app.join("extensions/copilot/package.json"));
    // Beside the binary `code` on the PATH resolves to: `<root>/bin/code` has `resources/app`
    // next to `bin`, and the macOS `<app>/bin/code` has `extensions` next to `bin`.
    if let Some(binary) = binary {
        let real = probe
            .canonicalize(binary)
            .unwrap_or_else(|| binary.to_path_buf());
        if let Some(root) = real.parent().and_then(Path::parent) {
            if builtin(&root.join("resources/app")) || builtin(root) {
                return true;
            }
        }
    }
    app_roots(probe.os(), probe.home(), get, variant)
        .iter()
        .any(|app| builtin(app))
}

/// What `detect` leaves in `Detection::extra`: the builds that exist and have no Copilot Chat.
const SKIPPED: &str = "skipped";

/// The extension's id, as `extensions.json` lists it.
const COPILOT_CHAT_ID: &str = "github.copilot-chat";

/// `<user data>/<variant>/User`.
fn user_dir(os: Os, home: &Path, get: &dyn Fn(&str) -> Option<String>, variant: &str) -> PathBuf {
    let base = match os {
        Os::Windows => get("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming")),
        Os::MacOs => home.join("Library").join("Application Support"),
        Os::Linux => get("XDG_CONFIG_HOME")
            .filter(|p| crate::persist::is_absolute_for(os, p))
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config")),
    };
    base.join(variant).join("User")
}

fn models_file(user: &Path) -> PathBuf {
    user.join("chatLanguageModels.json")
}

impl Harness for Copilot {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let get = |name: &str| env(probe, name);
        let mut detection = Detection::default();
        // Builds with Copilot Chat, and the user directories of the ones that only exist.
        let mut found = Vec::new();
        let mut without = Vec::new();
        for (variant, binaries) in VARIANTS {
            let user = user_dir(probe.os(), probe.home(), &get, variant);
            let used = probe.exists(&user) || probe.exists(&user.join("settings.json"));
            let binary = binaries.iter().find_map(|name| probe.which(name));
            if has_copilot_chat(probe, &get, variant, binary.as_deref()) {
                found.push((variant, user, binary));
            } else if used || binary.is_some() {
                without.push(variant);
            }
        }
        detection.config_paths = if found.is_empty() {
            vec![models_file(&user_dir(
                probe.os(),
                probe.home(),
                &get,
                "Code",
            ))]
        } else {
            found.iter().map(|(_, user, _)| models_file(user)).collect()
        };
        if let Some(binary) = found.iter().find_map(|(_, _, b)| b.clone()) {
            if let Some(output) = probe.output(&binary, &["--version"], SMALL_OUTPUT) {
                (detection.version, detection.version_raw) = parse_version(&output.text);
            }
            detection.binary = Some(binary);
        }
        detection.installed = !found.is_empty();
        if !without.is_empty() {
            detection.extra = json!({ SKIPPED: without });
        }
        detection
    }

    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.141.0, <1.142.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[Strategy::PatchedFile]
    }

    fn options(&self) -> OptionSchema {
        preset_options()
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Literal, KeyPlacement::Paste]
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        if !self.key_placements().contains(&cx.placement) {
            return Err(refuse_placement(META.name));
        }
        let shared = &cx.shared;
        // Every build detection found, else the stable one.
        let targets: Vec<PathBuf> = if cx.detection.config_paths.is_empty() {
            let get = |name: &str| shared.env(name).map(str::to_string);
            vec![models_file(&user_dir(shared.os, shared.home, &get, "Code"))]
        } else {
            cx.detection.config_paths.clone()
        };
        let existing: Vec<&Path> = targets.iter().map(PathBuf::as_path).collect();
        cx.detection
            .refuse_if_unread(&existing, "where to add the Kenari models")?;

        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &|_: &ModelSpec| CHAT_FIRST.to_vec(),
            &[],
        )?;
        let literal = cx.placement == KeyPlacement::Literal;
        let group = json!({
            "name": GROUP_NAME,
            "vendor": "customendpoint",
            "models": selection
                .picked
                .iter()
                .map(|(m, p)| render_model(shared.gateway, m, *p, literal))
                .collect::<Vec<_>>(),
        });

        let mut plan = InstallPlan::default();
        if selection.picked.is_empty() {
            plan.notices.push(empty_list_notice(META.name));
        } else {
            for path in &targets {
                plan.ops.push(Op::Patch {
                    path: path.clone(),
                    format: Format::Jsonc,
                    edits: vec![Edit::Upsert {
                        pointer: String::new(),
                        key: "name",
                        value: group.clone(),
                    }],
                    create_if_missing: true,
                    volatile: Vec::new(),
                });
                if literal {
                    plan.secret_copies.push(SecretCopy {
                        path: path.clone(),
                        description: format!(
                            "the Kenari key for Copilot, in the Authorization header of each Kenari model in {}",
                            build_of(path)
                        ),
                    });
                }
            }
            if cx.placement == KeyPlacement::Paste {
                let into = format!(
                    "VS Code > Chat: Manage Language Models > {GROUP_NAME} > Update API Key"
                );
                plan.ops.push(Op::Instruct {
                    steps: vec![format!("Paste the Kenari key into: {into}")],
                });
                plan.paste = Some(PasteKey { into });
                plan.notices.push(notice(
                    NoticeLevel::Warning,
                    "when you paste the key, VS Code writes an apiKey reference into the Kenari group, which kenari then sees as an edit of its own entry: `kenari sync` and `kenari remove` will stop on it (run them with --force, and paste the key again after a sync). A plain-text copy of the key avoids that",
                ));
            }
            let unknown: Vec<&str> = selection
                .picked
                .iter()
                .filter(|(m, _)| {
                    published(m.context).is_none() || published(m.max_output).is_none()
                })
                .map(|(m, _)| m.id.as_str())
                .collect();
            if !unknown.is_empty() {
                plan.notices.push(notice(
                    NoticeLevel::Info,
                    format!(
                        "VS Code needs a context window and an output limit for every model and Kenari publishes at least one of them for {}, so {DEFAULT_CONTEXT} and {DEFAULT_OUTPUT} were written where it does not",
                        shown_ids(&unknown)
                    ),
                ));
            }
            plan.notices.push(notice(
                NoticeLevel::Info,
                "enable the models in VS Code with Chat: Manage Language Models; with Copilot Business or Enterprise the policy \"Bring Your Own Language Model Key in VS Code\" must be on",
            ));
        }
        let skipped: Vec<&str> = cx.detection.extra[SKIPPED]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !skipped.is_empty() {
            plan.notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "{} {} no GitHub Copilot Chat, so nothing was written there. To use Kenari there, install the extension and run kenari setup copilot-vscode again",
                    skipped.join(" and "),
                    if skipped.len() == 1 { "has" } else { "have" },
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
            "VS Code keeps Bring-Your-Own-Key models in chatLanguageModels.json in the user-data directory (~/.config/Code/User on Linux, ~/Library/Application Support/Code/User on macOS, %APPDATA%\\Code\\User on Windows), a JSON array of provider groups.".to_string(),
            format!(
                "  [{{ \"name\": \"{GROUP_NAME}\", \"vendor\": \"customendpoint\", \"models\": [{{ \"id\": \"glm-5-2\", \"name\": \"GLM 5.2\", \"url\": \"{chat}\", \"apiType\": \"chat-completions\", \"toolCalling\": true, \"vision\": false, \"contextWindow\": 200000, \"maxOutputTokens\": 32000 }}] }}]"
            ),
            "Use /v1/responses with apiType responses, and /v1/messages with apiType messages, for the models Kenari serves over those wires.".to_string(),
            "Then add your key: Chat: Manage Language Models, open the group and choose Update API Key (VS Code keeps it in its secret storage and writes a reference into the file). A literal in apiKey does not work; the alternative is a requestHeaders entry {\"Authorization\": \"Bearer <key>\"} on each model, which puts the key in the file.".to_string(),
            "With Copilot Business or Enterprise, the organization policy \"Bring Your Own Language Model Key in VS Code\" must allow it. BYOK models do not cover inline completions.".to_string(),
            "kenari setup copilot-vscode --persist writes the group for you, with a separate per-tool key you can revoke at any time.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                ("VS Code language models".into(), META.provider_docs.into()),
                (
                    "Bring your own key".into(),
                    "https://code.visualstudio.com/blogs/2026/06/18/byok-vscode".into(),
                ),
            ],
        }
    }
}

/// `Code`, `Code - Insiders` or `VSCodium` for `<...>/<build>/User/chatLanguageModels.json`.
fn build_of(path: &Path) -> String {
    path.parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .map_or_else(
            || "VS Code".to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
}

/// `a`, `b` and `c more`, short enough for a notice.
fn shown_ids(ids: &[&str]) -> String {
    const SHOWN: usize = 4;
    if ids.len() <= SHOWN {
        ids.join(", ")
    } else {
        format!("{} and {} more", ids[..SHOWN].join(", "), ids.len() - SHOWN)
    }
}

/// VS Code's name for a wire.
fn api_type(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "chat-completions",
        Protocol::OpenAiResponses => "responses",
        Protocol::AnthropicMessages => "messages",
    }
}

/// One entry of the group's `models`.
fn render_model(
    gateway: &kenari_core::endpoint::Gateway,
    spec: &ModelSpec,
    protocol: Protocol,
    literal: bool,
) -> Value {
    let wire = api_type(protocol);
    let context = published(spec.context).unwrap_or(DEFAULT_CONTEXT);
    let mut output = published(spec.max_output).unwrap_or(DEFAULT_OUTPUT);
    if output >= context {
        // The input limit is the window minus the output limit, so it has to stay positive.
        output = context / 2;
    }
    let mut model = serde_json::Map::new();
    model.insert("id".into(), json!(spec.id));
    model.insert("name".into(), json!(inert_for(META.id).display(spec)));
    model.insert(
        "url".into(),
        json!(gateway.base_url(protocol, UrlStyle::Full)),
    );
    model.insert("apiType".into(), json!(wire));
    model.insert("toolCalling".into(), json!(spec.tool_call != Some(false)));
    model.insert("vision".into(), json!(takes_images(spec)));
    model.insert("contextWindow".into(), json!(context));
    model.insert("maxOutputTokens".into(), json!(output));
    if reasons(spec) == Some(true) {
        model.insert("thinking".into(), json!(true));
        let levels: Vec<&str> = efforts(spec)
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.as_str())
            .filter(|l| *l != "none")
            .collect();
        if !levels.is_empty() {
            model.insert("supportsReasoningEffort".into(), json!(levels));
            model.insert("reasoningEffortFormat".into(), json!(wire));
        }
    }
    if literal {
        model.insert(
            "requestHeaders".into(),
            json!({"Authorization": format!("Bearer {KEY_PLACEHOLDER}")}),
        );
    }
    Value::Object(model)
}

#[cfg(test)]
mod tests;
