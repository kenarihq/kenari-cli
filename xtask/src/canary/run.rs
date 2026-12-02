//! The canary's engine: for one harness, install it, run it the way a person would
//! (`kenari run` for a launch, `setup --persist` then the plain program for a persistent
//! target), and turn the evidence into a [`HarnessReport`].

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::install::{InstallCx, Installed};
use super::outside::{self, Outside};
use super::prefix::Prefix;
use super::proc::{self, Proc};
use super::recipe::{Cmd, Launch, Persist, Pre, Recipe};
use super::report::HarnessReport;
use super::verdict::{
    diff_trees, judge_launch, judge_persist, named, Exit, FileState, LaunchEvidence, OutputScan,
    PersistEvidence, Step, Tree,
};
use super::watch::{bytes_have_stand_in, Watcher};
use super::world::{scan_for_key, Bins, World, WorldSpec};

pub struct Ctx<'a> {
    /// The workspace root of this checkout.
    pub root: &'a Path,
    pub prefix: &'a Prefix,
    pub bins: &'a Bins,
    /// The `/v1/models` body the fake gateways serve.
    pub fixture: PathBuf,
    /// The account's real home, to notice what an installer wrote there. `None` when
    /// `HOME` is not an absolute directory: that watching is off.
    pub real_home: Option<PathBuf>,
    /// Directories first on the PATH of install commands.
    pub path_first: Vec<PathBuf>,
    /// A `kenari run` session.
    pub launch_timeout: Duration,
    /// A persistent target's own plain run.
    pub app_timeout: Duration,
    /// `kenari setup`, `remove`, `configure` and the like.
    pub kenari_timeout: Duration,
}

/// What `kenari harnesses --json` says about one harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub installed: bool,
    pub binary: Option<PathBuf>,
    pub version: Option<String>,
    pub version_raw: Option<String>,
    pub tested: Option<bool>,
}

pub fn parse_detection(json: &str, id: &str) -> Result<Detected, String> {
    let rows: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("`kenari harnesses --json` is not JSON: {e}"))?;
    let row = rows
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == id))
        .ok_or_else(|| format!("`kenari harnesses --json` lists no harness `{id}`"))?;
    let text = |field: &str| row[field].as_str().map(str::to_owned);
    Ok(Detected {
        installed: row["installed"].as_bool().unwrap_or(false),
        binary: text("binary").map(PathBuf::from),
        version: text("version"),
        version_raw: text("version_raw"),
        tested: row["tested"].as_bool(),
    })
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn mode_of(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// Every file and link under `dir` with its mode and a short hash of its content (of its
/// target path, for a link).
pub fn snapshot_tree(dir: &Path) -> Tree {
    fn walk(base: &Path, dir: &Path, tree: &mut Tree) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap_or_default();
                tree.insert(
                    rel,
                    FileState {
                        mode: 0,
                        sha: format!("link:{}", hash(target.to_string_lossy().as_bytes())),
                    },
                );
            } else if meta.is_dir() {
                walk(base, &path, tree);
            } else if meta.is_file() {
                let sha = std::fs::read(&path).map(|b| hash(&b)).unwrap_or_default();
                tree.insert(
                    rel,
                    FileState {
                        mode: mode_of(&meta),
                        sha,
                    },
                );
            }
        }
    }
    let mut tree = Tree::new();
    walk(dir, dir, &mut tree);
    tree
}

/// Copy `from` into `to`, keeping modes and links.
pub fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    let entries =
        std::fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    for entry in entries.flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let meta = std::fs::symlink_metadata(&src).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&src).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &dst)
                .map_err(|e| format!("cannot link {}: {e}", dst.display()))?;
            #[cfg(not(unix))]
            let _ = target;
        } else if meta.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|e| format!("cannot copy {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// Files under `dir` holding a `kn-` key of any value (16 or more hex characters after it).
pub fn files_with_any_key(dir: &Path) -> Vec<String> {
    fn has_key(bytes: &[u8]) -> bool {
        bytes.windows(3).enumerate().any(|(i, w)| {
            w == b"kn-"
                && bytes[i + 3..]
                    .iter()
                    .take_while(|b| b.is_ascii_hexdigit())
                    .count()
                    >= 16
        })
    }
    fn walk(base: &Path, dir: &Path, hits: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                walk(base, &path, hits);
            } else if meta.is_file()
                && meta.len() <= 128 << 20
                && std::fs::read(&path).is_ok_and(|b| has_key(&b))
            {
                hits.push(
                    path.strip_prefix(base)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut hits = Vec::new();
    walk(dir, dir, &mut hits);
    hits.sort();
    hits
}

fn under(path: &Path, root: &Path) -> bool {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    path.starts_with(root)
}

/// Everything under `dir`, as paths relative to it in order, a directory with a trailing
/// `/` (links are listed, not followed). Names only: nothing is read. A missing `dir` is
/// an empty list.
fn list_entries(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let is_dir = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
            if is_dir {
                out.push(format!("{rel}/"));
                walk(base, &path, out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

/// Why kenari's run directory may have been left, for the notes of a report: whether
/// processes of the world were still running when the session ended (`outlived`, killed
/// since), which directories in it the owner cannot write to (a directory like that stops
/// its own contents from being deleted), and what removing it by hand now does. Names and
/// modes only. The by-hand removal also keeps the next harness's check honest.
fn explain_leftover(run_dir: &Path, outlived: usize) -> Vec<String> {
    let mut notes = Vec::new();
    if outlived > 0 {
        notes.push(format!(
            "{outlived} process(es) of the session were still running when kenari had exited, and were killed afterwards"
        ));
    }
    let locked = unwritable_dirs(run_dir);
    if !locked.is_empty() {
        notes.push(format!(
            "directories in kenari's run directory the owner cannot write to: {}",
            named(&locked)
        ));
    }
    notes.push(match remove_by_hand(run_dir) {
        Ok(()) => "removing the run directory by hand worked: nothing in it was protected".into(),
        Err(why) => format!("removing the run directory by hand failed at {why}"),
    });
    notes
}

/// Directories under `dir` whose mode lacks the owner's write or search bit, with the mode.
fn unwritable_dirs(dir: &Path) -> Vec<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if !meta.is_dir() {
                    continue;
                }
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o300 != 0o300 {
                    let rel = path.strip_prefix(base).unwrap_or(&path);
                    out.push(format!("{} (mode {mode:o})", rel.display()));
                }
                walk(base, &path, out);
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Vec::new()
    }
}

/// Delete what is under `dir`, deepest first, and `dir` itself. `Err` names the first
/// path that would not go and why.
fn remove_by_hand(dir: &Path) -> Result<(), String> {
    fn walk(base: &Path, dir: &Path) -> Result<(), String> {
        let rd = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.strip_prefix(base).unwrap_or(dir).display()))?;
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let rel = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
            let is_dir = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
            if is_dir {
                walk(base, &path)?;
                std::fs::remove_dir(&path).map_err(|e| format!("{}/: {e}", rel.display()))?;
            } else {
                std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", rel.display()))?;
            }
        }
        Ok(())
    }
    walk(dir, dir)
}

/// A world for this harness with the install's directories first on PATH.
fn start_world(ctx: &Ctx<'_>, name: &str, installed: &Installed) -> Result<World, String> {
    World::start(&WorldSpec {
        name,
        prefix: ctx.prefix,
        bins: ctx.bins,
        fixture: ctx.fixture.clone(),
        path_dirs: installed.bin_dirs.clone(),
        env: installed.env.clone(),
    })
}

/// Ask kenari what it sees, and record the version once. `false`: the harness is not the
/// one the install made, so nothing after this can mean anything.
fn detect(ctx: &Ctx<'_>, world: &World, recipe: &Recipe, report: &mut HarnessReport) -> bool {
    if report.steps.iter().any(|s| s.name == "version") {
        return true;
    }
    let (out, err) = (world.log("harnesses.json"), world.log("harnesses.err"));
    let ran = Proc::spawn_split(world.kenari(&["harnesses", "--json"]), None, &out, &err)
        .map(|p| p.wait(ctx.kenari_timeout));
    if !matches!(ran, Ok(Exit::Code(0))) {
        report.steps.push(Step::fail(
            "version",
            format!(
                "`kenari harnesses --json` failed: {}",
                proc::tail(&err, 400).trim()
            ),
        ));
        return false;
    }
    let detected = match parse_detection(
        &std::fs::read_to_string(&out).unwrap_or_default(),
        recipe.id,
    ) {
        Ok(d) => d,
        Err(e) => {
            report.steps.push(Step::fail("version", e));
            return false;
        }
    };
    let Some(binary) = detected.binary.clone().filter(|_| detected.installed) else {
        report.steps.push(Step::fail(
            "version",
            format!("kenari does not find `{}` after the install", recipe.id),
        ));
        return false;
    };
    if !under(&binary, &ctx.prefix.root) {
        report.steps.push(Step::fail(
            "version",
            format!(
                "kenari found {}, which is outside the prefix: the install did not provide it",
                binary.display()
            ),
        ));
        return false;
    }
    report.version = detected.version.clone().or(detected.version_raw.clone());
    report.in_range = detected.tested;
    let range = match (&report.tested_range, detected.tested) {
        (None, _) => "no tested range yet".to_string(),
        (Some(r), Some(true)) => format!("inside the tested range {r}"),
        (Some(r), Some(false)) => format!("outside the tested range {r}"),
        (Some(r), None) => format!("tested range {r}, version not comparable"),
    };
    report.steps.push(Step::pass(
        "version",
        format!(
            "{} at {}; {range}",
            report.version.as_deref().unwrap_or("unknown"),
            binary.display()
        ),
    ));
    true
}

fn expand_env(world: &World, vars: &[(&str, &str)]) -> Vec<(String, String)> {
    vars.iter()
        .map(|(k, v)| (k.to_string(), world.expand(v)))
        .collect()
}

/// Run a command to its end, logging to `<world>/logs/<log>`.
fn run_logged(
    world: &World,
    mut cmd: std::process::Command,
    stdin: Option<&str>,
    timeout: Duration,
    log: &str,
    env: &[(String, String)],
) -> Exit {
    for (k, v) in env {
        cmd.env(k, v);
    }
    let exit = proc::run(cmd, stdin, timeout, &world.log(log)).unwrap_or(Exit::NoCode);
    world.reap();
    exit
}

fn run_cmd(
    world: &World,
    cmd: &Cmd,
    timeout: Duration,
    log: &str,
    base_env: &[(String, String)],
) -> Exit {
    let args: Vec<String> = cmd.args.iter().map(|a| world.expand(a)).collect();
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut env = base_env.to_vec();
    env.extend(expand_env(world, cmd.env));
    run_logged(
        world,
        world.plain(cmd.program, &arg_refs),
        cmd.stdin,
        timeout,
        log,
        &env,
    )
}

fn launch_phase(
    ctx: &Ctx<'_>,
    recipe: &Recipe,
    launch: &Launch,
    installed: &Installed,
    report: &mut HarnessReport,
) {
    let world = match start_world(ctx, recipe.id, installed) {
        Ok(w) => w,
        Err(e) => {
            report.steps.push(Step::fail("world", e));
            return;
        }
    };
    if !detect(ctx, &world, recipe, report) {
        return;
    }
    let env = expand_env(&world, launch.env);

    for (i, pre) in launch.pre.iter().enumerate() {
        let log = format!("pre-{i}.log");
        let exit = match pre {
            Pre::Kenari(args) => {
                let args: Vec<String> = args.iter().map(|a| world.expand(a)).collect();
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                run_logged(
                    &world,
                    world.kenari(&refs),
                    None,
                    ctx.kenari_timeout,
                    &log,
                    &env,
                )
            }
            Pre::Tool(cmd) => run_cmd(&world, cmd, ctx.kenari_timeout, &log, &env),
            Pre::WriteFile { path, contents } => {
                let target = PathBuf::from(world.expand(path));
                let result = target
                    .parent()
                    .map(std::fs::create_dir_all)
                    .transpose()
                    .and_then(|_| std::fs::write(&target, contents));
                match result {
                    Ok(()) => Exit::Code(0),
                    Err(e) => {
                        report.steps.push(Step::fail(
                            "prepare",
                            format!("cannot write {}: {e}", target.display()),
                        ));
                        return;
                    }
                }
            }
        };
        if exit != Exit::Code(0) {
            report.steps.push(Step::fail(
                "prepare",
                format!(
                    "step {} ended {exit:?}: {}",
                    i + 1,
                    proc::tail(&world.log(&log), 500).trim()
                ),
            ));
            return;
        }
    }

    let mut argv: Vec<String> = vec!["run".into(), recipe.id.into()];
    if let Some(model) = launch.model {
        argv.extend(["--model".into(), model.into()]);
    }
    if let Some(effort) = recipe.launch_effort() {
        argv.extend(["--effort".into(), effort.into()]);
    }
    argv.push("--".into());
    argv.extend(launch.args.iter().map(|a| world.expand(a)));
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let mut cmd = world.kenari(&refs);
    for (k, v) in &env {
        cmd.env(k, v);
    }
    let proc = match Proc::spawn(cmd, launch.stdin, &world.log("run.log")) {
        Ok(p) => p,
        Err(e) => {
            report
                .steps
                .push(Step::fail("exit", format!("cannot start kenari: {e}")));
            return;
        }
    };
    let watcher = Watcher::start(proc.pid(), &world.key, &world.run_dir());
    let exit = proc.wait(ctx.launch_timeout);
    let watch = watcher.finish();
    let outlived = world.reap();

    let records = world.records();
    let world_hits = world.files_with_key(&world.key);
    let world_stand_in = world.files_with_stand_in();
    let run_dir_left = list_entries(&world.run_dir());
    let output_scan = match std::fs::read(world.log("run.log")) {
        Ok(bytes) if bytes_have_stand_in(&bytes) => OutputScan::HasStandIn,
        Ok(_) => OutputScan::Clean,
        Err(e) => OutputScan::Unreadable(e.to_string()),
    };
    let evidence = LaunchEvidence {
        exit,
        records: &records,
        watch: &watch,
        world_hits: &world_hits,
        world_stand_in_hits: &world_stand_in.hits,
        world_unread: &world_stand_in.unread,
        run_dir_left: &run_dir_left,
        stand_in_policy: recipe.stand_in_policy(),
        output_scan,
        body_expects: recipe.body_expects(),
        os: std::env::consts::OS,
    };
    report.steps.extend(judge_launch(&evidence));
    if !run_dir_left.is_empty() {
        report
            .notes
            .extend(explain_leftover(&world.run_dir(), outlived));
    }
    if exit != Exit::Code(0) || !run_dir_left.is_empty() {
        report.notes.push(format!(
            "session output, last lines: {}",
            one_line(&proc::tail(&world.log("run.log"), 500))
        ));
    }

    if let Some(control) = recipe.precedence_control() {
        let before = records.len();
        let control_exit = run_cmd(&world, &control, ctx.app_timeout, "control.log", &[]);
        let after = world.records();
        let new_posts = after[before.min(after.len())..]
            .iter()
            .filter(|r| r.method == "POST" && !r.path.starts_with("/v1/account/"))
            .count();
        match control_exit {
            Exit::TimedOut { seconds } => {
                report.steps.push(Step::fail(
                    "precedence-control",
                    format!("control run without shadow timed out after {seconds} s"),
                ));
            }
            Exit::NoCode => {
                report.steps.push(Step::fail(
                    "precedence-control",
                    "control run without shadow ended without an exit status",
                ));
            }
            Exit::Code(code) if new_posts > 0 => {
                report.steps.push(Step::pass(
                    "precedence-control",
                    format!(
                        "without shadow (exit {code}), COPILOT_PROVIDER_* beat populated providers.json ({new_posts} POST(s) reached the gateway); shadow neutralizes providers.json defensively"
                    ),
                ));
            }
            Exit::Code(code) => {
                report.steps.push(Step::pass(
                    "precedence-control",
                    format!(
                        "without shadow (exit {code}), populated providers.json beat COPILOT_PROVIDER_* (0 POSTs reached the gateway); shadow is required to neutralize it"
                    ),
                ));
            }
        }
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn persist_phase(
    ctx: &Ctx<'_>,
    recipe: &Recipe,
    persist: &Persist,
    installed: &Installed,
    report: &mut HarnessReport,
) {
    let world = match start_world(ctx, &format!("{}-persist", recipe.id), installed) {
        Ok(w) => w,
        Err(e) => {
            report.steps.push(Step::fail("world", e));
            return;
        }
    };
    if !detect(ctx, &world, recipe, report) {
        return;
    }
    // The person's own HOME: the canary fixture with their provider, config and secrets.
    let fixture = ctx
        .root
        .join("crates/kenari-harnesses/fixtures/canary")
        .join(recipe.id)
        .join("existing/home");
    if let Err(e) = copy_tree(&fixture, &world.home) {
        report.steps.push(Step::fail("world", e));
        return;
    }
    let before = snapshot_tree(&world.home);

    let setup = run_logged(
        &world,
        world.kenari(&["setup", recipe.id, "--persist", "--yes"]),
        None,
        ctx.kenari_timeout,
        "setup.log",
        &[],
    );
    let app = run_cmd(&world, &persist.run, ctx.app_timeout, "plain-run.log", &[]);
    let children_before = world.children().unwrap_or_else(|e| {
        report
            .notes
            .push(format!("could not list the child keys before remove: {e}"));
        Vec::new()
    });
    let records = world.records();
    let login_key_hits = scan_for_key(&world.home, &world.key, &[]);
    let remove = run_logged(
        &world,
        world.kenari(&["remove", recipe.id]),
        None,
        ctx.kenari_timeout,
        "remove.log",
        &[],
    );
    let after = snapshot_tree(&world.home);
    let diff = diff_trees(&before, &after, persist.app_writes);
    let children_after = world.children().unwrap_or_else(|e| {
        report
            .notes
            .push(format!("could not list the child keys after remove: {e}"));
        Vec::new()
    });

    report.steps.extend(judge_persist(&PersistEvidence {
        setup,
        app,
        records: &records,
        login_key_hits: &login_key_hits,
        remove,
        diff: &diff,
        children_before: &children_before,
        children_after: &children_after,
    }));
    for (exit, log, what) in [
        (setup, "setup.log", "setup"),
        (app, "plain-run.log", "the plain run"),
        (remove, "remove.log", "remove"),
    ] {
        if exit != Exit::Code(0) {
            report.notes.push(format!(
                "{what} output, last lines: {}",
                one_line(&proc::tail(&world.log(log), 500))
            ));
        }
    }
    let residue = files_with_any_key(&world.home);
    if !residue.is_empty() {
        report.notes.push(format!(
            "after remove, files of the app still hold a kn- key (the app's own copies, not kenari's): {}",
            named(&residue)
        ));
    }
}

/// Install (unless `installed` is given) and exercise one harness.
pub fn run_harness(ctx: &Ctx<'_>, recipe: &Recipe, installed: Option<Installed>) -> HarnessReport {
    let started = Instant::now();
    let harness = kenari_harnesses::find(recipe.id);
    let mut report = HarnessReport::new(recipe.id, harness.map_or(recipe.id, |h| h.meta().name));
    report.tested_range = harness.and_then(|h| h.tested()).map(|r| r.to_string());
    let mut guard = Outside::snapshot(
        outside::declared(recipe.id, ctx.real_home.as_deref()),
        outside::watched_dirs(ctx.real_home.as_deref()),
        ctx.prefix.join("quarantine").join(recipe.id),
    );

    let installed = match installed {
        Some(i) => Some(i),
        None => {
            let cx = InstallCx {
                prefix: ctx.prefix,
                path_first: ctx.path_first.clone(),
            };
            match cx.install(recipe.id, &recipe.install) {
                Ok(i) => {
                    guard.observe();
                    report.notes.extend(i.notes.iter().cloned());
                    let dirs: Vec<String> =
                        i.bin_dirs.iter().map(|d| d.display().to_string()).collect();
                    report.steps.push(Step::pass(
                        "install",
                        format!("latest release installed; PATH gets {}", dirs.join(", ")),
                    ));
                    Some(i)
                }
                Err(e) => {
                    guard.observe();
                    report.steps.push(Step::fail("install", e));
                    None
                }
            }
        }
    };
    if let Some(installed) = &installed {
        if let Some(launch) = &recipe.launch {
            launch_phase(ctx, recipe, launch, installed, &mut report);
            guard.observe();
        }
        if let Some(persist) = &recipe.persist {
            persist_phase(ctx, recipe, persist, installed, &mut report);
            guard.observe();
        }
    }
    report.notes.extend(guard.finish());
    report.seconds = started.elapsed().as_secs();
    report.settle();
    report
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::canary::recipe;
    use crate::canary::verdict::Outcome;
    use crate::canary::world::ensure_bins;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::sync::OnceLock;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn bins() -> &'static Bins {
        static BINS: OnceLock<Bins> = OnceLock::new();
        BINS.get_or_init(|| {
            ensure_bins(&root(), None, None).expect("build kenari and kenari-fakegw")
        })
    }

    fn script(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A stand-in for Aider: reports a version in range, and sends one chat request to the
    /// endpoint kenari gave it with the credential kenari gave it. When `LEAK_ENV` is set
    /// in the recipe-less test below it would hold the key; here it never does.
    fn stub_aider(dir: &Path, behaviour: &str) {
        let body = match behaviour {
            "ok" => {
                r#"#!/bin/sh
case "$1" in --version) echo "aider 0.86.2"; exit 0;; esac
curl -s -X POST "$OPENAI_API_BASE/chat/completions" -H "Authorization: Bearer $OPENAI_API_KEY" -H 'content-type: application/json' -d '{"model":"glm-5-2","messages":[{"role":"user","content":"hi"}]}' >/dev/null
sleep 0.5
"#
            }
            "silent" => {
                r#"#!/bin/sh
case "$1" in --version) echo "aider 0.86.2"; exit 0;; esac
sleep 0.5
"#
            }
            "hang" => {
                r#"#!/bin/sh
case "$1" in --version) echo "aider 0.86.2"; exit 0;; esac
sleep 60
"#
            }
            _ => unreachable!(),
        };
        script(dir, "aider", body);
    }

    fn ctx<'a>(prefix: &'a Prefix, root: &'a Path, secs: u64) -> Ctx<'a> {
        Ctx {
            root,
            prefix,
            bins: bins(),
            fixture: root.join("crates/kenari-core/fixtures/catalog/live-2026-10-07.json"),
            real_home: None,
            path_first: Vec::new(),
            launch_timeout: Duration::from_secs(secs),
            app_timeout: Duration::from_secs(secs),
            kenari_timeout: Duration::from_secs(60),
        }
    }

    fn with_stub(behaviour: &str, secs: u64) -> HarnessReport {
        let t = tempfile::tempdir().unwrap();
        let prefix = Prefix::create(&t.path().join("p"), t.path(), None).unwrap();
        let stub = prefix.join("inst/aider/bin");
        std::fs::create_dir_all(&stub).unwrap();
        stub_aider(&stub, behaviour);
        let root = root();
        let ctx = ctx(&prefix, &root, secs);
        let installed = Installed {
            bin_dirs: vec![stub],
            env: Vec::new(),
            notes: Vec::new(),
        };
        run_harness(&ctx, recipe::find("aider").unwrap(), Some(installed))
    }

    fn step<'a>(r: &'a HarnessReport, name: &str) -> &'a Step {
        r.steps
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no step {name} in {:#?}", r.steps))
    }

    #[test]
    fn a_directory_is_listed_by_relative_path_in_order_without_reading_anything() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        std::fs::create_dir_all(d.join("kept-1-ab/sub")).unwrap();
        std::fs::write(d.join("kept-1-ab/sub/session.json"), "secret").unwrap();
        std::fs::write(d.join("1-ab.lock"), "").unwrap();
        symlink("/nonexistent", d.join("kept-1-ab/dangling")).unwrap();
        assert_eq!(
            list_entries(d),
            [
                "1-ab.lock",
                "kept-1-ab/",
                "kept-1-ab/dangling",
                "kept-1-ab/sub/",
                "kept-1-ab/sub/session.json",
            ]
        );
        assert!(list_entries(&d.join("missing")).is_empty());
        assert!(list_entries(&t.path().join("kept-1-ab/sub/session.json")).is_empty());
    }

    #[test]
    fn a_leftover_run_directory_is_explained_and_then_removed() {
        let t = tempfile::tempdir().unwrap();
        let run = t.path().join("run");
        std::fs::create_dir_all(run.join("1-ab/store/blobs")).unwrap();
        std::fs::write(run.join("1-ab/store/blobs/x"), "a").unwrap();
        std::fs::set_permissions(
            run.join("1-ab/store"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        // The mode is read whoever asks; whether it also blocks the delete depends on who
        // runs the test (root ignores it).
        assert_eq!(unwritable_dirs(&run), ["1-ab/store (mode 555)"]);
        let notes = explain_leftover(&run, 2);
        assert!(notes[0].starts_with("2 process(es)"), "{notes:?}");
        assert!(notes[1].contains("1-ab/store (mode 555)"), "{notes:?}");
        let is_root = std::fs::metadata("/proc/self")
            .is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0);
        if is_root {
            assert!(notes[2].contains("worked"), "{notes:?}");
        } else {
            assert!(
                notes[2].contains("failed at 1-ab/store/blobs") && notes[2].contains("ermission"),
                "{notes:?}"
            );
        }
        let _ = std::fs::set_permissions(
            run.join("1-ab/store"),
            std::fs::Permissions::from_mode(0o755),
        );
        assert!(explain_leftover(&run, 0).last().unwrap().contains("worked"));
        assert!(list_entries(&run).is_empty());
    }

    #[test]
    fn a_harness_that_talks_to_the_router_passes_every_launch_step() {
        let r = with_stub("ok", 60);
        let failures: Vec<_> = r
            .steps
            .iter()
            .filter(|s| s.outcome == Outcome::Fail)
            .collect();
        assert!(failures.is_empty(), "{failures:#?}");
        assert!(r.passed, "{:#?}", r.steps);
        assert_eq!(r.version.as_deref(), Some("0.86.2"));
        assert_eq!(r.in_range, Some(true));
        assert!(r.tested_range.as_deref().unwrap().contains("0.86"));
        for name in [
            "version",
            "exit",
            "gateway",
            "run-dir-files",
            "world-files",
            "run-dir-cleaned",
        ] {
            assert_eq!(
                step(&r, name).outcome,
                Outcome::Pass,
                "{name}: {}",
                step(&r, name).detail
            );
        }
    }

    #[test]
    fn a_harness_that_never_reaches_the_gateway_fails_at_the_gateway_step() {
        let r = with_stub("silent", 60);
        assert!(!r.passed);
        assert_eq!(r.failing_step.as_deref(), Some("gateway"), "{:#?}", r.steps);
    }

    #[test]
    fn a_harness_that_hangs_is_killed_at_the_deadline_and_fails_the_exit_step() {
        // The first test to ask for the binaries builds them (a cold cargo build on a CI
        // runner takes minutes); that build is not part of what the deadline bounds.
        bins();
        let t0 = std::time::Instant::now();
        let r = with_stub("hang", 3);
        assert!(t0.elapsed() < Duration::from_secs(40));
        assert!(!r.passed);
        assert_eq!(step(&r, "exit").outcome, Outcome::Fail);
        assert!(
            step(&r, "exit").detail.contains("3 s"),
            "{}",
            step(&r, "exit").detail
        );
    }

    #[test]
    fn a_missing_install_is_one_failing_install_step_and_nothing_else_runs() {
        let t = tempfile::tempdir().unwrap();
        let prefix = Prefix::create(&t.path().join("p"), t.path(), None).unwrap();
        let root = root();
        let mut ctx = ctx(&prefix, &root, 5);
        // An npm that always fails.
        let stub = t.path().join("stub");
        std::fs::create_dir(&stub).unwrap();
        script(&stub, "npm", "#!/bin/sh\necho 'E404' >&2\nexit 1\n");
        ctx.path_first = vec![stub];
        let r = run_harness(&ctx, recipe::find("opencode").unwrap(), None);
        assert!(!r.passed);
        assert_eq!(r.steps.len(), 1, "{:#?}", r.steps);
        assert_eq!(r.steps[0].name, "install");
        assert!(r.steps[0].detail.contains("E404"));
    }

    #[test]
    fn a_program_found_outside_the_prefix_is_not_the_one_installed() {
        // The stub is on PATH, but the install said it put nothing there: detection must
        // refuse a binary that is not under the prefix.
        let t = tempfile::tempdir().unwrap();
        let prefix = Prefix::create(&t.path().join("p"), t.path(), None).unwrap();
        let stub = t.path().join("elsewhere");
        std::fs::create_dir(&stub).unwrap();
        stub_aider(&stub, "ok");
        let root = root();
        let mut ctx = ctx(&prefix, &root, 30);
        ctx.path_first = vec![stub.clone()];
        // `run_harness` builds the world's PATH from the install's bin dirs; this one points
        // outside the prefix on purpose.
        let installed = Installed {
            bin_dirs: vec![stub],
            env: Vec::new(),
            notes: Vec::new(),
        };
        let r = run_harness(&ctx, recipe::find("aider").unwrap(), Some(installed));
        assert_eq!(step(&r, "version").outcome, Outcome::Fail);
        assert!(
            step(&r, "version").detail.contains("outside the prefix"),
            "{}",
            step(&r, "version").detail
        );
    }

    #[test]
    fn detection_is_read_from_the_json_of_kenari_harnesses() {
        let json = r#"[
          {"id":"aider","installed":false,"binary":null,"version":null,"tested":null},
          {"id":"pi","installed":true,"binary":"/p/pi","version":"1.0.4","tested":true},
          {"id":"hermes","installed":true,"binary":"/p/hermes","version":null,"version_raw":"Hermes vX","tested":null}
        ]"#;
        let pi = parse_detection(json, "pi").unwrap();
        assert_eq!(pi.version.as_deref(), Some("1.0.4"));
        assert_eq!(pi.binary, Some(PathBuf::from("/p/pi")));
        assert_eq!(pi.tested, Some(true));
        let none = parse_detection(json, "aider").unwrap();
        assert!(!none.installed && none.version.is_none());
        let raw = parse_detection(json, "hermes").unwrap();
        assert_eq!(raw.version_raw.as_deref(), Some("Hermes vX"));
        assert!(parse_detection(json, "nope").unwrap_err().contains("nope"));
        assert!(parse_detection("garbage", "pi").is_err());
    }

    #[test]
    fn a_tree_snapshot_records_files_links_and_modes_and_a_copy_keeps_them() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("from");
        std::fs::create_dir_all(from.join("a/b")).unwrap();
        std::fs::write(from.join("a/b/f.txt"), "hello").unwrap();
        std::fs::write(from.join("secret"), "s").unwrap();
        std::fs::set_permissions(from.join("secret"), std::fs::Permissions::from_mode(0o600))
            .unwrap();
        symlink("a/b/f.txt", from.join("link")).unwrap();
        let tree = snapshot_tree(&from);
        assert_eq!(
            tree.keys().map(String::as_str).collect::<Vec<_>>(),
            ["a/b/f.txt", "link", "secret"]
        );
        assert_eq!(tree["secret"].mode, 0o600);
        assert_ne!(
            tree["link"].sha, tree["a/b/f.txt"].sha,
            "a link is its target path, not its content"
        );
        let to = t.path().join("to");
        copy_tree(&from, &to).unwrap();
        assert_eq!(snapshot_tree(&to), tree);
        std::fs::write(to.join("secret"), "changed").unwrap();
        assert_ne!(snapshot_tree(&to), tree);
    }

    #[test]
    fn any_kn_key_is_found_by_shape_not_by_value() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a"), "x kn-0123456789abcdef0123 y").unwrap();
        std::fs::write(t.path().join("b"), "kn-short and kn-zzzzzzzzzzzzzzzzzzzz").unwrap();
        std::fs::create_dir(t.path().join("d")).unwrap();
        std::fs::write(t.path().join("d/c"), b"kn-ABCDEF0123456789abcd").unwrap();
        assert_eq!(files_with_any_key(t.path()), ["a", "d/c"]);
    }
}
