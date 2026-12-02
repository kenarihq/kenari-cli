//! `cargo xtask canary` (DESIGN.md §10, docs/m5-spec.md D5).
//!
//! Installs the latest release of each launch-capable harness into a prefix on disk, runs
//! the R90 smoke against a uniquely named fake gateway (one-line prompt; the gateway sees
//! the real key, the harness's process tree and kenari's run directory hold none), checks
//! the persistent targets that run headless with `setup --persist`, a plain run and
//! `remove`, and reports per harness: version, inside or outside the tested range, pass or
//! fail with the failing step. The prefix is deleted at the end unless `--keep`.
//!
//! Every install command (npm, uv, git, tar, curl and every lifecycle script they run)
//! starts from an empty environment: `PATH`, a `HOME` and `TMPDIR` in the prefix,
//! `LANG=C.UTF-8`, and the proxy and certificate variables when the runner sets them.
//! Nothing else of the runner's environment reaches a package (decision M5-1).
//!
//! Ctrl-C ends a run like a normal end (decision M5-2): the process groups are asked to
//! stop and waited for, the gateways are reaped, the prefix is removed unless `--keep`, and
//! its path is printed. A second Ctrl-C quits at once and prints the path.
//!
//! Nothing here talks to a Kenari endpoint: every request goes to `kenari-fakegw` on
//! 127.0.0.1. The only network traffic is the downloads of the installs and whatever the
//! harnesses themselves do to their own vendors.

mod args;
mod hub_ci;
mod install;
mod outside;
mod prefix;
mod proc;
mod recipe;
mod report;
mod run;
mod verdict;
mod watch;
mod world;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use args::Args;
use prefix::Prefix;
use recipe::Recipe;
use report::Report;

/// The recipes to run: all of them, or the ones named (in the order named, once each).
pub fn select(ids: &[String], skip: &[String]) -> Result<Vec<&'static Recipe>, String> {
    let find = |id: &str| {
        recipe::find(id).ok_or_else(|| {
            let known: Vec<&str> = recipe::all().iter().map(|r| r.id).collect();
            format!(
                "no canary recipe for `{id}`; recipes exist for: {}",
                known.join(", ")
            )
        })
    };
    let mut chosen: Vec<&'static Recipe> = Vec::new();
    if ids.is_empty() {
        chosen = recipe::all().iter().collect();
    }
    for id in ids {
        let found = find(id)?;
        if !chosen.iter().any(|r| r.id == found.id) {
            chosen.push(found);
        }
    }
    for id in skip {
        let left_out = find(id)?.id;
        chosen.retain(|r| r.id != left_out);
    }
    Ok(chosen)
}

/// Today's date in UTC, `YYYY-MM-DD`.
pub fn today() -> String {
    let d = time::OffsetDateTime::now_utc().date();
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create the directory for {}: {e}", path.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Write the JSON and markdown reports where asked, creating their directories.
pub fn write_outputs(
    report: &Report,
    json: Option<&Path>,
    markdown: Option<&Path>,
) -> Result<(), String> {
    if let Some(path) = json {
        write_file(path, &report.to_json())?;
    }
    if let Some(path) = markdown {
        write_file(path, &report.to_markdown())?;
    }
    Ok(())
}

/// The lines printed when the run ends.
pub fn summary(report: &Report) -> String {
    let passed = report.results.iter().filter(|r| r.passed).count();
    let blocked = report.results.iter().filter(|r| r.blocked).count();
    let outside = report
        .results
        .iter()
        .filter(|r| r.in_range == Some(false))
        .count();
    let mut out = if blocked == 0 {
        format!(
            "canary: {passed} of {} harnesses pass ({outside} outside the tested range)\n",
            report.results.len()
        )
    } else {
        format!(
            "canary: {passed} of {} harnesses pass, {blocked} blocked ({outside} outside the tested range)\n",
            report.results.len()
        )
    };
    for r in report.results.iter().filter(|r| !r.passed) {
        let (label, step) = if r.blocked {
            ("BLOCKED", r.blocked_step.as_deref().unwrap_or("blocked"))
        } else {
            ("FAIL", r.failing_step.as_deref().unwrap_or("nothing ran"))
        };
        let detail = r
            .steps
            .iter()
            .find(|s| s.name == step)
            .map(|s| s.detail.as_str())
            .unwrap_or("");
        out.push_str(&format!(
            "  {label} {}: {step} ({})\n",
            r.id,
            detail.chars().take(200).collect::<String>()
        ));
    }
    out
}

pub fn run(argv: impl Iterator<Item = String>) -> ExitCode {
    let args = match args::parse(argv) {
        Ok(a) => a,
        Err(why) => return usage(&why),
    };
    let recipes = match select(&args.harnesses, &args.skip) {
        Ok(r) => r,
        Err(why) => return usage(&why),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Outside-home watching needs a HOME that is an absolute directory (M5-4). The account
    // database's home comes first: it is where a JVM program writes whatever HOME says, and a
    // CI runner may move HOME (the hub's Mac runner does).
    let home_var = outside::account_home()
        .map(PathBuf::into_os_string)
        .or_else(|| std::env::var_os("HOME"));
    let (real_home, home_note) = match outside::real_home(home_var) {
        Ok(home) => (Some(home), None),
        Err(why) => (
            None,
            Some(format!(
                "Watching the real home for files an installer wrote there is off: {why}."
            )),
        ),
    };
    let wanted = args
        .prefix
        .clone()
        .unwrap_or_else(|| root.join("target/canary"));
    let prefix = match Prefix::create(&wanted, &cwd, real_home.as_deref()) {
        Ok(p) => p,
        Err(why) => return usage(&why),
    };

    // Ctrl-C ends the run the way a normal run ends (M5-2). The first one asks every process
    // group to stop and lets the main path wait for them, reap the gateways and remove the
    // prefix. The second quits at once, killing what is left, and says where the prefix is.
    let prefix_path = prefix.root.clone();
    let _ = ctrlc::set_handler(move || {
        if proc::note_interrupt() == 1 {
            eprintln!(
                "canary: interrupted; stopping what runs, then cleaning up (Ctrl-C again to quit at once)"
            );
            proc::signal_live(false);
        } else {
            proc::signal_live(true);
            world::reap_all();
            eprintln!(
                "canary: interrupted again; quit at once. The prefix {} was not cleaned up",
                prefix_path.display()
            );
            std::process::exit(130);
        }
    });

    let result = execute(&args, &prefix, &recipes, &root, real_home, home_note);
    let interrupted = proc::interrupted();
    let code = match &result {
        Ok(report) => {
            if let Err(why) = write_outputs(report, args.json.as_deref(), args.report.as_deref()) {
                eprintln!("xtask: {why}");
            }
            eprint!("{}", summary(report));
            if interrupted {
                ExitCode::from(130)
            } else if !report.has_failures() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(why) => {
            eprintln!("xtask: {why}");
            if interrupted {
                ExitCode::from(130)
            } else {
                ExitCode::from(2)
            }
        }
    };
    let lead = if interrupted {
        "canary: interrupted; "
    } else {
        "canary: "
    };
    if args.keep {
        eprintln!("{lead}kept {}", prefix.root.display());
    } else {
        match prefix.remove() {
            Ok(()) => eprintln!("{lead}removed {}", prefix.root.display()),
            Err(why) => eprintln!("xtask: {why}"),
        }
    }
    code
}

fn execute(
    args: &Args,
    prefix: &Prefix,
    recipes: &[&Recipe],
    root: &Path,
    real_home: Option<PathBuf>,
    home_note: Option<String>,
) -> Result<Report, String> {
    let bins = world::ensure_bins(root, args.kenari.as_deref(), args.fakegw.as_deref())?;
    let ctx = run::Ctx {
        root,
        prefix,
        bins: &bins,
        fixture: root.join("crates/kenari-core/fixtures/catalog/live-2026-10-07.json"),
        real_home,
        path_first: Vec::new(),
        launch_timeout: Duration::from_secs(180),
        app_timeout: Duration::from_secs(240),
        kenari_timeout: Duration::from_secs(120),
    };
    let mut results = Vec::new();
    for recipe in recipes {
        if proc::interrupted() {
            eprintln!("canary: not starting {}: interrupted", recipe.id);
            break;
        }
        eprintln!("canary: {} ...", recipe.id);
        let result = run::run_harness(&ctx, recipe, None);
        if proc::interrupted() {
            // Cut short: what it found so far says nothing about the harness.
            eprintln!(
                "canary: {} was interrupted; it is left out of the report",
                recipe.id
            );
            break;
        }
        eprintln!(
            "canary: {} {} ({}, {} s)",
            recipe.id,
            if result.passed {
                "pass"
            } else if result.blocked {
                "BLOCKED"
            } else {
                "FAIL"
            },
            result.version.as_deref().unwrap_or("no version"),
            result.seconds
        );
        results.push(result);
    }
    let kenari_version = std::process::Command::new(&bins.kenari)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|v| v.trim().trim_start_matches("kenari ").to_owned())
        .unwrap_or_else(|| "unknown".into());
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|c| c.trim().to_owned());
    Ok(Report {
        date: today(),
        kenari_version,
        commit,
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        notes: home_note.into_iter().collect(),
        results,
    })
}

fn usage(why: &str) -> ExitCode {
    eprintln!("xtask: {why}");
    eprintln!("{}", args::USAGE);
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use verdict::{Outcome, Step};

    fn names(recipes: &[&Recipe]) -> Vec<&'static str> {
        recipes.iter().map(|r| r.id).collect()
    }

    #[test]
    fn no_ids_selects_every_recipe_in_table_order() {
        let all = select(&[], &[]).unwrap();
        assert_eq!(all.len(), recipe::all().len());
        assert_eq!(names(&all)[0], recipe::all()[0].id);
    }

    #[test]
    fn ids_select_in_the_order_given_once_each() {
        let ids: Vec<String> = ["pi", "aider", "pi"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(names(&select(&ids, &[]).unwrap()), ["pi", "aider"]);
    }

    #[test]
    fn an_unknown_id_is_an_error_that_lists_the_known_ones() {
        let e = select(&["nope".to_string()], &[]).unwrap_err();
        assert!(
            e.contains("`nope`") && e.contains("aider") && e.contains("openclaw"),
            "{e}"
        );
        let e = select(&[], &["nope".to_string()]).unwrap_err();
        assert!(e.contains("`nope`"), "{e}");
    }

    #[test]
    fn skipped_ids_are_left_out_of_every_recipe_or_of_the_ones_given() {
        let all = select(&[], &["junie".to_string()]).unwrap();
        assert_eq!(all.len(), recipe::all().len() - 1);
        assert!(!names(&all).contains(&"junie"));
        let ids: Vec<String> = ["pi", "junie"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            names(&select(&ids, &["junie".to_string()]).unwrap()),
            ["pi"]
        );
    }

    #[test]
    fn today_is_an_iso_date() {
        let d = today();
        assert_eq!(d.len(), 10, "{d}");
        let parts: Vec<&str> = d.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts[0].parse::<u32>().unwrap() >= 2026);
        assert!((1..=12).contains(&parts[1].parse::<u32>().unwrap()));
        assert!((1..=31).contains(&parts[2].parse::<u32>().unwrap()));
    }

    fn report(passed: bool) -> Report {
        let mut h = report::HarnessReport::new("aider", "Aider");
        h.steps = vec![Step {
            name: "gateway".into(),
            outcome: if passed { Outcome::Pass } else { Outcome::Fail },
            detail: "d".into(),
        }];
        h.settle();
        Report {
            date: "2026-10-10".into(),
            kenari_version: "0.1.0".into(),
            commit: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            notes: Vec::new(),
            results: vec![h],
        }
    }

    #[test]
    fn outputs_are_written_with_their_directories_created() {
        let t = tempfile::tempdir().unwrap();
        let json = t.path().join("a/b/out.json");
        let md = t.path().join("c/report.md");
        write_outputs(&report(true), Some(&json), Some(&md)).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
        assert_eq!(v["results"][0]["id"], "aider");
        assert!(std::fs::read_to_string(&md)
            .unwrap()
            .starts_with("# Canary report 2026-10-10"));
        write_outputs(&report(true), None, None).unwrap();
    }

    #[test]
    fn an_output_that_cannot_be_written_is_an_error_that_names_the_path() {
        let t = tempfile::tempdir().unwrap();
        let blocker = t.path().join("file");
        std::fs::write(&blocker, "x").unwrap();
        let e = write_outputs(&report(true), Some(&blocker.join("out.json")), None).unwrap_err();
        assert!(e.contains("out.json"), "{e}");
    }

    #[test]
    fn the_summary_names_the_failing_harness_and_step() {
        let ok = summary(&report(true));
        assert!(ok.contains("1 of 1") && ok.contains("pass"), "{ok}");
        let bad = summary(&report(false));
        assert!(
            bad.contains("aider") && bad.contains("gateway") && bad.contains("FAIL"),
            "{bad}"
        );
        let mut h = report::HarnessReport::new("copilot-cli", "GitHub Copilot CLI");
        h.steps = vec![
            Step::pass("gateway", "1 POST"),
            Step::blocked("stand-in", "process inspection is unavailable on macOS"),
        ];
        h.settle();
        let blocked_report = Report {
            date: "2026-12-02".into(),
            kenari_version: "0.1.0".into(),
            commit: None,
            os: "macos".into(),
            arch: "aarch64".into(),
            notes: Vec::new(),
            results: vec![h],
        };
        let txt = summary(&blocked_report);
        assert!(
            txt.contains("0 of 1 harnesses pass, 1 blocked")
                && txt.contains("BLOCKED copilot-cli: stand-in"),
            "{txt}"
        );
    }
}
