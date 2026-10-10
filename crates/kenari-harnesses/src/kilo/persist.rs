//! Kilo's persistent setup (docs/m4-spec.md D3): the Kilo CLI and the Kilo Code extensions for
//! VS Code and JetBrains, which read the same two files.
//!
//! # Facts, checked against Kilo 7.8.8
//!
//! Read in `Kilo-Org/kilocode` at `fb7e96e` (2026-10-09, `packages/opencode` 7.8.8) and run with
//! the real `@kilocode/cli@7.8.8` (docs/smoke/kilo-persistent.md):
//!
//! - The VS Code extension is a thin client that starts a bundled `kilo serve`, and the
//!   JetBrains plugin does the same, so all three clients load one global config and one
//!   credential file (`packages/opencode/src/config/config.ts` `loadGlobal`, `auth/index.ts`).
//! - Global config: `<XDG config>/kilo/` (`~/.config/kilo`, on Windows too, `xdg-basedir`). Kilo
//!   loads `config.json`, `kilo.json`, `kilo.jsonc`, `opencode.json`, `opencode.jsonc` from it,
//!   merged in that order, and when it has to write its own settings it uses the first existing
//!   of `kilo.jsonc`, `kilo.json`, `opencode.jsonc`, `opencode.json`, `config.json`, else it
//!   creates `kilo.jsonc` holding only `$schema` (`globalConfigFile`). The plan patches that
//!   same file, so the edit lands where Kilo's own settings page writes.
//! - Credentials: `<XDG data>/kilo/auth.json` (`~/.local/share/kilo`), `{"<provider id>":
//!   {"type": "api", "key": "..."}}`, written 0600 by Kilo. `Auth.all` drops an entry that does
//!   not decode instead of failing, and `provider.ts` merges every `api` entry into the
//!   provider of that id, a provider that only the config defines included, as the provider's
//!   key. That is how the plan keeps the key out of `kilo.jsonc` (Kilo's docs say not to put
//!   one there) and still has a custom `kenari` provider authenticate. The key is a literal
//!   because `auth.json` has no way to refer to a variable.
//! - `kilo providers login -p kenari` asks for the key interactively (no `--key` flag), which is
//!   what the paste placement points at; the extensions' Settings > Providers does the same.
//! - **Which key wins** (M4-15), run on the real 7.8.8 with a spy for a gateway
//!   (docs/smoke/kilo-persistent.md, "Which key wins"; `provider.ts` `mergeProvider`, line 1876
//!   `if (options["apiKey"] === undefined && provider.key)`): the provider's `options.apiKey`
//!   beats an `auth.json` entry, which beats the variables of the provider's `env` list. The
//!   built-in `kenari` provider (models.dev) lists `KENARI_API_KEY`, which is the variable kenari
//!   itself uses for the login key, so a shell that exports it hands Kilo the login key whenever
//!   `auth.json` has no entry (the paste placement, before the person has pasted) or when the
//!   config names it (`"apiKey": "{env:KENARI_API_KEY}"`, which the pre-M4 guide told people to
//!   write: it beats the child key in `auth.json` and Kilo keeps sending the login key). An
//!   empty or `null` `options.apiKey` is used as it is, with no fallthrough to `auth.json`.
//!   So the plan (a) sets `provider.kenari.env` to `[]`, which switches the variable off, and
//!   (b) when the config file already has a `provider.kenari.options.apiKey`, replaces it with
//!   the child key (the person's value is kept in the manifest and given back by `remove`); that
//!   is then the one copy of the key, in the file where the person already kept one, and
//!   `auth.json` is not written. A pasted key cannot beat that `options.apiKey`, so the paste
//!   placement is refused in that case with the way forward (M4-44: the approved deviation from
//!   M4-15's "both placements replace the option", because a pasted key cannot be made to win).
//!
//! # What the plan writes
//!
//! `provider.kenari` is merged into the config file: the models.dev entry Kilo has for Kenari
//! lags the live catalog (60 models against 101 when this was written) and says nothing about
//! another gateway, so the block carries `npm`, `api`, `options.baseURL`, a `whitelist` of the
//! models the preset chose, and every model with its own `provider.{npm,api}` (the renderer is
//! the one `kenari kilo` uses, `ocfamily`, with the gateway where a launch has its router).
//! `model` and `small_model` are set only when the person chose them. Variants the person's
//! other config files define for Kenari's models are not disabled here (a launch does that
//! with a session-only overlay, R79): in a file they own, a variant of theirs is theirs.
//! Where else the key ends up (M4-23, `docs/smoke/m4a-kilo.sh` searches every file under HOME,
//! binary ones included): after a plain `kilo run` with the literal placement, `kilo.db` (Kilo's own
//! SQLite database, `~/.local/share/kilo/kilo.db`) holds the key in its `credential` table, a copy
//! Kilo makes itself; the log and config directories hold none. The plan says so in a notice.
//! No `X-Kenari-Client` header is written (M4-5): the child key's label already names the tool and
//! host, and a version in the file would make every kenari upgrade rewrite it.
//!
//! **Every global config file is looked at** (M4-43). Kilo merges `config.json`, `kilo.json`,
//! `kilo.jsonc`, `opencode.json` and `opencode.jsonc` of its global directory, in that order, so a
//! `provider.kenari` in `opencode.json` loads after `kilo.jsonc` and a `provider.kenari.options.apiKey`
//! in any of them (a string, an empty string or an explicit `null`, which Kilo uses as it is) beats
//! the child key in `auth.json`. Detection reads all five. In the file the plan patches such an
//! option is replaced by the child key and given back by `remove`; in any other file the setup is
//! refused, naming it (`KEY_IN_OTHER_FILE`): kenari edits the one file Kilo itself writes and does
//! not edit a second file of the person's. Other keys of `provider.kenari` in those files are not
//! touched or refused: a later file's `provider.kenari` fields merge over the patched ones, which is
//! the person's own configuration. A project's `.kilo` or `opencode.json` is the person's repository
//! and out of scope: a persistent target is not a kenari launch, and kenari does not know which
//! project Kilo will be started in.
//!
//! Volatile keys (M4-1): none. A plain `kilo run` adds keys of its own outside `provider.kenari` (`permission.bash`,
//! docs/smoke/kilo-persistent.md), which are not kenari's; nothing inside `provider.kenari` was seen rewritten.

use std::path::PathBuf;

use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_core::{Protocol, UrlStyle};
use kenari_plan::{
    Detection, Edit, Format, InstallCx, InstallPlan, KeyPlacement, NoticeLevel, Op, PasteKey,
    PlanError, Probe, SecretCopy, SharedCx, KEY_PLACEHOLDER,
};
use serde_json::{json, Map, Value};

use super::FLAVOR;
use crate::common::notice;
use crate::ocfamily::{self, Wire, PROVIDER};
use crate::persist::is_absolute_for;
use crate::vscode;

/// The extension's id in the VS Code marketplace and Open VSX.
pub(crate) const EXTENSION: &str = "kilocode.kilo-code";

/// What `detect` leaves in `Detection::extra` when only an extension was found, so a launch can
/// say there is no CLI to start.
pub(crate) const IDE_ONLY: &str = "ide_only";

/// What `detect` leaves in `Detection::extra` when the config file to patch already has a
/// `provider.kenari.options.apiKey` (M4-15): Kilo prefers it to `auth.json`.
pub(crate) const KEY_IN_OPTIONS: &str = "key_in_options";

/// What `detect` leaves in `Detection::extra` when a global config file other than the one to
/// patch sets `provider.kenari.options.apiKey` (M4-43): the paths, as an array of strings.
pub(crate) const KEY_IN_OTHER_FILE: &str = "key_in_other_file";

/// Whether `doc` has a `provider.kenari.options.apiKey` at all: a string, an empty one or an
/// explicit `null`.
fn sets_key_option(doc: &Value) -> bool {
    doc.pointer(&format!("/provider/{PROVIDER}/options"))
        .and_then(Value::as_object)
        .is_some_and(|options| options.contains_key("apiKey"))
}

fn set_extra(detection: &mut Detection, key: &str, value: Value) {
    if !detection.extra.is_object() {
        detection.extra = json!({});
    }
    detection.extra[key] = value;
}

/// `<XDG data>/kilo`. A relative `XDG_DATA_HOME` is ignored, as the XDG spec says (M4-22): it
/// would be resolved against whatever directory the editor or the CLI was started from.
fn data_dir(os: Os, home: &std::path::Path, xdg_data_home: Option<String>) -> PathBuf {
    match xdg_data_home.filter(|v| is_absolute_for(os, v.trim())) {
        Some(dir) => PathBuf::from(dir.trim()).join("kilo"),
        None => home.join(".local/share/kilo"),
    }
}

/// `<XDG data>/kilo/auth.json` as detection sees the machine.
pub(crate) fn auth_file_of(probe: &dyn Probe) -> PathBuf {
    data_dir(probe.os(), probe.home(), probe.env("XDG_DATA_HOME")).join("auth.json")
}

fn auth_file(shared: &SharedCx<'_>) -> PathBuf {
    data_dir(
        shared.os,
        shared.home,
        shared.env("XDG_DATA_HOME").map(str::to_string),
    )
    .join("auth.json")
}

/// The config file the plan patches: the first path detection listed (the one Kilo itself would
/// write), else `kilo.jsonc` in the XDG config directory.
fn config_file(cx: &InstallCx<'_>) -> PathBuf {
    if let Some(first) = cx.detection.config_paths.first() {
        return first.clone();
    }
    let dir = match cx
        .shared
        .env("XDG_CONFIG_HOME")
        .filter(|v| is_absolute_for(cx.shared.os, v.trim()))
    {
        Some(dir) => PathBuf::from(dir.trim()).join("kilo"),
        None => cx.shared.home.join(".config/kilo"),
    };
    dir.join("kilo.jsonc")
}

/// What `detect` adds to the CLI's detection: the extensions, the shared files, and which
/// config file is the one to patch.
pub(crate) fn extend_detection(detection: &mut Detection, probe: &dyn Probe) {
    // A relative XDG_CONFIG_HOME gave relative config paths (M4-22): ignored, as the spec says.
    if detection
        .config_paths
        .iter()
        .any(|path| !is_absolute_for(probe.os(), &path.to_string_lossy()))
    {
        let dir = probe.home().join(".config/kilo");
        for path in &mut detection.config_paths {
            if !is_absolute_for(probe.os(), &path.to_string_lossy()) {
                *path = dir.join(path.file_name().unwrap_or_default());
            }
        }
    }
    // The file Kilo itself would write goes first (`config_paths` is in Kilo's own order, and
    // its `globalConfigFile` takes the first that exists).
    if let Some(at) = detection
        .config_paths
        .iter()
        .position(|path| probe.exists(path))
    {
        let chosen = detection.config_paths.remove(at);
        detection.config_paths.insert(0, chosen);
    }
    // M4-15, M4-43: a key of the person's in the provider's options beats `auth.json`, in
    // whichever of the global config files Kilo merges it is (a later file's value wins over an
    // earlier file's, and either beats the key in auth.json). In the file kenari writes it is
    // replaced (KEY_IN_OPTIONS); in another file of the person's it refuses the setup
    // (KEY_IN_OTHER_FILE). A JSON `null` counts: Kilo uses it as it is, with no fallthrough.
    let written = detection.config_paths.first().cloned();
    let mut elsewhere: Vec<Value> = Vec::new();
    for path in detection.config_paths.clone() {
        let Some(text) = detection.read(probe, &path) else {
            continue;
        };
        let sets_key = kenari_edit::parse(Format::Jsonc, &text)
            .ok()
            .is_some_and(|doc| sets_key_option(&doc));
        if !sets_key {
            continue;
        }
        if Some(&path) == written.as_ref() {
            set_extra(detection, KEY_IN_OPTIONS, Value::Bool(true));
        } else {
            elsewhere.push(Value::String(path.display().to_string()));
        }
    }
    if !elsewhere.is_empty() {
        set_extra(detection, KEY_IN_OTHER_FILE, Value::Array(elsewhere));
    }
    let auth = auth_file_of(probe);
    detection.config_paths.push(auth);
    if detection.installed {
        return;
    }
    let found = vscode::find_extension(probe, EXTENSION);
    if let Some(first) = found.first() {
        detection.version = first.version.clone();
    }
    // Only the extension counts (M4-16): the CLI was handled above, and a config or auth file
    // left by an uninstalled Kilo is not an app to write a key copy for.
    if !found.is_empty() {
        detection.installed = true;
        set_extra(detection, IDE_ONLY, Value::Bool(true));
    }
}

/// The edits that make `provider.kenari` the gateway's.
///
/// The scalar fields and `options` are merged, so a field the person set on a provider of that
/// id themselves (`timeout`, their own headers) stays. `whitelist` and `models` are set whole:
/// they are the catalog rendered at install time, kenari's to replace on `sync` and to give
/// back on `remove`. The structural editor now merges a whole object in one pass (M4-6; 101
/// models took 25 to 53 s leaf by leaf, 10 ms in one pass), but a merge still records one change
/// per leaf (2024 for 101 models, in the manifest and in every drift check), where a set records
/// two, and a model of the person's own in `models` would be hidden by the `whitelist` anyway,
/// so merging them would preserve nothing a person can use. Both stay sets.
fn provider_edits(
    models: &[&kenari_core::ModelSpec],
    gateway: &Gateway,
    key_in_options: bool,
) -> Vec<Edit> {
    let base = gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1);
    let at = format!("/provider/{PROVIDER}");
    let mut options = Map::new();
    options.insert("baseURL".into(), json!(base));
    if key_in_options {
        // Replaces the person's value (M4-15); the child key is substituted for the placeholder.
        options.insert("apiKey".into(), json!(KEY_PLACEHOLDER));
    }
    let mut edits = vec![
        Edit::Merge {
            pointer: at.clone(),
            // `env: []`: Kilo's built-in `kenari` provider reads KENARI_API_KEY, kenari's own
            // variable for the login key (M4-15).
            value: json!({ "name": "Kenari", "npm": Wire::Chat.npm(), "api": base, "env": [] }),
        },
        Edit::Merge {
            pointer: format!("{at}/options"),
            value: Value::Object(options),
        },
    ];
    if !models.is_empty() {
        edits.push(Edit::Set {
            pointer: format!("{at}/whitelist"),
            value: Value::Array(models.iter().map(|m| json!(m.id)).collect()),
        });
        let address = |wire: Wire| gateway.base_url(wire.protocol(), UrlStyle::V1);
        let rendered: Map<String, Value> = models
            .iter()
            .map(|m| (m.id.clone(), ocfamily::render_model_at(m, &[], &address)))
            .collect();
        edits.push(Edit::Set {
            pointer: format!("{at}/models"),
            value: Value::Object(rendered),
        });
    }
    edits
}

pub(crate) fn install(cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
    let name = super::META.name;
    if !matches!(cx.placement, KeyPlacement::Literal | KeyPlacement::Paste) {
        return Err(PlanError::Invalid(format!(
            "{name} cannot hold the key that way"
        )));
    }
    let shared = &cx.shared;
    let models = ocfamily::selection_of(shared, &FLAVOR)?.models();
    // A catalog with models and a preset that selects none would leave Kilo's own list for
    // Kenari, paid models included, in place of the person's choice (R56).
    if models.is_empty() && !shared.catalog.is_empty() {
        return Err(PlanError::Invalid(format!(
            "the preset selects no Kenari model {name} can use, so its list would be empty. Choose another preset, or run: kenari models"
        )));
    }
    let mut plan = InstallPlan::default();
    let config = config_file(cx);

    if let Some(files) = cx
        .detection
        .extra
        .get(KEY_IN_OTHER_FILE)
        .and_then(Value::as_array)
        .filter(|files| !files.is_empty())
    {
        let files: Vec<&str> = files.iter().filter_map(Value::as_str).collect();
        return Err(PlanError::Invalid(format!(
            "{} sets provider.kenari.options.apiKey, which Kilo loads and uses before anything in auth.json, so the key kenari would store for Kilo would never be used. kenari does not edit a second config file of yours: remove that key from {}, or move it into {}, then run this again",
            files.join(" and "),
            if files.len() == 1 { "it" } else { "them" },
            config.display()
        )));
    }
    let key_in_options = cx.detection.extra.get(KEY_IN_OPTIONS) == Some(&Value::Bool(true));
    if key_in_options && cx.placement == KeyPlacement::Paste {
        return Err(PlanError::Invalid(format!(
            "{} sets provider.kenari.options.apiKey, which Kilo uses before anything in auth.json, so a key you paste into Kilo would never be used. Remove that key from kilo.jsonc, or let kenari store the key: it then replaces yours in that file and gives yours back on `kenari remove kilo`",
            config.display()
        )));
    }
    let mut edits = provider_edits(&models, shared.gateway, key_in_options);
    if let Some(id) = &shared.choices.model {
        edits.push(Edit::Set {
            pointer: "/model".into(),
            value: json!(format!("{PROVIDER}/{id}")),
        });
    }
    if let Some(id) = &shared.choices.small_model {
        edits.push(Edit::Set {
            pointer: "/small_model".into(),
            value: json!(format!("{PROVIDER}/{id}")),
        });
    }
    plan.ops.push(Op::Patch {
        path: config,
        format: Format::Jsonc,
        edits,
        create_if_missing: true,
        volatile: Vec::new(),
    });

    if cx.placement == KeyPlacement::Literal {
        plan.notices.push(notice(
            NoticeLevel::Info,
            "once Kilo has used the key it also keeps a copy in its own database (~/.local/share/kilo/kilo.db, table credential), which kenari did not write and cannot take back: `kenari remove kilo` revokes the key, so that copy stops working",
        ));
    }
    match cx.placement {
        KeyPlacement::Literal if key_in_options => {
            plan.secret_copies.push(SecretCopy {
                path: config_file(cx),
                description: "the Kenari key for Kilo, in kilo.jsonc where your provider.kenari.options.apiKey was (Kilo uses it before auth.json)".into(),
            });
        }
        KeyPlacement::Literal => {
            let auth = auth_file(shared);
            plan.ops.push(Op::Patch {
                path: auth.clone(),
                format: Format::Json,
                edits: vec![Edit::Merge {
                    pointer: format!("/{PROVIDER}"),
                    value: json!({ "type": "api", "key": KEY_PLACEHOLDER }),
                }],
                create_if_missing: true,
                volatile: Vec::new(),
            });
            plan.secret_copies.push(SecretCopy {
                path: auth,
                description: "the Kenari key for Kilo, in auth.json (shared by the Kilo CLI and the VS Code and JetBrains extensions)".into(),
            });
        }
        KeyPlacement::Paste => {
            let into =
                "Kilo > Settings > Providers > Kenari (or run: kilo providers login -p kenari)"
                    .to_string();
            plan.ops.push(Op::Instruct {
                steps: vec![format!("Paste the Kenari key into: {into}")],
            });
            plan.paste = Some(PasteKey { into });
            plan.notices.push(notice(
                NoticeLevel::Info,
                "Kilo keeps the key you paste in its own auth.json, which kenari did not write and cannot take back: `kenari remove kilo` revokes the key, and `kilo providers logout -p kenari` deletes Kilo's entry",
            ));
        }
        KeyPlacement::Env(_) => unreachable!("refused above"),
    }

    if models.is_empty() {
        plan.notices.push(notice(
            NoticeLevel::Warning,
            "the Kenari catalog has no model Kilo can use, so Kilo keeps its own built-in list for Kenari, which may be out of date. Run: kenari models",
        ));
    }
    if shared.choices.model.is_none() && !models.is_empty() {
        plan.notices.push(notice(
            NoticeLevel::Info,
            "Kilo keeps its own default model; choose a Kenari one in Kilo with /models, or run: kenari configure kilo",
        ));
    }
    Ok(plan)
}
