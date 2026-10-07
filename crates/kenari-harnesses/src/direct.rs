//! What Factory Droid, Qwen Code and Goose share: tools that kenari points at the
//! gateway directly, with no router in between. Pure functions over catalog and
//! context values, no I/O, as everywhere in this crate.
//!
//! These three read the key from an environment variable of their own choosing
//! (`${KENARI_API_KEY}` in Droid's settings, Qwen's `envKey`, Goose's `api_key_env`),
//! so a plan sets exactly one `EnvValue::Key`, under the name [`KEY_ENV`]. It never
//! appears in a temp file or an argument (R1, R35).

use kenari_core::{ModelSpec, Protocol};
use kenari_plan::{Notice, NoticeLevel, PlanError, SharedCx};

use crate::common::notice;

pub(crate) use kenari_core::endpoint::KEY_ENV;

/// The first protocol of `order` that `spec` publishes. A model that published none
/// (a non-chat entry someone selected by id, or a catalog without the field) is
/// unknown, not unsupported, so it gets Chat Completions, the protocol every gateway
/// route has.
pub(crate) fn pick_protocol(spec: &ModelSpec, order: &[Protocol]) -> Option<Protocol> {
    if spec.protocols.is_empty() {
        return order
            .contains(&Protocol::OpenAiChat)
            .then_some(Protocol::OpenAiChat);
    }
    order.iter().copied().find(|p| spec.protocols.contains(p))
}

pub(crate) fn anthropic_owned(spec: &ModelSpec) -> bool {
    spec.owned_by.as_deref() == Some("anthropic")
}

/// The models a session lists: the preset's, plus the chosen default when the preset
/// leaves it out (a person who asks for a model by name gets it), in catalog order.
pub(crate) fn listed<'a>(shared: &SharedCx<'a>) -> Vec<&'a ModelSpec> {
    let chosen = shared.choices.model.as_deref();
    let preset = shared.models();
    shared
        .catalog
        .iter()
        .filter(|m| Some(m.id.as_str()) == chosen || preset.iter().any(|p| p.id == m.id))
        .collect()
}

/// The model the session starts on. `usable` is what [`listed`] left after the harness
/// dropped the models it has no protocol for. A chosen model must be among them, and
/// without a choice the first one starts, with a note that says so.
pub(crate) fn default_model<'a>(
    shared: &SharedCx<'_>,
    usable: &[&'a ModelSpec],
    harness: &str,
    why_unusable: &str,
) -> Result<(&'a ModelSpec, Option<Notice>), PlanError> {
    if let Some(id) = shared.choices.model.as_deref() {
        return match usable.iter().find(|m| m.id == id) {
            Some(model) => Ok((model, None)),
            None if shared.model(id).is_some() => Err(PlanError::Invalid(format!(
                "model \"kenari/{id}\" cannot be used with {harness}: {why_unusable}"
            ))),
            None => Err(PlanError::Invalid(format!(
                "model \"kenari/{id}\" is not in the Kenari catalog. Run: kenari models"
            ))),
        };
    }
    let first = usable.first().copied().ok_or_else(|| {
        PlanError::Invalid(format!(
            "no Kenari model is available for {harness}: the catalog is empty or the preset selects nothing {harness} can use. Run: kenari models"
        ))
    })?;
    let note = notice(
        NoticeLevel::Info,
        format!(
            "no default model is set; starting {harness} on kenari/{}. Choose another with --model, or set model under [harness.{harness}] in config.toml",
            first.id
        ),
    );
    Ok((first, Some(note)))
}

/// The chosen reasoning level when `allowed` has it. A level the harness does not know
/// is dropped with a warning instead of being written into a config the harness may
/// reject whole.
pub(crate) fn effort_level(
    shared: &SharedCx<'_>,
    allowed: &[&str],
    harness: &str,
) -> (Option<String>, Option<Notice>) {
    let Some(level) = shared.choices.effort.as_ref().map(|e| e.as_str()) else {
        return (None, None);
    };
    if allowed.contains(&level) {
        return (Some(level.to_string()), None);
    }
    (
        None,
        Some(notice(
            NoticeLevel::Warning,
            format!(
                "ignoring effort \"{level}\": {harness} accepts {}",
                allowed.join(", ")
            ),
        )),
    )
}

/// A warning for a pinned level the model does not advertise, as the Claude module
/// words it: the gateway adjusts. `None` for a model that published no levels at all
/// (unknown, not unsupported).
pub(crate) fn unadvertised_effort(spec: &ModelSpec, level: &str) -> Option<Notice> {
    let efforts = spec.reasoning.efforts.as_ref()?;
    if efforts.iter().any(|e| e.as_str() == level) {
        return None;
    }
    let advertised = if efforts.is_empty() {
        "no levels".to_string()
    } else {
        efforts
            .iter()
            .map(|e| e.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Some(notice(
        NoticeLevel::Warning,
        format!(
            "{} does not advertise effort {level}, only {advertised}, so the gateway adjusts it",
            spec.id
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{catalog, World};

    #[test]
    fn the_first_published_protocol_in_order_wins() {
        let rich = catalog("rich");
        let fable = rich.iter().find(|m| m.id == "claude-fable-5").unwrap();
        assert_eq!(
            pick_protocol(fable, &[Protocol::AnthropicMessages, Protocol::OpenAiChat]),
            Some(Protocol::AnthropicMessages)
        );
        assert_eq!(
            pick_protocol(fable, &[Protocol::OpenAiChat]),
            Some(Protocol::OpenAiChat)
        );
        let sparse = catalog("sparse");
        // A model that published nothing is unknown: Chat, when the harness has it.
        assert_eq!(
            pick_protocol(&sparse[0], &Protocol::ALL),
            Some(Protocol::OpenAiChat)
        );
        assert_eq!(
            pick_protocol(&sparse[0], &[Protocol::AnthropicMessages]),
            None
        );
    }

    #[test]
    fn a_chosen_model_outside_the_preset_is_still_listed() {
        let mut w = World::new(catalog("rich"));
        w.choices.preset = kenari_core::Preset::Ids(vec!["agnes-2-0-flash:free".into()]);
        w.choices.model = Some("claude-fable-5".into());
        let ids: Vec<&str> = listed(&w.shared()).iter().map(|m| m.id.as_str()).collect();
        assert!(
            ids.contains(&"agnes-2-0-flash:free") && ids.contains(&"claude-fable-5"),
            "{ids:?}"
        );
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn without_a_choice_the_first_usable_model_starts_with_a_note() {
        let w = World::new(catalog("rich"));
        let shared = w.shared();
        let usable = listed(&shared);
        let (model, note) = default_model(&shared, &usable, "droid", "x").unwrap();
        assert_eq!(model.id, usable[0].id);
        assert!(note.unwrap().text.contains("starting droid on kenari/"));
        let none: Vec<&ModelSpec> = Vec::new();
        let err = default_model(&shared, &none, "droid", "x").unwrap_err();
        assert!(err.to_string().contains("no Kenari model"), "{err}");
    }

    #[test]
    fn a_chosen_model_the_harness_cannot_use_is_refused_by_name() {
        let mut w = World::new(catalog("rich"));
        w.choices.model = Some("agnes-2-0-flash:free".into());
        let shared = w.shared();
        let none: Vec<&ModelSpec> = Vec::new();
        let err = default_model(&shared, &none, "goose", "it speaks no protocol goose has")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("\"kenari/agnes-2-0-flash:free\" cannot be used with goose"),
            "{err}"
        );
        w.choices.model = Some("nope".into());
        let err = default_model(&w.shared(), &none, "goose", "x")
            .unwrap_err()
            .to_string();
        assert!(err.contains("not in the Kenari catalog"), "{err}");
    }

    #[test]
    fn an_effort_outside_the_harness_vocabulary_is_dropped_with_a_warning() {
        let mut w = World::new(catalog("rich"));
        assert_eq!(
            effort_level(&w.shared(), &["low", "high"], "droid"),
            (None, None)
        );
        w.choices.effort = Some(kenari_core::Effort("high".into()));
        assert_eq!(
            effort_level(&w.shared(), &["low", "high"], "droid")
                .0
                .as_deref(),
            Some("high")
        );
        w.choices.effort = Some(kenari_core::Effort("minimal".into()));
        let (level, note) = effort_level(&w.shared(), &["low", "high"], "droid");
        assert_eq!(level, None);
        assert!(note.unwrap().text.contains("accepts low, high"));
    }
}

/// Test helpers the three modules share: the plan as a reviewable document, and the
/// rule that the key is only ever an environment reference.
#[cfg(test)]
pub(crate) mod testing {
    use kenari_plan::{EnvValue, LaunchPlan, ShadowContent, KEY_PLACEHOLDER};
    use serde_json::Value;

    /// The plan as JSON, with the JSON files it carries (temp files, owned shadow files)
    /// parsed in place, so a snapshot shows the settings and not an escaped string.
    pub fn view(plan: &LaunchPlan) -> Value {
        let mut value = serde_json::to_value(plan).expect("a plan serializes");
        let parse = |contents: &mut Value| {
            if let Some(text) = contents.as_str() {
                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                    *contents = parsed;
                }
            }
        };
        for file in value["temp_files"].as_array_mut().into_iter().flatten() {
            parse(&mut file["contents"]);
        }
        for shadow in value["shadows"].as_array_mut().into_iter().flatten() {
            let files = shadow.get_mut("files").and_then(Value::as_array_mut);
            for file in files.into_iter().flatten() {
                parse(&mut file["content"]["contents"]);
            }
        }
        value
    }

    /// DESIGN.md §8, R1, R35: the key reaches the harness only through the variable
    /// `KENARI_API_KEY`, set exactly once, and no file the plan writes holds a key or its
    /// placeholder.
    pub fn assert_key_discipline(plan: &LaunchPlan) {
        let keys: Vec<&str> = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::Key)
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(keys, [super::KEY_ENV], "the plan carries the key {keys:?}");
        let mut texts: Vec<&str> = plan
            .temp_files
            .iter()
            .map(|f| f.contents.as_str())
            .collect();
        for shadow in &plan.shadows {
            for file in &shadow.files {
                if let ShadowContent::Replace { contents } = &file.content {
                    texts.push(contents);
                }
            }
        }
        for text in texts {
            assert!(!text.contains(KEY_PLACEHOLDER), "placeholder in a file");
            assert!(!text.contains("kn-"), "a key-shaped string in a file");
        }
    }
}
