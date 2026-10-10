//! Install plans: strategies OwnedFile, ToolCommand, PatchedFile, DeepLink and Manual
//! (DESIGN.md §5.6). Every op is recorded in the ownership manifest so `kenari remove`
//! can undo exactly what kenari did, and nothing else.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::launch::{Arg, Notice, Program};

/// Stands in for the Kenari key inside contents and values that cannot reference an
/// env var. The executor substitutes it at apply time and records a [`SecretCopy`].
/// A plan that contains it without declaring the copy is rejected by the executor.
pub const KEY_PLACEHOLDER: &str = "{{kenari:api-key}}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    Json,
    /// JSON with comments and trailing commas (OpenCode, Kilo, Zed, VS Code).
    Jsonc,
    Toml,
    Yaml,
    /// `KEY=value` lines.
    DotEnv,
}

/// A structural edit addressed by JSON pointer (RFC 6901), also used for TOML and
/// YAML. `/language_models/openai_compatible/kenari`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "op")]
pub enum Edit {
    /// Create parents as objects; replace whatever is at `pointer`.
    Set {
        pointer: String,
        value: serde_json::Value,
    },
    /// Deep-merge an object into whatever object is at `pointer` (created if missing).
    /// Keys kenari sets are recorded; on removal only those keys go.
    Merge {
        pointer: String,
        value: serde_json::Value,
    },
    /// Remove `pointer` if present. Only for `ShadowContent::Merge` (temporary
    /// copies): the persistent editor refuses it, because a revert of a removal is
    /// ambiguous (DESIGN.md §5.6).
    Remove { pointer: String },
    /// For arrays of objects (Copilot's `chatLanguageModels.json`, Continue's
    /// `models`): replace the element whose `key` field equals `value[key]`, or append.
    Upsert {
        pointer: String,
        key: &'static str,
        value: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Op {
    /// A file kenari owns outright. Removal deletes it. Refuses to overwrite a file
    /// that exists and is not in the manifest.
    WriteOwnedFile {
        path: PathBuf,
        contents: String,
        mode: Option<u32>,
    },
    /// Surgical edits in a file the user also owns. Formatting and comments outside
    /// the edited values are preserved byte for byte. Only `Set`, `Merge` and
    /// `Upsert` are accepted, ownership is per object key, arrays are addressed only
    /// by `Upsert`, and a `Set` over an existing TOML table kenari did not create is
    /// refused, so harness plans `Merge` into tables (DESIGN.md §5.6).
    Patch {
        path: PathBuf,
        format: Format,
        edits: Vec<Edit>,
        create_if_missing: bool,
        /// JSON pointers of keys kenari owns that the app itself rewrites in normal use
        /// (Cline's `providers.kenari.updatedAt`, which it re-stamps on every run). A change
        /// to a volatile key, or to anything inside it, is not drift (M4-1): `sync` writes
        /// it again and `remove` takes it away with the rest of kenari's keys, and neither
        /// stops. Any other change inside kenari's keys still stops with the diff. Each
        /// target module says what it marks and why, or that its app rewrites nothing.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        volatile: Vec<String>,
    },
    /// The harness's own CLI (ToolCommand). The Kenari key is never allowed here,
    /// in `args` or in `undo`: the executor refuses `KEY_PLACEHOLDER` on any command
    /// line (DESIGN.md §8). `redact` lists arg indexes to mask in reports and the
    /// manifest for other sensitive values. `undo` reverses the command, when there is one.
    Run {
        program: Program,
        args: Vec<Arg>,
        redact: Vec<usize>,
        undo: Option<Box<Op>>,
    },
    /// DeepLink. The executor opens it, or prints it when there is no browser. A URL
    /// never carries the Kenari key (refused like a command line).
    OpenUrl { url: String },
    /// Manual steps, printed and recorded so `status` can say "needs a manual step".
    Instruct { steps: Vec<String> },
}

/// A place the key now lives in plain text. Shown before applying (consent),
/// updated by `kenari login`, removed by `kenari logout` and `kenari remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretCopy {
    pub path: PathBuf,
    pub description: String,
}

/// Where a persistent target holds its Kenari key (docs/m4-spec.md D2). The key is always a
/// per-tool child key (or, with `--use-login-key`, the login key); never a launch stand-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyPlacement {
    /// The target reads this variable when it runs, and `kenari env --harness <id>` prints
    /// the export. Only for programs started from a shell: a GUI app does not see it.
    Env(&'static str),
    /// A literal copy in the target's own file: a [`SecretCopy`] in the plan, shown before
    /// it is applied and stored only after the person's consent for this target.
    Literal,
    /// The person pastes the key into the app's UI. The plan writes nothing; kenari prints
    /// the key once on the terminal, after consent, and says where it goes.
    Paste,
}

/// What a plan does with the key, for display and for consent. Worked out from the plan,
/// never declared twice: see [`InstallPlan::delivery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyDelivery {
    /// The plan needs no key (a link the app answers with its own prompt).
    None,
    Literal,
    Paste {
        into: String,
    },
    Env {
        variable: String,
    },
}

/// The plan's `paste` field: where in the app the person pastes the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PasteKey {
    /// A place in the app's UI, in words: "Settings > Providers > Kenari > API key".
    pub into: String,
}

/// The plan's `env_key` field: the variable the target reads the key from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvKey {
    pub variable: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InstallPlan {
    pub ops: Vec<Op>,
    pub secret_copies: Vec<SecretCopy>,
    pub notices: Vec<Notice>,
    /// [`KeyPlacement::Paste`]: nothing is written, the key is shown once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paste: Option<PasteKey>,
    /// [`KeyPlacement::Env`]: the files refer to this variable, which holds the key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_key: Option<EnvKey>,
}

impl InstallPlan {
    /// How this plan hands the target its key. At most one way: a plan that declares copies
    /// and also a paste step is a bug in the module, which the executor refuses.
    pub fn delivery(&self) -> KeyDelivery {
        if !self.secret_copies.is_empty() {
            KeyDelivery::Literal
        } else if let Some(paste) = &self.paste {
            KeyDelivery::Paste {
                into: paste.into.clone(),
            }
        } else if let Some(env) = &self.env_key {
            KeyDelivery::Env {
                variable: env.variable.clone(),
            }
        } else {
            KeyDelivery::None
        }
    }

    /// Whether more than one of the three ways is declared.
    pub fn delivery_is_ambiguous(&self) -> bool {
        [
            !self.secret_copies.is_empty(),
            self.paste.is_some(),
            self.env_key.is_some(),
        ]
        .into_iter()
        .filter(|declared| *declared)
        .count()
            > 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy() -> SecretCopy {
        SecretCopy {
            path: "/h/.config/x/settings.json".into(),
            description: "d".into(),
        }
    }

    #[test]
    fn the_delivery_is_read_from_the_plan_and_not_declared_twice() {
        assert_eq!(InstallPlan::default().delivery(), KeyDelivery::None);
        let literal = InstallPlan {
            secret_copies: vec![copy()],
            ..InstallPlan::default()
        };
        assert_eq!(literal.delivery(), KeyDelivery::Literal);
        let paste = InstallPlan {
            paste: Some(PasteKey {
                into: "Settings > Providers > Kenari > API key".into(),
            }),
            ..InstallPlan::default()
        };
        assert_eq!(
            paste.delivery(),
            KeyDelivery::Paste {
                into: "Settings > Providers > Kenari > API key".into()
            }
        );
        let env = InstallPlan {
            env_key: Some(EnvKey {
                variable: "ZED_KENARI_KEY".into(),
            }),
            ..InstallPlan::default()
        };
        assert_eq!(
            env.delivery(),
            KeyDelivery::Env {
                variable: "ZED_KENARI_KEY".into()
            }
        );
        assert!(!literal.delivery_is_ambiguous() && !paste.delivery_is_ambiguous());
    }

    #[test]
    fn a_plan_that_declares_two_ways_to_hold_the_key_is_ambiguous() {
        let both = InstallPlan {
            secret_copies: vec![copy()],
            paste: Some(PasteKey { into: "x".into() }),
            ..InstallPlan::default()
        };
        assert!(both.delivery_is_ambiguous());
        let all = InstallPlan {
            env_key: Some(EnvKey {
                variable: "V".into(),
            }),
            ..both
        };
        assert!(all.delivery_is_ambiguous());
    }
}
