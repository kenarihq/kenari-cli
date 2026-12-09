//! `kenari tool <name> [flags...]`: a tool's `input_schema` as flags, and the flags parsed
//! into the tool's arguments. Ported from kenari-connect (`src/args.rs`), whose behaviour it
//! keeps: one flag per input, the type from the schema, JSON for objects and arrays, `@PATH`
//! for a file input, and `--args`, `--stdin` and `--file` for input that does not fit a flag.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine;
use clap::builder::PossibleValuesParser;
use clap::error::ErrorKind;
use clap::{value_parser, Arg, ArgAction, ArgMatches, Command};
use serde_json::{json, Map, Number, Value};

use crate::i18n::t;

/// The most local input one call takes, all of it together: every `@PATH`, `--file`,
/// `--args @PATH` or `-`, and `--stdin`.
pub const MAX_INPUT: u64 = 10 * 1024 * 1024;

/// What is left of [`MAX_INPUT`] for the rest of one call's local input.
struct Budget(std::cell::Cell<u64>);

impl Budget {
    fn new() -> Budget {
        Budget(std::cell::Cell::new(MAX_INPUT))
    }
}

/// Where a result's files are saved when `--out` is not given.
pub const MEDIA_DIR: &str = "kenari-media";

/// The command name of a tool: `kenari_web_search` is `web-search`.
pub fn command_name(tool: &str) -> String {
    tool.strip_prefix("kenari_")
        .unwrap_or(tool)
        .replace('_', "-")
}

/// The tool `name` names: its command name (`web-search`) or its full name
/// (`kenari_web_search`).
pub fn find_tool<'a>(tools: &'a [Value], name: &str) -> Option<&'a Value> {
    let wanted = command_name(name);
    tools
        .iter()
        .find(|t| t["name"].as_str().map(command_name).as_deref() == Some(wanted.as_str()))
}

/// A parsed `kenari tool` command line.
pub struct Parsed {
    pub args: Map<String, Value>,
    pub json: bool,
    pub out: PathBuf,
}

/// Flags kenari owns. A tool input with one of these names gets no flag of its own.
const RESERVED: [&str; 6] = ["file", "json", "help", "args", "stdin", "out"];

fn properties(tool: &Value) -> impl Iterator<Item = (&String, &Value)> {
    tool["input_schema"]["properties"]
        .as_object()
        .into_iter()
        .flatten()
}

fn required(tool: &Value) -> Vec<&str> {
    tool["input_schema"]["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn flag(prop: &str) -> String {
    prop.replace('_', "-")
}

/// The input's type. `["string", "null"]` is a `string`.
fn kind(schema: &Value) -> &str {
    match &schema["type"] {
        Value::String(t) => t,
        Value::Array(types) => {
            let mut t = types
                .iter()
                .filter_map(Value::as_str)
                .filter(|t| *t != "null");
            match (t.next(), t.next()) {
                (Some(t), None) => t,
                _ => "",
            }
        }
        _ => "",
    }
}

/// Whether an input is a file given as `{url | data}`: an object with a `data` property,
/// or an array of such objects (`images`, `mask`, `image`, `end_image`,
/// `reference_images`).
fn is_file_input(schema: &Value) -> bool {
    let item = if kind(schema) == "array" {
        &schema["items"]
    } else {
        schema
    };
    item["properties"]["data"].is_object()
}

/// `--file` is for a tool whose top-level `data` input is a string (`ocr`, `transcribe`,
/// `translate-audio`).
fn takes_file(tool: &Value) -> bool {
    kind(&tool["input_schema"]["properties"]["data"]) == "string"
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// All of `r`, as much as is left of the call's budget at most. `what` names it in an error.
fn read_capped(r: impl Read, what: &str, budget: &Budget) -> Result<Vec<u8>, String> {
    let left = budget.0.get();
    let mut buf = Vec::new();
    r.take(left + 1)
        .read_to_end(&mut buf)
        .map_err(|e| t!("tool.input.cannot_read", what = what, why = e))?;
    if buf.len() as u64 > left {
        return Err(t!("tool.input.too_large", what = what));
    }
    budget.0.set(left - buf.len() as u64);
    Ok(buf)
}

/// A local file, [`MAX_INPUT`] at most.
fn read_file(path: &Path, budget: &Budget) -> Result<Vec<u8>, String> {
    let what = path.display().to_string();
    // Windows refuses to open a directory ("Access is denied"), so the kind is checked before
    // the open to answer the same on every system. The opened handle is checked again below.
    if std::fs::metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(t!("tool.input.not_a_file", what = what));
    }
    let f = std::fs::File::open(path)
        .map_err(|e| t!("tool.input.cannot_read", what = what, why = e))?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(t!("tool.input.not_a_file", what = what));
    }
    read_capped(f, &what, budget)
}

/// One value of a file input: `@PATH` is a local file, a URL is sent as the url, anything
/// else is JSON.
fn file_value(raw: &str, budget: &Budget) -> Result<Value, String> {
    if let Some(path) = raw.strip_prefix('@') {
        return Ok(json!({ "data": b64(&read_file(Path::new(path), budget)?) }));
    }
    if raw.starts_with("https://") || raw.starts_with("http://") {
        return Ok(json!({ "url": raw }));
    }
    serde_json::from_str(raw).map_err(|e| t!("tool.input.file_value", why = e))
}

/// A `number` flag: JSON has no NaN or infinity.
fn finite(s: &str) -> Result<Number, String> {
    s.trim()
        .parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .ok_or_else(|| t!("tool.input.finite"))
}

/// What `--stdin` gives an input: text for a text input, the bytes (base64) for a file
/// input, JSON otherwise.
fn stdin_value(prop: &str, schema: &Value, bytes: Vec<u8>) -> Result<Value, String> {
    if prop == "data" && kind(schema) == "string" {
        return Ok(Value::String(b64(&bytes)));
    }
    if is_file_input(schema) {
        let file = json!({ "data": b64(&bytes) });
        return Ok(if kind(schema) == "array" {
            json!([file])
        } else {
            file
        });
    }
    match kind(schema) {
        "string" => {
            let text = String::from_utf8(bytes).map_err(|_| t!("tool.input.not_text"))?;
            let text = match text.strip_suffix('\n') {
                Some(t) => t.strip_suffix('\r').unwrap_or(t),
                None => &text,
            };
            Ok(Value::String(text.to_string()))
        }
        "" => Ok(serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))),
        _ => serde_json::from_slice(&bytes).map_err(|e| t!("tool.input.needs_json", why = e)),
    }
}

/// The clap command of one tool: its inputs from the schema, then the flags kenari owns.
/// The tool's own words (its description, each input's) are printed as the server wrote them.
pub fn command(tool: &Value) -> Command {
    let name = command_name(tool["name"].as_str().unwrap_or(""));
    let required = required(tool);
    let mut cmd = Command::new(name.clone())
        .bin_name(format!("kenari tool {name}"))
        .about(tool["description"].as_str().unwrap_or("").to_string())
        .after_help(t!(
            "tool.help.billing",
            billing = tool["billing"].as_str().unwrap_or("?")
        ));
    for (prop, schema) in properties(tool) {
        if RESERVED.contains(&prop.as_str()) {
            continue;
        }
        let mut help = schema["description"].as_str().unwrap_or("").to_string();
        if let Some(keys) = schema["properties"].as_object() {
            if kind(schema) == "object" && !is_file_input(schema) {
                let keys: Vec<&str> = keys.keys().map(String::as_str).collect();
                help = format!("{help} {}", t!("tool.help.keys", keys = keys.join(", ")));
            }
        }
        if required.contains(&prop.as_str()) {
            help = format!("{help} {}", t!("tool.help.required"));
        }
        let mut arg = Arg::new(prop.clone())
            .long(flag(prop))
            .help(help.trim().to_string());
        arg = match kind(schema) {
            "array" if is_file_input(schema) => arg
                .value_name("@FILE|URL|JSON")
                .action(ArgAction::Append)
                .allow_hyphen_values(true),
            "object" if is_file_input(schema) => {
                arg.value_name("@FILE|URL|JSON").allow_hyphen_values(true)
            }
            "boolean" => arg
                .value_name("BOOL")
                .num_args(0..=1)
                .default_missing_value("true")
                .value_parser(value_parser!(bool)),
            "integer" => arg
                .value_name("INT")
                .allow_negative_numbers(true)
                .value_parser(value_parser!(i64)),
            "number" => arg
                .value_name("NUM")
                .allow_negative_numbers(true)
                .value_parser(finite),
            // Text can start with a dash ("- a list", "-5 degrees").
            "string" => {
                let arg = arg.value_name("TEXT").allow_hyphen_values(true);
                let values: Vec<String> = schema["enum"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                if values.is_empty() {
                    arg
                } else {
                    arg.value_parser(PossibleValuesParser::new(values))
                }
            }
            "object" | "array" => arg.value_name("JSON").allow_hyphen_values(true),
            _ => arg.value_name("VALUE").allow_hyphen_values(true),
        };
        cmd = cmd.arg(arg);
    }
    if takes_file(tool) {
        cmd = cmd.arg(
            Arg::new("file")
                .long("file")
                .value_name("PATH")
                .value_parser(value_parser!(PathBuf))
                .conflicts_with("data")
                .help(t!("tool.help.file")),
        );
    }
    cmd.arg(
        Arg::new("args")
            .long("args")
            .value_name("-|@FILE|JSON")
            .allow_hyphen_values(true)
            .help(t!("tool.help.args")),
    )
    .arg(
        Arg::new("stdin")
            .long("stdin")
            .value_name("INPUT")
            .help(t!("tool.help.stdin")),
    )
    .arg(
        Arg::new("out")
            .long("out")
            .value_name("DIR")
            .value_parser(value_parser!(PathBuf))
            .default_value(MEDIA_DIR)
            .help(t!("tool.help.out")),
    )
    .arg(
        Arg::new("json")
            .long("json")
            .action(ArgAction::SetTrue)
            .help(t!("tool.help.json")),
    )
}

/// Parses `argv` (the first item is the tool's command name) for `tool`. `stdin` is read
/// only for `--args -` or `--stdin`.
pub fn parse(tool: &Value, argv: Vec<OsString>, stdin: impl Read) -> Result<Parsed, clap::Error> {
    let mut cmd = command(tool);
    let m = cmd.try_get_matches_from_mut(argv)?;
    let args = arguments(tool, &m, stdin).map_err(|(kind, msg)| cmd.error(kind, msg))?;
    Ok(Parsed {
        args,
        json: m.get_flag("json"),
        out: m.get_one::<PathBuf>("out").cloned().unwrap_or_default(),
    })
}

type Bad = (ErrorKind, String);

fn invalid(msg: impl Into<String>) -> Bad {
    (ErrorKind::ValueValidation, msg.into())
}

fn given(m: &ArgMatches, id: &str) -> bool {
    m.try_contains_id(id).unwrap_or(false)
}

/// The arguments: `--args` first, then `--stdin`, then each flag over them.
fn arguments(
    tool: &Value,
    m: &ArgMatches,
    mut stdin: impl Read,
) -> Result<Map<String, Value>, Bad> {
    let budget = Budget::new();
    let args_raw = m.get_one::<String>("args").map(String::as_str);
    let conflict = |msg: String| (ErrorKind::ArgumentConflict, msg);
    if args_raw == Some("-") && given(m, "stdin") {
        return Err(conflict(t!("tool.input.stdin_with_args")));
    }
    let mut args = match args_raw {
        None => Map::new(),
        Some(raw) => {
            let bytes = match (raw, raw.strip_prefix('@')) {
                ("-", _) => read_capped(&mut stdin, "stdin", &budget),
                (_, Some(path)) => read_file(Path::new(path), &budget),
                _ => Ok(raw.as_bytes().to_vec()),
            };
            let bytes = bytes.map_err(|e| invalid(t!("tool.input.args", why = e)))?;
            match serde_json::from_slice(&bytes) {
                Ok(Value::Object(o)) => o,
                Ok(_) => return Err(invalid(t!("tool.input.args_object"))),
                Err(e) => return Err(invalid(t!("tool.input.args_object_why", why = e))),
            }
        }
    };
    if let Some(field) = m.get_one::<String>("stdin") {
        let (prop, schema) = properties(tool)
            .find(|(p, _)| *p == field || flag(p) == *field)
            .ok_or_else(|| invalid(t!("tool.input.stdin_unknown", name = field)))?;
        // A reserved name has no flag of its own, so it cannot clash.
        let other = if !RESERVED.contains(&prop.as_str()) && given(m, prop) {
            Some(flag(prop))
        } else {
            (prop == "data" && given(m, "file")).then(|| "file".to_string())
        };
        if let Some(other) = other {
            return Err(conflict(t!(
                "tool.input.stdin_conflict",
                name = field,
                other = other
            )));
        }
        let bytes = read_capped(&mut stdin, "stdin", &budget).map_err(invalid)?;
        let v = stdin_value(prop, schema, bytes)
            .map_err(|e| invalid(t!("tool.input.stdin", name = field, why = e)))?;
        args.insert(prop.clone(), v);
    }
    for (prop, schema) in properties(tool) {
        if RESERVED.contains(&prop.as_str()) {
            continue;
        }
        let flag = flag(prop);
        let v = match kind(schema) {
            "array" if is_file_input(schema) => match m.get_many::<String>(prop) {
                None => None,
                Some(values) => {
                    let mut items = Vec::new();
                    for raw in values {
                        match file_value(raw, &budget) {
                            // A JSON array gives several items at once.
                            Ok(Value::Array(a)) => items.extend(a),
                            Ok(v) => items.push(v),
                            Err(e) => {
                                return Err(invalid(t!("tool.input.flag", flag = flag, why = e)))
                            }
                        }
                    }
                    Some(Value::Array(items))
                }
            },
            "object" if is_file_input(schema) => match m.get_one::<String>(prop) {
                None => None,
                Some(raw) => match file_value(raw, &budget) {
                    Ok(v) if v.is_object() => Some(v),
                    Ok(_) => return Err(invalid(t!("tool.input.flag_file_object", flag = flag))),
                    Err(e) => return Err(invalid(t!("tool.input.flag", flag = flag, why = e))),
                },
            },
            "boolean" => m.get_one::<bool>(prop).map(|b| Value::Bool(*b)),
            "integer" => m.get_one::<i64>(prop).map(|n| Value::from(*n)),
            "number" => m.get_one::<Number>(prop).map(|n| Value::Number(n.clone())),
            "string" => m.get_one::<String>(prop).map(|s| Value::String(s.clone())),
            k @ ("object" | "array") => match m.get_one::<String>(prop) {
                None => None,
                Some(s) => {
                    let v: Value = serde_json::from_str(s)
                        .map_err(|e| invalid(t!("tool.input.flag_json", flag = flag, why = e)))?;
                    let ok = if k == "object" {
                        v.is_object()
                    } else {
                        v.is_array()
                    };
                    if !ok {
                        return Err(invalid(t!(
                            "tool.input.flag_json_kind",
                            flag = flag,
                            kind = k
                        )));
                    }
                    Some(v)
                }
            },
            _ => m
                .get_one::<String>(prop)
                .map(|s| serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))),
        };
        if let Some(v) = v {
            args.insert(prop.clone(), v);
        }
    }
    // `--file` only exists on a tool with a top-level string `data` input.
    if let Some(path) = m.try_get_one::<PathBuf>("file").ok().flatten() {
        let data = read_file(path, &budget).map_err(invalid)?;
        args.insert("data".into(), Value::String(b64(&data)));
    }
    check_against_schema(tool, &args)?;
    // Inputs can come from --args, so the required ones are checked here, not by clap.
    for prop in required(tool) {
        if !args.contains_key(prop) {
            return Err((
                ErrorKind::MissingRequiredArgument,
                t!("tool.input.missing", flag = flag(prop)),
            ));
        }
    }
    Ok(args)
}

/// The merged arguments (flags, `--args` and `--stdin` together) against what the schema
/// gives: the declared type first, then a number's `minimum` and `maximum`, and an `enum`. Whatever the schema does
/// not bound is left to the server.
fn check_against_schema(tool: &Value, args: &Map<String, Value>) -> Result<(), Bad> {
    for (prop, schema) in properties(tool) {
        let Some(value) = args.get(prop) else {
            continue;
        };
        let flag = flag(prop);
        let nullable = schema["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|t| t == "null"));
        if value.is_null() && nullable {
            continue;
        }
        // The type first, whatever gave the value: a flag, `--args` or `--stdin`.
        let typed = match kind(schema) {
            "integer" => {
                value.as_i64().is_some()
                    || value.as_u64().is_some()
                    || value.as_f64().is_some_and(|f| f.fract() == 0.0)
            }
            "number" => value.is_number(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "array" => value.is_array(),
            _ => true,
        };
        if !typed {
            return Err(invalid(match kind(schema) {
                "integer" => t!("tool.input.not_whole", flag = flag),
                other => t!("tool.input.wrong_type", flag = flag, kind = other),
            }));
        }
        if let Some(n) = value.as_f64() {
            if let Some(min) = schema
                .get("minimum")
                .filter(|m| m.as_f64().is_some_and(|m| n < m))
            {
                return Err(invalid(t!(
                    "tool.input.below_minimum",
                    flag = flag,
                    min = min
                )));
            }
            if let Some(max) = schema
                .get("maximum")
                .filter(|m| m.as_f64().is_some_and(|m| n > m))
            {
                return Err(invalid(t!(
                    "tool.input.above_maximum",
                    flag = flag,
                    max = max
                )));
            }
        }
        if let Some(values) = schema.get("enum").and_then(Value::as_array) {
            if !values.contains(value) {
                let shown: Vec<String> = values
                    .iter()
                    .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                    .collect();
                return Err(invalid(t!(
                    "tool.input.not_in_enum",
                    flag = flag,
                    values = shown.join(", ")
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
