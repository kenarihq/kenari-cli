//! Three fake persistent targets, test doubles for the M4 platform (docs/m4-platform.md).
//! They are the worked example of a target module: what `detect`, `install`,
//! `key_placements` and the canary fixtures look like, with nothing real behind them.
//!
//! | id | holds the key | writes |
//! |---|---|---|
//! | `fake-literal` | a literal copy (or a paste, when the person declines the copy) | a JSONC settings file patched in place, an owned model list |
//! | `fake-paste` | by paste only | an owned file and one manual step |
//! | `fake-env` | in the variable `FAKE_ENV_KENARI_KEY` | an owned TOML file that names the variable |
//! | `fake-manual` | nothing: only manual steps | nothing |
//!
//! Each lives in `$HOME/.config/<id>/` and is "installed" when that directory exists; its
//! version is the first line of `VERSION` there. Compiled only with the `fake-target`
//! feature, and registered only when `KENARI_FAKE_TARGETS=1` is in the environment, so no
//! release build and no ordinary test sees them.

use std::sync::OnceLock;

use kenari_core::endpoint::{Gateway, Protocol, UrlStyle};
use kenari_core::{Modality, ModelSpec};
use kenari_plan::{
    Depth, Detection, EnvKey, Guide, Harness, InstallCx, InstallPlan, KeyPlacement, Kind,
    Lifecycle, Meta, Notice, Op, PasteKey, PlanError, Probe, SecretCopy, Strategy, Tier,
    KEY_PLACEHOLDER,
};
use semver::{Version, VersionReq};
use serde_json::{json, Map, Value};

use crate::common::{notice, parse_version};

/// The variable that registers the fakes.
pub const ENABLE_ENV: &str = "KENARI_FAKE_TARGETS";
/// The variable `fake-env` reads its key from.
pub const ENV_KEY_VARIABLE: &str = "FAKE_ENV_KENARI_KEY";

/// Whether the fakes are registered in this process.
pub fn enabled() -> bool {
    std::env::var(ENABLE_ENV).is_ok_and(|v| v == "1")
}

/// The built-in harnesses and then the fakes, built once.
pub fn registry() -> &'static [&'static dyn Harness] {
    static ALL: OnceLock<Vec<&'static dyn Harness>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: Vec<&'static dyn Harness> = crate::builtin().to_vec();
        all.push(&LITERAL);
        all.push(&PASTE);
        all.push(&ENV);
        all.push(&MANUAL);
        all
    })
}

pub struct Fake {
    meta: &'static Meta,
    placements: &'static [KeyPlacement],
}

const fn meta(id: &'static str, name: &'static str, kind: Kind) -> Meta {
    Meta {
        id,
        name,
        aliases: &[],
        kind,
        lifecycle: Lifecycle::Active,
        tier: Tier::Two,
        homepage: "https://example.invalid/fake-target",
        provider_docs: "https://example.invalid/fake-target/providers",
        alternative: None,
        unsupported_reason: None,
    }
}

static LITERAL_META: Meta = meta("fake-literal", "Fake Literal", Kind::Extension);
static PASTE_META: Meta = meta("fake-paste", "Fake Paste", Kind::Extension);
static ENV_META: Meta = meta("fake-env", "Fake Env", Kind::App);
static MANUAL_META: Meta = meta("fake-manual", "Fake Manual", Kind::App);

pub static LITERAL: Fake = Fake {
    meta: &LITERAL_META,
    placements: &[KeyPlacement::Literal, KeyPlacement::Paste],
};
pub static PASTE: Fake = Fake {
    meta: &PASTE_META,
    placements: &[KeyPlacement::Paste],
};
pub static MANUAL: Fake = Fake {
    meta: &MANUAL_META,
    placements: &[],
};
pub static ENV: Fake = Fake {
    meta: &ENV_META,
    placements: &[KeyPlacement::Env(ENV_KEY_VARIABLE)],
};

impl Fake {
    fn id(&self) -> &'static str {
        self.meta.id
    }

    fn dir(&self, home: &std::path::Path) -> std::path::PathBuf {
        home.join(".config").join(self.id())
    }

    fn settings(&self, home: &std::path::Path) -> std::path::PathBuf {
        self.dir(home).join("settings.jsonc")
    }

    fn base(gateway: &Gateway) -> String {
        gateway.base_url(Protocol::OpenAiChat, UrlStyle::V1)
    }
}

/// The catalog as the fake app's model list: one entry per model, keyed by id.
fn model_list(models: &[&ModelSpec]) -> Map<String, Value> {
    models
        .iter()
        .filter(|m| m.protocols.contains(&Protocol::OpenAiChat))
        .map(|m| {
            let mut entry = Map::new();
            entry.insert(
                "name".into(),
                json!(m.name.clone().unwrap_or_else(|| m.id.clone())),
            );
            if let Some(context) = m.context {
                entry.insert("context".into(), json!(context));
            }
            if let Some(max) = m.max_output {
                entry.insert("max_output".into(), json!(max));
            }
            entry.insert("image".into(), json!(m.input.contains(&Modality::Image)));
            (m.id.clone(), Value::Object(entry))
        })
        .collect()
}

impl Harness for Fake {
    fn meta(&self) -> &'static Meta {
        self.meta
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        let dir = self.dir(probe.home());
        let version_file = dir.join("VERSION");
        let (version, version_raw) = probe
            .read_to_string(&version_file)
            .map(|text| parse_version(text.lines().next().unwrap_or("")))
            .unwrap_or((None, None));
        Detection {
            installed: probe.exists(&dir) || probe.exists(&version_file),
            binary: None,
            version,
            version_raw,
            config_paths: vec![self.settings(probe.home())],
            ..Detection::default()
        }
    }

    fn tested(&self) -> Option<VersionReq> {
        Some(VersionReq::parse(">=1.2.0, <1.3.0").expect("a valid range"))
    }

    fn protocols(&self) -> &'static [Protocol] {
        &[Protocol::OpenAiChat]
    }

    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        match self.id() {
            "fake-literal" => &[Strategy::OwnedFile, Strategy::PatchedFile],
            "fake-manual" => &[Strategy::Manual],
            _ => &[Strategy::OwnedFile],
        }
    }

    fn key_placements(&self) -> &'static [KeyPlacement] {
        self.placements
    }

    fn install(&self, cx: &InstallCx<'_>) -> Result<InstallPlan, PlanError> {
        if self.id() == "fake-manual" {
            return Err(PlanError::Invalid(format!(
                "{} has nothing kenari can set up",
                self.meta.name
            )));
        }
        if !self.placements.contains(&cx.placement) {
            return Err(PlanError::Invalid(format!(
                "{} cannot hold the key that way",
                self.meta.name
            )));
        }
        let home = cx.shared.home;
        let models = cx.shared.models();
        let list = model_list(&models);
        let base = Fake::base(cx.shared.gateway);
        let mut plan = InstallPlan::default();
        let models_file = self.dir(home).join("kenari-models.json");
        let mut owned_text = serde_json::to_string_pretty(&json!({"models": list}))
            .expect("a JSON value serializes");
        owned_text.push('\n');

        match self.id() {
            "fake-literal" => {
                let settings = self.settings(home);
                let mut provider = json!({"name": "Kenari", "api_url": base, "models": list});
                if cx.placement == KeyPlacement::Literal {
                    provider["api_key"] = json!(KEY_PLACEHOLDER);
                    plan.secret_copies.push(SecretCopy {
                        path: settings.clone(),
                        description: "the Kenari key for Fake Literal, in its settings".into(),
                    });
                }
                plan.ops.push(Op::Patch {
                    path: settings,
                    format: kenari_plan::Format::Jsonc,
                    edits: vec![
                        kenari_plan::Edit::Merge {
                            pointer: "/providers/kenari".into(),
                            value: provider,
                        },
                        kenari_plan::Edit::Set {
                            pointer: "/default_provider".into(),
                            value: json!("kenari"),
                        },
                    ],
                    create_if_missing: true,
                    volatile: Vec::new(),
                });
            }
            "fake-paste" => {
                plan.ops.push(Op::WriteOwnedFile {
                    path: self.dir(home).join("provider.json"),
                    contents: serde_json::to_string_pretty(
                        &json!({"name": "Kenari", "api_url": base}),
                    )
                    .expect("a JSON value serializes")
                        + "\n",
                    mode: None,
                });
            }
            _ => {
                plan.ops.push(Op::WriteOwnedFile {
                    path: self.dir(home).join("kenari.toml"),
                    contents: format!(
                        "[provider.kenari]\napi_url = \"{base}\"\napi_key_env = \"{ENV_KEY_VARIABLE}\"\n"
                    ),
                    mode: None,
                });
                plan.env_key = Some(EnvKey {
                    variable: ENV_KEY_VARIABLE.into(),
                });
            }
        }
        plan.ops.push(Op::WriteOwnedFile {
            path: models_file,
            contents: owned_text,
            mode: None,
        });
        if cx.placement == KeyPlacement::Paste {
            let into = format!(
                "{} > Settings > Providers > Kenari > API key",
                self.meta.name
            );
            plan.ops.push(Op::Instruct {
                steps: vec![format!("Paste the Kenari key into: {into}")],
            });
            plan.paste = Some(PasteKey { into });
        }
        if models.is_empty() {
            plan.notices.push(notice(
                kenari_plan::NoticeLevel::Warning,
                "the Kenari catalog has no model this app can use, so its model list is empty",
            ));
        }
        let _: Option<Notice> = None;
        Ok(plan)
    }

    fn guide(&self, _cx: &kenari_plan::SharedCx<'_>) -> Guide {
        Guide {
            steps: vec![format!(
                "{} is a test double for the M4 platform; it has no real application.",
                self.meta.name
            )],
            links: vec![("Documentation".into(), self.meta.homepage.into())],
        }
    }
}

#[cfg(test)]
mod tests;
