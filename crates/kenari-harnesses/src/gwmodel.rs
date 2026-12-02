//! Everything the model-driven harnesses share about a gateway model and a run (R62):
//! which models a run offers and over which protocol, how a `ModelSpec` is read (images,
//! reasoning, effort), the wording of the notices, detection of a binary, the homes the
//! harnesses keep state in, and the renderer's guard against catalog text acting as
//! configuration (R59, [`inert_for`]). Pure functions over plan data, no I/O, as
//! everywhere in this crate.
//!
//! The tri-state rule holds for every reading here: `None` is "the gateway said
//! nothing", which is a different fact from "no". Each harness decides what silence
//! means for its own schema; these helpers only keep the two apart.
//!
//! # Truth tables
//!
//! **Chat model.** A model is one a harness can be given only when its `endpoints`
//! include `chat` and its `protocols` name at least one wire the harness speaks. A
//! `protocols` list the gateway published empty is the gateway saying "none", and a
//! model without a chat endpoint (an image or video model) is not a conversation: neither
//! is ever Chat. Only a chat model whose `protocols` field was absent gets a protocol
//! list, and the catalog parser infers that before any harness sees it.
//!
//! **Protocol.** The harness gives its preference order (usually its supported list).
//! An Anthropic-owned model takes Messages when the harness speaks it and the model
//! lists it, because that route is native for it (effort, adaptive thinking, cache
//! control); anything else takes the first protocol of the order the model lists.
//!
//! **Reasoning and effort.** `supported == Some(false)` or `efforts == Some([])` means
//! the model does not reason: no effort is sent, and a warning names the model.
//! `efforts == Some(list)` without the pinned level sends it, with a warning that the
//! gateway adjusts it. `None` sends it.

use std::path::{Path, PathBuf};

use kenari_core::endpoint::Gateway;
use kenari_core::model::{is_catalog_model_id, is_effort_level};
use kenari_core::{Effort, Modality, ModelSpec, Protocol, UrlStyle};
use kenari_plan::{Detection, Notice, NoticeLevel, PlanError, Probe, SharedCx, SMALL_OUTPUT};
use semver::Version;
use serde_json::Value;

use crate::common::{notice, parse_version, unexpressed_effort};

/// The provider id and alias prefix the harnesses with several providers show for
/// Kenari models.
pub(crate) const PROVIDER: &str = "kenari";

/// The order of preference when nothing says otherwise: Chat Completions is what every
/// vendor behind the gateway answers best, and the harness-side reasoning and tool
/// handling for it is the most exercised.
pub(crate) const CHAT_FIRST: [Protocol; 3] = [
    Protocol::OpenAiChat,
    Protocol::OpenAiResponses,
    Protocol::AnthropicMessages,
];

// ---- homes and detection ----------------------------------------------------------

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

/// A JSON pointer token (RFC 6901): `~` and `/` escaped, so a model id or alias is one
/// segment whatever it holds.
pub(crate) fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Detection for a harness whose launch needs nothing beyond its binary and version:
/// the first of `binaries` on the PATH, `--version` parsed, `config_paths` for `doctor`
/// and `status`. The base of every module's `detect`; a module that reads more at Full
/// depth adds to the result.
pub(crate) fn detect_binaries(
    probe: &dyn Probe,
    binaries: &[&str],
    config_paths: Vec<PathBuf>,
) -> Detection {
    detect_binaries_reading(probe, binaries, config_paths, parse_version)
}

/// [`detect_binaries`] for a tool whose `--version` output `parse` reads in its own way.
pub(crate) fn detect_binaries_reading(
    probe: &dyn Probe,
    binaries: &[&str],
    config_paths: Vec<PathBuf>,
    parse: fn(&str) -> (Option<Version>, Option<String>),
) -> Detection {
    let mut detection = Detection {
        config_paths,
        ..Detection::default()
    };
    let Some(path) = binaries.iter().find_map(|name| probe.which(name)) else {
        return detection;
    };
    if let Some(output) = probe.output(&path, &["--version"], SMALL_OUTPUT) {
        (detection.version, detection.version_raw) = parse(&output.text);
    }
    detection.installed = true;
    detection.binary = Some(path);
    detection
}

/// [`detect_binaries`] for a harness with one binary name.
pub(crate) fn detect_binary(
    probe: &dyn Probe,
    binary: &str,
    config_paths: Vec<PathBuf>,
) -> Detection {
    detect_binaries(probe, &[binary], config_paths)
}

/// [`detect_binary`] with the tool's own reading of `--version`.
pub(crate) fn detect_binary_reading(
    probe: &dyn Probe,
    binary: &str,
    config_paths: Vec<PathBuf>,
    parse: fn(&str) -> (Option<Version>, Option<String>),
) -> Detection {
    detect_binaries_reading(probe, &[binary], config_paths, parse)
}

// ---- small renderers every module repeats ----------------------------------------

/// A context or output limit the catalog published and that a tool can use (M4-19). The catalog
/// keeps a published 0 (no limit is known) and the engine publishes whatever its feed or an
/// operator override says, so a 0 is not a limit: it is left unwritten, like a missing one, and a
/// target that must have one uses its documented default and says so.
pub(crate) fn published(limit: Option<u64>) -> Option<u64> {
    limit.filter(|n| *n > 0)
}

/// A JSON document as the file a harness reads: indented, one trailing newline.
pub(crate) fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("a JSON value always serializes") + "\n"
}

/// The base-URL style the OpenAI-compatible clients and Anthropic's own SDK want:
/// `/v1` for Chat and Responses (the client appends `/chat/completions` or
/// `/responses`), the host root for Messages (the SDK appends `/v1/messages`).
pub(crate) fn url_style(protocol: Protocol) -> UrlStyle {
    match protocol {
        Protocol::OpenAiChat | Protocol::OpenAiResponses => UrlStyle::V1,
        Protocol::AnthropicMessages => UrlStyle::Root,
    }
}

/// `gateway.base_url` in the shared style. For the guides, which describe the person's own
/// manual setup against the gateway; a launch never writes a gateway URL (R90), see
/// [`router_url`].
pub(crate) fn base_url(gateway: &Gateway, protocol: Protocol) -> String {
    gateway.base_url(protocol, url_style(protocol))
}

/// The address a launch's config text carries for `protocol` in the shared style (R90):
/// the router placeholder plus the suffix of [`url_style`], which the executor fills with
/// `http://127.0.0.1:<port>` once the router is up. `router_url(p)` and
/// `base_url(gateway, p)` differ only in the origin.
pub(crate) fn router_url(protocol: Protocol) -> String {
    router_url_in(protocol, url_style(protocol))
}

/// [`router_url`] in an explicit style, for the harnesses that do not use the shared one
/// (every wire at `/v1` for OpenCode and Kilo, the origin for Goose).
pub(crate) fn router_url_in(protocol: Protocol, style: UrlStyle) -> String {
    kenari_plan::router_url_placeholder(protocol, style)
}

/// The model alias Kimi and Vibe select a model by: the id under a `kenari/` prefix, so
/// Kenari's models never collide with the user's own and read as `kenari/<id>`.
pub(crate) fn alias(id: &str) -> String {
    format!("{PROVIDER}/{id}")
}

/// The provider each protocol lives under in Kimi and Vibe.
pub(crate) fn provider_id(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "kenari",
        Protocol::OpenAiResponses => "kenari-responses",
        Protocol::AnthropicMessages => "kenari-anthropic",
    }
}

/// The model a guide's example commands use: the chosen one, else a common id.
pub(crate) fn guide_model(shared: &SharedCx<'_>) -> String {
    shared
        .choices
        .model
        .clone()
        .unwrap_or_else(|| "glm-5-2".to_string())
}

// ---- R59: catalog text is inert --------------------------------------------------

/// What one harness treats as a substitution or a command inside a config string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Syntax {
    /// `{env:NAME}` and `{file:path}` (OpenCode, Kilo).
    brace_refs: bool,
    /// `$NAME` and `${NAME}` (Qwen, Hermes, Droid, Pi).
    dollar: bool,
    /// A leading `!` runs the rest as a command (Pi).
    bang: bool,
    /// A shell: `$`, backtick and `\` (Crush's crushrc).
    shell: bool,
}

const NONE: Syntax = Syntax {
    brace_refs: false,
    dollar: false,
    bang: false,
    shell: false,
};

/// The renderer's second line of defence against catalog text (R59). The catalog parser
/// already cleans every name, id and level; this neutralises what a harness would still
/// read as syntax in a string a plan writes, for a catalog that did not come through
/// the parser (a cache from before R59, a hand-built entry), without touching ordinary
/// text. A string the harness never interprets passes unchanged.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Inert(Syntax);

/// The neutraliser for `harness` (its registry id). The harnesses whose substitution
/// syntax is known neutralise exactly that; any other id, and every harness without a
/// documented syntax, neutralises all of them, so a new module is safe before anyone
/// remembers to teach it.
pub(crate) fn inert_for(harness: &str) -> Inert {
    Inert(match harness {
        "opencode" | "kilo" => Syntax {
            brace_refs: true,
            ..NONE
        },
        "qwen" | "hermes" | "droid" => Syntax {
            dollar: true,
            ..NONE
        },
        "pi" | "omp" => Syntax {
            dollar: true,
            bang: true,
            ..NONE
        },
        "crush" => Syntax {
            shell: true,
            ..NONE
        },
        _ => Syntax {
            brace_refs: true,
            dollar: true,
            bang: true,
            shell: true,
        },
    })
}

impl Inert {
    /// Free text (a display name) made inert: control characters become spaces, then
    /// this harness's trigger characters are dropped.
    pub(crate) fn text(self, text: &str) -> String {
        let s = self.0;
        let mut out = String::with_capacity(text.len());
        let chars: Vec<char> = text.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if c.is_control() {
                out.push(' ');
                continue;
            }
            if (s.dollar || s.shell) && c == '$' {
                continue;
            }
            if s.shell && matches!(c, '`' | '\\') {
                continue;
            }
            // `{env:` and `{file:` are the references; any other brace is only text.
            if s.brace_refs && c == '{' {
                let rest: String = chars[i + 1..]
                    .iter()
                    .take(5)
                    .collect::<String>()
                    .to_ascii_lowercase();
                if rest.starts_with("env:") || rest.starts_with("file:") {
                    continue;
                }
            }
            out.push(c);
        }
        if s.bang {
            out = out.trim_start().trim_start_matches('!').to_string();
        }
        out
    }

    /// The display name of `spec` as this harness may show it: the cleaned name, or the
    /// id when there is none (or nothing is left of it).
    pub(crate) fn display(self, spec: &ModelSpec) -> String {
        match self.name(spec) {
            Some(name) => name,
            None => spec.id.clone(),
        }
    }

    /// The cleaned `name`, `None` when the gateway published none or nothing is left.
    pub(crate) fn name(self, spec: &ModelSpec) -> Option<String> {
        let clean = self.text(spec.name.as_deref()?);
        let clean = clean.trim();
        (!clean.is_empty()).then(|| clean.to_string())
    }
}

// ---- which models, over which protocol -------------------------------------------

/// The protocols the model is served over: nothing for a model without a chat endpoint
/// (an image or video model), and whatever the gateway published otherwise, including
/// nothing at all when it published an empty list.
pub(crate) fn protocols_of(spec: &ModelSpec) -> Vec<Protocol> {
    if !spec.is_chat() {
        return Vec::new();
    }
    spec.protocols.iter().copied().collect()
}

pub(crate) fn anthropic_owned(spec: &ModelSpec) -> bool {
    spec.owned_by
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case("anthropic"))
}

/// Which protocol a harness should speak for `spec`, `order` being the harness's
/// preference among the ones it implements. The truth table is in the module doc: an
/// Anthropic-owned model takes Messages when the harness has it, every other model the
/// first protocol of `order` it lists. `None` for a model the harness cannot be given.
pub(crate) fn pick_protocol(spec: &ModelSpec, order: &[Protocol]) -> Option<Protocol> {
    let have = protocols_of(spec);
    if anthropic_owned(spec)
        && order.contains(&Protocol::AnthropicMessages)
        && have.contains(&Protocol::AnthropicMessages)
    {
        return Some(Protocol::AnthropicMessages);
    }
    order.iter().copied().find(|p| have.contains(p))
}

/// One model a run offers and the protocol it is reached over.
pub(crate) type Picked<'a> = (&'a ModelSpec, Protocol);

/// What a run offers.
pub(crate) struct Selection<'a> {
    /// Usable models in catalog order, each once, with their protocol.
    pub picked: Vec<Picked<'a>>,
    /// Chat models of the preset the harness cannot be given (no protocol it speaks).
    pub left_out: Vec<&'a ModelSpec>,
}

impl<'a> Selection<'a> {
    pub(crate) fn models(&self) -> Vec<&'a ModelSpec> {
        self.picked.iter().map(|(m, _)| *m).collect()
    }

    pub(crate) fn protocol_of(&self, id: &str) -> Option<Protocol> {
        self.picked
            .iter()
            .find(|(m, _)| m.id == id)
            .map(|(_, p)| *p)
    }

    /// Refuse a run that would show nothing, because every harness here would start
    /// with an empty model list and no hint why.
    pub(crate) fn require_any(self, harness: &str) -> Result<Selection<'a>, PlanError> {
        if self.picked.is_empty() {
            return Err(PlanError::Invalid(format!(
                "no Kenari model is available for {harness}: the catalog is empty or the preset selects nothing {harness} can use. Run: kenari models"
            )));
        }
        Ok(self)
    }
}

/// The wording of a model that is not in the catalog, shared by every harness. `what`
/// is `model` or `small model`.
pub(crate) fn not_in_catalog(what: &str, id: &str) -> PlanError {
    PlanError::Invalid(format!(
        "{what} `{id}` is not in Kenari's catalog. Run: kenari models"
    ))
}

/// Why `spec` cannot be given to a harness that speaks `speaks`.
fn why_unusable(spec: &ModelSpec, name: &str, speaks: &[Protocol]) -> String {
    let wire = |list: &[Protocol]| {
        list.iter()
            .map(|p| p.wire_name())
            .collect::<Vec<_>>()
            .join(" or ")
    };
    if !spec.is_chat() {
        return "it is not a chat model".to_string();
    }
    let offered = protocols_of(spec);
    if offered.is_empty() {
        return "the gateway lists no protocol for it".to_string();
    }
    format!(
        "it is served over {}, and {name} speaks {}",
        wire(&offered),
        wire(speaks)
    )
}

/// The models a run offers: the preset's chat models the harness can use, plus the ones
/// the person named (`wanted`: `("model", id)`, `("small model", id)`), each in catalog
/// order and once. A named model must be in the catalog and usable; the error says which
/// and why. `speaks` is what the harness implements, `order` its preference for a model
/// (see [`pick_protocol`]).
pub(crate) fn select<'a>(
    shared: &SharedCx<'a>,
    name: &str,
    speaks: &[Protocol],
    order: &dyn Fn(&ModelSpec) -> Vec<Protocol>,
    wanted: &[(&str, Option<&str>)],
) -> Result<Selection<'a>, PlanError> {
    // The harness's preference, cut to what it implements.
    let pick = |m: &ModelSpec| {
        let order: Vec<Protocol> = order(m)
            .into_iter()
            .filter(|p| speaks.contains(p))
            .collect();
        pick_protocol(m, &order)
    };
    let preset = shared.models();
    let mut left_out = Vec::new();
    let mut keep: Vec<&str> = Vec::new();
    for m in &preset {
        if !is_catalog_model_id(&m.id) {
            continue;
        }
        if pick(m).is_some() {
            keep.push(&m.id);
        } else if m.is_chat() {
            left_out.push(*m);
        }
    }
    for (what, id) in wanted {
        let Some(id) = id else { continue };
        let Some(spec) = shared.model(id) else {
            return Err(not_in_catalog(what, id));
        };
        if !is_catalog_model_id(&spec.id) || pick(spec).is_none() {
            return Err(PlanError::Invalid(format!(
                "{what} `{id}` cannot be used with {name}: {}. Choose another model: kenari models",
                why_unusable(spec, name, speaks)
            )));
        }
        keep.push(&spec.id);
    }
    let picked = shared
        .catalog
        .iter()
        .filter(|m| keep.contains(&m.id.as_str()))
        .filter_map(|m| pick(m).map(|p| (m, p)))
        .collect();
    Ok(Selection { picked, left_out })
}

/// The model a session starts on: the chosen one (which [`select`] already checked is
/// among the usable ones), else the first usable one with a note that says so.
pub(crate) fn default_pick<'a>(
    shared: &SharedCx<'_>,
    selection: &Selection<'a>,
    harness: &str,
) -> Result<(&'a ModelSpec, Protocol, Option<Notice>), PlanError> {
    if let Some(id) = shared.choices.model.as_deref() {
        let (spec, protocol) = selection
            .picked
            .iter()
            .find(|(m, _)| m.id == id)
            .ok_or_else(|| not_in_catalog("model", id))?;
        return Ok((spec, *protocol, None));
    }
    let (first, protocol) = selection.picked.first().ok_or_else(|| {
        PlanError::Invalid(format!(
            "no Kenari model is available for {harness}: the catalog is empty or the preset selects nothing {harness} can use. Run: kenari models"
        ))
    })?;
    Ok((first, *protocol, Some(first_model_note(harness, first))))
}

/// A notice that models were left out for lack of a protocol the harness speaks.
pub(crate) fn left_out_notice(
    name: &str,
    left_out: &[&ModelSpec],
    speaks: &[Protocol],
) -> Option<Notice> {
    if left_out.is_empty() {
        return None;
    }
    let ids: Vec<&str> = left_out.iter().map(|m| m.id.as_str()).collect();
    let wire = speaks
        .iter()
        .map(|p| p.wire_name())
        .collect::<Vec<_>>()
        .join(" or ");
    Some(notice(
        NoticeLevel::Info,
        format!(
            "{} Kenari model{} left out: {} {} no protocol {name} speaks ({wire}).",
            left_out.len(),
            if left_out.len() == 1 { "" } else { "s" },
            ids.join(", "),
            if left_out.len() == 1 {
                "offers"
            } else {
                "offer"
            },
        ),
    ))
}

/// The model the person chose, which a harness that has no Kenari default cannot start
/// without: a silent pick from the catalog would send their prompts to a model they
/// never named. `PlanError::NeedsModel` is what makes the CLI ask.
pub(crate) fn required_model<'a>(
    shared: &SharedCx<'a>,
    harness_id: &'static str,
    harness_name: &'static str,
) -> Result<&'a ModelSpec, PlanError> {
    let id = shared
        .choices
        .model
        .as_deref()
        .ok_or(PlanError::NeedsModel {
            id: harness_id,
            name: harness_name,
        })?;
    shared.model(id).ok_or_else(|| not_in_catalog("model", id))
}

/// The model a session starts on when the person named none: the first usable one, with
/// a note that says so.
pub(crate) fn first_model_note(harness: &str, first: &ModelSpec) -> Notice {
    notice(
        NoticeLevel::Info,
        format!(
            "no default model is set; starting {harness} on kenari/{}. Choose another with --model, or set model under [harness.{harness}] in config.toml",
            first.id
        ),
    )
}

// ---- reading a ModelSpec ----------------------------------------------------------

/// Can the model take images? `None` when the gateway published no input modalities.
pub(crate) fn vision(spec: &ModelSpec) -> Option<bool> {
    (!spec.input.is_empty()).then(|| spec.accepts(Modality::Image))
}

/// Whether the model takes images. `false` both for "no" and for a gateway that
/// published no modalities: a model sent an image it cannot read is worse than one that
/// is not offered the picture.
pub(crate) fn takes_images(spec: &ModelSpec) -> bool {
    vision(spec) == Some(true)
}

/// Does the model read PDFs itself? `None` when the gateway published no input
/// modalities. `Modality::File` (Kenari reads attached documents for any chat model) is
/// deliberately not counted: it describes the gateway, not the model.
pub(crate) fn native_pdf(spec: &ModelSpec) -> Option<bool> {
    (!spec.input.is_empty()).then(|| spec.accepts(Modality::Pdf))
}

/// The published effort levels that are well-formed (R59), `None` when the gateway
/// published none at all.
pub(crate) fn efforts(spec: &ModelSpec) -> Option<Vec<&Effort>> {
    spec.reasoning.efforts.as_ref().map(|list| {
        list.iter()
            .filter(|e| is_effort_level(e.as_str()))
            .collect()
    })
}

pub(crate) fn has_effort(spec: &ModelSpec, level: &str) -> bool {
    efforts(spec).is_some_and(|list| list.iter().any(|e| e.as_str() == level))
}

/// Whether the model reasons: `Some(false)` when the catalog says it does not (whatever
/// else it lists), `Some(true)` when it says it does or publishes levels or a toggle,
/// `Some(false)` again for a published empty list of levels, `None` when it says nothing.
pub(crate) fn reasons(spec: &ModelSpec) -> Option<bool> {
    let r = &spec.reasoning;
    let list = efforts(spec);
    let has_levels = list.as_ref().is_some_and(|l| !l.is_empty());
    if r.supported == Some(false) {
        Some(false)
    } else if r.supported == Some(true) || r.toggle == Some(true) || has_levels {
        Some(true)
    } else if list.is_some() {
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

/// What to do with a pinned reasoning effort for a model (the tri-state of the module
/// doc).
#[derive(Debug)]
pub(crate) enum EffortUse {
    /// Send it: the model advertises it, or the gateway published no levels.
    Send,
    /// Send it, and tell the person the gateway will adjust it.
    Adjusted(Notice),
    /// The model does not reason: send nothing, and say why.
    Unsupported(Notice),
}

impl EffortUse {
    /// Whether the pin goes to the harness.
    pub(crate) fn sent(&self) -> bool {
        !matches!(self, EffortUse::Unsupported(_))
    }

    /// The warning to show, if any.
    pub(crate) fn notice(self) -> Option<Notice> {
        match self {
            EffortUse::Send => None,
            EffortUse::Adjusted(n) | EffortUse::Unsupported(n) => Some(n),
        }
    }
}

pub(crate) fn effort_use(spec: &ModelSpec, effort: &str) -> EffortUse {
    // The model says it does not reason, or publishes no level at all.
    let no_levels = efforts(spec).is_some_and(|list| list.is_empty());
    if spec.reasoning.supported == Some(false) || no_levels {
        return EffortUse::Unsupported(notice(
            NoticeLevel::Warning,
            format!(
                "{} advertises no reasoning levels, so effort \"{effort}\" is not sent.",
                spec.id
            ),
        ));
    }
    match efforts(spec) {
        Some(list) if !list.iter().any(|e| e.as_str() == effort) => {
            let offered = list
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            EffortUse::Adjusted(notice(
                NoticeLevel::Warning,
                format!(
                    "{} does not advertise {effort}, only {offered}, so the gateway adjusts it.",
                    spec.id
                ),
            ))
        }
        _ => EffortUse::Send,
    }
}

/// The chosen reasoning level when `allowed` has it. A level the harness does not know is
/// refused when it was typed on the command line (R80), and otherwise (a saved default)
/// dropped with a warning instead of being written into a config the harness may reject
/// whole.
pub(crate) fn effort_level(
    shared: &SharedCx<'_>,
    allowed: &[&str],
    harness: &str,
) -> Result<(Option<String>, Option<Notice>), PlanError> {
    let Some(level) = shared.choices.effort.as_ref().map(|e| e.as_str()) else {
        return Ok((None, None));
    };
    if allowed.contains(&level) {
        return Ok((Some(level.to_string()), None));
    }
    let list = allowed.join(", ");
    let said = unexpressed_effort(
        shared,
        harness,
        level,
        &format!("{harness} accepts {list}"),
        "Choose one of those, or leave --effort off",
        format!("ignoring effort \"{level}\": {harness} accepts {list}"),
    )?;
    Ok((None, Some(said)))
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
mod tests;

/// Test support shared by the harness test modules.
#[cfg(test)]
pub(crate) mod testing {
    use kenari_plan::{
        EnvValue, Format, Harness, LaunchCx, LaunchPlan, PlanError, ShadowContent, KEY_PLACEHOLDER,
    };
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
        let spec = plan.shadows.first().expect("a shadow home");
        let file = spec
            .files
            .iter()
            .find(|f| f.rel.to_str() == Some(rel))
            .expect("the file is in the shadow");
        let ShadowContent::Merge { format, edits } = &file.content else {
            panic!("{rel} is not a merge");
        };
        if *format == Format::DotEnv {
            // As the executor does (R78): the file's lines, edited by name.
            return kenari_edit::dotenv::apply_edits(user, edits).expect("the edits apply");
        }
        let mut doc = if user.trim().is_empty() {
            Value::Object(Default::default())
        } else {
            kenari_edit::parse(*format, user).expect("the user file parses")
        };
        kenari_edit::apply_value(&mut doc, edits).expect("the edits apply");
        kenari_edit::render(*format, &doc).expect("the document renders")
    }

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

    /// The key discipline of R1, R35, R90 and DESIGN.md §8: the Kenari key is in the plan in
    /// no form (`EnvValue::Key`, `KEY_PLACEHOLDER`, a declared key slot). What the harness
    /// holds is the launch's stand-in, named by `EnvValue::StandIn` once, on this launch's
    /// variable (`SharedCx::key_env`, R81, which is never `KENARI_API_KEY`), and the plan has
    /// the router that holds the key. No literal in the plan is key-shaped, and no file the
    /// plan writes holds a key or its placeholder.
    pub fn assert_key_discipline(plan: &LaunchPlan) {
        assert!(
            plan.env_set.iter().all(|(_, v)| *v != EnvValue::Key),
            "a variable is set to the Kenari key: {:?}",
            plan.env_set
        );
        assert!(plan.router.is_some(), "a launch without a router");
        assert!(
            plan.temp_files.iter().all(|f| f.key_slots == 0),
            "a temp file declares a key slot"
        );
        let keys: Vec<&str> = plan
            .env_set
            .iter()
            .filter(|(_, v)| *v == EnvValue::StandIn)
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(keys, [crate::testkit::TEST_KEY_ENV], "{:?}", plan.env_set);
        let text = serde_json::to_string(plan).unwrap();
        assert!(
            !text.contains("kn-"),
            "a key-shaped string is in the plan: {text}"
        );
        let mut texts: Vec<&str> = plan
            .temp_files
            .iter()
            .map(|f| f.contents.as_str())
            .collect();
        for shadow in &plan.shadows {
            for file in &shadow.files {
                if let ShadowContent::Replace { contents, .. } = &file.content {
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
