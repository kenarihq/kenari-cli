//! Readings of a `ModelSpec` and of a run that the ShadowHome harnesses (Pi, Kimi Code,
//! Mistral Vibe) share. Pure functions over plan data, no I/O, as everywhere in this
//! crate.
//!
//! The tri-state rule holds for every reading here: `None` is "the gateway said
//! nothing", which is a different fact from "no". Each harness decides what silence
//! means for its own schema; these helpers only keep the two apart.

use std::path::{Path, PathBuf};

use kenari_core::{Effort, Modality, ModelSpec, Protocol};
use kenari_plan::{Detection, Notice, NoticeLevel, PlanError, Probe, SharedCx, SMALL_OUTPUT};

use crate::common::{notice, parse_version};

/// The environment variable every env-reference syntax points at (DESIGN.md §8).
pub(crate) const KEY_ENV: &str = kenari_core::endpoint::KEY_ENV;

/// The provider id and alias prefix the three harnesses show for Kenari models.
pub(crate) const PROVIDER: &str = "kenari";

/// `~` and `~/x` the way the harnesses read an exported home override (Pi's
/// `expandTildePath`, Vibe's `Path.expanduser`). Anything else is taken as given.
pub(crate) fn expand_home(value: &str, home: &Path) -> PathBuf {
    if value == "~" {
        return home.to_path_buf();
    }
    match value.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(value),
    }
}

/// The directory a harness keeps its state in, as the harness itself resolves it: the
/// override variable when the person exported one, else `<home>/<default>`.
pub(crate) fn real_home(shared: &SharedCx<'_>, var: &str, default: &str) -> PathBuf {
    match shared.env(var).map(str::trim).filter(|v| !v.is_empty()) {
        Some(dir) => expand_home(dir, shared.home),
        None => shared.home.join(default),
    }
}

/// A JSON pointer token (RFC 6901): `~` and `/` escaped, so a model id or alias is one
/// segment whatever it holds.
pub(crate) fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// [`real_home`] for detection, which sees the machine through the probe.
pub(crate) fn probe_home(probe: &dyn Probe, var: &str, default: &str) -> PathBuf {
    match probe
        .env(var)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(dir) => expand_home(&dir, probe.home()),
        None => probe.home().join(default),
    }
}

/// Detection for a harness whose launch needs nothing beyond its binary and version:
/// the same at both depths. `config_paths` are the files `doctor` and `status` show.
pub(crate) fn detect_binary(
    probe: &dyn Probe,
    binary: &str,
    config_paths: Vec<PathBuf>,
) -> Detection {
    let mut detection = Detection {
        config_paths,
        ..Detection::default()
    };
    let Some(path) = probe.which(binary) else {
        return detection;
    };
    if let Some(output) = probe.output(&path, &["--version"], SMALL_OUTPUT) {
        (detection.version, detection.version_raw) = parse_version(&output.text);
    }
    detection.installed = true;
    detection.binary = Some(path);
    detection
}

/// The models a run renders: the preset's, plus the chosen model when the preset does
/// not hold it (an explicit `--model` outside the preset is still wanted). Catalog
/// order is kept. Refuses a run that would show nothing, because every one of these
/// harnesses would start with an empty model list and no hint why.
pub(crate) fn models_for_run<'a>(
    shared: &SharedCx<'a>,
    harness: &str,
) -> Result<Vec<&'a ModelSpec>, PlanError> {
    // The CLI checks the model against the catalog before any plan is built; a plan built
    // another way must not quietly start the harness on something else.
    if let Some(id) = &shared.choices.model {
        if shared.chosen_model().is_none() {
            return Err(PlanError::Invalid(format!(
                "model `{id}` is not in Kenari's catalog. Run: kenari models"
            )));
        }
    }
    let mut models = shared.models();
    if let Some(chosen) = shared.chosen_model() {
        if !models.iter().any(|m| m.id == chosen.id) {
            models.push(chosen);
        }
    }
    if models.is_empty() {
        return Err(PlanError::Invalid(format!(
            "no Kenari models to give {harness}: the catalog is empty or the preset matches none. Run: kenari models"
        )));
    }
    Ok(models)
}

/// Which protocol a harness should speak for `spec`, among the ones it implements.
///
/// Chat first, then Responses: Chat Completions is what every vendor behind the
/// gateway answers best, and the harness-side reasoning and tool handling for it is the
/// most exercised. Anthropic-owned models are the exception and prefer Messages when
/// the gateway publishes it, because that route is native for them (effort, adaptive
/// thinking, cache control). Only a protocol the gateway lists for the model is
/// chosen; a model with no published list is a chat model, so Chat. `None` when the
/// harness implements none of the model's protocols.
pub(crate) fn pick_protocol(spec: &ModelSpec, supported: &[Protocol]) -> Option<Protocol> {
    let anthropic = spec
        .owned_by
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case("anthropic"));
    let order = if anthropic {
        [
            Protocol::AnthropicMessages,
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
        ]
    } else {
        [
            Protocol::OpenAiChat,
            Protocol::OpenAiResponses,
            Protocol::AnthropicMessages,
        ]
    };
    order.into_iter().find(|p| {
        supported.contains(p)
            && if spec.protocols.is_empty() {
                *p == Protocol::OpenAiChat
            } else {
                spec.protocols.contains(p)
            }
    })
}

/// Whether the model takes images. `false` both for "no" and for a gateway that
/// published no modalities: every harness here defaults images off, and a model sent an
/// image it cannot read is worse than one that is not offered the picture.
pub(crate) fn takes_images(spec: &ModelSpec) -> bool {
    spec.accepts(Modality::Image)
}

/// The published effort levels, `None` when the gateway published none at all.
pub(crate) fn efforts(spec: &ModelSpec) -> Option<&[Effort]> {
    spec.reasoning.efforts.as_deref()
}

pub(crate) fn has_effort(spec: &ModelSpec, level: &str) -> bool {
    efforts(spec).is_some_and(|list| list.iter().any(|e| e.as_str() == level))
}

/// Whether the model reasons: `Some(true)` when the catalog says so or publishes levels
/// or a toggle, `Some(false)` when it says it does not (or publishes an empty list),
/// `None` when it says nothing.
pub(crate) fn reasons(spec: &ModelSpec) -> Option<bool> {
    let r = &spec.reasoning;
    let has_levels = efforts(spec).is_some_and(|list| !list.is_empty());
    if r.supported == Some(true) || r.toggle == Some(true) || has_levels {
        Some(true)
    } else if r.supported == Some(false) || efforts(spec).is_some() {
        Some(false)
    } else {
        None
    }
}

/// Whether reasoning can be switched off: `none` among the levels, or a toggle, means
/// yes. Levels without either, when the gateway says there is no toggle, mean the model
/// always reasons. Anything else is unknown.
pub(crate) fn can_turn_off(spec: &ModelSpec) -> Option<bool> {
    if has_effort(spec, "none") || spec.reasoning.toggle == Some(true) {
        return Some(true);
    }
    let has_levels = efforts(spec).is_some_and(|list| !list.is_empty());
    (has_levels && spec.reasoning.toggle == Some(false)).then_some(false)
}

/// A warning when the effort a person pinned is not one the model advertises, in the
/// words `capability_notices` uses for the router harnesses: the gateway adjusts it.
/// Nothing for a model that published no levels (nothing to compare with) or that
/// advertises it.
pub(crate) fn effort_notice(spec: &ModelSpec, effort: &str) -> Option<Notice> {
    let list = efforts(spec).filter(|list| !list.is_empty())?;
    if list.iter().any(|e| e.as_str() == effort) {
        return None;
    }
    let offered = list
        .iter()
        .map(|e| e.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(notice(
        NoticeLevel::Warning,
        format!(
            "{} does not advertise {effort}, only {offered}, so the gateway adjusts it.",
            spec.id
        ),
    ))
}

/// A warning when the chosen model is one the gateway says cannot call tools: every
/// coding agent here is built on them.
pub(crate) fn tool_notice(harness: &str, spec: &ModelSpec) -> Option<Notice> {
    (spec.tool_call == Some(false)).then(|| {
        notice(
            NoticeLevel::Warning,
            format!(
                "Kenari lists {} as unable to call tools, which {harness} needs to read and edit files. Choose another model if it cannot work.",
                spec.id
            ),
        )
    })
}

/// Say that nothing selects a Kenari model, so the harness starts on whatever it
/// would have chosen anyway. One line, because the picker inside the harness lists
/// the Kenari models and that is the whole remedy.
pub(crate) fn no_model_notice(harness: &str, command: &str) -> Notice {
    notice(
        NoticeLevel::Info,
        format!(
            "no Kenari model chosen, so {harness} starts on its own default. Pick one inside {harness}, or choose it with: {command}"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::model;

    fn spec(owner: &str, protocols: &[Protocol]) -> ModelSpec {
        let mut m = model("m", None);
        m.owned_by = Some(owner.to_string());
        m.protocols = protocols.iter().copied().collect();
        m
    }

    const ALL: [Protocol; 3] = Protocol::ALL;

    #[test]
    fn chat_is_preferred_and_anthropic_models_prefer_messages() {
        let all3 = &Protocol::ALL;
        assert_eq!(
            pick_protocol(&spec("openai", all3), &ALL),
            Some(Protocol::OpenAiChat)
        );
        assert_eq!(
            pick_protocol(&spec("anthropic", all3), &ALL),
            Some(Protocol::AnthropicMessages)
        );
        assert_eq!(
            pick_protocol(&spec("Anthropic", all3), &ALL),
            Some(Protocol::AnthropicMessages),
            "the owner is compared without case"
        );
    }

    #[test]
    fn only_published_protocols_are_chosen() {
        // A Responses-only model is not sent Chat requests it would refuse.
        assert_eq!(
            pick_protocol(&spec("openai", &[Protocol::OpenAiResponses]), &ALL),
            Some(Protocol::OpenAiResponses)
        );
        // An Anthropic model the gateway does not offer over Messages stays on Chat.
        assert_eq!(
            pick_protocol(&spec("anthropic", &[Protocol::OpenAiChat]), &ALL),
            Some(Protocol::OpenAiChat)
        );
        // A non-Anthropic model that only has Messages still gets it.
        assert_eq!(
            pick_protocol(&spec("x", &[Protocol::AnthropicMessages]), &ALL),
            Some(Protocol::AnthropicMessages)
        );
    }

    #[test]
    fn the_harness_limits_what_is_chosen() {
        let only_chat = [Protocol::OpenAiChat];
        assert_eq!(
            pick_protocol(&spec("anthropic", &Protocol::ALL), &only_chat),
            Some(Protocol::OpenAiChat)
        );
        assert_eq!(
            pick_protocol(&spec("x", &[Protocol::AnthropicMessages]), &only_chat),
            None
        );
    }

    #[test]
    fn a_model_without_a_published_list_is_a_chat_model() {
        assert_eq!(
            pick_protocol(&spec("anthropic", &[]), &ALL),
            Some(Protocol::OpenAiChat)
        );
        assert_eq!(
            pick_protocol(&spec("anthropic", &[]), &[Protocol::AnthropicMessages]),
            None
        );
    }

    #[test]
    fn pointer_tokens_escape_tilde_before_slash() {
        assert_eq!(pointer_token("kenari/a~b:free"), "kenari~1a~0b:free");
    }

    #[test]
    fn home_overrides_expand_a_leading_tilde_only() {
        let home = Path::new("/home/u");
        assert_eq!(expand_home("~", home), PathBuf::from("/home/u"));
        assert_eq!(expand_home("~/x/y", home), PathBuf::from("/home/u/x/y"));
        assert_eq!(expand_home("/a/~/b", home), PathBuf::from("/a/~/b"));
        assert_eq!(expand_home("~other/x", home), PathBuf::from("~other/x"));
    }

    #[test]
    fn reasoning_readings_keep_unknown_apart_from_no() {
        let mut m = model("m", None);
        assert_eq!(reasons(&m), None);
        assert_eq!(can_turn_off(&m), None);
        m.reasoning.supported = Some(false);
        assert_eq!(reasons(&m), Some(false));
        m.reasoning.supported = None;
        m.reasoning.efforts = Some(vec![]);
        assert_eq!(reasons(&m), Some(false));
        m.reasoning.efforts = Some(vec![Effort("high".into())]);
        assert_eq!(reasons(&m), Some(true));
        // Levels with no `none` and no toggle published: unknown, not "always on".
        assert_eq!(can_turn_off(&m), None);
        m.reasoning.toggle = Some(false);
        assert_eq!(can_turn_off(&m), Some(false));
        m.reasoning.toggle = Some(true);
        assert_eq!(can_turn_off(&m), Some(true));
        m.reasoning.toggle = Some(false);
        m.reasoning.efforts = Some(vec![Effort("none".into()), Effort("high".into())]);
        assert_eq!(can_turn_off(&m), Some(true));
    }

    #[test]
    fn an_unadvertised_effort_is_warned_about_once_a_list_exists() {
        let m = model("m", Some(&["low", "high"]));
        assert!(effort_notice(&m, "high").is_none());
        let n = effort_notice(&m, "max").unwrap();
        assert!(
            n.text.contains("does not advertise max, only low, high"),
            "{}",
            n.text
        );
        assert!(effort_notice(&model("m", None), "max").is_none());
        assert!(effort_notice(&model("m", Some(&[])), "max").is_none());
    }
}

/// Test support shared by the Pi, Kimi Code and Mistral Vibe test modules.
#[cfg(test)]
pub(crate) mod testing {
    use kenari_plan::{EnvValue, Harness, LaunchCx, LaunchPlan, PlanError, ShadowContent};
    use serde_json::Value;

    use crate::testkit::World;

    /// A launch with the attribution switch under test control (`World` keeps it on).
    pub fn launch_with(
        w: &World,
        harness: &dyn Harness,
        attribution: bool,
        args: &[&str],
    ) -> Result<LaunchPlan, PlanError> {
        let mut shared = w.shared();
        shared.attribution = attribution;
        let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        harness.launch(&LaunchCx {
            shared,
            detection: &w.detection,
            args: &args,
            trace: false,
        })
    }

    /// The text of one shadow file as the executor would write it: the user's file
    /// (`user`, empty for none) parsed, merged with the plan's edits through the same
    /// codec, and rendered.
    pub fn merged(plan: &LaunchPlan, rel: &str, user: &str) -> String {
        let spec = plan.shadow_home.as_ref().expect("a shadow home");
        let file = spec
            .files
            .iter()
            .find(|f| f.rel.to_str() == Some(rel))
            .expect("the file is in the shadow");
        let ShadowContent::Merge { format, edits } = &file.content else {
            panic!("{rel} is not a merge");
        };
        let mut doc = if user.trim().is_empty() {
            Value::Object(Default::default())
        } else {
            kenari_edit::parse(*format, user).expect("the user file parses")
        };
        kenari_edit::apply_value(&mut doc, edits).expect("the edits apply");
        kenari_edit::render(*format, &doc).expect("the document renders")
    }

    /// The key discipline of R1, R35 and DESIGN.md §8: the key is named in the plan by
    /// `EnvValue::Key` once, on `KENARI_API_KEY`, and nowhere else; and no literal in
    /// the plan is key-shaped.
    pub fn assert_key_discipline(plan: &LaunchPlan) {
        let keys: Vec<&str> = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::Key)
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(keys, ["KENARI_API_KEY"], "{:?}", plan.env_set);
        let text = serde_json::to_string(plan).unwrap();
        assert!(
            !text.contains("kn-"),
            "a key-shaped string is in the plan: {text}"
        );
        for file in &plan.temp_files {
            assert!(!file.contents.contains("kn-"));
        }
    }
}
