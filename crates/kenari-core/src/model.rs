//! What a model can do, normalized once from the live catalog. DESIGN.md §6.2.
//!
//! Every harness renders these into its own schema. No harness reads image,
//! context or reasoning capability from `/v1/models` correctly on its own, so this
//! type is what makes Kenari models behave properly everywhere.
//!
//! The tri-state rule from the old CLI holds for every `Option` here: `None` means
//! the gateway published nothing, which is not the same as "unsupported". Renderers
//! branch on both cases explicitly. An empty `efforts` list means "no levels"; `None`
//! means "unknown".

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
    /// The model reads PDFs itself.
    Pdf,
    /// Kenari reads attached documents for any chat model (DESIGN.md §6.2). Harnesses
    /// name this differently (`pdf`, `attachment`, ...); the renderer decides.
    File,
    Audio,
    Video,
}

impl Modality {
    pub fn from_wire(name: &str) -> Option<Modality> {
        Some(match name {
            "text" => Modality::Text,
            "image" => Modality::Image,
            "pdf" => Modality::Pdf,
            "file" => Modality::File,
            "audio" => Modality::Audio,
            "video" => Modality::Video,
            _ => return None,
        })
    }
}

/// A reasoning level. The gateway's vocabulary is open (seven levels in production
/// including `minimal`), so unknown values are kept, not rejected. The gateway clamps
/// what a model cannot do.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Effort(pub String);

impl Effort {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reasoning {
    /// `reasoning` from the catalog. `None` when absent.
    pub supported: Option<bool>,
    /// `reasoning_options`. `None` = not published, `Some(vec![])` = no levels.
    pub efforts: Option<Vec<Effort>>,
    /// `reasoning_toggle`: reasoning can be switched off per request.
    pub toggle: Option<bool>,
    /// `reasoning_default` (server field to be added, DESIGN.md §12.1).
    pub default: Option<Effort>,
}

/// Token prices in micro-rupiah per 1M tokens (`micro_idr_per_1m_tokens`). Only set
/// when the catalog used that documented unit; any other unit leaves the price
/// unknown rather than printing a wrong number.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Price {
    pub free: bool,
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    /// The id to send as `model`, e.g. `glm-5-2`. Never contains `/` or whitespace.
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub owned_by: Option<String>,
    #[serde(default)]
    pub context: Option<u64>,
    /// `max_output_tokens` (server field to be added, DESIGN.md §12.1).
    #[serde(default)]
    pub max_output: Option<u64>,
    #[serde(default)]
    pub input: BTreeSet<Modality>,
    #[serde(default)]
    pub output: BTreeSet<Modality>,
    /// `endpoints`, e.g. `chat`, `images`. Empty when not published.
    #[serde(default)]
    pub endpoints: BTreeSet<String>,
    #[serde(default)]
    pub tool_call: Option<bool>,
    #[serde(default)]
    pub reasoning: Reasoning,
    /// `protocols` from the catalog, or inferred while the server field is missing
    /// (DESIGN.md §12.1). Never empty for a chat model.
    #[serde(default)]
    pub protocols: BTreeSet<Protocol>,
    #[serde(default)]
    pub protocols_inferred: bool,
    #[serde(default)]
    pub price: Option<Price>,
    /// Epoch seconds.
    #[serde(default)]
    pub sunset_at: Option<i64>,
    #[serde(default)]
    pub subscriber_only: bool,
}

impl ModelSpec {
    pub fn is_chat(&self) -> bool {
        self.endpoints.contains("chat")
    }

    pub fn accepts(&self, modality: Modality) -> bool {
        self.input.contains(&modality)
    }

    pub fn is_free(&self) -> bool {
        self.price.as_ref().is_some_and(|p| p.free)
    }

    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

/// Which models a harness is given. DESIGN.md §6.2.
///
/// Serialized as `"agentic"`, `"all"`, `"free"` or a list of ids, which is how it
/// appears in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Preset {
    Named(PresetName),
    /// An explicit list of ids.
    Ids(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PresetName {
    /// Chat endpoint, `tool_call != Some(false)`, and not sunsetting within 7 days.
    Agentic,
    /// Every chat model.
    All,
    /// Chat models with `price.free`.
    Free,
}

impl PresetName {
    pub fn as_str(self) -> &'static str {
        match self {
            PresetName::Agentic => "agentic",
            PresetName::All => "all",
            PresetName::Free => "free",
        }
    }

    pub fn from_name(name: &str) -> Option<PresetName> {
        [PresetName::Agentic, PresetName::All, PresetName::Free]
            .into_iter()
            .find(|p| p.as_str() == name)
    }
}

impl Default for Preset {
    fn default() -> Self {
        Preset::Named(PresetName::Agentic)
    }
}

/// A model id the gateway could have issued: non-empty, no `/`, no whitespace. Shared
/// by catalog parsing and config validation so both reject the same strings.
pub fn is_valid_model_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|c| c == '/' || c.is_whitespace())
}

/// The longest display name a catalog entry keeps, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// A model id as the catalog may publish it: `[A-Za-z0-9._:+-]{1,128}` (R59). Stricter
/// than [`is_valid_model_id`], which also guards what a person types into a config: a
/// catalog id ends up inside other programs' config files, so anything with a shell,
/// template or path meaning is refused where the catalog is parsed.
pub fn is_catalog_model_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'+' | b'-'))
}

/// A reasoning level as the catalog may publish it: `[a-z0-9_-]{1,32}` (R59).
pub fn is_effort_level(level: &str) -> bool {
    (1..=32).contains(&level.len())
        && level
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// A display name made inert (R59): printable text only, without `{`, `}`, `$`, a
/// backtick or `\`, no leading `!`, at most [`MAX_NAME_CHARS`] characters. May be empty.
pub fn sanitize_display_name(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_invisible_format(*c))
        .filter(|c| !matches!(c, '{' | '}' | '$' | '`' | '\\'))
        .collect();
    let kept = kept.trim().trim_start_matches(['!', ' ']);
    let capped: String = kept.chars().take(MAX_NAME_CHARS).collect();
    capped.trim_end().to_owned()
}

/// Zero-width, bidirectional and line-separator characters: not control characters to
/// Rust, but invisible, and able to make a name read as something it is not.
fn is_invisible_format(c: char) -> bool {
    matches!(c,
        '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206f}' | '\u{feff}')
}

impl<'de> Deserialize<'de> for Preset {
    /// Hand-written rather than `untagged` so a typo says what was expected, instead
    /// of serde's "data did not match any variant".
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        const EXPECTED: &str = "\"agentic\", \"all\", \"free\" or a list of model ids";

        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Preset;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(EXPECTED)
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Preset, E> {
                PresetName::from_name(v).map(Preset::Named).ok_or_else(|| {
                    E::custom(format!("unknown preset \"{v}\", expected {EXPECTED}"))
                })
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Preset, A::Error> {
                let mut ids: Vec<String> = Vec::new();
                while let Some(id) = seq.next_element::<String>()? {
                    if !is_valid_model_id(&id) {
                        return Err(serde::de::Error::custom(format!(
                            "\"{id}\" is not a model id (no empty strings, `/` or spaces)"
                        )));
                    }
                    ids.push(id);
                }
                if ids.is_empty() {
                    return Err(serde::de::Error::custom(
                        "a preset list must name at least one model id",
                    ));
                }
                Ok(Preset::Ids(ids))
            }
        }

        deserializer.deserialize_any(V)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn de(json: &str) -> Result<Preset, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn preset_reads_names_and_id_lists() {
        assert_eq!(
            de("\"agentic\"").unwrap(),
            Preset::Named(PresetName::Agentic)
        );
        assert_eq!(de("\"all\"").unwrap(), Preset::Named(PresetName::All));
        assert_eq!(de("\"free\"").unwrap(), Preset::Named(PresetName::Free));
        assert_eq!(
            de("[\"glm-5-2\", \"gpt-6-sol\"]").unwrap(),
            Preset::Ids(vec!["glm-5-2".into(), "gpt-6-sol".into()])
        );
    }

    #[test]
    fn preset_errors_say_what_was_expected() {
        for (input, needle) in [
            ("\"cheap\"", "unknown preset \"cheap\""),
            ("[]", "at least one model id"),
            ("[\"kenari/glm-5-2\"]", "is not a model id"),
            ("[\"a b\"]", "is not a model id"),
            ("[\"\"]", "is not a model id"),
            ("5", "expected \"agentic\""),
            ("[1]", "invalid type"),
        ] {
            let err = de(input).unwrap_err().to_string();
            assert!(err.contains(needle), "{input}: {err}");
        }
    }

    #[test]
    fn preset_round_trips_through_json() {
        for p in [
            Preset::default(),
            Preset::Named(PresetName::Free),
            Preset::Ids(vec!["a".into(), "b".into()]),
        ] {
            let text = serde_json::to_string(&p).unwrap();
            assert_eq!(de(&text).unwrap(), p);
        }
        assert_eq!(
            serde_json::to_string(&Preset::default()).unwrap(),
            "\"agentic\""
        );
    }

    #[test]
    fn model_ids_reject_slashes_and_whitespace() {
        assert!(is_valid_model_id("glm-5-2"));
        assert!(is_valid_model_id("agnes-2-0-flash:free"));
        assert!(!is_valid_model_id(""));
        assert!(!is_valid_model_id("kenari/glm"));
        assert!(!is_valid_model_id("a b"));
        assert!(!is_valid_model_id("a\tb"));
    }

    #[test]
    fn a_spec_missing_every_optional_field_still_deserializes() {
        // A cache written before a field existed must read as "unknown", not fail:
        // the old CLI crashed a launch on `undefined.length` here.
        let spec: ModelSpec = serde_json::from_str("{\"id\":\"glm-5-2\"}").unwrap();
        assert_eq!(spec.id, "glm-5-2");
        assert_eq!(spec.reasoning.efforts, None);
        assert_eq!(spec.context, None);
        assert!(spec.input.is_empty() && spec.protocols.is_empty());
        assert!(!spec.protocols_inferred && !spec.subscriber_only);
    }
}
