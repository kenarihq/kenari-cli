//! From the evidence of a run to the steps of the report. Pure: no process, no disk.
//!
//! The assertions are the ones of the R90 smokes (`docs/smoke/r90-smoke-a.sh`: the gateway
//! saw the real key and one attribution header; a harness process held a stand-in and none
//! held the key; no run-directory file held the key) and of the M4 persistent smokes
//! (`m4a-*`, `m4b-*`: the plain run reached the gateway with the child key; `remove` left
//! the files byte-identical; the child was revoked).

use std::collections::BTreeMap;

use kenari_fakegw::Recorded;
use serde::Serialize;

use super::recipe::{BodyExpect, ExpectedStandInEnv, StandInPolicy};
use super::watch::WatchReport;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Pass,
    Fail,
    /// Could not be checked on this machine; says why in the detail.
    Skipped,
    /// Required check could not run on this OS (EnvOnly process inspection on macOS), or the
    /// harness has no recent release that installs upstream: neither pass (green) nor fail (red).
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub name: String,
    pub outcome: Outcome,
    pub detail: String,
}

impl Step {
    pub fn pass(name: &str, detail: impl Into<String>) -> Step {
        Step {
            name: name.into(),
            outcome: Outcome::Pass,
            detail: detail.into(),
        }
    }
    pub fn fail(name: &str, detail: impl Into<String>) -> Step {
        Step {
            name: name.into(),
            outcome: Outcome::Fail,
            detail: detail.into(),
        }
    }
    pub fn skipped(name: &str, detail: impl Into<String>) -> Step {
        Step {
            name: name.into(),
            outcome: Outcome::Skipped,
            detail: detail.into(),
        }
    }
    pub fn blocked(name: &str, detail: impl Into<String>) -> Step {
        Step {
            name: name.into(),
            outcome: Outcome::Blocked,
            detail: detail.into(),
        }
    }
}

/// How a child process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    /// Killed by a signal, or no code for another reason.
    NoCode,
    TimedOut {
        seconds: u64,
    },
}

/// The name of the first step that failed.
pub fn first_failure(steps: &[Step]) -> Option<&Step> {
    steps.iter().find(|s| s.outcome == Outcome::Fail)
}

/// The name of the first step that was blocked.
pub fn first_blocked(steps: &[Step]) -> Option<&Step> {
    steps.iter().find(|s| s.outcome == Outcome::Blocked)
}

/// Outcome of scanning captured session output (`run.log`) for a stand-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputScan {
    Clean,
    HasStandIn,
    Unreadable(String),
}

pub struct LaunchEvidence<'a> {
    pub exit: Exit,
    pub records: &'a [Recorded],
    pub watch: &'a WatchReport,
    /// Files in the scratch world (outside kenari's own directory) that held the key.
    pub world_hits: &'a [String],
    /// Files in the scratch world (outside kenari's own directory) that held a stand-in.
    pub world_stand_in_hits: &'a [String],
    /// Directories or files in the scratch world that could not be inspected (unreadable or
    /// over the size cap).
    pub world_unread: &'a [String],
    /// What is left in kenari's run directory after the session ended: paths relative to it,
    /// a directory with a trailing `/`, in order. Empty when it is clean.
    pub run_dir_left: &'a [String],
    /// Where the stand-in is expected and where it must not appear.
    pub stand_in_policy: StandInPolicy,
    /// Result of reading and scanning captured session output (`run.log`) for a stand-in.
    pub output_scan: OutputScan,
    /// Assertions on the recorded POST body JSON (if any).
    pub body_expects: &'a [BodyExpect],
    /// Target OS (`std::env::consts::OS`), used so EnvOnly process inspection blocks only on
    /// macOS and never weakens Linux.
    pub os: &'a str,
}

/// How many paths a step names before it says "and N more".
pub const NAMED_MAX: usize = 20;

/// `paths` for a step's detail: the first [`NAMED_MAX`] of them, then how many were left out.
/// Paths only, never contents: a report is published on the run page.
pub fn named<S: AsRef<str>>(paths: &[S]) -> String {
    let shown = paths
        .iter()
        .take(NAMED_MAX)
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(", ");
    match paths.len().saturating_sub(NAMED_MAX) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// The credential headers a request may carry; the fake gateway masks their value.
const CREDENTIAL_HEADERS: [&str; 4] = ["authorization", "x-api-key", "api-key", "x-goog-api-key"];
/// What the fake gateway records in place of a credential it accepted.
const MASK: &str = "kn-****";
const ATTRIBUTION: &str = "x-kenari-client";

fn exit_step(name: &str, exit: Exit, what: &str) -> Step {
    match exit {
        Exit::Code(0) => Step::pass(name, format!("{what} exited 0")),
        Exit::Code(n) => Step::fail(name, format!("{what} exited with status {n}")),
        Exit::NoCode => Step::fail(
            name,
            format!("{what} ended without an exit status (a signal)"),
        ),
        Exit::TimedOut { seconds } => Step::fail(
            name,
            format!("{what} did not finish in {seconds} s and was killed"),
        ),
    }
}

fn header_count(r: &Recorded, name: &str) -> usize {
    r.headers.iter().filter(|(k, _)| k == name).count()
}

fn carries_masked_credential(r: &Recorded) -> bool {
    r.headers
        .iter()
        .any(|(k, v)| CREDENTIAL_HEADERS.contains(&k.as_str()) && v == MASK)
}

/// The POSTs that carry the harness's work: not the key management a setup does.
fn posts(records: &[Recorded]) -> Vec<&Recorded> {
    records
        .iter()
        .filter(|r| r.method == "POST" && !r.path.starts_with("/v1/account/"))
        .collect()
}

fn names(set: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    set.into_iter()
        .map(|s| s.as_ref().to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

fn matches_expected_env(expected: ExpectedStandInEnv, var: &str) -> bool {
    match expected {
        ExpectedStandInEnv::LaunchVar => var.starts_with("KENARI_KEY_"),
        ExpectedStandInEnv::Fixed(name) => var == name,
    }
}

fn expected_env_label(expected: ExpectedStandInEnv) -> &'static str {
    match expected {
        ExpectedStandInEnv::LaunchVar => "KENARI_KEY_<hex>",
        ExpectedStandInEnv::Fixed(name) => name,
    }
}

pub fn judge_launch(e: &LaunchEvidence<'_>) -> Vec<Step> {
    let mut steps = vec![exit_step("exit", e.exit, "the session")];

    // The gateway saw the real key (masked by the gateway; a 200 means it accepted it) and
    // exactly one attribution header, on every POST.
    let posts = posts(e.records);
    if posts.is_empty() {
        steps.push(Step::fail(
            "gateway",
            format!(
                "no POST reached the gateway ({} other request(s) did)",
                e.records.len()
            ),
        ));
    } else {
        let mut bad = Vec::new();
        for r in &posts {
            if r.status != 200 {
                bad.push(format!("{} answered {}", r.path, r.status));
            }
            if !carries_masked_credential(r) {
                bad.push(format!("{} carried no {MASK} credential", r.path));
            }
            let n = header_count(r, ATTRIBUTION);
            if n != 1 {
                bad.push(format!(
                    "{} carried {n} attribution headers, not one",
                    r.path
                ));
            }
        }
        if bad.is_empty() {
            let who = posts[0].header(ATTRIBUTION).unwrap_or("");
            steps.push(Step::pass(
                "gateway",
                format!(
                    "{} POST(s), all 200 with the {MASK} credential and one attribution header ({who})",
                    posts.len()
                ),
            ));
        } else {
            steps.push(Step::fail("gateway", bad.join("; ")));
        }
    }

    if !e.body_expects.is_empty() {
        if posts.is_empty() {
            steps.push(Step::fail(
                "request-body",
                "no POST reached the gateway to check its body",
            ));
        } else {
            let mut missing = Vec::new();
            for expect in e.body_expects {
                let matched = posts.iter().any(|r| {
                    r.body_json.pointer(expect.pointer).and_then(|v| v.as_str())
                        == Some(expect.equals)
                });
                if !matched {
                    let seen: Vec<String> = posts
                        .iter()
                        .map(|r| match r.body_json.pointer(expect.pointer) {
                            Some(v) => v.to_string(),
                            None => "<absent>".into(),
                        })
                        .collect();
                    missing.push(format!(
                        "{} expected {:?}, saw {}",
                        expect.pointer,
                        expect.equals,
                        seen.join(", ")
                    ));
                }
            }
            if missing.is_empty() {
                let summary: Vec<String> = e
                    .body_expects
                    .iter()
                    .map(|b| format!("{}={}", b.pointer, b.equals))
                    .collect();
                steps.push(Step::pass("request-body", summary.join(", ")));
            } else {
                steps.push(Step::fail("request-body", missing.join(", ")));
            }
        }
    }

    // What the harness's process tree held while it ran.
    let procs = &e.watch.processes;
    let file_stand_in = e.watch.files.iter().any(|(_, f)| f.stand_in);
    let env_only = matches!(e.stand_in_policy, StandInPolicy::EnvOnly(_));
    match e.stand_in_policy {
        StandInPolicy::Any => {
            let holds = |p: &&crate::canary::watch::ProcSeen| {
                !p.stand_in_vars.is_empty() || !p.launch_vars.is_empty()
            };
            if procs.iter().any(|p| holds(&p)) {
                let who: Vec<String> = procs
                    .iter()
                    .filter(holds)
                    .map(|p| {
                        let vars: Vec<&String> =
                            p.stand_in_vars.iter().chain(&p.launch_vars).collect();
                        format!("{} ({})", p.comm, names(vars))
                    })
                    .collect();
                steps.push(Step::pass(
                    "stand-in",
                    format!("held by {}", who.join(", ")),
                ));
            } else if file_stand_in {
                let files: Vec<&str> = e
                    .watch
                    .files
                    .iter()
                    .filter(|(_, f)| f.stand_in)
                    .map(|(p, _)| p.as_str())
                    .collect();
                steps.push(Step::pass(
                    "stand-in",
                    format!("held in the run directory: {}", files.join(", ")),
                ));
            } else if !e.watch.proc_supported {
                steps.push(Step::skipped(
                    "stand-in",
                    "the process tree cannot be read on this OS",
                ));
            } else {
                steps.push(Step::fail(
                    "stand-in",
                    "no harness process and no run-directory file held the stand-in",
                ));
            }
        }
        StandInPolicy::EnvOnly(expected) => {
            if !e.watch.proc_supported {
                if e.os == "macos" {
                    steps.push(Step::blocked(
                        "stand-in",
                        "process inspection is unavailable on macOS, so EnvOnly cannot verify the stand-in stayed in the expected environment variable",
                    ));
                } else {
                    steps.push(Step::fail(
                        "stand-in",
                        "process inspection is unavailable on this OS, so EnvOnly cannot verify the stand-in stayed in the expected environment variable",
                    ));
                }
            } else {
                let mut unexpected = Vec::new();
                let mut expected_holders = Vec::new();
                for p in procs {
                    let bad_vars: Vec<&String> = p
                        .stand_in_vars
                        .iter()
                        .filter(|v| !matches_expected_env(expected, v))
                        .collect();
                    if !bad_vars.is_empty() {
                        unexpected.push(format!(
                            "{} (pid {}): unexpected stand-in in {}",
                            p.comm,
                            p.pid,
                            names(bad_vars)
                        ));
                    }
                    let good_vars: Vec<&String> = p
                        .stand_in_vars
                        .iter()
                        .filter(|v| matches_expected_env(expected, v))
                        .collect();
                    if !good_vars.is_empty() {
                        expected_holders.push(format!("{} ({})", p.comm, names(good_vars)));
                    }
                }
                if !unexpected.is_empty() {
                    steps.push(Step::fail("stand-in", unexpected.join(", ")));
                } else if !expected_holders.is_empty() {
                    steps.push(Step::pass(
                        "stand-in",
                        format!(
                            "held only in expected env by {}",
                            expected_holders.join(", ")
                        ),
                    ));
                } else {
                    steps.push(Step::fail(
                        "stand-in",
                        format!(
                            "no harness process held the stand-in in {}",
                            expected_env_label(expected)
                        ),
                    ));
                }
            }
        }
    }

    if !e.watch.proc_supported {
        if env_only {
            if e.os == "macos" {
                steps.push(Step::blocked(
                    "env-argv",
                    "process inspection is unavailable on macOS, so EnvOnly cannot verify argv and environment",
                ));
            } else {
                steps.push(Step::fail(
                    "env-argv",
                    "process inspection is unavailable on this OS, so EnvOnly cannot verify argv and environment",
                ));
            }
        } else {
            steps.push(Step::skipped(
                "env-argv",
                "the process tree cannot be read on this OS",
            ));
        }
    } else if procs.is_empty() {
        steps.push(Step::fail(
            "env-argv",
            "no harness process was observed, so nothing shows it held no key",
        ));
    } else {
        let mut bad = Vec::new();
        for p in procs {
            let mut what = Vec::new();
            if !p.key_vars.is_empty() {
                what.push(format!("the key in {}", names(&p.key_vars)));
            }
            if !p.tail_vars.is_empty() {
                what.push(format!("the key's hex in {}", names(&p.tail_vars)));
            }
            if p.key_in_argv {
                what.push("the key in its arguments".to_string());
            }
            if env_only && p.stand_in_in_argv {
                what.push("the stand-in in its arguments".to_string());
            }
            if p.has_kenari_api_key {
                what.push("a KENARI_API_KEY variable".to_string());
            }
            if !what.is_empty() {
                bad.push(format!("{} (pid {}): {}", p.comm, p.pid, what.join(", ")));
            }
        }
        if bad.is_empty() {
            steps.push(Step::pass(
                "env-argv",
                format!(
                    "{} process(es) observed, none held the key in its environment or arguments",
                    procs.len()
                ),
            ));
        } else {
            steps.push(Step::fail("env-argv", bad.join("; ")));
        }
    }

    let leaked: Vec<&str> = e
        .watch
        .files
        .iter()
        .filter(|(_, f)| f.key || f.tail)
        .map(|(p, _)| p.as_str())
        .collect();
    let stand_in_files: Vec<&str> = if env_only {
        e.watch
            .files
            .iter()
            .filter(|(_, f)| f.stand_in)
            .map(|(p, _)| p.as_str())
            .collect()
    } else {
        Vec::new()
    };
    if leaked.is_empty() && stand_in_files.is_empty() {
        steps.push(Step::pass(
            "run-dir-files",
            format!(
                "{} run-directory file(s) read, none held the key{}",
                e.watch.files.len(),
                if env_only { " or stand-in" } else { "" }
            ),
        ));
    } else {
        let mut parts = Vec::new();
        if !leaked.is_empty() {
            parts.push(format!("the key is in {}", named(&leaked)));
        }
        if !stand_in_files.is_empty() {
            parts.push(format!("the stand-in is in {}", named(&stand_in_files)));
        }
        steps.push(Step::fail("run-dir-files", parts.join(", ")));
    }

    if env_only {
        match &e.output_scan {
            OutputScan::Clean => {
                steps.push(Step::pass(
                    "output",
                    "captured session output held no stand-in",
                ));
            }
            OutputScan::HasStandIn => {
                steps.push(Step::fail(
                    "output",
                    "captured session output contained the stand-in",
                ));
            }
            OutputScan::Unreadable(err) => {
                steps.push(Step::fail(
                    "output",
                    format!("captured session output could not be read: {err}"),
                ));
            }
        }
    }

    let world_stand_in_hits: &[String] = if env_only { e.world_stand_in_hits } else { &[] };
    let world_unread: &[String] = if env_only { e.world_unread } else { &[] };
    if e.world_hits.is_empty() && world_stand_in_hits.is_empty() && world_unread.is_empty() {
        steps.push(Step::pass(
            "world-files",
            format!(
                "no file of the scratch world held the key{}",
                if env_only { " or stand-in" } else { "" }
            ),
        ));
    } else {
        let mut parts = Vec::new();
        if !e.world_hits.is_empty() {
            parts.push(format!("the key is in {}", named(e.world_hits)));
        }
        if !world_stand_in_hits.is_empty() {
            parts.push(format!("the stand-in is in {}", named(world_stand_in_hits)));
        }
        if !world_unread.is_empty() {
            parts.push(format!("could not inspect {}", named(world_unread)));
        }
        steps.push(Step::fail("world-files", parts.join(", ")));
    }

    if e.run_dir_left.is_empty() {
        steps.push(Step::pass(
            "run-dir-cleaned",
            "kenari's run directory is empty after the session",
        ));
    } else {
        steps.push(Step::fail(
            "run-dir-cleaned",
            format!(
                "{} entr(ies) left in kenari's run directory: {}",
                e.run_dir_left.len(),
                named(e.run_dir_left)
            ),
        ));
    }
    steps
}

/// One file as the tree comparison sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileState {
    pub mode: u32,
    pub sha: String,
}

pub type Tree = BTreeMap<String, FileState>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TreeDiff {
    pub missing: Vec<String>,
    pub changed: Vec<String>,
    pub extra: Vec<String>,
}

impl TreeDiff {
    pub fn is_empty(&self) -> bool {
        self.missing.is_empty() && self.changed.is_empty() && self.extra.is_empty()
    }
}

/// `before` against `after`, ignoring every path that starts with one of `app_writes`.
pub fn diff_trees(before: &Tree, after: &Tree, app_writes: &[&str]) -> TreeDiff {
    let skip = |path: &str| app_writes.iter().any(|p| path.starts_with(p));
    let mut diff = TreeDiff::default();
    for (path, was) in before.iter().filter(|(p, _)| !skip(p)) {
        match after.get(path) {
            None => diff.missing.push(path.clone()),
            Some(now) if now != was => diff.changed.push(path.clone()),
            Some(_) => {}
        }
    }
    for path in after.keys().filter(|p| !skip(p)) {
        if !before.contains_key(path) {
            diff.extra.push(path.clone());
        }
    }
    diff
}

/// A child key as the fake gateway lists it (it lists active ones only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub id: String,
    pub label: String,
    pub active: bool,
}

pub struct PersistEvidence<'a> {
    pub setup: Exit,
    pub app: Exit,
    pub records: &'a [Recorded],
    /// Files under HOME that held the login key while the setup was in place.
    pub login_key_hits: &'a [String],
    pub remove: Exit,
    pub diff: &'a TreeDiff,
    /// The active children the fake gateway listed while the setup was in place.
    pub children_before: &'a [Child],
    /// The active children it listed after `remove`.
    pub children_after: &'a [Child],
}

/// The plain run is judged by what reached the gateway (the `child-key` step). The fake
/// gateway's one-word reply is not what every agent expects of a model, so a non-zero exit
/// after the request was sent is noted, not failed; a hang or a kill is a failure.
fn plain_run_step(exit: Exit) -> Step {
    match exit {
        Exit::Code(0) => Step::pass("plain-run", "the plain run exited 0"),
        Exit::Code(n) => Step::pass(
            "plain-run",
            format!("the plain run exited with status {n}; only its request to the gateway is judged (child-key)"),
        ),
        other => exit_step("plain-run", other, "the plain run"),
    }
}

pub fn judge_persist(e: &PersistEvidence<'_>) -> Vec<Step> {
    let mut steps = vec![
        exit_step("setup", e.setup, "`kenari setup --persist`"),
        plain_run_step(e.app),
    ];

    let posts = posts(e.records);
    if posts.is_empty() {
        steps.push(Step::fail(
            "child-key",
            "no POST reached the gateway from the plain run",
        ));
    } else {
        let mut bad = Vec::new();
        for r in &posts {
            if r.status != 200 {
                bad.push(format!("{} answered {}", r.path, r.status));
            }
            match &r.key_id {
                None => bad.push(format!(
                    "{} arrived with a key the gateway did not mint (the login key, or none)",
                    r.path
                )),
                Some(id) if !e.children_before.iter().any(|c| &c.id == id) => {
                    bad.push(format!(
                        "{} arrived with key {id}, which is not a listed child",
                        r.path
                    ));
                }
                Some(_) => {}
            }
        }
        if e.children_before.is_empty() {
            bad.push("the gateway lists no child key: none was minted".to_string());
        }
        if bad.is_empty() {
            let ids: Vec<&str> = posts.iter().filter_map(|r| r.key_id.as_deref()).collect();
            steps.push(Step::pass(
                "child-key",
                format!(
                    "{} POST(s), all 200, with child key {}",
                    posts.len(),
                    ids[0]
                ),
            ));
        } else {
            steps.push(Step::fail("child-key", bad.join("; ")));
        }
    }

    if e.login_key_hits.is_empty() {
        steps.push(Step::pass(
            "login-key-absent",
            "no file under HOME held the login key",
        ));
    } else {
        steps.push(Step::fail(
            "login-key-absent",
            format!("the login key is in {}", named(e.login_key_hits)),
        ));
    }

    steps.push(exit_step("remove", e.remove, "`kenari remove`"));

    if e.diff.is_empty() {
        steps.push(Step::pass(
            "byte-identical",
            "every file is as it was before setup (mode and content), nothing left behind",
        ));
    } else {
        let mut parts = Vec::new();
        for (label, list) in [
            ("missing", &e.diff.missing),
            ("changed", &e.diff.changed),
            ("left behind", &e.diff.extra),
        ] {
            if !list.is_empty() {
                parts.push(format!("{label} {}", named(list)));
            }
        }
        steps.push(Step::fail("byte-identical", parts.join("; ")));
    }

    if e.children_before.is_empty() {
        steps.push(Step::fail(
            "revoked",
            "no child key was minted, so nothing was revoked",
        ));
    } else if e.children_after.is_empty() {
        steps.push(Step::pass(
            "revoked",
            format!(
                "{} child key(s) revoked by `remove`",
                e.children_before.len()
            ),
        ));
    } else {
        let ids: Vec<&str> = e.children_after.iter().map(|c| c.id.as_str()).collect();
        steps.push(Step::fail(
            "revoked",
            format!("still active after remove: {}", ids.join(", ")),
        ));
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canary::watch::{FileScan, ProcSeen};
    use serde_json::json;
    use std::collections::BTreeSet;

    fn rec(
        method: &str,
        path: &str,
        status: u16,
        headers: &[(&str, &str)],
        key_id: Option<&str>,
    ) -> Recorded {
        Recorded {
            method: method.into(),
            path: path.into(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body_json: json!({"model": "glm-5-2"}),
            status,
            key_id: key_id.map(str::to_owned),
        }
    }

    fn good_post() -> Recorded {
        rec(
            "POST",
            "/v1/chat/completions",
            200,
            &[
                ("authorization", "kn-****"),
                ("x-kenari-client", "kenari/0.1.0 aider/0.86.2"),
            ],
            None,
        )
    }

    fn proc(vars: &[&str], stand_in: &[&str]) -> ProcSeen {
        ProcSeen {
            pid: 7,
            comm: "aider".into(),
            env_vars: 12,
            key_vars: vars.iter().map(|v| v.to_string()).collect(),
            tail_vars: BTreeSet::new(),
            stand_in_vars: stand_in.iter().map(|v| v.to_string()).collect(),
            launch_vars: BTreeSet::new(),
            key_in_argv: false,
            stand_in_in_argv: false,
            has_kenari_api_key: false,
        }
    }

    fn watch(procs: Vec<ProcSeen>) -> WatchReport {
        WatchReport {
            proc_supported: true,
            processes: procs,
            files: BTreeMap::new(),
        }
    }

    fn judge(
        exit: Exit,
        records: &[Recorded],
        w: &WatchReport,
        world: &[String],
        left: &[String],
    ) -> Vec<Step> {
        judge_launch(&LaunchEvidence {
            exit,
            records,
            watch: w,
            world_hits: world,
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: left,
            stand_in_policy: StandInPolicy::Any,
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        })
    }

    fn outcome(steps: &[Step], name: &str) -> Outcome {
        steps
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no step `{name}` in {steps:#?}"))
            .outcome
    }

    #[test]
    fn a_clean_launch_passes_every_step() {
        let w = watch(vec![proc(&[], &["OPENAI_API_KEY"])]);
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &[]);
        for name in [
            "exit",
            "gateway",
            "stand-in",
            "env-argv",
            "run-dir-files",
            "world-files",
            "run-dir-cleaned",
        ] {
            assert_eq!(outcome(&steps, name), Outcome::Pass, "{name}: {steps:#?}");
        }
        assert!(first_failure(&steps).is_none());
    }

    #[test]
    fn a_nonzero_exit_and_a_timeout_fail_the_exit_step() {
        let w = watch(vec![proc(&[], &["K"])]);
        let steps = judge(Exit::Code(3), &[good_post()], &w, &[], &[]);
        assert_eq!(outcome(&steps, "exit"), Outcome::Fail);
        let steps = judge(
            Exit::TimedOut { seconds: 180 },
            &[good_post()],
            &w,
            &[],
            &[],
        );
        let s = steps.iter().find(|s| s.name == "exit").unwrap();
        assert_eq!(s.outcome, Outcome::Fail);
        assert!(s.detail.contains("180"), "{}", s.detail);
    }

    #[test]
    fn no_request_at_the_gateway_fails_it() {
        let w = watch(vec![proc(&[], &["K"])]);
        let get = rec("GET", "/v1/models", 200, &[], None);
        let steps = judge(Exit::Code(0), &[get], &w, &[], &[]);
        assert_eq!(outcome(&steps, "gateway"), Outcome::Fail);
    }

    #[test]
    fn a_rejected_request_a_missing_or_doubled_attribution_and_an_unmasked_credential_fail_it() {
        let w = watch(vec![proc(&[], &["K"])]);
        let rejected = rec(
            "POST",
            "/v1/messages",
            401,
            &[("authorization", "kn-****"), ("x-kenari-client", "a")],
            None,
        );
        let steps = judge(Exit::Code(0), &[good_post(), rejected], &w, &[], &[]);
        assert_eq!(outcome(&steps, "gateway"), Outcome::Fail);

        let none = rec(
            "POST",
            "/v1/messages",
            200,
            &[("authorization", "kn-****")],
            None,
        );
        let steps = judge(Exit::Code(0), &[none], &w, &[], &[]);
        let s = steps.iter().find(|s| s.name == "gateway").unwrap();
        assert_eq!(s.outcome, Outcome::Fail);
        assert!(s.detail.contains("attribution"), "{}", s.detail);

        let twice = rec(
            "POST",
            "/v1/messages",
            200,
            &[
                ("authorization", "kn-****"),
                ("x-kenari-client", "a"),
                ("x-kenari-client", "b"),
            ],
            None,
        );
        assert_eq!(
            outcome(&judge(Exit::Code(0), &[twice], &w, &[], &[]), "gateway"),
            Outcome::Fail
        );

        let nocred = rec(
            "POST",
            "/v1/messages",
            200,
            &[("x-kenari-client", "a")],
            None,
        );
        assert_eq!(
            outcome(&judge(Exit::Code(0), &[nocred], &w, &[], &[]), "gateway"),
            Outcome::Fail
        );
    }

    #[test]
    fn the_credential_may_ride_in_x_api_key() {
        let w = watch(vec![proc(&[], &["K"])]);
        let r = rec(
            "POST",
            "/v1/messages",
            200,
            &[("x-api-key", "kn-****"), ("x-kenari-client", "a")],
            None,
        );
        assert_eq!(
            outcome(&judge(Exit::Code(0), &[r], &w, &[], &[]), "gateway"),
            Outcome::Pass
        );
    }

    #[test]
    fn a_capability_token_in_the_per_launch_variable_counts_as_the_router_credential() {
        // Codex and Claude's native slots carry a token that has no recognisable shape; the
        // variable that holds it is named KENARI_KEY_<hex>.
        let mut p = proc(&[], &[]);
        p.launch_vars.insert("KENARI_KEY_0123456789ABCDEF".into());
        let steps = judge(Exit::Code(0), &[good_post()], &watch(vec![p]), &[], &[]);
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Pass);
    }

    #[test]
    fn a_harness_that_never_held_a_stand_in_fails_unless_a_run_dir_file_did() {
        let w = watch(vec![proc(&[], &[])]);
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &[]);
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Fail);

        // Cline: the stand-in is written into its settings file in the run directory.
        let mut w = watch(vec![proc(&[], &[])]);
        w.files.insert(
            "cline/providers.json".into(),
            FileScan {
                key: false,
                tail: false,
                stand_in: true,
            },
        );
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &[]);
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Pass);
    }

    #[test]
    fn a_key_in_a_child_environment_or_argv_fails_and_names_the_variable_not_the_value() {
        let w = watch(vec![proc(&["OPENAI_API_KEY"], &["K"])]);
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &[]);
        let s = steps.iter().find(|s| s.name == "env-argv").unwrap();
        assert_eq!(s.outcome, Outcome::Fail);
        assert!(
            s.detail.contains("OPENAI_API_KEY") && s.detail.contains("aider"),
            "{}",
            s.detail
        );

        let mut p = proc(&[], &["K"]);
        p.key_in_argv = true;
        let steps = judge(Exit::Code(0), &[good_post()], &watch(vec![p]), &[], &[]);
        assert_eq!(outcome(&steps, "env-argv"), Outcome::Fail);

        let mut p = proc(&[], &["K"]);
        p.has_kenari_api_key = true;
        let steps = judge(Exit::Code(0), &[good_post()], &watch(vec![p]), &[], &[]);
        assert_eq!(outcome(&steps, "env-argv"), Outcome::Fail);
    }

    #[test]
    fn a_run_with_no_observed_harness_process_cannot_claim_the_boundary_held() {
        let steps = judge(Exit::Code(0), &[good_post()], &watch(vec![]), &[], &[]);
        assert_eq!(outcome(&steps, "env-argv"), Outcome::Fail);
    }

    #[test]
    fn where_there_is_no_proc_the_process_steps_are_skipped_not_passed() {
        let w = WatchReport {
            proc_supported: false,
            ..WatchReport::default()
        };
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &[]);
        assert_eq!(outcome(&steps, "env-argv"), Outcome::Skipped);
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Skipped);
        assert_eq!(outcome(&steps, "run-dir-files"), Outcome::Pass);
    }

    #[test]
    fn a_key_in_a_run_dir_file_or_anywhere_in_the_world_fails() {
        let mut w = watch(vec![proc(&[], &["K"])]);
        w.files.insert(
            "shadow/x.json".into(),
            FileScan {
                key: true,
                tail: true,
                stand_in: false,
            },
        );
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &[]);
        let s = steps.iter().find(|s| s.name == "run-dir-files").unwrap();
        assert_eq!(s.outcome, Outcome::Fail);
        assert!(s.detail.contains("shadow/x.json"));

        let w = watch(vec![proc(&[], &["K"])]);
        let steps = judge(
            Exit::Code(0),
            &[good_post()],
            &w,
            &["home/.config/x".to_string()],
            &[],
        );
        assert_eq!(outcome(&steps, "world-files"), Outcome::Fail);
    }

    #[test]
    fn a_run_dir_left_behind_fails_and_names_what_is_left() {
        let w = watch(vec![proc(&[], &["K"])]);
        let left = [
            "kept-1-ab/".to_string(),
            "kept-1-ab/session.json".to_string(),
        ];
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &left);
        assert_eq!(outcome(&steps, "run-dir-cleaned"), Outcome::Fail);
        let detail = &steps
            .iter()
            .find(|s| s.name == "run-dir-cleaned")
            .unwrap()
            .detail;
        assert!(
            detail.contains("2 entr") && detail.contains("kept-1-ab/session.json"),
            "{detail}"
        );
    }

    #[test]
    fn a_list_of_paths_is_cut_at_twenty_and_says_how_many_more() {
        let many: Vec<String> = (0..25).map(|i| format!("f{i:02}")).collect();
        let text = named(&many);
        assert!(text.contains("f19") && !text.contains("f20"), "{text}");
        assert!(text.ends_with("and 5 more"), "{text}");
        assert_eq!(named(&many[..20]), many[..20].join(", "));
        let w = watch(vec![proc(&[], &["K"])]);
        let steps = judge(Exit::Code(0), &[good_post()], &w, &[], &many);
        let s = steps.iter().find(|s| s.name == "run-dir-cleaned").unwrap();
        assert!(s.detail.starts_with("25 entr"), "{}", s.detail);
        assert!(s.detail.ends_with("and 5 more"), "{}", s.detail);
    }

    fn st(sha: &str) -> FileState {
        FileState {
            mode: 0o600,
            sha: sha.into(),
        }
    }

    #[test]
    fn tree_diff_finds_missing_changed_and_extra_and_skips_app_writes() {
        let before: Tree = [
            ("a".to_string(), st("1")),
            ("b".to_string(), st("2")),
            ("app/log".to_string(), st("3")),
        ]
        .into();
        let after: Tree = [
            ("a".to_string(), st("1")),
            ("b".to_string(), st("9")),
            ("c".to_string(), st("4")),
            ("app/log".to_string(), st("8")),
            ("app/new".to_string(), st("5")),
        ]
        .into();
        let d = diff_trees(&before, &after, &["app/"]);
        assert_eq!(d.changed, ["b"]);
        assert_eq!(d.extra, ["c"]);
        assert!(d.missing.is_empty());
        let gone: Tree = [("a".to_string(), st("1"))].into();
        assert_eq!(diff_trees(&before, &gone, &["app/"]).missing, ["b"]);
        let mode: Tree = [
            (
                "a".to_string(),
                FileState {
                    mode: 0o644,
                    sha: "1".into(),
                },
            ),
            ("b".to_string(), st("2")),
        ]
        .into();
        assert_eq!(diff_trees(&before, &mode, &["app/"]).changed, ["a"]);
        assert!(diff_trees(&before, &before, &[]).is_empty());
    }

    fn pe<'a>(
        records: &'a [Recorded],
        hits: &'a [String],
        diff: &'a TreeDiff,
        before: &'a [Child],
        after: &'a [Child],
    ) -> PersistEvidence<'a> {
        PersistEvidence {
            setup: Exit::Code(0),
            app: Exit::Code(0),
            records,
            login_key_hits: hits,
            remove: Exit::Code(0),
            diff,
            children_before: before,
            children_after: after,
        }
    }

    fn child_post() -> Recorded {
        rec(
            "POST",
            "/v1/chat/completions",
            200,
            &[("authorization", "kn-****")],
            Some("key_1"),
        )
    }

    fn minted() -> Vec<Child> {
        vec![Child {
            id: "key_1".into(),
            label: "kenari-cli · kilo · h".into(),
            active: true,
        }]
    }

    #[test]
    fn a_clean_persistent_cycle_passes_every_step() {
        let d = TreeDiff::default();
        let steps = judge_persist(&pe(&[child_post()], &[], &d, &minted(), &[]));
        for name in [
            "setup",
            "plain-run",
            "child-key",
            "login-key-absent",
            "remove",
            "byte-identical",
            "revoked",
        ] {
            assert_eq!(outcome(&steps, name), Outcome::Pass, "{name}: {steps:#?}");
        }
    }

    #[test]
    fn a_plain_run_must_arrive_with_a_child_key_not_the_login_key() {
        let d = TreeDiff::default();
        let login = rec(
            "POST",
            "/v1/chat/completions",
            200,
            &[("authorization", "kn-****")],
            None,
        );
        let steps = judge_persist(&pe(&[login], &[], &d, &minted(), &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Fail);
        let none: [Recorded; 0] = [];
        let steps = judge_persist(&pe(&none, &[], &d, &minted(), &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Fail);
        let rejected = rec("POST", "/v1/chat/completions", 401, &[], Some("key_1"));
        let steps = judge_persist(&pe(&[rejected], &[], &d, &minted(), &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Fail);
    }

    #[test]
    fn the_request_that_minted_the_child_is_not_the_plain_run() {
        let d = TreeDiff::default();
        let mint = rec(
            "POST",
            "/v1/account/keys",
            201,
            &[("authorization", "kn-****")],
            None,
        );
        let both = [mint, child_post()];
        let steps = judge_persist(&pe(&both, &[], &d, &minted(), &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Pass, "{steps:#?}");
        // And a run that only minted, never sent anything, still fails.
        let mint = rec(
            "POST",
            "/v1/account/keys",
            201,
            &[("authorization", "kn-****")],
            None,
        );
        let only = [mint];
        let steps = judge_persist(&pe(&only, &[], &d, &minted(), &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Fail);
    }

    #[test]
    fn an_app_that_dislikes_the_fake_reply_but_sent_its_request_still_passes_the_plain_run() {
        let d = TreeDiff::default();
        let posts = [child_post()];
        let kids = minted();
        let mut e = pe(&posts, &[], &d, &kids, &[]);
        e.app = Exit::Code(1);
        let steps = judge_persist(&e);
        let s = steps.iter().find(|s| s.name == "plain-run").unwrap();
        assert_eq!(s.outcome, Outcome::Pass);
        assert!(s.detail.contains("status 1"), "{}", s.detail);
        e.app = Exit::TimedOut { seconds: 240 };
        assert_eq!(outcome(&judge_persist(&e), "plain-run"), Outcome::Fail);
        e.app = Exit::NoCode;
        assert_eq!(outcome(&judge_persist(&e), "plain-run"), Outcome::Fail);
    }

    #[test]
    fn the_login_key_in_a_file_fails() {
        let d = TreeDiff::default();
        let hits = vec![".config/kilo/auth.json".to_string()];
        let steps = judge_persist(&pe(&[child_post()], &hits, &d, &minted(), &[]));
        let s = steps.iter().find(|s| s.name == "login-key-absent").unwrap();
        assert_eq!(s.outcome, Outcome::Fail);
        assert!(s.detail.contains(".config/kilo/auth.json"));
    }

    #[test]
    fn a_tree_that_differs_in_many_places_names_twenty_of_them() {
        let d = TreeDiff {
            extra: (0..23).map(|i| format!("x{i:02}")).collect(),
            ..TreeDiff::default()
        };
        let steps = judge_persist(&pe(&[child_post()], &[], &d, &minted(), &[]));
        let s = steps.iter().find(|s| s.name == "byte-identical").unwrap();
        assert!(
            s.detail.contains("x19") && !s.detail.contains("x20"),
            "{}",
            s.detail
        );
        assert!(s.detail.ends_with("and 3 more"), "{}", s.detail);
    }

    #[test]
    fn a_failed_setup_or_remove_and_a_tree_that_differs_fail_their_steps() {
        let d = TreeDiff {
            missing: vec!["a".into()],
            changed: vec!["b".into()],
            extra: vec!["c".into()],
        };
        let posts = [child_post()];
        let mut e = pe(&posts, &[], &d, &[], &[]);
        e.setup = Exit::Code(1);
        e.remove = Exit::TimedOut { seconds: 60 };
        let steps = judge_persist(&e);
        assert_eq!(outcome(&steps, "setup"), Outcome::Fail);
        assert_eq!(outcome(&steps, "remove"), Outcome::Fail);
        let s = steps.iter().find(|s| s.name == "byte-identical").unwrap();
        assert_eq!(s.outcome, Outcome::Fail);
        for word in ["missing a", "changed b", "left behind c"] {
            assert!(s.detail.contains(word), "{}", s.detail);
        }
    }

    #[test]
    fn a_child_still_active_after_remove_fails_the_revoked_step() {
        let d = TreeDiff::default();
        let steps = judge_persist(&pe(&[child_post()], &[], &d, &minted(), &minted()));
        assert_eq!(outcome(&steps, "revoked"), Outcome::Fail);
    }

    #[test]
    fn no_child_ever_listed_means_none_was_minted_which_fails_the_child_key_step() {
        let d = TreeDiff::default();
        let steps = judge_persist(&pe(&[child_post()], &[], &d, &[], &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Fail);
        assert_eq!(outcome(&steps, "revoked"), Outcome::Fail);
    }

    #[test]
    fn the_request_must_come_from_one_of_the_listed_children() {
        let d = TreeDiff::default();
        let other = rec(
            "POST",
            "/v1/chat/completions",
            200,
            &[("authorization", "kn-****")],
            Some("key_77"),
        );
        let steps = judge_persist(&pe(&[other], &[], &d, &minted(), &[]));
        assert_eq!(outcome(&steps, "child-key"), Outcome::Fail);
    }

    #[test]
    fn env_only_policy_passes_when_stand_in_is_only_in_expected_env() {
        let mut p = proc(&[], &["KENARI_KEY_0123456789ABCDEF"]);
        p.launch_vars.insert("KENARI_KEY_0123456789ABCDEF".into());
        let w = watch(vec![p]);
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[BodyExpect {
                pointer: "/model",
                equals: "glm-5-2",
            }],
            os: "linux",
        });
        assert!(first_failure(&steps).is_none(), "{steps:#?}");
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Pass);
        assert_eq!(outcome(&steps, "run-dir-files"), Outcome::Pass);
        assert_eq!(outcome(&steps, "output"), Outcome::Pass);
        assert_eq!(outcome(&steps, "world-files"), Outcome::Pass);
        assert_eq!(outcome(&steps, "request-body"), Outcome::Pass);

        let w_fixed = watch(vec![proc(&[], &["COPILOT_PROVIDER_API_KEY"])]);
        let steps_fixed = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_fixed,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::Fixed(
                "COPILOT_PROVIDER_API_KEY",
            )),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        assert!(first_failure(&steps_fixed).is_none(), "{steps_fixed:#?}");
    }

    #[test]
    fn env_only_policy_fails_on_stand_in_leak_in_file_argv_output_world_or_wrong_env() {
        // Negative fixture 1: stand-in written to a run-dir file (e.g. kenari.patch.yml).
        let mut w_file = watch(vec![proc(&[], &["KENARI_KEY_0123456789ABCDEF"])]);
        w_file.files.insert(
            "kenari.patch.yml".into(),
            FileScan {
                key: false,
                tail: false,
                stand_in: true,
            },
        );
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_file,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        assert_eq!(outcome(&steps, "run-dir-files"), Outcome::Fail);

        // Negative fixture 2: stand-in only in a file and not in expected env fails both steps.
        let mut w_file_only = watch(vec![proc(&[], &[])]);
        w_file_only.files.insert(
            "kenari.patch.yml".into(),
            FileScan {
                key: false,
                tail: false,
                stand_in: true,
            },
        );
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_file_only,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Fail);
        assert_eq!(outcome(&steps, "run-dir-files"), Outcome::Fail);

        // Negative fixture 3: stand-in passed on argv.
        let mut p_argv = proc(&[], &["KENARI_KEY_0123456789ABCDEF"]);
        p_argv.stand_in_in_argv = true;
        let w_argv = watch(vec![p_argv]);
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_argv,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        assert_eq!(outcome(&steps, "env-argv"), Outcome::Fail);

        // Negative fixture 4: stand-in echoed into captured session output.
        let w_out = watch(vec![proc(&[], &["KENARI_KEY_0123456789ABCDEF"])]);
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_out,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::HasStandIn,
            body_expects: &[],
            os: "linux",
        });
        assert_eq!(outcome(&steps, "output"), Outcome::Fail);

        // Negative fixture 5: unreadable run.log fails output under EnvOnly.
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_out,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Unreadable("permission denied".into()),
            body_expects: &[],
            os: "linux",
        });
        let out_step = steps.iter().find(|s| s.name == "output").unwrap();
        assert_eq!(out_step.outcome, Outcome::Fail);
        assert!(
            out_step.detail.contains("permission denied"),
            "{}",
            out_step.detail
        );

        // Negative fixture 6: stand-in written to a file anywhere in the scratch world.
        let leaked_world = ["home/.dsh/history.log".to_string()];
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_out,
            world_hits: &[],
            world_stand_in_hits: &leaked_world,
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        let world_step = steps.iter().find(|s| s.name == "world-files").unwrap();
        assert_eq!(world_step.outcome, Outcome::Fail);
        assert!(
            world_step.detail.contains("home/.dsh/history.log"),
            "{}",
            world_step.detail
        );

        // Negative fixture 7: process inspection unavailable fails on Linux under EnvOnly (never
        // skips or blocks on Linux), and blocks only on macOS (never passes).
        let w_no_proc = WatchReport {
            proc_supported: false,
            ..WatchReport::default()
        };
        for os in ["linux", "windows"] {
            let steps = judge_launch(&LaunchEvidence {
                exit: Exit::Code(0),
                records: &[good_post()],
                watch: &w_no_proc,
                world_hits: &[],
                world_stand_in_hits: &[],
                world_unread: &[],
                run_dir_left: &[],
                stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
                output_scan: OutputScan::Clean,
                body_expects: &[],
                os,
            });
            assert_eq!(outcome(&steps, "stand-in"), Outcome::Fail, "{os}");
            assert_eq!(outcome(&steps, "env-argv"), Outcome::Fail, "{os}");
            assert!(first_failure(&steps).is_some(), "{os}");
        }
        let mac_steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_no_proc,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "macos",
        });
        assert_eq!(outcome(&mac_steps, "stand-in"), Outcome::Blocked);
        assert_eq!(outcome(&mac_steps, "env-argv"), Outcome::Blocked);
        assert!(first_failure(&mac_steps).is_none());
        assert_eq!(
            first_blocked(&mac_steps).map(|s| s.name.as_str()),
            Some("stand-in")
        );
        assert_eq!(outcome(&mac_steps, "run-dir-files"), Outcome::Pass);
        assert_eq!(outcome(&mac_steps, "output"), Outcome::Pass);
        assert_eq!(outcome(&mac_steps, "world-files"), Outcome::Pass);

        // Negative fixture 8: stand-in in an unexpected environment variable.
        let w_wrong_env = watch(vec![proc(&[], &["OPENAI_API_KEY"])]);
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_wrong_env,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::Fixed(
                "COPILOT_PROVIDER_API_KEY",
            )),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        assert_eq!(outcome(&steps, "stand-in"), Outcome::Fail);

        // Negative fixture 9: recorded request body misses expected field.
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_out,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &[],
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[BodyExpect {
                pointer: "/thinking/type",
                equals: "enabled",
            }],
            os: "linux",
        });
        assert_eq!(outcome(&steps, "request-body"), Outcome::Fail);

        // Negative fixture 10: unreadable or oversized world entry fails world-files under EnvOnly.
        let unread = ["home/.dsh/huge.bin (200000000 bytes, over 134217728-byte cap)".to_string()];
        let steps = judge_launch(&LaunchEvidence {
            exit: Exit::Code(0),
            records: &[good_post()],
            watch: &w_out,
            world_hits: &[],
            world_stand_in_hits: &[],
            world_unread: &unread,
            run_dir_left: &[],
            stand_in_policy: StandInPolicy::EnvOnly(ExpectedStandInEnv::LaunchVar),
            output_scan: OutputScan::Clean,
            body_expects: &[],
            os: "linux",
        });
        let world_step = steps.iter().find(|s| s.name == "world-files").unwrap();
        assert_eq!(world_step.outcome, Outcome::Fail);
        assert!(
            world_step.detail.contains("could not inspect")
                && world_step.detail.contains("home/.dsh/huge.bin"),
            "{}",
            world_step.detail
        );
    }
}
