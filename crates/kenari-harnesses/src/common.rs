//! Helpers the Claude Code, Codex and Grok Build modules share. Pure functions over
//! text and plan values: no I/O, as everywhere in this crate.

use std::path::PathBuf;

use kenari_core::ModelSpec;
use kenari_plan::{Detection, EnvValue, LaunchPlan, Notice, NoticeLevel, Probe, Program};
use semver::Version;
use serde_json::Value;

use crate::roles::{Fixed, Roles};

/// The program a plan runs: the path detection resolved, else the bare name for the
/// launcher to find on PATH.
pub(crate) fn program(detection: &Detection, name: &'static str) -> Program {
    match &detection.binary {
        Some(path) => Program::Path(path.clone()),
        None => Program::Name(name),
    }
}

/// The directory a harness keeps its state in: the env var when set, else
/// `<home>/<default>`.
pub(crate) fn state_dir(probe: &dyn Probe, var: &str, default: &str) -> PathBuf {
    match probe.env(var) {
        Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => probe.home().join(default),
    }
}

/// The version out of `<tool> --version` output, which every tool words differently
/// (`2.1.290 (Claude Code)`, `codex-cli 0.144.1`). The first token that reads as a
/// version wins, with a leading `v` dropped and `1.2` read as `1.2.0`. When nothing
/// does, the first line comes back as the raw text, so `kenari harnesses` can still
/// show what is installed.
pub(crate) fn parse_version(output: &str) -> (Option<Version>, Option<String>) {
    for token in output.split_whitespace() {
        let token = token.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let token = match token.strip_prefix(['v', 'V']) {
            Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest,
            _ => token,
        };
        if let Ok(version) = Version::parse(token) {
            return (Some(version), None);
        }
        let two_part = token.split('.').count() == 2
            && token
                .split('.')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if two_part {
            if let Ok(version) = Version::parse(&format!("{token}.0")) {
                return (Some(version), None);
            }
        }
    }
    let raw = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(200).collect::<String>());
    (None, raw)
}

/// `a`, `a and b`, `a, b and c`: the wording the Node CLI used for override reports.
pub(crate) fn join_english(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Set an environment variable in the plan, replacing an earlier assignment of the
/// same name so a plan never carries two.
pub(crate) fn put(plan: &mut LaunchPlan, name: &str, value: EnvValue) {
    match plan.env_set.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = value,
        None => plan.env_set.push((name.to_string(), value)),
    }
}

/// Drop removals of variables the plan also sets: the executor removes first and sets
/// after, so the removal is noise, and `--dry-run` would show a contradiction.
pub(crate) fn tidy_env(plan: &mut LaunchPlan) {
    let set: Vec<String> = plan.env_set.iter().map(|(n, _)| n.clone()).collect();
    plan.env_remove.retain(|n| !set.contains(n));
}

pub(crate) fn notice(level: NoticeLevel, text: impl Into<String>) -> Notice {
    Notice {
        level,
        text: text.into(),
    }
}

/// The report for variables or settings the session takes over. The manual setup in
/// the docs exports the same variables, so a person who followed it and then reached
/// for kenari sees exactly which of their exports stopped mattering, and the run
/// continues: refusing to launch left the documented manual path and the CLI path
/// mutually exclusive, with no remedy in the error.
pub(crate) fn override_notice(names: &[String], source: &str) -> Option<Notice> {
    if names.is_empty() {
        return None;
    }
    Some(notice(
        NoticeLevel::Warning,
        format!(
            "ignoring {} from {source}; this session routes through kenari. Run kenari status to see the active routing.",
            join_english(names)
        ),
    ))
}

/// The first JSON object in `text` that has a non-empty array under `key`. Tools
/// print a banner or a warning around the JSON now and then, and the probe returns
/// stdout and stderr together, so the text is scanned instead of parsed whole.
pub(crate) fn json_with_array(text: &str, key: &str) -> Option<Value> {
    let mut starts: Vec<usize> = text
        .match_indices('\n')
        .map(|(i, _)| i + 1)
        .filter(|&i| text[i..].starts_with('{'))
        .collect();
    if text.starts_with('{') {
        starts.insert(0, 0);
    } else if let Some(first) = text.find('{') {
        starts.insert(0, first);
    }
    starts.dedup();
    for start in starts.into_iter().take(16) {
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        if let Some(Ok(value)) = stream.next() {
            if value
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                return Some(value);
            }
        }
    }
    None
}

/// `high, xhigh`, `unsupported` for an empty list, or `unknown` for a gateway that
/// published nothing. The tri-state rule: `None` and `Some([])` are different facts
/// and confusing them was the most repeated defect in the Node CLI.
pub(crate) fn format_efforts(spec: Option<&ModelSpec>, unknown: &str) -> String {
    match spec.and_then(|m| m.reasoning.efforts.as_ref()) {
        None => unknown.to_string(),
        Some(list) if list.is_empty() => "unsupported".to_string(),
        Some(list) => list
            .iter()
            .map(|e| e.as_str())
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// The five levels Claude Code's `/effort` offers for every model, whatever the model
/// can do. That mismatch is what the narrowing warning is about.
const CLAUDE_EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// What each fixed slot will run, printed before the harness takes the terminal: one
/// line per slot with the model's advertised effort levels, then a warning, once per
/// model, when the gateway will have to adjust what the harness asks for.
pub(crate) fn capability_notices(
    roles: &Roles,
    catalog: &[ModelSpec],
    claude_levels: bool,
) -> Vec<Notice> {
    let fixed: Vec<Fixed<'_>> = roles.fixed_slots().collect();
    if fixed.is_empty() {
        return Vec::new();
    }
    let lookup = |id: &str| catalog.iter().find(|m| m.id == id);
    let slot_width = fixed.iter().map(|f| f.slot.len()).max().unwrap_or(0);
    let model_width = fixed
        .iter()
        .map(|f| "kenari/".len() + f.model.len())
        .max()
        .unwrap_or(0);
    let mut out = Vec::new();
    for f in &fixed {
        let advertised = format_efforts(lookup(f.model), "unknown (gateway reports no capability)");
        let effort = match f.effort {
            Some(pin) => format!("{pin} (pinned; model offers {advertised})"),
            None => advertised,
        };
        out.push(notice(
            NoticeLevel::Info,
            format!(
                "{:<slot_width$} -> {:<model_width$}  effort {effort}",
                f.slot,
                format!("kenari/{}", f.model),
            ),
        ));
    }
    // Codex reads its levels from the catalog kenari generates, so its picker already
    // offers exactly what each model advertises and nothing can narrow. Only Claude
    // Code shows a fixed five regardless of the model.
    if !claude_levels {
        return out;
    }
    // Once per model, not once per slot: a person routing six slots at one model got
    // the same three lines six times.
    let mut warned: Vec<&str> = Vec::new();
    for f in &fixed {
        let Some(options) = lookup(f.model).and_then(|m| m.reasoning.efforts.as_ref()) else {
            continue;
        };
        if options.is_empty() || warned.contains(&f.model) {
            continue;
        }
        let list = options
            .iter()
            .map(|e| e.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let has = |level: &str| options.iter().any(|e| e.as_str() == level);
        // A pinned slot ignores the session entirely, so the five-level mismatch is
        // moot. What matters instead is whether the model can honor the pin.
        if let Some(pin) = f.effort {
            if has(pin) {
                continue;
            }
            warned.push(f.model);
            out.push(notice(
                NoticeLevel::Warning,
                format!(
                    "{} does not advertise {pin}, only {list}, so the gateway adjusts it. Run kenari status to see which level was applied.",
                    f.model
                ),
            ));
            continue;
        }
        if CLAUDE_EFFORT_LEVELS.iter().all(|l| has(l)) {
            continue;
        }
        warned.push(f.model);
        out.push(notice(
            NoticeLevel::Warning,
            format!(
                "Claude Code offers low through max; {} advertises only {list}, so the gateway adjusts the rest. Run kenari status to see which level was applied.",
                f.model
            ),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_found_in_each_tools_wording() {
        for (text, expected) in [
            ("2.1.290 (Claude Code)\n", "2.1.290"),
            ("codex-cli 0.144.1\n", "0.144.1"),
            ("grok v0.9.2\n", "0.9.2"),
            ("tool 1.2\n", "1.2.0"),
            ("codex-cli 0.145.0-alpha.3", "0.145.0-alpha.3"),
        ] {
            let (version, raw) = parse_version(text);
            assert_eq!(version.unwrap().to_string(), expected, "{text}");
            assert_eq!(raw, None);
        }
    }

    #[test]
    fn text_without_a_version_comes_back_as_raw() {
        let (version, raw) = parse_version("\n  Grok Build (nightly)\nmore\n");
        assert_eq!(version, None);
        assert_eq!(raw.as_deref(), Some("Grok Build (nightly)"));
        assert_eq!(parse_version("  \n"), (None, None));
    }

    #[test]
    fn json_is_found_after_a_banner_and_before_trailing_noise() {
        let text =
            "WARNING: could not create PATH aliases\n{\"models\":[{\"slug\":\"a\"}]}\nlog line\n";
        let value = json_with_array(text, "models").unwrap();
        assert_eq!(value["models"][0]["slug"], "a");
        assert!(json_with_array("{\"models\":[]}", "models").is_none());
        assert!(json_with_array("not json", "models").is_none());
        assert!(json_with_array("{broken\n{\"models\":[1]}", "models").is_some());
    }

    #[test]
    fn english_lists_read_naturally() {
        let list =
            |items: &[&str]| join_english(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(list(&[]), "");
        assert_eq!(list(&["a"]), "a");
        assert_eq!(list(&["a", "b"]), "a and b");
        assert_eq!(list(&["a", "b", "c"]), "a, b and c");
    }
}
