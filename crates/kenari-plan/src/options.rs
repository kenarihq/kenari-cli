use serde::Serialize;

/// The options a harness accepts in `[harness.<id>]` and `kenari configure <id>`.
#[derive(Debug, Clone, Serialize)]
pub struct OptionSchema {
    pub specs: Vec<OptionSpec>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OptionSpec {
    pub key: &'static str,
    pub kind: OptionValueKind,
    pub help: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub enum OptionValueKind {
    /// A Kenari model id, checked against the catalog.
    Model,
    Effort,
    Preset,
    Bool,
    Choice {
        values: &'static [&'static str],
    },
    /// A routed slot (Claude Code, Codex, Grok): `"native"`, one of `extra`, or
    /// `{ model = "<id>", effort = "<level>" }`.
    Role {
        extra: &'static [&'static str],
    },
}

impl OptionSchema {
    /// `model`, `small_model`, `preset`, `effort`: what most harnesses need.
    pub fn default_models() -> OptionSchema {
        OptionSchema {
            specs: vec![
                OptionSpec {
                    key: "model",
                    kind: OptionValueKind::Model,
                    help: "default Kenari model",
                },
                OptionSpec {
                    key: "small_model",
                    kind: OptionValueKind::Model,
                    help: "model for background tasks, if the harness has one",
                },
                OptionSpec {
                    key: "preset",
                    kind: OptionValueKind::Preset,
                    help: "which models the harness lists: agentic, all, free, or a list",
                },
                OptionSpec {
                    key: "effort",
                    kind: OptionValueKind::Effort,
                    help: "reasoning level to pin, if the harness supports it",
                },
            ],
        }
    }
}
