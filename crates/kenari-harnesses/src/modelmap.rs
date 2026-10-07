//! Decisions the Aider, Hermes and Cline renderers share when they turn a `ModelSpec`
//! into the harness's own per-model schema. Pure functions over catalog data.
//!
//! The tri-state rule of `ModelSpec` holds throughout: a gateway that published nothing
//! (`None`, or an empty modality set) is not the same as one that said "no", and a
//! renderer leaves the key out in the first case instead of writing `false`.

use kenari_core::{Effort, Modality, ModelSpec, Protocol};
use kenari_plan::{PlanError, SharedCx};

/// The protocols a model can be reached over. A model whose protocol list is empty is one
/// the gateway has not described (a sparse entry, a hand-built spec, a cache from before
/// the field existed): unless it names endpoints that exclude chat, OpenAI Chat is the one
/// wire every gateway chat model speaks.
pub(crate) fn protocols_of(spec: &ModelSpec) -> Vec<Protocol> {
    if spec.protocols.is_empty() {
        return if spec.is_chat() || spec.endpoints.is_empty() {
            vec![Protocol::OpenAiChat]
        } else {
            Vec::new()
        };
    }
    spec.protocols.iter().copied().collect()
}

/// The first protocol of `order` the model speaks: the harness's best-supported one.
pub(crate) fn pick_protocol(spec: &ModelSpec, order: &[Protocol]) -> Option<Protocol> {
    let have = protocols_of(spec);
    order.iter().copied().find(|p| have.contains(p))
}

/// Can the model take images? `None` when the gateway published no input modalities.
pub(crate) fn vision(spec: &ModelSpec) -> Option<bool> {
    if spec.input.is_empty() {
        None
    } else {
        Some(spec.accepts(Modality::Image))
    }
}

/// Does the model read PDFs itself? `None` when the gateway published no input
/// modalities. `Modality::File` (Kenari reads attached documents for any chat model) is
/// deliberately not counted here: it describes the gateway, not the model.
pub(crate) fn native_pdf(spec: &ModelSpec) -> Option<bool> {
    if spec.input.is_empty() {
        None
    } else {
        Some(spec.accepts(Modality::Pdf))
    }
}

/// What to do with a pinned reasoning effort for a model.
pub(crate) enum EffortUse {
    /// Send it: the model advertises it, or the gateway published no levels.
    Send,
    /// Send it, and tell the person the gateway will adjust it.
    Adjusted(String),
    /// The model has no reasoning levels: send nothing, and say why.
    Unsupported(String),
}

pub(crate) fn effort_use(spec: &ModelSpec, effort: &Effort) -> EffortUse {
    let none = spec.reasoning.supported == Some(false)
        || spec
            .reasoning
            .efforts
            .as_ref()
            .is_some_and(|list| list.is_empty());
    if none {
        return EffortUse::Unsupported(format!(
            "{} advertises no reasoning levels, so effort \"{}\" is not sent",
            spec.id,
            effort.as_str()
        ));
    }
    match &spec.reasoning.efforts {
        Some(list) if !list.contains(effort) => {
            let offered: Vec<&str> = list.iter().map(Effort::as_str).collect();
            EffortUse::Adjusted(format!(
                "{} does not advertise {}, only {}, so the gateway adjusts it",
                spec.id,
                effort.as_str(),
                offered.join(", ")
            ))
        }
        _ => EffortUse::Send,
    }
}

/// The model the person chose, which these harnesses cannot start without: none of them
/// has a Kenari default to fall back on, and a silent pick from the catalog would send
/// their prompts to a model they never named.
pub(crate) fn required_model<'a>(
    shared: &SharedCx<'a>,
    harness_id: &str,
    harness_name: &str,
) -> Result<&'a ModelSpec, PlanError> {
    let id = shared.choices.model.as_deref().ok_or_else(|| {
        PlanError::Invalid(format!(
            "{harness_name} needs a Kenari model. Pass --model <id> (kenari models lists them), or set model under [harness.{harness_id}] or [defaults] in the kenari config"
        ))
    })?;
    shared.model(id).ok_or_else(|| not_in_catalog(id))
}

pub(crate) fn not_in_catalog(id: &str) -> PlanError {
    PlanError::Invalid(format!(
        "model `{id}` is not in Kenari's catalog. Run: kenari models"
    ))
}

/// The preset's models plus `extra` (the chosen and small model, which a preset may
/// not list), in catalog order, each once.
pub(crate) fn with_extras<'a>(
    preset: Vec<&'a ModelSpec>,
    extra: &[&'a ModelSpec],
) -> Vec<&'a ModelSpec> {
    let mut out = preset;
    for spec in extra {
        if !out.iter().any(|m| m.id == spec.id) {
            out.push(spec);
        }
    }
    out
}

/// `1970-01-01T00:00:00.000Z` for an epoch second, for the one harness (Cline) whose
/// settings file wants a timestamp. The civil-date arithmetic is Howard Hinnant's
/// `civil_from_days`, so no clock or date crate is needed here.
pub(crate) fn rfc3339_millis(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let secs = epoch_secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        secs / 3_600,
        secs % 3_600 / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{catalog, model};

    #[test]
    fn timestamps_are_rfc3339_in_utc() {
        assert_eq!(rfc3339_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339_millis(1_790_900_000), "2026-10-02T00:13:20.000Z");
        assert_eq!(rfc3339_millis(951_782_400), "2000-02-29T00:00:00.000Z");
        assert_eq!(rfc3339_millis(-1), "1969-12-31T23:59:59.000Z");
    }

    #[test]
    fn a_chat_model_without_a_protocol_list_speaks_openai_chat_and_an_image_model_nothing() {
        assert_eq!(protocols_of(&model("a", None)), vec![Protocol::OpenAiChat]);
        let rich = catalog("rich");
        let image = rich.iter().find(|m| m.id == "gpt-image-2").unwrap();
        assert!(protocols_of(image).is_empty());
    }

    #[test]
    fn the_first_protocol_of_the_order_the_model_speaks_wins() {
        let rich = catalog("rich");
        let fable = rich.iter().find(|m| m.id == "claude-fable-5").unwrap();
        use Protocol::*;
        assert_eq!(
            pick_protocol(fable, &[OpenAiChat, AnthropicMessages]),
            Some(OpenAiChat)
        );
        assert_eq!(
            pick_protocol(fable, &[AnthropicMessages, OpenAiChat]),
            Some(AnthropicMessages)
        );
        let agnes = rich
            .iter()
            .find(|m| m.id == "agnes-2-0-flash:free")
            .unwrap();
        assert_eq!(pick_protocol(agnes, &[AnthropicMessages]), None);
    }

    #[test]
    fn image_and_pdf_support_are_unknown_when_no_modality_was_published() {
        let sparse = catalog("sparse");
        assert_eq!(vision(&sparse[0]), None);
        assert_eq!(native_pdf(&sparse[0]), None);
        let rich = catalog("rich");
        let legacy = rich.iter().find(|m| m.id == "legacy-chat-1").unwrap();
        assert_eq!(vision(legacy), Some(false));
        let agnes = rich
            .iter()
            .find(|m| m.id == "agnes-2-0-flash:free")
            .unwrap();
        assert_eq!(vision(agnes), Some(true));
        // File alone (Kenari converts documents) is not the model reading PDFs.
        assert_eq!(native_pdf(agnes), Some(false));
        let fable = rich.iter().find(|m| m.id == "claude-fable-5").unwrap();
        assert_eq!(native_pdf(fable), Some(true));
    }
}
