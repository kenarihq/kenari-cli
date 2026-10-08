//! Launching a harness from a [`LaunchPlan`] (strategies Env, Flags, Overlay,
//! ShadowHome and Router; DESIGN.md §5). Ported from `supervisor.js` of the v2 Node CLI.
//!
//! When the plan has a router (`LaunchPlan::router`), it is started in this process
//! before the harness, `RouterUrl` and `RouterToken` values are resolved from it, and it
//! is shut down again once the harness has exited, on every path (see `router`).
//!
//! R90: on a per-run launch no harness process receives the Kenari key. The plan points the
//! harness at the router and hands it the launch's stand-in (`EnvValue::StandIn`,
//! `Part::StandIn`, `STAND_IN_PLACEHOLDER`); the router alone attaches the key when it
//! forwards. [`ENFORCE_KEY_BOUNDARY`] says whether the executor already refuses plans that
//! would hand the key over.
//!
//! Everything a launch creates lives in one per-process directory,
//! `<runtime>/<pid>-<random>` (mode 0700, see `rundir`), and is removed again on every
//! path out: normal exit, spawn failure, error, panic. The one exception is a session
//! file that could not be written back to the user's home: that is copied to
//! `<state>/recovery/<id>/` first, which no sweep ever touches (R10). A process killed
//! outright cannot clean up after itself, so the next launch sweeps directories whose
//! owner is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use kenari_core::credentials::ApiKey;
use kenari_core::fsx::{self, Mode};
use kenari_core::paths::{Os, Paths};
use kenari_core::{Error, Result};
use kenari_plan::{
    Arg, CallerAuth, Edit, EnvValue, LaunchPlan, NoticeLevel, Part, ShadowContent, ShadowId,
    TempId, KEY_PLACEHOLDER, ROUTER_URL_PLACEHOLDER, STAND_IN_PLACEHOLDER,
};

use crate::lock::Locks;
use crate::probe::{host_os, own_exclusions, process_env, resolve_program, without_key, Env};
use crate::shadow::Shadow;
use crate::store::file_err;

mod forward;
mod router;
mod rundir;

use forward::{exit_code, Forwarding};
pub use forward::{forwarded_signals, ForwardedSignal};
use router::RouterSession;
pub use router::{router_self_test, RouterInputs};
pub use rundir::sweep_stale;
use rundir::RunDir;

/// The run-dir entry of a shadow home is `shadow-<id>`; temp file names may not start
/// with it, so the two never meet.
const SHADOW_PREFIX: &str = "shadow-";

/// R90 TRANSITION SWITCH. While it is `false`, the executor still starts a launch plan that
/// hands the key to the harness (`EnvValue::Key`, `KEY_PLACEHOLDER`, `key_slots > 0`) or has
/// no router, so harness modules that have not moved to the stand-in yet keep compiling and
/// passing. When it is `true` such a plan is refused before the run directory exists
/// ([`check_key_boundary`]).
///
/// The harness branch flips it to `true` in the commit that moves the last module over, and
/// deletes it in the next one: see the `TRANSITION` markers in this crate (`launch.rs`,
/// `launch/tests.rs`, `launch/tests/legacy_key.rs`), which list everything that goes with it.
pub const ENFORCE_KEY_BOUNDARY: bool = false;

/// Run the plan's harness to completion and return its exit code. `key` is required
/// when the plan uses the Kenari key (`EnvValue::Key` or the key placeholder in a
/// file). Notices and warnings go to stderr, before the harness takes the terminal.
/// `router` is what a plan with a router needs from the caller (see [`RouterInputs`]);
/// pass the default for a plan without one.
pub fn launch(
    plan: &LaunchPlan,
    key: Option<&ApiKey>,
    paths: &Paths,
    router: &RouterInputs<'_>,
) -> Result<i32> {
    let env = process_env();
    let exclude = own_exclusions(&[paths.legacy_home.join("bin")]);
    let recovery = paths.state.join("recovery");
    let locks = paths.locks_dir();
    let host = Host {
        env: &env,
        os: host_os(),
        runtime: &paths.runtime,
        recovery: &recovery,
        locks: &locks,
        state: &paths.state,
        router: *router,
        exclude: &exclude,
        // TRANSITION (R90): becomes `true` and the field goes with the switch.
        enforce_key_boundary: ENFORCE_KEY_BOUNDARY,
    };
    launch_with(plan, key.map(ApiKey::expose), &host, &mut io::stderr())
}

/// Everything a launch reads from the machine, injected so tests do not touch the
/// real environment.
pub(crate) struct Host<'a> {
    pub env: &'a Env,
    pub os: Os,
    pub runtime: &'a Path,
    /// Where session files that could not be written back are kept.
    pub recovery: &'a Path,
    /// Where the lock files of a write-back are kept (R75).
    pub locks: &'a Path,
    /// `Paths::state`: effort records and trace files.
    pub state: &'a Path,
    pub router: RouterInputs<'a>,
    pub exclude: &'a [PathBuf],
    /// TRANSITION (R90): [`ENFORCE_KEY_BOUNDARY`], injected so a test can run both ways.
    pub enforce_key_boundary: bool,
}

pub(crate) fn launch_with(
    plan: &LaunchPlan,
    key: Option<&str>,
    host: &Host<'_>,
    diag: &mut dyn Write,
) -> Result<i32> {
    let who = host.router.harness_label(plan);
    // TRANSITION (R90): the condition goes, the call stays.
    if host.enforce_key_boundary {
        check_key_boundary(plan, &who)?;
    }
    check_stand_in_use(plan, &who)?;
    check_router_use(plan)?;
    check_argv_has_no_key(plan, key)?;
    if key.is_none() && plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key) {
        return Err(Error::LoginRequired);
    }
    // A router that forwards every request with the key cannot do anything without one.
    if key.is_none()
        && plan
            .router
            .as_ref()
            .is_some_and(|r| r.caller_auth == CallerAuth::StandIn)
    {
        return Err(Error::LoginRequired);
    }
    let temp_names = temp_names(plan)?;
    check_shadow_ids(plan)?;
    check_key_slots(plan)?;
    let program = resolve_program(&plan.program, host.env, host.os, host.exclude)?;
    // One stand-in per launch (R90), made before the router so the router can demand it
    // and shared by every variable, part and file that carries it.
    let stand_in = kenari_core::endpoint::new_stand_in()?;

    // The router comes up first: its port is only known now, and the files below may need
    // it. It is declared before the run directory and the shadow homes, so on an error
    // path they are removed first and the port is closed last; on the way out of a normal
    // run `finish` closes it before anything is written back.
    let mut router = match &plan.router {
        Some(spec) => Some(RouterSession::start(
            spec,
            key,
            &stand_in,
            &host.router,
            host.state,
        )?),
        None => None,
    };
    let fill = Fill {
        stand_in: &stand_in,
        router_url: router.as_ref().map(|r| r.url()),
    };

    let _ = sweep_stale(host.runtime);
    let run = RunDir::create(host.runtime)?;

    let mut temp_paths: BTreeMap<&'static str, PathBuf> = BTreeMap::new();
    for file in &plan.temp_files {
        let path = run.path().join(&temp_names[file.id.0]);
        let text = fill.text(&substitute_key(&file.contents, key)?);
        fsx::write_atomic(&path, text.as_bytes(), Mode::Private)?;
        temp_paths.insert(file.id.0, path);
    }
    // Every shadow is built in plan order. One that fails takes the run directory, and
    // with it the ones already built, away on return.
    let mut shadows: Vec<(ShadowId, Shadow)> = Vec::with_capacity(plan.shadows.len());
    for spec in &plan.shadows {
        let root = run.path().join(format!("{SHADOW_PREFIX}{}", spec.id.0));
        let spec = fill.shadow(spec);
        shadows.push((spec.id, Shadow::build_with_key(&spec, &root, key)?));
    }
    let resolver = Resolver {
        temp_paths: &temp_paths,
        shadows: shadows
            .iter()
            .map(|(id, shadow)| (id.0, shadow.path()))
            .collect(),
        router: router.as_ref().map(|r| (r.url(), r.token())),
        fill: &fill,
    };

    let mut args: Vec<OsString> = Vec::with_capacity(plan.args.len());
    for arg in &plan.args {
        args.push(match arg {
            Arg::Lit(s) => OsString::from(fill.text(s)),
            Arg::TempPath(id) => resolver.temp(*id)?.into(),
            Arg::ShadowPath(id) => resolver.shadow(*id)?.into(),
            Arg::Concat(parts) => resolver.concat(parts)?.into(),
        });
    }
    let mut env_set: Vec<(String, String)> = Vec::with_capacity(plan.env_set.len());
    for (name, value) in &plan.env_set {
        let text = match value {
            EnvValue::Lit(s) => fill.text(s),
            EnvValue::Key => key.ok_or(Error::LoginRequired)?.to_string(),
            EnvValue::TempPath(id) => resolver.temp(*id)?,
            EnvValue::ShadowPath(id) => resolver.shadow(*id)?,
            EnvValue::StandIn => stand_in.clone(),
            EnvValue::Concat(parts) => resolver.concat(parts)?,
            EnvValue::RouterUrl { suffix } => resolver.router_url(suffix)?,
            EnvValue::RouterToken => resolver.router_token()?.to_string(),
        };
        env_set.push((name.clone(), text));
    }

    // The inherited environment as it is, non-Unicode values included, minus the Kenari
    // key under any name (R35: the harness gets it only from an explicit `EnvValue::Key`,
    // never by inheritance), then the plan's removals, then its assignments.
    let inherited = without_key(host.env, key, host.os);
    let mut command = std::process::Command::new(&program);
    command.args(&args).env_clear().envs(&inherited);
    for name in &plan.env_remove {
        command.env_remove(name);
    }
    for (name, value) in &env_set {
        command.env(name, value);
    }
    // R81: whatever the plan did, the legacy names do not reach the child, so a reference
    // to one that a user wrote in a file the harness loads resolves to nothing.
    for name in kenari_core::endpoint::LEGACY_KEY_ENVS {
        command.env_remove(name);
    }

    for notice in &plan.notices {
        let label = match notice.level {
            NoticeLevel::Info => "note",
            NoticeLevel::Warning => "warning",
        };
        // R52: a notice can quote a configured value, and every printed line is redacted.
        let _ = writeln!(
            diag,
            "{label}: {}",
            kenari_core::redact::redact(&notice.text)
        );
    }
    if let Some(trace) = router.as_ref().and_then(|r| r.trace_file()) {
        let _ = writeln!(
            diag,
            "note: tracing requests (redacted) to {}",
            trace.display()
        );
    }
    let _ = diag.flush();

    // Handlers go in before the spawn: a signal in the gap would otherwise kill kenari
    // and leave the harness running without its parent.
    let forwarding = Forwarding::register()?;
    let mut child = command.spawn().map_err(|e| spawn_error(&program, &e))?;
    let waited = forwarding.run(&mut child);
    // The harness is gone: close the port first, so nothing outlives it, whatever
    // happens next.
    if let Some(router) = router.as_mut() {
        router.finish();
        // Said now that the harness has the terminal no more, not while it did (R49).
        for line in router.take_warnings() {
            let _ = writeln!(diag, "{line}");
        }
    }
    let status = waited.map_err(|e| {
        Error::msg(format!(
            "waiting for {} failed: {e}. Check whether it is still running (ps), then run the command again",
            program.display()
        ))
    })?;

    // Each home is written back on its own: what one cannot save never stops another
    // being saved, and its recovery copy sits under the home's own name, so two homes
    // that both have an `auth.json` never share a recovery file.
    let mut keep_home = false;
    for (id, shadow) in &shadows {
        let recovery = host.recovery.join(run.id()).join(id.0);
        let locks = Locks::for_shadow(host.locks, plan, *id);
        for outcome in shadow.write_back(&recovery, &locks) {
            if let Some(warning) = outcome.warning() {
                let _ = writeln!(diag, "warning: {warning}");
            }
            keep_home |= outcome.needs_the_home_kept();
        }
    }
    if keep_home {
        // The only copy of something is in there: it must survive this launch and every
        // later sweep.
        match run.keep() {
            Ok(kept) => {
                let _ = writeln!(
                    diag,
                    "warning: the session's temporary home is kept at {}",
                    kept.display()
                );
            }
            // Nothing was deleted: the directory is still at its own path.
            Err(failed) => {
                let _ = writeln!(
                    diag,
                    "warning: could not rename the session's temporary home ({}), so it stays where it is: {}",
                    failed.error,
                    failed.path.display()
                );
                if !failed.marked {
                    let _ = writeln!(
                        diag,
                        "warning: nothing could be written to mark it as one to keep either, so a later kenari may delete it. Copy what you need out of it now"
                    );
                }
            }
        }
    } else {
        drop(run);
    }
    Ok(exit_code(status))
}

fn spawn_error(program: &Path, e: &io::Error) -> Error {
    let shown = program.display();
    match e.kind() {
        io::ErrorKind::NotFound => Error::msg(format!(
            "could not start {shown}: it does not exist. Install it, then run: kenari doctor"
        )),
        io::ErrorKind::PermissionDenied => Error::msg(format!(
            "could not start {shown}: it is not allowed to run ({e}). Run: chmod +x {shown}, or reinstall it, then run: kenari doctor"
        )),
        _ => Error::msg(format!(
            "could not start {shown}: {e}. Run it by hand to see why, then run: kenari doctor"
        )),
    }
}

/// The plan, serialized once: every string a plan carries, wherever it sits (arguments,
/// environment, temp files, shadow files and their edits, notices). Used to look for text
/// a plan must not contain. A `LaunchPlan` is plain data and always serializes.
fn plan_text(plan: &LaunchPlan) -> String {
    serde_json::to_string(plan).expect("a LaunchPlan is plain data and always serializes")
}

/// TRANSITION (R90): the whole function, and its call, stay; only the `enforce` condition
/// around the call goes.
///
/// R90 item 5, the hard rule. A launch plan that would hand the Kenari key to the harness
/// process, or that has no router to attach it instead, is a bug in the harness module and
/// is refused before the run directory exists. The key is attached by the router alone.
/// `KEY_PLACEHOLDER` and `key_slots` remain for install plans (M4 persistent targets with
/// per-tool child keys); a launch plan carries neither.
fn check_key_boundary(plan: &LaunchPlan, who: &str) -> Result<()> {
    let refuse = |what: &str| {
        Err(Error::msg(format!(
            "kenari will not start {who}: its launch plan {what}. This is a bug in kenari, not in your setup: the Kenari key must never reach a tool's process (R90). Nothing was written or started. Please report it, naming {who}"
        )))
    };
    if plan.router.is_none() {
        return refuse("has no router, which is what holds the Kenari key for a run");
    }
    if plan.env_set.iter().any(|(_, v)| *v == EnvValue::Key) {
        return refuse("puts the Kenari key in an environment variable");
    }
    let temp_slots = plan.temp_files.iter().any(|f| f.key_slots > 0);
    let shadow_slots =
        plan.shadows.iter().flat_map(|s| &s.files).any(
            |f| matches!(&f.content, ShadowContent::Replace { key_slots, .. } if *key_slots > 0),
        );
    if temp_slots || shadow_slots {
        return refuse("declares places for the Kenari key in a file (key_slots)");
    }
    if plan_text(plan).contains(KEY_PLACEHOLDER) {
        return refuse("contains the Kenari key placeholder");
    }
    Ok(())
}

/// The launch's stand-in is no secret, but it is not for a command line either: other
/// local users read `ps` (R67), and the R67 refusal for the key applies to it too. And a
/// router that demands the stand-in is no use to a harness that is never given one. Both
/// are bugs in the harness module, refused before anything is created.
fn check_stand_in_use(plan: &LaunchPlan, who: &str) -> Result<()> {
    let on_argv = plan.args.iter().any(|arg| match arg {
        Arg::Lit(text) => text.contains(STAND_IN_PLACEHOLDER),
        Arg::Concat(parts) => parts.iter().any(|part| match part {
            Part::StandIn => true,
            Part::Lit(text) => text.contains(STAND_IN_PLACEHOLDER),
            _ => false,
        }),
        _ => false,
    });
    if on_argv {
        return Err(Error::msg(format!(
            "kenari will not start {who}: its launch plan puts the launch's stand-in credential on the command line, where any program on this machine can read it (`ps`). This is a bug in kenari, not in your setup. Nothing was written or started. Please report it, naming {who}"
        )));
    }
    let demands = plan
        .router
        .as_ref()
        .is_some_and(|r| r.caller_auth == CallerAuth::StandIn);
    if demands && !hands_over_stand_in(plan) {
        return Err(Error::msg(format!(
            "kenari will not start {who}: its router only answers callers that present the launch's stand-in credential, but its launch plan gives the tool none. This is a bug in kenari, not in your setup. Nothing was written or started. Please report it, naming {who}"
        )));
    }
    Ok(())
}

/// Whether anything in the plan carries the stand-in to the harness: a variable, a part of
/// a composite value, or the placeholder in any text the plan writes.
fn hands_over_stand_in(plan: &LaunchPlan) -> bool {
    plan.env_set.iter().any(|(_, v)| match v {
        EnvValue::StandIn => true,
        EnvValue::Concat(parts) => parts.iter().any(|p| matches!(p, Part::StandIn)),
        _ => false,
    }) || plan_text(plan).contains(STAND_IN_PLACEHOLDER)
}

/// A plan that reads the router's URL or token must also declare the router: nothing
/// else could supply them, and a plan like that is a harness module's bug, not
/// something to launch half configured.
fn check_router_use(plan: &LaunchPlan) -> Result<()> {
    let uses_router = plan.env_set.iter().any(|(_, v)| match v {
        EnvValue::RouterUrl { .. } | EnvValue::RouterToken => true,
        EnvValue::Concat(parts) => parts.iter().any(is_router_part),
        _ => false,
    }) || plan.args.iter().any(|a| match a {
        Arg::Concat(parts) => parts.iter().any(is_router_part),
        _ => false,
    }) || plan_text(plan).contains(ROUTER_URL_PLACEHOLDER);
    if uses_router && plan.router.is_none() {
        return Err(Error::msg(
            "the plan refers to the router's address or token but does not declare a router. This is a bug in the harness module: please report it",
        ));
    }
    Ok(())
}

/// R22 for launches: the key never goes on a command line, where any program on this
/// machine can read it (`ps`). Refused before anything is created or started, whether the
/// argument is the exact key (it need not look like one), anything key-shaped, or the
/// placeholder that would only be filled in somewhere else. The error says which argument
/// and never what it held.
fn check_argv_has_no_key(plan: &LaunchPlan, key: Option<&str>) -> Result<()> {
    let key = key.filter(|k| !k.is_empty() && *k != kenari_core::redact::REDACTED);
    let carries = |text: &str| {
        text.contains(KEY_PLACEHOLDER)
            || kenari_core::redact::redact(text) != text
            || key.is_some_and(|k| text.contains(k))
    };
    for (at, arg) in plan.args.iter().enumerate() {
        let text = match arg {
            Arg::Lit(text) => text.clone(),
            // Literal pieces side by side are one string, so a key cut in two is still
            // seen; a path or the router's address in between breaks the run.
            Arg::Concat(parts) => parts
                .iter()
                .map(|part| match part {
                    Part::Lit(text) => text.as_str(),
                    _ => "\u{0}",
                })
                .collect(),
            _ => continue,
        };
        if carries(&text) {
            return Err(Error::msg(format!(
                "the launch would put the Kenari key on the command line (argument {}), where any program on this machine can read it (`ps`), so kenari refuses. If you passed a value that looks like a key, remove it; the harness gets the key through its environment or a private file. Otherwise this is a bug in the harness module: please report it",
                at + 1
            )));
        }
    }
    Ok(())
}

fn is_router_part(part: &Part) -> bool {
    matches!(part, Part::RouterUrl { .. } | Part::RouterToken)
}

/// Temp file names are files directly inside the run dir; ids are unique.
fn temp_names(plan: &LaunchPlan) -> Result<BTreeMap<&'static str, String>> {
    let mut ids: BTreeMap<&'static str, String> = BTreeMap::new();
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for file in &plan.temp_files {
        let simple = !file.name.is_empty()
            && file.name != "."
            && file.name != ".."
            && !file
                .name
                .chars()
                .any(|c| std::path::is_separator(c) || c == '\0');
        if !simple || file.name.starts_with(SHADOW_PREFIX) {
            return Err(Error::msg(format!(
                "the plan names a temp file `{}`, which is not a plain file name",
                file.name
            )));
        }
        if ids.insert(file.id.0, file.name.clone()).is_some() || !names.insert(&file.name) {
            return Err(Error::msg(format!(
                "the plan defines the temp file `{}` twice",
                file.id.0
            )));
        }
    }
    Ok(ids)
}

/// Shadow ids are `[a-z0-9-]`, 1 to 32 characters, and unique: each names a directory.
fn check_shadow_ids(plan: &LaunchPlan) -> Result<()> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for spec in &plan.shadows {
        let id = spec.id.0;
        let plain = (1..=32).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !plain {
            return Err(Error::msg(format!(
                "the plan names a shadow home `{id}`, which is not a plain id (1 to 32 of a-z 0-9 -). This is a bug in the harness module: please report it"
            )));
        }
        if !seen.insert(id) {
            return Err(Error::msg(format!(
                "the plan defines the shadow home `{id}` twice. This is a bug in the harness module: please report it"
            )));
        }
    }
    Ok(())
}

struct Resolver<'a> {
    temp_paths: &'a BTreeMap<&'static str, PathBuf>,
    shadows: BTreeMap<&'static str, &'a Path>,
    /// The running router's URL and capability token, when the plan has one.
    router: Option<(&'a str, Option<&'a str>)>,
    /// What fills the stand-in and router-address placeholders of this launch.
    fill: &'a Fill<'a>,
}

impl Resolver<'_> {
    fn temp(&self, id: TempId) -> Result<String> {
        let path = self.temp_paths.get(id.0).ok_or_else(|| {
            Error::msg(format!(
                "the plan refers to the temp file `{}` but does not define it",
                id.0
            ))
        })?;
        utf8(path)
    }

    fn router_url(&self, suffix: &str) -> Result<String> {
        match self.router {
            Some((url, _)) => Ok(format!("{url}{suffix}")),
            None => Err(no_router()),
        }
    }

    fn router_token(&self) -> Result<&str> {
        match self.router {
            Some((_, Some(token))) => Ok(token),
            Some((_, None)) => Err(Error::msg(
                "the plan refers to the router's capability token but its router does not issue one (its caller_auth is not Capability). This is a bug in the harness module: please report it",
            )),
            None => Err(no_router()),
        }
    }

    /// Join the pieces of a composite value.
    fn concat(&self, parts: &[Part]) -> Result<String> {
        let mut text = String::new();
        for part in parts {
            match part {
                Part::Lit(s) => text.push_str(&self.fill.text(s)),
                Part::TempPath(id) => text.push_str(&self.temp(*id)?),
                Part::ShadowPath(id) => text.push_str(&self.shadow(*id)?),
                Part::TempPathToml(id) => {
                    text.push_str(&self.temp(*id)?.replace('\\', "\\\\").replace('"', "\\\""))
                }
                Part::RouterUrl { suffix } => text.push_str(&self.router_url(suffix)?),
                Part::RouterToken => text.push_str(self.router_token()?),
                Part::StandIn => text.push_str(self.fill.stand_in),
            }
        }
        Ok(text)
    }

    fn shadow(&self, id: ShadowId) -> Result<String> {
        match self.shadows.get(id.0) {
            Some(path) => utf8(path),
            None => Err(Error::msg(format!(
                "the plan refers to the shadow home `{}` but does not define one",
                id.0
            ))),
        }
    }
}

fn no_router() -> Error {
    Error::msg(
        "the plan refers to the router but does not declare one. This is a bug in the harness module: please report it",
    )
}

fn utf8(path: &Path) -> Result<String> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        file_err(
            path,
            "is not valid UTF-8, so a harness cannot be given it. Set a runtime directory with a plain name (XDG_RUNTIME_DIR), then run the command again",
        )
    })
}

/// `bytes` random bytes as `2 * bytes` hex characters.
fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| {
        Error::msg(format!(
            "the system random source failed ({e}). Check that /dev/urandom is readable, then run the command again"
        ))
    })?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// R73: the key goes only where the plan put the placeholder. Every temp file and every
/// [`kenari_plan::ShadowContent::Replace`] file says how many slots it holds, and the
/// text must hold exactly that many before anything is substituted. A placeholder that
/// got in any other way (a line copied out of a user's or a project's config) would
/// become the key in a file the harness may display or send on. Runs before the run
/// directory exists. The message names the file kenari wrote and never its text.
fn check_key_slots(plan: &LaunchPlan) -> Result<()> {
    for file in &plan.temp_files {
        check_slots(&file.name, &file.contents, file.key_slots)?;
    }
    for spec in &plan.shadows {
        for file in &spec.files {
            if let kenari_plan::ShadowContent::Replace {
                contents,
                key_slots,
            } = &file.content
            {
                check_slots(&file.rel.display().to_string(), contents, *key_slots)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn check_slots(name: &str, contents: &str, declared: usize) -> Result<()> {
    let found = kenari_plan::count_key_slots(contents);
    if found == declared {
        return Ok(());
    }
    Err(Error::msg(format!(
        "kenari will not start the program: the file it generated for {name} holds the key placeholder {found} time(s) where its plan declared {declared}, so text from one of your own files (a config or a project file) has reached it. Nothing was written or started. Remove the literal {} from that file, then run the command again",
        KEY_PLACEHOLDER
    )))
}

/// What the placeholders a plan writes stand for in this launch (R90): the stand-in
/// credential, and the router's address once the router is up. Applied to every text the
/// plan writes itself, never to the user's own text a merge starts from.
struct Fill<'a> {
    stand_in: &'a str,
    router_url: Option<&'a str>,
}

impl Fill<'_> {
    fn text(&self, text: &str) -> String {
        let text = text.replace(STAND_IN_PLACEHOLDER, self.stand_in);
        match self.router_url {
            Some(url) => text.replace(ROUTER_URL_PLACEHOLDER, url),
            // A plan that writes the address without a router is refused before this.
            None => text,
        }
    }

    fn json(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(s) => *s = self.text(s),
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| self.json(v)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|v| self.json(v)),
            _ => {}
        }
    }

    fn edit(&self, edit: &mut Edit) {
        match edit {
            Edit::Set { value, .. } | Edit::Merge { value, .. } | Edit::Upsert { value, .. } => {
                self.json(value)
            }
            Edit::Remove { .. } => {}
        }
    }

    /// The shadow spec with the placeholders filled in, in what the plan writes: the files
    /// it owns whole, the values of its edits and its shell lines. The text of a file a
    /// merge starts from is the user's own and is read later, so it is never touched, as
    /// for the key (R72).
    fn shadow(&self, spec: &kenari_plan::ShadowSpec) -> kenari_plan::ShadowSpec {
        let mut spec = spec.clone();
        for file in &mut spec.files {
            match &mut file.content {
                ShadowContent::Replace { contents, .. } => *contents = self.text(contents),
                ShadowContent::Merge { edits, .. } | ShadowContent::MergeBack { edits, .. } => {
                    edits.iter_mut().for_each(|e| self.edit(e))
                }
                ShadowContent::ShellAppend { append } => *append = self.text(append),
            }
        }
        spec
    }
}

/// Replace [`KEY_PLACEHOLDER`] with the key. A file that wants the key when there is
/// none is a login problem, not a silently broken config.
pub(crate) fn substitute_key(text: &str, key: Option<&str>) -> Result<String> {
    if !text.contains(KEY_PLACEHOLDER) {
        return Ok(text.to_string());
    }
    let key = key.ok_or(Error::LoginRequired)?;
    Ok(text.replace(KEY_PLACEHOLDER, key))
}

#[cfg(test)]
mod tests;
