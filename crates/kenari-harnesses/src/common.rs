//! Helpers the Claude Code, Codex and Grok Build modules share. Pure functions over
//! text and plan values: no I/O, as everywhere in this crate.

use kenari_core::ModelSpec;
use kenari_plan::{
    Detection, EnvValue, LaunchPlan, Notice, NoticeLevel, PlanError, Program, SharedCx,
};
use semver::Version;
use serde_json::Value;

use crate::gwmodel::efforts;
use crate::roles::{Fixed, Roles};

/// The program a plan runs: the path detection resolved, else the bare name for the
/// launcher to find on PATH.
pub(crate) fn program(detection: &Detection, name: &'static str) -> Program {
    match &detection.binary {
        Some(path) => Program::Path(path.clone()),
        None => Program::Name(name),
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

/// The opening of every placeholder the executor fills in: the key's
/// (`{{kenari:api-key}}`), the stand-in's, the router URL's, and any later one. All of them
/// start here and end at the next `}}`.
const PLACEHOLDER_OPEN: &str = "{{kenari:";

/// R73(a), widened by R98: remove every `{{kenari:...}}` placeholder from text a harness
/// copies out of a file, a variable or a command's output that the user, a project or the
/// server owns, before it goes into something kenari writes. The executor fills a
/// placeholder wherever the plan writes text, so a copy that carried one in would become
/// the router's address, the launch's stand-in or (in a slot-less file) stop the launch.
/// Stripping it first keeps the launch working and the literal inert. Returns whether
/// anything was removed, so the caller can say so with [`placeholder_notice`].
///
/// A complete placeholder goes whole. Removing one can join the text on either side into a
/// new one (`{{kenari:{{kenari:api-key}}api-key}}`), and an opening with no end
/// (`{{kenari:` and then nothing) is a placeholder to the platform's own checks, so this
/// repeats until no opening is left, taking the bare opening out when no end follows it.
pub(crate) fn strip_placeholders(text: &mut String) -> bool {
    let mut changed = false;
    while let Some(open) = text.find(PLACEHOLDER_OPEN) {
        // The innermost opening first: the last one before the first close.
        let close = text[open..].find("}}").map(|c| open + c + 2);
        let open = match close {
            Some(close) => text[..close].rfind(PLACEHOLDER_OPEN).unwrap_or(open),
            None => open,
        };
        let end = match close {
            Some(close) => close,
            None => open + PLACEHOLDER_OPEN.len(),
        };
        text.replace_range(open..end, "");
        changed = true;
    }
    changed
}

/// [`strip_placeholders`] over every string in a JSON value, object keys included (a key
/// is written into the file as text too). Returns whether anything was removed.
pub(crate) fn strip_placeholders_value(value: &mut Value) -> bool {
    match value {
        Value::String(text) => strip_placeholders(text),
        Value::Array(items) => items.iter_mut().fold(false, |any, item| {
            // Both sides run: `||` would skip the strip once something was found.
            strip_placeholders_value(item) | any
        }),
        Value::Object(map) => {
            let mut changed = false;
            let entries = std::mem::take(map);
            for (mut key, mut item) in entries {
                changed |= strip_placeholders(&mut key);
                changed |= strip_placeholders_value(&mut item);
                map.insert(key, item);
            }
            changed
        }
        _ => false,
    }
}

/// The notice for text whose inherited placeholders were removed. It names where the text
/// came from and never the text.
pub(crate) fn placeholder_notice(file: &str) -> Notice {
    notice(
        NoticeLevel::Warning,
        format!(
            "{file} contains text of the form {PLACEHOLDER_OPEN}...}}}}, which kenari reserves for its own use. It was left out of what this session reads."
        ),
    )
}

/// `//` and `/* */` comments removed outside strings, for settings files written as
/// JSONC (Qwen reads them with a comment stripper, so users have them).
pub(crate) fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = '\0';
                for next in chars.by_ref() {
                    if prev == '*' && next == '/' {
                        break;
                    }
                    prev = next;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// `,` directly before `}` or `]` removed outside strings (JSONC, comments already gone).
pub(crate) fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.get(i + 1) {
                    out.push(*next);
                    i += 1;
                }
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some('}') | Some(']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// JSON with comments and trailing commas (what OpenCode, Kilo and Qwen read their
/// config files as), a leading BOM allowed. `None` when it is not that.
pub(crate) fn parse_jsonc(text: &str) -> Option<Value> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    serde_json::from_str(&strip_trailing_commas(&strip_comments(text))).ok()
}

/// R74, detection side: what a harness keeps of a dotenv file kenari edits. The file's
/// path and every `${NAME}` reference of every assignment (variable names and line
/// numbers), never a value, so the secrets in the file stay out of `Detection::extra`.
/// The harness stores it under its own key and hands it to [`refuse_dotenv_references`]
/// when it plans.
pub(crate) fn dotenv_facts(path: &str, text: &str) -> Value {
    serde_json::json!({
        "path": path,
        "references": kenari_edit::dotenv::all_references(text),
    })
}

/// R74: refuse the launch when a dotenv assignment that stays in the file would expand a
/// variable the session removes or sets. The loader (python-dotenv, for Vibe and Hermes)
/// resolves `${NAME}` from the file's earlier assignments and then from the process
/// environment, so once kenari removes the assignment that defined `NAME`, or sets
/// `NAME` in the child, the surviving line takes the value kenari chose instead of the
/// one the person wrote: `MISTRAL_API_KEY="${KENARI_API_KEY}"` would hand Kenari's key
/// to Mistral. python-dotenv expands in every quoting, single quotes included, and not a
/// bare `$NAME`.
///
/// `removed` are the names the plan removes from the file, `watched` the names it removes
/// or sets (which include `removed`). With `fold_case` a name matches in any case. The
/// error names the file, the line and the two variables, never a value. `facts` is
/// [`dotenv_facts`] (`Null` when detection did not read the file).
pub(crate) fn refuse_dotenv_references(
    facts: &Value,
    removed: &[&str],
    watched: &[&str],
    fold_case: bool,
) -> Result<(), PlanError> {
    let Some(references) = facts.get("references").and_then(|list| {
        serde_json::from_value::<Vec<kenari_edit::dotenv::Hit>>(list.clone()).ok()
    }) else {
        return Ok(());
    };
    let found = kenari_edit::dotenv::hits_among(&references, removed, watched, fold_case);
    if found.is_empty() {
        return Ok(());
    }
    let path = facts["path"].as_str().unwrap_or("a .env file");
    const SHOWN: usize = 5;
    let mut lines: Vec<String> = found
        .iter()
        .take(SHOWN)
        .map(|hit| format!("line {}: {} refers to ${{{}}}", hit.line, hit.key, hit.name))
        .collect();
    if found.len() > SHOWN {
        lines.push(format!("and {} more", found.len() - SHOWN));
    }
    Err(PlanError::Invalid(format!(
        "{path} has a line that would take a different value in this session ({}). The variable it refers to is one this session removes or sets, and the loader expands ${{NAME}} in every kind of quoting. Remove or rewrite that line, then run the command again. kenari does not modify it",
        lines.join("; ")
    )))
}

/// R80: a level the person asked for that the harness cannot send on this route.
///
/// Typed on the command line (`--effort`, [`Choices::effort_explicit`]) it is an error:
/// the run would otherwise start at a level other than the one asked for, and a model
/// that reasons by default would reason when told not to. A level read from the saved
/// config is a default the person set long ago, so it only warns and is left out
/// (`warning`). `reason` says what stops it, `instead` what to run.
///
/// [`Choices::effort_explicit`]: kenari_plan::Choices::effort_explicit
pub(crate) fn unexpressed_effort(
    shared: &SharedCx<'_>,
    harness: &str,
    level: &str,
    reason: &str,
    instead: &str,
    warning: String,
) -> Result<Notice, PlanError> {
    if shared.choices.effort_explicit {
        return Err(PlanError::Invalid(format!(
            "{harness} cannot express --effort {level}: {reason}. {instead}"
        )));
    }
    Ok(notice(NoticeLevel::Warning, warning))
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
    match spec.and_then(efforts) {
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
        let Some(options) = lookup(f.model).and_then(efforts) else {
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

// ---- R61: passthrough cannot redirect routing or credentials ----------------------

/// A flag that carries `key=value` settings (`-c`, `--config`, `--enable`), and which
/// keys refuse.
pub(crate) struct Keyed {
    /// The flag's spellings: `-c`, `--config`, `--enable`.
    pub flags: &'static [&'static str],
    /// Keys refused exactly.
    pub keys: &'static [&'static str],
    /// Keys refused by prefix.
    pub prefixes: &'static [&'static str],
    /// The value is a TOML key path, which may be quoted or spaced and is the same key
    /// (Codex `-c`); otherwise it is compared as written.
    pub toml: bool,
}

/// What a harness's own command line can do to the routing and credentials `kenari`
/// sets (R61): the flags that set its endpoint, provider, key, config file or env file.
/// Every module declares one, [`guard_passthrough`] enforces it before the user's
/// arguments are appended, and the registry test plants an override of each.
pub(crate) struct Guard {
    /// Where the list comes from: the release and the option table it was read from, or
    /// why a harness has none. Read by the registry test, and by whoever widens a range.
    #[cfg_attr(not(test), allow(dead_code))]
    pub reviewed: &'static str,
    /// Flags refused whatever follows them: long (`--api-key`) and short (`-k`).
    pub flags: &'static [&'static str],
    /// Subcommands refused as the first argument (`opencode attach <url>`).
    pub commands: &'static [&'static str],
    /// Flags refused for some keys only.
    pub keyed: &'static [Keyed],
    /// The parser also takes `--camelCase` for `--camel-case` (yargs).
    pub camel_case: bool,
    /// The parser takes any unambiguous prefix of a long flag (Python's argparse).
    pub abbreviations: bool,
    /// The harness's own long flags that are a prefix of a refused one, which an
    /// abbreviation check must not take for the longer flag.
    pub own: &'static [&'static str],
}

impl Guard {
    /// A harness whose command line has no such flag.
    pub(crate) const fn none(reviewed: &'static str) -> Guard {
        Guard {
            reviewed,
            flags: &[],
            commands: &[],
            keyed: &[],
            camel_case: false,
            abbreviations: false,
            own: &[],
        }
    }
}

fn camel(flag: &str) -> Option<String> {
    let name = flag.strip_prefix("--")?;
    if !name.contains('-') {
        return None;
    }
    let mut out = String::from("--");
    let mut up = false;
    for c in name.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Refuse the flags `guard` lists in the user's arguments, in every spelling the parser
/// reads: `--x v`, `--x=v`, a short flag alone, attached (`-xv`) or with `=`, an
/// abbreviation or camelCase where the parser takes one. The error names the flag, never
/// its value (it may be a key). Wherever it appears, including after `--`: refusing a
/// message that happens to read like a flag costs one rephrasing, accepting a redirect
/// costs the key.
pub(crate) fn guard_passthrough(
    harness: &str,
    args: &[String],
    guard: &Guard,
) -> Result<(), PlanError> {
    let refuse = |what: &str| {
        PlanError::Invalid(format!(
            "unsafe {harness} routing override: {what}. kenari points {harness} at the gateway with its own key for this session, and this would send it, or the key, somewhere else"
        ))
    };
    let camels: Vec<String> = if guard.camel_case {
        guard.flags.iter().filter_map(|f| camel(f)).collect()
    } else {
        Vec::new()
    };
    if let Some(first) = args.first() {
        if guard.commands.contains(&first.as_str()) {
            return Err(refuse(first));
        }
    }
    let refused_long = |name: &str| {
        guard.flags.contains(&name)
            || camels.iter().any(|c| c == name)
            || (guard.abbreviations
                && name.len() > 3
                && !guard.own.contains(&name)
                && guard
                    .flags
                    .iter()
                    .any(|f| f.starts_with("--") && f.starts_with(name)))
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        // `--name=value` and `--name`.
        if let Some(long) = arg.strip_prefix("--") {
            let name = format!("--{}", long.split('=').next().unwrap_or(""));
            if refused_long(&name) {
                return Err(refuse(&name));
            }
        } else if let Some(short) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            let name = format!("-{}", short.chars().next().unwrap_or('-'));
            if guard.flags.contains(&name.as_str()) {
                return Err(refuse(&name));
            }
        }
        // `key=value` carriers.
        for keyed in guard.keyed {
            let (name, inline) = split_flag(arg, keyed.flags);
            if name.is_none() {
                continue;
            }
            let value = match inline {
                Some(value) => value,
                None => {
                    i += 1;
                    args.get(i).map(String::as_str).unwrap_or("")
                }
            };
            let key: String = if keyed.toml {
                // A TOML key may be quoted or spaced (`"model_provider" = ...`) and is the
                // same key.
                value
                    .split('=')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
                    .collect()
            } else {
                value.to_string()
            };
            if keyed.keys.contains(&key.as_str())
                || keyed.prefixes.iter().any(|p| key.starts_with(p))
            {
                return Err(refuse(&key));
            }
            break;
        }
        i += 1;
    }
    Ok(())
}

/// If `arg` is one of `flags`, its name and the value attached to it (`--config=k=v`,
/// `-ck=v`, `-c=k=v`), `None` for the value when it is the next argument. clap drops
/// the optional `=` after a short flag, so `-c=k=v` is the override `k=v`.
fn split_flag<'a>(arg: &'a str, flags: &[&'static str]) -> (Option<&'static str>, Option<&'a str>) {
    for flag in flags {
        if arg == *flag {
            return (Some(flag), None);
        }
        if flag.starts_with("--") {
            if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
                return (Some(flag), Some(value));
            }
        } else if let Some(rest) = arg.strip_prefix(flag) {
            if !arg.starts_with("--") && !rest.is_empty() {
                return (Some(flag), Some(rest.strip_prefix('=').unwrap_or(rest)));
            }
        }
    }
    (None, None)
}

/// Top-level help or version request, which passes through untouched without inserting
/// session flags ahead of it.
pub(crate) fn is_help_or_version(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("--help" | "-h" | "--version" | "-V")
    )
}

/// Whether `args` contain a `--model` or `--model=<id>` flag before `--`.
pub(crate) fn has_model_flag(args: &[String]) -> bool {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "--model" || arg.starts_with("--model=") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_placeholder_is_stripped_from_text_and_reports_whether_it_changed_anything() {
        let mut text = String::from("a {{kenari:api-key}} b {{kenari:api-key}}");
        assert!(strip_placeholders(&mut text));
        assert_eq!(text, "a  b ");
        let mut clean = String::from("a {other} b {{not-ours}} {kenari:x}");
        assert!(!strip_placeholders(&mut clean));
        assert_eq!(clean, "a {other} b {{not-ours}} {kenari:x}");
        let mut empty = String::new();
        assert!(!strip_placeholders(&mut empty));
    }

    /// R98: not the key's alone. Every `{{kenari:...}}` goes, the ones the executor fills
    /// now and any it learns to fill later, and an opening that never closes.
    #[test]
    fn r98_every_kenari_placeholder_is_stripped_not_only_the_keys() {
        for (given, want) in [
            ("a{{kenari:stand-in}}b", "ab"),
            ("a{{kenari:router-url}}/v1", "a/v1"),
            (
                "{{kenari:api-key}}{{kenari:stand-in}}{{kenari:router-url}}",
                "",
            ),
            ("x{{kenari:some-later-one}}y", "xy"),
            ("x{{kenari:router-url", "xrouter-url"),
            ("{{kenari:{{kenari:stand-in}}stand-in}}", ""),
            ("{{kenari:{{kenari:router-url}}router-url}}z", "z"),
        ] {
            let mut text = given.to_string();
            assert!(strip_placeholders(&mut text), "{given}");
            assert!(!text.contains("{{kenari:"), "{given} -> {text}");
            assert_eq!(text, want, "{given}");
        }
    }

    #[test]
    fn stripping_cannot_leave_a_placeholder_made_of_the_pieces_around_it() {
        for nested in [
            "{{kenari:{{kenari:api-key}}api-key}}",
            "{{kenari:{{kenari:{{kenari:api-key}}api-key}}api-key}}",
            "{{{{kenari:api-key}}kenari:api-key}}",
            "{{kenari:api-key}}{{kenari:api-key}}",
            "{{kenari:{{kenari:router-url}}stand-in}}",
            "{{{{kenari:stand-in}}kenari:router-url}}",
        ] {
            let mut text = nested.to_string();
            assert!(strip_placeholders(&mut text), "{nested}");
            assert!(!text.contains("{{kenari:"), "{nested} -> {text}");
        }
    }

    #[test]
    fn the_placeholder_is_stripped_from_every_string_and_key_of_a_json_value() {
        let mut value = json!({
            "name": "{{kenari:api-key}}",
            "{{kenari:api-key}}k": ["x{{kenari:api-key}}", 1, true, null, {"deep": "{{kenari:api-key}}"}],
            "plain": "fine",
        });
        assert!(strip_placeholders_value(&mut value));
        assert_eq!(
            value,
            json!({"name": "", "k": ["x", 1, true, null, {"deep": ""}], "plain": "fine"})
        );
        assert!(!strip_placeholders_value(&mut value));
        let rendered = value.to_string();
        assert!(!rendered.contains("{{kenari:"));
    }

    #[test]
    fn a_value_with_the_placeholder_only_in_a_late_element_is_still_stripped() {
        let mut value = json!(["a", "b", "{{kenari:api-key}}", "{{kenari:api-key}}"]);
        assert!(strip_placeholders_value(&mut value));
        assert_eq!(value, json!(["a", "b", "", ""]));
    }

    #[test]
    fn the_placeholder_notice_names_the_file_and_not_the_text() {
        let n = placeholder_notice("~/.qwen/settings.json");
        assert_eq!(n.level, NoticeLevel::Warning);
        assert!(n.text.contains("~/.qwen/settings.json"));
    }

    // ---- R74: a dotenv line kenari keeps cannot resolve to a name kenari removes or sets ----

    fn facts(text: &str) -> Value {
        dotenv_facts("/home/u/.vibe/.env", text)
    }

    #[test]
    fn a_kept_line_that_expands_the_removed_key_is_refused_naming_the_file_and_both_variables() {
        // N2 of the verification report.
        let text = "KENARI_API_KEY=old-value-s3cret\nMISTRAL_API_KEY=\"${KENARI_API_KEY}\"\n";
        let err = refuse_dotenv_references(
            &facts(text),
            &["KENARI_API_KEY"],
            &["KENARI_API_KEY"],
            false,
        )
        .expect_err("MISTRAL_API_KEY would expand the injected key");
        let PlanError::Invalid(message) = &err else {
            panic!("{err:?}");
        };
        assert!(message.contains("/home/u/.vibe/.env"), "{message}");
        assert!(message.contains("MISTRAL_API_KEY"), "{message}");
        assert!(message.contains("KENARI_API_KEY"), "{message}");
        assert!(message.contains("line 2"), "{message}");
        assert!(
            !message.contains("s3cret") && !message.contains("old-value"),
            "{message}"
        );
    }

    #[test]
    fn every_quoting_is_refused_because_python_dotenv_expands_single_quotes_too() {
        for line in [
            "A=${KENARI_API_KEY}",
            "A=\"${KENARI_API_KEY}\"",
            "A='${KENARI_API_KEY}'",
            "A=pre-${KENARI_API_KEY:-fallback}",
        ] {
            assert!(
                refuse_dotenv_references(
                    &facts(line),
                    &["KENARI_API_KEY"],
                    &["KENARI_API_KEY"],
                    false
                )
                .is_err(),
                "{line}"
            );
        }
    }

    #[test]
    fn what_python_dotenv_does_not_expand_is_not_refused() {
        for line in [
            "A=$KENARI_API_KEY",
            "A=${KENARI_API_KEY:+x}",
            "A=\"plain\"",
            "# A=${KENARI_API_KEY}",
            "A=${OTHER}",
        ] {
            assert!(
                refuse_dotenv_references(
                    &facts(line),
                    &["KENARI_API_KEY"],
                    &["KENARI_API_KEY"],
                    false
                )
                .is_ok(),
                "{line}"
            );
        }
        // The assignment that carries the reference is itself removed: it is gone.
        let text = "VIBE_ACTIVE_MODEL=${KENARI_API_KEY}\n";
        assert!(refuse_dotenv_references(
            &facts(text),
            &["VIBE_ACTIVE_MODEL", "KENARI_API_KEY"],
            &["VIBE_ACTIVE_MODEL", "KENARI_API_KEY"],
            true
        )
        .is_ok());
    }

    #[test]
    fn a_loader_that_folds_case_is_refused_across_spellings() {
        let text = "A=${kenari_api_key}\n";
        assert!(refuse_dotenv_references(
            &facts(text),
            &["KENARI_API_KEY"],
            &["KENARI_API_KEY"],
            true
        )
        .is_err());
        assert!(refuse_dotenv_references(
            &facts(text),
            &["KENARI_API_KEY"],
            &["KENARI_API_KEY"],
            false
        )
        .is_ok());
    }

    #[test]
    fn the_facts_a_detection_keeps_name_variables_and_lines_and_no_values() {
        let kept = facts("TOKEN=\"hunter2-${KENARI_API_KEY}\"\nPLAIN=hunter3\n").to_string();
        assert!(
            kept.contains("TOKEN") && kept.contains("KENARI_API_KEY"),
            "{kept}"
        );
        assert!(!kept.contains("hunter"), "{kept}");
        // No facts (a quick detection, or no file) refuse nothing.
        assert!(refuse_dotenv_references(&Value::Null, &["X"], &["X"], false).is_ok());
    }

    #[test]
    fn the_refusal_lists_each_reference_once_and_caps_a_long_file() {
        let mut text = String::new();
        for n in 0..12 {
            text.push_str(&format!("K{n}=${{KENARI_API_KEY}}\n"));
        }
        let err = refuse_dotenv_references(&facts(&text), &[], &["KENARI_API_KEY"], false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("K0") && err.contains("K4"), "{err}");
        assert!(err.contains("and 7 more"), "{err}");
    }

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
    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_string()).collect()
    }

    const DEMO: Guard = Guard {
        reviewed: "test",
        flags: &["--openai-api-base", "--api-key", "-k", "--attach"],
        commands: &["attach"],
        keyed: &[Keyed {
            flags: &["-c", "--config"],
            keys: &["model_provider"],
            prefixes: &["model_providers."],
            toml: true,
        }],
        camel_case: true,
        abbreviations: true,
        own: &["--api"],
    };

    #[test]
    fn a_guarded_flag_is_refused_in_every_spelling_without_echoing_its_value() {
        for given in [
            &["--api-key", "kn-secret-value"][..],
            &["--api-key=kn-secret-value"],
            &["-k", "kn-secret-value"],
            &["-kkn-secret-value"],
            &["-k=kn-secret-value"],
            &["--openaiApiBase=kn-secret-value"],
            &["--openaiApiBase", "kn-secret-value"],
            &["--openai-api-ba", "kn-secret-value"],
            &["x", "--attach", "kn-secret-value"],
            &["attach", "http://x"],
            &["-c", "model_provider=\"kn-secret-value\""],
            &["--config=model_providers.x.base_url=kn-secret-value"],
            &["-c= model_provider ='kn-secret-value'"],
        ] {
            let err = guard_passthrough("Demo", &args(given), &DEMO)
                .expect_err(&format!("{given:?}"))
                .to_string();
            assert!(err.starts_with("unsafe Demo routing override: "), "{err}");
            assert!(!err.contains("kn-secret-value"), "{given:?}: {err}");
        }
    }

    #[test]
    fn camel_case_and_abbreviations_follow_the_parser() {
        const YARGS: Guard = Guard {
            camel_case: true,
            abbreviations: false,
            ..DEMO
        };
        assert!(guard_passthrough("Q", &args(&["--openaiApiBase", "x"]), &YARGS).is_err());
        // Not camelCase of anything it lists, and not abbreviated where the parser does
        // not abbreviate.
        assert!(guard_passthrough("Q", &args(&["--openai-api-ba", "x"]), &YARGS).is_ok());
        const PLAIN: Guard = Guard {
            camel_case: false,
            ..DEMO
        };
        assert!(guard_passthrough("A", &args(&["--openaiApiBase", "x"]), &PLAIN).is_ok());
        assert!(guard_passthrough("A", &args(&["--openai-api-ba", "x"]), &PLAIN).is_err());
    }

    #[test]
    fn the_harnesss_own_flags_that_look_like_a_prefix_pass() {
        // `--api` is the harness's own flag, and a prefix of `--api-key`.
        assert!(guard_passthrough("A", &args(&["--api", "x"]), &DEMO).is_ok());
        assert!(guard_passthrough("A", &args(&["--api-k", "x"]), &DEMO).is_err());
        // Too short to be an abbreviation of anything but everything.
        assert!(guard_passthrough("A", &args(&["--a", "x"]), &DEMO).is_ok());
    }

    #[test]
    fn ordinary_arguments_and_other_keys_pass() {
        for given in [
            &["--model", "x", "-p", "hello"][..],
            &["-c", "sandbox_mode=\"read-only\""],
            &["--config=sandbox_mode=1"],
            &["-c"],
            &["--"],
            &["-"],
            &["run", "attach-me"],
            &[],
        ] {
            guard_passthrough("Demo", &args(given), &DEMO)
                .unwrap_or_else(|e| panic!("{given:?}: {e}"));
        }
    }

    #[test]
    fn a_keyed_value_is_taken_with_its_flag_not_as_a_flag() {
        // `-c` consumes the next argument, so a value that reads like a flag is not one.
        assert!(guard_passthrough("D", &args(&["-c", "--attach"]), &DEMO).is_ok());
        assert!(guard_passthrough("D", &args(&["-c", "a=b", "--attach"]), &DEMO).is_err());
    }

    #[test]
    fn a_harness_with_no_such_flag_refuses_nothing() {
        const NONE: Guard = Guard::none("no option names an endpoint");
        assert!(guard_passthrough("K", &args(&["--api-key", "x", "attach"]), &NONE).is_ok());
    }
}
