//! `kenari run <harness>` and the `kenari <harness>` shorthand.
//!
//! Resolves the harness from the registry, builds the typed context (flags over
//! `[harness.<id>]` over `[defaults]`), asks the harness for a plan and hands it to the
//! executor. The harness module never touches the machine; this file is the glue.

use std::collections::BTreeMap;
use std::ffi::OsString;

use kenari_core::config::Config;
use kenari_core::paths::{EnvSource, RealEnv};
use kenari_core::{Effort, Error, Preset, Result};
use kenari_exec::describe::describe_launch;
use kenari_exec::launch::launch;
use kenari_plan::{Choices, Harness, LaunchCx, SharedCx};

use crate::cli::RunArgs;
use crate::cmd::harnesses::real_probe;
use crate::cmd::models::load_catalog;
use crate::ctx::{now, say, Ctx};

pub fn run(ctx: &Ctx, args: &RunArgs) -> Result<i32> {
    run_harness(ctx, &Options::from(args))
}

/// `kenari <harness> [args...]`: every word after the harness id belongs to the harness.
pub fn shorthand(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let (id, rest) = words
        .split_first()
        .ok_or_else(|| Error::msg("no harness given. Run: kenari harnesses"))?;
    run_harness(
        ctx,
        &Options {
            harness: id.clone(),
            model: None,
            small_model: None,
            effort: None,
            trace: false,
            dry_run: false,
            args: rest.to_vec(),
        },
    )
}

struct Options {
    harness: String,
    model: Option<String>,
    small_model: Option<String>,
    effort: Option<String>,
    trace: bool,
    dry_run: bool,
    args: Vec<String>,
}

impl From<&RunArgs> for Options {
    fn from(a: &RunArgs) -> Options {
        Options {
            harness: a.harness.clone(),
            model: a.model.clone(),
            small_model: a.small_model.clone(),
            effort: a.effort.clone(),
            trace: a.trace,
            dry_run: a.dry_run,
            args: a.args.clone(),
        }
    }
}

/// The error for an id that is neither a command nor a harness.
pub fn unknown_harness(id: &str) -> Error {
    let suggestion = nearest(id, crate::cli::reserved_names().iter().map(String::as_str))
        .map(|name| format!(" Did you mean `kenari {name}`?"))
        .unwrap_or_default();
    Error::msg(format!(
        "unknown command or harness `{id}`.{suggestion} Run `kenari harnesses` to see what is supported, or `kenari --help` for the commands."
    ))
}

fn run_harness(ctx: &Ctx, opts: &Options) -> Result<i32> {
    let harness: &'static dyn Harness =
        kenari_harnesses::find(&opts.harness).ok_or_else(|| unknown_harness(&opts.harness))?;
    let meta = harness.meta();

    let probe = real_probe(ctx);
    let detection = harness.detect(&probe);
    if !detection.installed {
        return Err(Error::msg(format!(
            "{} is not installed (no `{}` found on PATH). Install it, then run: kenari {}",
            meta.name, meta.id, meta.id
        )));
    }
    if let Some(version) = &detection.version {
        if !harness.tested().matches(version) {
            ctx.out.warn(&format!(
                "{} {version} is outside the tested range ({}); continuing",
                meta.name,
                harness.tested()
            ));
        }
    }

    let config = Config::load_with_warnings(&ctx.paths.config_file())?;
    if let Some(parsed) = &config {
        for warning in &parsed.warnings {
            ctx.out.warn(warning);
        }
    }
    let config = config.map(|p| p.config).unwrap_or_default();

    let catalog = load_catalog(ctx, false)?;
    if let Some(kenari_core::catalog::CatalogSource::StaleCache { error, .. }) = &catalog.source {
        ctx.out.warn(&format!(
            "using a stale model list (refresh failed: {error})"
        ));
    }

    let choices = resolve_choices(&config, meta.id, opts)?;
    for id in [&choices.model, &choices.small_model].into_iter().flatten() {
        if !catalog.models.iter().any(|m| &m.id == id) {
            return Err(Error::msg(format!(
                "model `{id}` is not in Kenari's catalog. Run: kenari models"
            )));
        }
    }

    let home = RealEnv
        .home_dir()
        .unwrap_or_else(|| ctx.paths.legacy_home.clone());
    // `std::env::vars()` panics on a value that is not Unicode, which is legal on Unix. The
    // harness module's view of the environment is text; the harness itself inherits the
    // whole environment untouched from the executor.
    let env = text_env(std::env::vars_os());
    let client = format!("kenari/{}", env!("CARGO_PKG_VERSION"));
    let shared = SharedCx {
        gateway: &ctx.gateway,
        catalog: &catalog.models,
        now: now(),
        os: RealEnv.os(),
        home: &home,
        env: &env,
        choices: &choices,
        client: &client,
        attribution: config.defaults.attribution.unwrap_or(true),
    };
    let cx = LaunchCx {
        shared,
        detection: &detection,
        args: &opts.args,
        trace: opts.trace,
    };
    let plan = harness.launch(&cx).map_err(|e| Error::msg(e.to_string()))?;

    if opts.dry_run {
        say!("{}", describe_launch(&plan).trim_end());
        return Ok(0);
    }
    let key = ctx.key()?.map(|(key, _)| key);
    launch(&plan, key.as_ref(), &ctx.paths)
}

/// The variables that are valid Unicode, as the harness modules see the environment.
fn text_env(vars: impl Iterator<Item = (OsString, OsString)>) -> BTreeMap<String, String> {
    vars.filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// Flags win over `[harness.<id>]`, which wins over `[defaults]`.
fn resolve_choices(config: &Config, id: &str, opts: &Options) -> Result<Choices> {
    let table = config.harness.get(id);
    let string = |key: &str| -> Option<String> {
        table
            .and_then(|t| t.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let preset = match table.and_then(|t| t.get("preset")) {
        Some(value) => value
            .clone()
            .try_into::<Preset>()
            .map_err(|e| Error::Config(format!("harness.{id}.preset: {e}")))?,
        None => config.defaults.preset.clone().unwrap_or_default(),
    };
    let options = match table.map(serde_json::to_value) {
        Some(Ok(serde_json::Value::Object(map))) => map.into_iter().collect(),
        _ => BTreeMap::new(),
    };
    Ok(Choices {
        model: opts
            .model
            .clone()
            .or_else(|| string("model"))
            .or_else(|| config.defaults.model.clone()),
        small_model: opts
            .small_model
            .clone()
            .or_else(|| string("small_model"))
            .or_else(|| config.defaults.small_model.clone()),
        preset,
        effort: opts.effort.clone().or_else(|| string("effort")).map(Effort),
        options,
    })
}

/// The closest of `names` to `word`, when it is plausibly a typo (edit distance 2 or
/// less, and less than the word's length).
fn nearest<'a>(word: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    names
        .map(|name| (edit_distance(word, name), name))
        .filter(|(d, _)| *d <= 2 && *d < word.chars().count())
        .min_by_key(|(d, _)| *d)
        .map(|(_, name)| name)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(above + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    // `std::env::vars()` panics on these, and a launch must not die for a variable it
    // does not even use.
    #[cfg(unix)]
    #[test]
    fn a_variable_that_is_not_unicode_is_left_out_of_the_text_view_without_a_panic() {
        use std::os::unix::ffi::OsStringExt;
        let vars = vec![
            (OsString::from("A"), OsString::from("1")),
            (OsString::from("ODD"), OsString::from_vec(vec![b'x', 0xff])),
            (OsString::from_vec(vec![b'K', 0xfe]), OsString::from("v")),
        ];
        let env = text_env(vars.into_iter());
        assert_eq!(env.len(), 1);
        assert_eq!(env["A"], "1");
    }

    #[test]
    fn typos_of_a_command_get_a_suggestion() {
        let names = ["models", "status", "login"];
        assert_eq!(nearest("modles", names.into_iter()), Some("models"));
        assert_eq!(nearest("xyzzy", names.into_iter()), None);
    }

    #[test]
    fn unknown_ids_point_at_the_harness_list() {
        let message = unknown_harness("nope").to_string();
        assert!(message.contains("kenari harnesses"), "{message}");
    }

    #[test]
    fn flags_beat_the_harness_table_which_beats_defaults() {
        let config = Config::parse(
            "version = 3\n[defaults]\nmodel = \"d\"\nsmall_model = \"ds\"\n[harness.h]\nmodel = \"h\"\n",
        )
        .unwrap()
        .config;
        let mut opts = Options {
            harness: "h".into(),
            model: None,
            small_model: None,
            effort: None,
            trace: false,
            dry_run: false,
            args: vec![],
        };
        let c = resolve_choices(&config, "h", &opts).unwrap();
        assert_eq!(c.model.as_deref(), Some("h"));
        assert_eq!(c.small_model.as_deref(), Some("ds"));
        opts.model = Some("flag".into());
        assert_eq!(
            resolve_choices(&config, "h", &opts)
                .unwrap()
                .model
                .as_deref(),
            Some("flag")
        );
    }
}
