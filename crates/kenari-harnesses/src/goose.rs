//! Goose. DESIGN.md §13: ShadowHome with an owned `custom_providers/kenari.json`.
//!
//! Goose finds custom providers as `*.json` files in `<config dir>/custom_providers/`.
//! The plan owns one file there per wire in use (up to three) and starts Goose
//! with `GOOSE_PROVIDER` and `GOOSE_MODEL` pointing at it, so the user's own config,
//! providers, sessions and extensions are untouched: the config directory is a mirror of
//! the real one made of links (DESIGN.md §5.4) with the owned files added, and the credential
//! is named by reference (`api_key_env`), so the one `EnvValue::StandIn` is this launch's own
//! variable (`SharedCx::key_env`, R81), which holds the launch's stand-in (R90). Every
//! provider's `base_url` is the router's address (`{{kenari:router-url}}`, filled in by the
//! executor once the router is up; the `base_path` the plan sets is forwarded to the gateway as
//! received, `?` included), and the router alone holds the Kenari key and adds the
//! `X-Kenari-Client` header, so the provider files carry no `headers`. Goose reads a secret from the process environment under the
//! upper-cased name first, which the name's uppercase hex already is.
//!
//! # Where the shadow goes
//!
//! `GOOSE_PATH_ROOT` relocates Goose's config, data and state as three siblings
//! (`<root>/config`, `<root>/data`, `<root>/state`, and `<root>/.agents`). That is exactly
//! one mirrored directory when the user already sets `GOOSE_PATH_ROOT`, and the plan then
//! mirrors that root. Without it Goose keeps the three apart (on Linux and macOS
//! `~/.config/goose`, `~/.local/share/goose` and `~/.local/state/goose`), and a shadow is
//! a mirror of one real directory, so a `GOOSE_PATH_ROOT` shadow would start Goose with no
//! sessions and no history, and several shadows (R63) cannot be made siblings under one
//! root. Goose reads each of the three from its own XDG variable instead, so on Linux and
//! macOS the plan moves only the config, through `XDG_CONFIG_HOME` (Goose derives its
//! config dir from it; verified with 1.53.0, `docs/smoke/goose.md`): the one shadow mirrors
//! the real `$XDG_CONFIG_HOME`, and `XDG_DATA_HOME` and `XDG_STATE_HOME` stay the user's, so
//! sessions and logs stay where they are and no second shadow is needed. What a session or
//! one of its tools creates in the mirror is written back by the executor (R10). On Windows
//! Goose's three directories sit under one `%APPDATA%\Block\goose`, which `GOOSE_PATH_ROOT`
//! mirrors; Goose's `~/.agents` (skills, plugins) is not under it, so it is not visible in
//! the session, and that case has not been run (no Windows host).
//!
//! The Env-only fallback needs no files and gives up the model list and metadata (see
//! [`Goose::guide`]).
//!
//! # Persistent: the desktop app (M4)
//!
//! `kenari setup --persist goose` writes the same three provider files straight into the
//! real `custom_providers/` directory (OwnedFile), with the gateway as `base_url` instead of a
//! router, so the Goose desktop app, which has no wrapper to run through, lists "Kenari",
//! "Kenari (Responses)" and "Kenari (Messages)" under its providers. Verified against Goose
//! **1.54.0** (`docs/smoke/goose-desktop.md`): the CLI reads the very same files, so the
//! smoke is `goose run` with `GOOSE_PROVIDER=kenari` after the setup.
//!
//! How the key can be held (read from `crates/goose`, run with the 1.54.0 CLI):
//!
//! - **The secret store is Goose's own.** `api_key_env` names a *secret*; Goose resolves it from
//!   the process environment under that name, else from the system keyring, else (keyring
//!   disabled or absent) from `~/.config/goose/secrets.yaml`. The desktop app writes it when a
//!   person enters the key in the provider's settings. kenari cannot write the keyring, so that
//!   route is a paste. The name is `KENARI_GOOSE_KEY`, never `KENARI_API_KEY`: a shell that
//!   exports the login key for kenari itself would otherwise hand it to Goose first (the
//!   environment wins over the keyring). All three files name the same secret, so one paste
//!   serves them.
//! - **A literal is possible in the file:** `requires_auth: false` and a `headers` entry
//!   `Authorization: Bearer <key>`. Observed on all three wires (Chat, Responses, Messages
//!   reach `/v1/chat/completions`, `/v1/responses`, `/v1/messages` with the bearer, and the
//!   gateway accepts Bearer on every route). Goose logs no header, so the key is nowhere but
//!   the provider file (mode 0600).
//!
//! The placements are therefore `Literal` (the file works for the app, the CLI and a plain
//! `goose` alike) and `Paste` (the keyring through the app). There is no `Env`: the walk takes a
//! paste before it would reach a variable, and the desktop app does not see a shell's exports
//! (a CLI session can still export `KENARI_GOOSE_KEY` by hand when the files are written for
//! `Paste`; Goose resolves it first). Entering the key in the desktop app makes Goose rewrite
//! the provider file it edits, which kenari then sees as edited; with `Paste` that is
//! harmless to the key (the secret is stored by name, not in the file) and `kenari sync
//! --force` writes the file again.
//!
//! # Per model
//!
//! # The wire is set by the plan, not guessed by Goose
//!
//! Goose's `openai` engine chooses Chat or Responses by the model's name unless the
//! provider sets `base_path` (gc F3, [`CHAT_PATH`]), so a `gpt-5-4-mini` that the gateway
//! serves over Chat only would have been sent to `/v1/responses`. Each provider file
//! therefore names its path (and its origin as `base_url`, since a `base_path` replaces
//! the path of the URL): `kenari` is Chat, `kenari-responses` is Responses, and the
//! models a provider lists are exactly the ones Kenari picked that wire for.
//!
//! Goose's custom-provider schema has `context_limit` and `reasoning` and nothing for
//! images, output limit, tools or documents: image support comes from Goose's own
//! catalog by model name, and the output limit is Goose's default.
//!
//! | `ModelSpec` | Goose |
//! |---|---|
//! | `id` | `name` |
//! | `context` | `context_limit` |
//! | `reasoning` | `reasoning` |
//! | protocol | provider file: `kenari` (`engine: openai`, `base_path` Chat) for Chat, `kenari-responses` (`engine: openai`, `base_path` Responses) for the models only served over Responses and OpenAI's own, `kenari-messages` (`engine: anthropic`, root URL) for Anthropic's models |

use std::path::{Path, PathBuf};

use kenari_core::paths::Os;
use kenari_core::{ModelSpec, Protocol, UrlStyle};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use kenari_plan::{
    Depth, Detection, EnvValue, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    LaunchCx, LaunchPlan, Lifecycle, Meta, NoticeLevel, Op, OptionSchema, OptionSpec,
    OptionValueKind, PasteKey, PlanError, Probe, SecretCopy, ShadowContent, ShadowFile, ShadowId,
    ShadowSpec, SharedCx, Strategy, Tier, KEY_PLACEHOLDER,
};

use crate::common::{guard_passthrough, notice, override_notice, program, Guard};
use crate::gwmodel::{
    base_url, default_pick, detect_binary, effort_level, effort_use, left_out_notice, pretty,
    published, reasons, router_url_in, select, EffortUse, CHAT_FIRST,
};
use crate::persist::{empty_list_notice, refuse_placement};

pub struct Goose;

static META: Meta = Meta {
    id: "goose",
    name: "Goose",
    aliases: &[],
    kind: Kind::Cli,
    lifecycle: Lifecycle::Active,
    tier: Tier::One,
    homepage: "https://github.com/aaif-goose/goose",
    provider_docs: "https://goose-docs.ai/docs/getting-started/providers/",
    alternative: None,
};

/// The provider ids, which are also the file names under `custom_providers/`.
const OPENAI_PROVIDER: &str = "kenari";
const MESSAGES_PROVIDER: &str = "kenari-messages";
const RESPONSES_PROVIDER: &str = "kenari-responses";

/// The secret the `Paste` placement's provider files name (`api_key_env`).
pub const KEY_VARIABLE: &str = "KENARI_GOOSE_KEY";

/// The `base_path` of the Chat provider. Goose's `openai` engine picks Responses for
/// `o3` and `gpt-5*` model names whenever the path is unset or exactly the default
/// `v1/chat/completions` (observed on 1.53.0, `docs/smoke/goose.md`), which a model the
/// gateway serves over Chat only cannot take. Any other path is used as it is, so the
/// plan writes the default with an empty query appended: the request is still
/// `POST /v1/chat/completions`, and the engine is no longer left to guess from the
/// model's name.
const CHAT_PATH: &str = "v1/chat/completions?";

/// The `base_path` of the Responses provider: the engine speaks Responses for every
/// model of it, whatever its name.
const RESPONSES_PATH: &str = "v1/responses";

/// The three provider files, by the wire each speaks.
const PROVIDERS: [(&str, &str, Protocol); 3] = [
    (OPENAI_PROVIDER, "Kenari", Protocol::OpenAiChat),
    (
        RESPONSES_PROVIDER,
        "Kenari (Responses)",
        Protocol::OpenAiResponses,
    ),
    (
        MESSAGES_PROVIDER,
        "Kenari (Messages)",
        Protocol::AnthropicMessages,
    ),
];

/// R61. Goose 1.53.0 (`goose run --help`, the CLI commands guide): `--provider` names
/// another provider than the one the plan sets in `GOOSE_PROVIDER` (the flag overrides the
/// variable), which is where the session would go instead. `--model` only picks among the
/// provider's own models.
pub(crate) const GUARD: Guard = Guard {
    reviewed: "Goose 1.53.0 goose-cli-commands guide: --provider overrides GOOSE_PROVIDER; no flag sets a base URL or key",
    flags: &["--provider"],
    ..Guard::none("")
};

/// `GOOSE_THINKING_EFFORT`'s values (Goose's provider docs).
const EFFORTS: [&str; 5] = ["off", "low", "medium", "high", "max"];

/// How the real config directory is reached and moved for one run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    /// `GOOSE_PATH_ROOT=<shadow of real>`: config is `<root>/config`.
    PathRoot { real: PathBuf },
    /// `XDG_CONFIG_HOME=<shadow of real>`: config is `<xdg config home>/goose`.
    XdgConfig { real: PathBuf },
}

/// Whether Goose, running on `os`, reads `path` as an absolute directory. It is decided by
/// the text and the OS the plan is for, not by the host that builds it: `Path::is_absolute`
/// follows the host, so a plan built for Windows on Linux rejected `C:\data` and a native
/// Windows run rejected a `/data/goose` meant for another OS. On Windows that is a drive
/// letter with a separator, or a UNC path; elsewhere a leading slash.
fn is_absolute(os: Os, path: &str) -> bool {
    match os {
        Os::Windows => {
            let b = path.as_bytes();
            let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':';
            (drive && matches!(b[2], b'\\' | b'/'))
                || path.starts_with("\\\\")
                || path.starts_with("//")
        }
        Os::Linux | Os::MacOs => path.starts_with('/'),
    }
}

impl Mode {
    fn of(os: Os, home: &Path, get: &dyn Fn(&str) -> Option<String>) -> Mode {
        let absolute = |name: &str| get(name).filter(|p| is_absolute(os, p)).map(PathBuf::from);
        // Goose ignores a relative `GOOSE_PATH_ROOT` and so does this.
        if let Some(root) = absolute("GOOSE_PATH_ROOT") {
            return Mode::PathRoot { real: root };
        }
        match os {
            Os::Windows => Mode::PathRoot {
                real: absolute("APPDATA")
                    .unwrap_or_else(|| home.join("AppData").join("Roaming"))
                    .join("Block")
                    .join("goose"),
            },
            Os::Linux | Os::MacOs => Mode::XdgConfig {
                real: absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            },
        }
    }

    /// The variable that points Goose at the shadow.
    fn env_name(&self) -> &'static str {
        match self {
            Mode::PathRoot { .. } => "GOOSE_PATH_ROOT",
            Mode::XdgConfig { .. } => "XDG_CONFIG_HOME",
        }
    }

    fn real(&self) -> &Path {
        match self {
            Mode::PathRoot { real } | Mode::XdgConfig { real } => real,
        }
    }

    /// Goose's config directory below the mirrored one.
    fn config_rel(&self) -> &'static str {
        match self {
            Mode::PathRoot { .. } => "config",
            Mode::XdgConfig { .. } => "goose",
        }
    }

    /// The real Goose config directory, for `config.yaml` and `status`.
    fn config_dir(&self) -> PathBuf {
        self.real().join(self.config_rel())
    }
}

impl Harness for Goose {
    fn meta(&self) -> &'static Meta {
        &META
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        // Where the config lives is a function of the environment, which the launch
        // reads from its own snapshot, so Quick and Full agree.
        let mode = Mode::of(probe.os(), probe.home(), &|name| probe.env(name));
        let config = mode.config_dir();
        let mut detection = detect_binary(probe, "goose", vec![config.join("config.yaml")]);
        // The desktop app has no `goose` on PATH. It has been run when its config
        // directory holds a `config.yaml`, and on macOS it is an app bundle.
        // Such an install has no binary and no version: `kenari goose` cannot start it
        // (the launcher says the program is missing), `setup --persist` can configure it.
        if !detection.installed
            && (probe.exists(&config.join("config.yaml"))
                || (probe.os() == Os::MacOs && probe.exists(Path::new("/Applications/Goose.app"))))
        {
            detection.installed = true;
        }
        detection
    }

    fn protocols(&self) -> &'static [kenari_core::Protocol] {
        &[
            kenari_core::Protocol::OpenAiChat,
            kenari_core::Protocol::AnthropicMessages,
            kenari_core::Protocol::OpenAiResponses,
        ]
    }

    /// 1.53.0 (`docs/smoke/goose.md`) and 1.54.0 (the launch again, `docs/smoke/r91-goose-smoke.sh`,
    /// and the persistent provider, `docs/smoke/goose-desktop.md`), bounded below the next
    /// minor. Widened by the canary (DESIGN.md §10).
    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.53.0, <1.55.0").expect("a valid range"))
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[
            Strategy::Env,
            Strategy::ShadowHome,
            Strategy::Router,
            Strategy::OwnedFile,
        ]
    }

    /// The literal first: it is the only route that works for the app, the CLI and a plain
    /// `goose` with nothing for the person to do. `Paste` is the keyring through the app (see
    /// the module doc). There is no `Env`: the walk takes a paste before it would reach a
    /// variable, and the desktop app does not see a shell's exports.
    fn key_placements(&self) -> &'static [KeyPlacement] {
        &[KeyPlacement::Literal, KeyPlacement::Paste]
    }

    fn options(&self) -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "the model Goose starts on",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which Kenari models the provider lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "GOOSE_THINKING_EFFORT for the session (off, low, medium, high, max)",
                },
            ],
        }
    }

    fn launch(&self, cx: &LaunchCx<'_>) -> Result<LaunchPlan, PlanError> {
        let shared = &cx.shared;
        guard_passthrough(META.name, cx.args, &GUARD)?;
        let mode = Mode::of(shared.os, shared.home, &|name| {
            shared.env(name).map(str::to_string)
        });

        let selection = select(
            shared,
            META.name,
            self.protocols(),
            &protocol_order,
            &[("model", shared.choices.model.as_deref())],
        )?
        .require_any(META.name)?;
        let (default, default_protocol, default_note) = default_pick(shared, &selection, META.id)?;

        let of = |protocol: Protocol| -> Vec<&ModelSpec> {
            selection
                .picked
                .iter()
                .filter(|(_, p)| *p == protocol)
                .map(|(m, _)| *m)
                .collect()
        };
        let mut files = Vec::new();
        let chat = of(Protocol::OpenAiChat);
        let responses = of(Protocol::OpenAiResponses);
        let messages = of(Protocol::AnthropicMessages);
        for (name, display, protocol, models) in [
            (OPENAI_PROVIDER, "Kenari", Protocol::OpenAiChat, &chat),
            (
                RESPONSES_PROVIDER,
                "Kenari (Responses)",
                Protocol::OpenAiResponses,
                &responses,
            ),
            (
                MESSAGES_PROVIDER,
                "Kenari (Messages)",
                Protocol::AnthropicMessages,
                &messages,
            ),
        ] {
            if models.is_empty() {
                continue;
            }
            let provider = render_provider(name, display, protocol, models, shared.key_env);
            files.push(ShadowFile {
                rel: [
                    mode.config_rel(),
                    "custom_providers",
                    &format!("{name}.json"),
                ]
                .iter()
                .collect(),
                content: ShadowContent::Replace {
                    contents: pretty(&provider),
                    key_slots: 0,
                },
            });
        }

        let provider = match default_protocol {
            Protocol::AnthropicMessages => MESSAGES_PROVIDER,
            Protocol::OpenAiResponses => RESPONSES_PROVIDER,
            Protocol::OpenAiChat => OPENAI_PROVIDER,
        };
        let mut plan = LaunchPlan::new(program(cx.detection, "goose"))
            .args(cx.args.iter().cloned())
            .env(shared.key_env, EnvValue::StandIn)
            .env("GOOSE_PROVIDER", EnvValue::Lit(provider.into()))
            .env("GOOSE_MODEL", EnvValue::Lit(default.id.clone()))
            .env(mode.env_name(), EnvValue::ShadowPath(ShadowId("home")));
        plan.shadows.push(ShadowSpec {
            id: ShadowId("home"),
            real: mode.real().to_path_buf(),
            files,
        });
        plan.router = Some(cx.router_spec());

        let (effort, effort_note) = effort_level(shared, &EFFORTS, META.id)?;
        let mut pin_note = None;
        let effort = effort.filter(|level| match effort_use(default, level) {
            EffortUse::Unsupported(n) => {
                pin_note = Some(n);
                false
            }
            used => {
                pin_note = used.notice();
                true
            }
        });
        let mut replaced = vec!["GOOSE_PROVIDER", "GOOSE_MODEL"];
        if let Some(level) = effort {
            plan.env_set
                .push(("GOOSE_THINKING_EFFORT".into(), EnvValue::Lit(level)));
            replaced.push("GOOSE_THINKING_EFFORT");
        }
        let replaced: Vec<String> = replaced
            .into_iter()
            .filter(|name| shared.env(name).is_some())
            .map(str::to_string)
            .collect();
        plan.notices
            .extend(override_notice(&replaced, "your environment"));
        plan.notices.extend(default_note);
        plan.notices.extend(effort_note);
        plan.notices.extend(pin_note);

        plan.notices.extend(left_out_notice(
            META.name,
            &selection.left_out,
            self.protocols(),
        ));
        // Only the default Windows layout hides it: a `GOOSE_PATH_ROOT` of the user's
        // already has `.agents` inside it.
        if matches!(mode, Mode::PathRoot { .. })
            && shared.os == Os::Windows
            && shared.env("GOOSE_PATH_ROOT").is_none()
        {
            plan.notices.push(notice(
                NoticeLevel::Warning,
                "on Windows Goose is moved as a whole for this session, so skills and plugins under ~/.agents are not visible in it",
            ));
        }
        Ok(plan)
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        if !self.key_placements().contains(&cx.placement) {
            return Err(refuse_placement(META.name));
        }
        let shared = &cx.shared;
        let mode = Mode::of(shared.os, shared.home, &|name| {
            shared.env(name).map(str::to_string)
        });
        let dir = mode.config_dir().join("custom_providers");
        let selection = select(shared, META.name, self.protocols(), &protocol_order, &[])?;

        let mut plan = InstallPlan::default();
        for (name, display, protocol) in PROVIDERS {
            let models: Vec<&ModelSpec> = selection
                .picked
                .iter()
                .filter(|(_, p)| *p == protocol)
                .map(|(m, _)| *m)
                .collect();
            if models.is_empty() {
                continue;
            }
            let path = dir.join(format!("{name}.json"));
            let mut provider = render_provider(name, display, protocol, &models, KEY_VARIABLE);
            // A persistent file is addressed to the gateway: there is no router to hold the key.
            provider["base_url"] = json!(shared.gateway.base_url(protocol, UrlStyle::Root));
            if cx.placement == KeyPlacement::Literal {
                provider["api_key_env"] = json!("");
                provider["requires_auth"] = json!(false);
                provider["headers"] = json!({"Authorization": format!("Bearer {KEY_PLACEHOLDER}")});
                plan.secret_copies.push(SecretCopy {
                    path: path.clone(),
                    description: format!("the Kenari key for Goose, in its provider \"{display}\""),
                });
            }
            plan.ops.push(Op::WriteOwnedFile {
                path,
                contents: goose_form(&provider),
                mode: None,
            });
        }
        if cx.placement == KeyPlacement::Paste {
            let into =
                "Goose > Settings > Models > Configure providers > Kenari > API key".to_string();
            plan.ops.push(Op::Instruct {
                steps: vec![format!(
                    "Paste the Kenari key into: {into} (the \"Kenari (Responses)\" and \"Kenari (Messages)\" providers name the same secret, {KEY_VARIABLE}, so once is enough)"
                )],
            });
            plan.paste = Some(PasteKey { into });
            plan.notices.push(notice(
                NoticeLevel::Info,
                format!(
                    "Goose keeps the key you paste in its own secret store: the system keyring, or ~/.config/goose/secrets.yaml where there is none (name {KEY_VARIABLE}). kenari did not write it and cannot take it back: `kenari remove goose` revokes the key, and Goose's provider settings delete its copy"
                ),
            ));
        }
        if !selection.picked.is_empty() {
            plan.notices.push(notice(
                NoticeLevel::Info,
                "when Goose saves a provider (the key you paste, or any edit in its provider form) it writes the file again in its own layout; kenari writes the files in that layout, so a save changes nothing and `kenari sync` and `kenari remove` carry on. An edit of a value kenari wrote is still reported",
            ));
        }
        if selection.picked.is_empty() {
            plan.notices.push(empty_list_notice(META.name));
        } else {
            plan.notices.push(notice(
                NoticeLevel::Info,
                "choose Kenari in Goose under Settings > Models > Configure providers, or start a session with: GOOSE_PROVIDER=kenari GOOSE_MODEL=<id> goose",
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
        let chat = base_url(cx.gateway, Protocol::OpenAiChat);
        let origin = cx.gateway.origin();
        let steps = vec![
            "Run Goose through kenari: kenari run goose. It adds custom provider files (kenari for Chat Completions, kenari-responses for the models served over Responses, kenari-messages for Claude models) to a mirror of your Goose config directory, pointed at a local router, with the credential by reference (api_key_env naming a variable made for that run, not KENARI_API_KEY, that holds a stand-in: the Kenari key never enters Goose, the router attaches it), and starts Goose with GOOSE_PROVIDER and GOOSE_MODEL set. Your own config, sessions and extensions are unchanged.".to_string(),
            "Goose runs one provider at a time. kenari starts on the provider of the default model, so /model lists the models of that provider; the others are available through goose configure.".to_string(),
            format!(
                "Without kenari, per process and with no files (no model list, no context or reasoning metadata, Chat Completions only), with {KEY_VARIABLE} holding a key made for Goose alone (the one `kenari setup --persist goose` makes, or one from API Keys in the Kenari dashboard), never your login key:"
            ),
            format!(
                "  GOOSE_PROVIDER=openai GOOSE_MODEL=<id> OPENAI_BASE_URL={chat} OPENAI_API_KEY=\"${KEY_VARIABLE}\" goose session"
            ),
            "Goose's openai engine chooses Responses by itself for the o-series and gpt-5 and later model names, whatever the gateway serves them over; a model Kenari only serves over Chat Completions needs the provider file below, whose base_path fixes the wire.".to_string(),
            format!(
                "Persistently, `kenari setup --persist goose` writes the provider files (custom_providers/kenari.json, kenari-responses.json and kenari-messages.json in Goose's config directory) and makes a key for Goose alone: it is stored in those files after you agree, or shown once for you to paste into Goose, which keeps it as the secret {KEY_VARIABLE}. `kenari sync goose` refreshes them and `kenari remove goose` takes them away and revokes the key."
            ),
            format!(
                "By hand, save a provider file of your own as custom_providers/kenari-manual.json (not kenari.json, which setup owns): {{\"name\": \"kenari-manual\", \"engine\": \"openai\", \"display_name\": \"Kenari (manual)\", \"api_key_env\": \"{KEY_VARIABLE}\", \"base_url\": \"{origin}\", \"base_path\": \"{CHAT_PATH}\", \"dynamic_models\": false, \"models\": [{{\"name\": \"<id>\", \"context_limit\": 200000}}]}}, with {KEY_VARIABLE} holding a key made for Goose alone, never your login key or KENARI_API_KEY. A base_path replaces the path of base_url; for Responses use base_path \"{RESPONSES_PATH}\". The desktop app lists it under Custom Providers."
            ),
            "Goose has no field for image or document support, so it decides images from its own model catalog by name.".to_string(),
        ];
        Guide {
            steps,
            links: vec![
                ("Goose providers".into(), META.provider_docs.into()),
                ("kenari CLI".into(), "https://kenari.id/en/docs/cli".into()),
            ],
        }
    }
}

/// The text of a persistent provider file in the form Goose writes it back in
/// (`serde_json::to_string_pretty` of its `DeclarativeProviderConfig`, no final newline):
/// all fields in Goose's order, defaults explicit, each model with its cost fields. `provider`
/// is what [`render_provider`] made plus the persistent fields. Captured from Goose 1.53.0 and
/// 1.54.0, which wrote the same bytes; `preserves_thinking` is the engine's default (`true` for
/// `openai`, `false` for `anthropic`).
fn goose_form(provider: &Value) -> String {
    let get = |key: &str| provider.get(key).cloned().unwrap_or(Value::Null);
    let models: Vec<Value> = provider
        .get("models")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|m| {
                    json!({
                        "name": m["name"],
                        "context_limit": m.get("context_limit").cloned().unwrap_or(Value::Null),
                        "input_token_cost": null,
                        "output_token_cost": null,
                        "currency": null,
                        "supports_cache_control": null,
                        "reasoning": m.get("reasoning") == Some(&Value::Bool(true)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let anthropic = provider["engine"] == "anthropic";
    let form = json!({
        "name": get("name"),
        "engine": get("engine"),
        "display_name": get("display_name"),
        "description": null,
        "api_key_env": get("api_key_env"),
        "base_url": get("base_url"),
        "models": models,
        "headers": get("headers"),
        "session_id_header_override": null,
        "timeout_seconds": null,
        "supports_streaming": get("supports_streaming"),
        "requires_auth": get("requires_auth"),
        "catalog_provider_id": null,
        "base_path": get("base_path"),
        "env_vars": null,
        "auth": null,
        "dynamic_models": get("dynamic_models"),
        "skip_canonical_filtering": false,
        "model_doc_link": null,
        "setup_steps": [],
        "toolshim": false,
        "preserves_thinking": !anthropic,
        "emit_clear_thinking": false,
        "setup": null,
    });
    serde_json::to_string_pretty(&form).expect("a JSON value always serializes")
}

/// One `custom_providers/<name>.json` for `protocol`, listing exactly `models`
/// (`dynamic_models: false`, so Goose does not add everything the gateway serves, image
/// and video models included). The base URL is Goose's: `/v1` for the openai engine,
/// which appends `chat/completions`, and the root for the anthropic engine, which
/// appends `v1/messages`.
pub fn render_provider(
    name: &str,
    display_name: &str,
    protocol: Protocol,
    models: &[&ModelSpec],
    key_env: &str,
) -> Value {
    let engine = match protocol {
        Protocol::AnthropicMessages => "anthropic",
        Protocol::OpenAiChat | Protocol::OpenAiResponses => "openai",
    };
    let mut provider = Map::new();
    provider.insert("name".into(), json!(name));
    provider.insert("engine".into(), json!(engine));
    provider.insert("display_name".into(), json!(display_name));
    provider.insert("api_key_env".into(), json!(key_env));
    match protocol {
        // A `base_path` replaces the path of the URL, so the URL is the origin and the
        // path is the plan's own.
        Protocol::OpenAiChat | Protocol::OpenAiResponses => {
            provider.insert(
                "base_url".into(),
                json!(router_url_in(protocol, UrlStyle::Root)),
            );
            let path = match protocol {
                Protocol::OpenAiResponses => RESPONSES_PATH,
                _ => CHAT_PATH,
            };
            provider.insert("base_path".into(), json!(path));
        }
        Protocol::AnthropicMessages => {
            provider.insert(
                "base_url".into(),
                json!(router_url_in(protocol, UrlStyle::Root)),
            );
        }
    }
    provider.insert("requires_auth".into(), json!(true));
    provider.insert("supports_streaming".into(), json!(true));
    provider.insert("dynamic_models".into(), json!(false));
    provider.insert(
        "models".into(),
        Value::Array(models.iter().map(|m| render_model(m)).collect()),
    );
    Value::Object(provider)
}

/// What Goose is best at per model: the OpenAI families its own engine sends over
/// Responses when it chooses by name (`o1`, `o3`, `o4-mini`, `gpt-5*`, `gpt-6*`; observed on
/// 1.53.0, and `gpt-4*`, `gpt-oss-*` and the rest stay on Chat) go over Responses when
/// the gateway serves them so, which keeps what worked before the plan set the path
/// itself. Everything else goes over Chat Completions, and Anthropic's own models take
/// Messages by the shared rule. A family this misses simply goes over Chat, which the
/// plan's `base_path` makes certain.
fn protocol_order(spec: &ModelSpec) -> Vec<Protocol> {
    let id = spec.id.as_str();
    let reasoning_family = id.starts_with("gpt-5")
        || id.starts_with("gpt-6")
        || id
            .strip_prefix('o')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    if spec.owned_by.as_deref() == Some("openai") && reasoning_family {
        vec![
            Protocol::OpenAiResponses,
            Protocol::OpenAiChat,
            Protocol::AnthropicMessages,
        ]
    } else {
        CHAT_FIRST.to_vec()
    }
}

/// One `models` entry (Goose's `ModelInfo`).
pub fn render_model(spec: &ModelSpec) -> Value {
    let mut model = Map::new();
    model.insert("name".into(), json!(spec.id));
    if let Some(context) = published(spec.context) {
        model.insert("context_limit".into(), json!(context));
    }
    // Either the flag or the levels say the model reasons, a flag that says no wins, and
    // unknown stays off, which is Goose's default.
    if reasons(spec) == Some(true) {
        model.insert("reasoning".into(), json!(true));
    }
    Value::Object(model)
}

#[cfg(test)]
mod persist_tests;
#[cfg(test)]
mod tests;
