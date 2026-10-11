//! Test support: a fake probe, catalog fixtures, and a way to build a launch context
//! and read a plan back the way the executor would apply it. Tests only.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kenari_core::catalog::parse_models_response;
use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_core::{Effort, ModelSpec};
use kenari_plan::{
    Arg, Choices, Detection, EnvValue, Harness, LaunchCx, LaunchPlan, Notice, NoticeLevel, Part,
    PlanError, Probe, ProbeOutput, SharedCx,
};
use kenari_plan::{FileState, UnreadReason};
use serde_json::{json, Value};

/// `crate::snapshot_json!`, comparing paths the same way on every system. The plans
/// these snapshots show are built on a fake machine laid out like a Linux one (`/home/u`), but
/// a Windows host joins its paths with `\` and JSON writes that as `\\`, so there the
/// separators are read as `/`, which is how the snapshots are stored.
#[macro_export]
macro_rules! snapshot_json {
    ($($arg:tt)*) => {{
        let mut settings = ::insta::Settings::clone_current();
        if cfg!(windows) {
            settings.add_filter(r"\\\\", "/");
        }
        settings.bind(|| {
            ::insta::assert_json_snapshot!($($arg)*);
        });
    }};
}

/// [`snapshot_json!`] for a snapshot that is text (`insta::assert_snapshot!`).
#[macro_export]
macro_rules! snapshot_text {
    ($($arg:tt)*) => {{
        let mut settings = ::insta::Settings::clone_current();
        if cfg!(windows) {
            settings.add_filter(r"\\\\", "/");
        }
        settings.bind(|| {
            ::insta::assert_snapshot!($($arg)*);
        });
    }};
}

/// Text with the canary's HOME written `<home>`. The text is JSON, which writes each
/// backslash of a Windows path twice, so the home is looked for in that spelling too.
pub trait MarkHome {
    fn mark_home(self, home: &str) -> String;
}

impl MarkHome for String {
    fn mark_home(self, home: &str) -> String {
        self.replace(&home.replace('\\', "\\\\"), "<home>")
            .replace(home, "<home>")
    }
}

/// Epoch seconds the tests run at, so sunset windows are the same on every day.
pub const NOW: i64 = 1_790_900_000;

const RICH: &str = include_str!("../../kenari-core/fixtures/catalog/rich.json");
const SPARSE: &str = include_str!("../../kenari-core/fixtures/catalog/sparse.json");
const LIVE: &str = include_str!("../../kenari-core/fixtures/catalog/live-2026-10-07.json");

/// `rich`, `sparse`, `bare`, `live` or `empty`, from the shared catalog fixtures.
///
/// `bare` is the sparse fixture as published: ids and nothing else, so no chat endpoint,
/// which makes every entry a model no harness may be given (R62). `sparse` is the same
/// with `glm-5-2` a chat model that publishes nothing more, which is what the tri-state
/// tests are about: no context, no modalities, no reasoning, and the protocols the
/// catalog parser infers for a chat model without the field. `mystery` stays as
/// published, a model that is not offered.
pub fn catalog(name: &str) -> Vec<ModelSpec> {
    let text = match name {
        "rich" => RICH,
        "sparse" | "bare" => SPARSE,
        "live" => LIVE,
        "empty" => return Vec::new(),
        other => panic!("no catalog fixture named {other}"),
    };
    let mut body: Value = serde_json::from_str(text).expect("fixture is JSON");
    if name == "sparse" {
        for model in body["data"].as_array_mut().expect("a data list") {
            if model["id"] == "glm-5-2" {
                model["endpoints"] = json!(["chat"]);
            }
        }
    }
    parse_models_response(&body).expect("fixture is a catalog")
}

/// A model with only the fields a test cares about: a chat model, with the protocols the
/// catalog parser infers for one that publishes none.
pub fn model(id: &str, efforts: Option<&[&str]>) -> ModelSpec {
    let mut spec: ModelSpec =
        serde_json::from_value(json!({"id": id, "endpoints": ["chat"]})).expect("a model");
    spec.protocols = kenari_core::catalog::infer_protocols(&spec);
    spec.protocols_inferred = true;
    spec.reasoning.efforts =
        efforts.map(|list| list.iter().map(|e| Effort((*e).to_string())).collect());
    spec
}

/// A machine as the probe sees it.
#[derive(Default)]
pub struct FakeProbe {
    pub home: PathBuf,
    pub env: BTreeMap<String, String>,
    pub binaries: BTreeMap<String, PathBuf>,
    pub files: BTreeMap<PathBuf, String>,
    /// The launch directory `Probe::cwd` reports (and `read_project_file` resolves against).
    pub cwd: Option<PathBuf>,
    /// `(program file name, args joined by a space)` to its output.
    pub outputs: BTreeMap<(String, String), String>,
    /// Every question asked, so a test can see what detection ran.
    pub asked: RefCell<Vec<String>>,
    /// Links: `Probe::canonicalize` of a path under a key is the same path under the value
    /// (the longest key that is a prefix wins), as `realpath` would resolve it.
    pub links: BTreeMap<PathBuf, PathBuf>,
    /// Files that exist and that the probe does not read (R82): `read_file` answers
    /// `Unread` for them, `exists` is true and `read_to_string` is `None`.
    pub unread: BTreeMap<PathBuf, UnreadReason>,
}

impl FakeProbe {
    pub fn new() -> FakeProbe {
        FakeProbe {
            home: PathBuf::from("/home/u"),
            cwd: Some(PathBuf::from("/work/proj")),
            ..FakeProbe::default()
        }
    }

    /// A probe whose HOME is the directory `home` (a canary's) and whose files are the small
    /// text files found under it, read from the disk now. What `detect` sees on a machine
    /// that a test will then apply a plan to.
    #[allow(dead_code)]
    pub fn over_home(home: &Path) -> FakeProbe {
        fn walk(dir: &Path, files: &mut BTreeMap<PathBuf, String>) {
            for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = item.path();
                if path.is_dir() {
                    walk(&path, files);
                } else if let Ok(text) = std::fs::read_to_string(&path) {
                    files.insert(path, text);
                }
            }
        }
        let mut probe = FakeProbe::new();
        probe.home = home.to_path_buf();
        walk(home, &mut probe.files);
        probe
    }

    pub fn with_binary(mut self, name: &str) -> FakeProbe {
        self.binaries
            .insert(name.to_string(), PathBuf::from(format!("/usr/bin/{name}")));
        self
    }

    pub fn with_env(mut self, name: &str, value: &str) -> FakeProbe {
        self.env.insert(name.to_string(), value.to_string());
        self
    }

    pub fn with_file(mut self, path: &str, text: &str) -> FakeProbe {
        self.files.insert(PathBuf::from(path), text.to_string());
        self
    }

    /// A file that exists and is not read, for `reason` (R82).
    #[allow(dead_code)]
    pub fn with_unread_file(mut self, path: &str, reason: UnreadReason) -> FakeProbe {
        self.unread.insert(PathBuf::from(path), reason);
        self
    }

    /// [`FakeProbe::with_unread_file`] inside the launch directory.
    #[allow(dead_code)]
    pub fn with_unread_project_file(mut self, rel: &str, reason: UnreadReason) -> FakeProbe {
        let cwd = self.cwd.clone().expect("a launch directory");
        self.unread.insert(cwd.join(rel), reason);
        self
    }

    /// A file inside the launch directory (`cwd` is `/work/proj` unless changed).
    #[allow(dead_code)] // for the harness modules that read project config
    pub fn with_project_file(mut self, rel: &str, text: &str) -> FakeProbe {
        let cwd = self.cwd.clone().expect("a launch directory");
        self.files.insert(cwd.join(rel), text.to_string());
        self
    }

    #[allow(dead_code)]
    pub fn with_cwd(mut self, cwd: &str) -> FakeProbe {
        self.cwd = Some(PathBuf::from(cwd));
        self
    }

    /// `link` is a symbolic link to `target`.
    #[allow(dead_code)]
    pub fn with_link(mut self, link: &str, target: &str) -> FakeProbe {
        self.links
            .insert(PathBuf::from(link), PathBuf::from(target));
        self
    }

    pub fn with_output(mut self, program: &str, args: &str, output: &str) -> FakeProbe {
        self.outputs
            .insert((program.to_string(), args.to_string()), output.to_string());
        self
    }
}

impl Probe for FakeProbe {
    fn which(&self, name: &str) -> Option<PathBuf> {
        self.asked.borrow_mut().push(format!("which {name}"));
        self.binaries.get(name).cloned()
    }

    fn output(&self, binary: &Path, args: &[&str], limit: usize) -> Option<ProbeOutput> {
        let name = binary.file_name()?.to_string_lossy().into_owned();
        let line = args.join(" ");
        self.asked.borrow_mut().push(format!("run {name} {line}"));
        let text = self.outputs.get(&(name, line))?;
        // Like the real probe: at most `limit` bytes are kept, and the cut is reported.
        if text.len() <= limit {
            return Some(ProbeOutput::complete(text.clone()));
        }
        let mut end = limit;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Some(ProbeOutput {
            text: text[..end].to_string(),
            truncated: true,
        })
    }

    fn exists(&self, path: &Path) -> bool {
        self.asked
            .borrow_mut()
            .push(format!("exists {}", posix(path)));
        // A directory exists when something is in it, as on a disk.
        self.files.contains_key(path)
            || self.unread.contains_key(path)
            || self.files.keys().any(|file| file.starts_with(path))
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        self.asked
            .borrow_mut()
            .push(format!("read {}", posix(path)));
        self.files.get(path).cloned()
    }

    fn read_file(&self, path: &Path) -> FileState {
        self.asked
            .borrow_mut()
            .push(format!("read {}", posix(path)));
        if let Some(reason) = self.unread.get(path) {
            return FileState::Unread(reason.clone());
        }
        match self.files.get(path) {
            Some(text) => FileState::Text(text.clone()),
            None => FileState::Absent,
        }
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned().filter(|v| !v.is_empty())
    }

    fn os(&self) -> Os {
        Os::Linux
    }

    fn cwd(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        self.asked
            .borrow_mut()
            .push(format!("canonicalize {}", posix(path)));
        let (link, target) = self
            .links
            .iter()
            .filter(|(link, _)| path.starts_with(link))
            .max_by_key(|(link, _)| link.components().count())?;
        Some(PathBuf::from(posix(
            target.join(path.strip_prefix(link).ok()?),
        )))
    }
}

/// A path of the fake machine written the way that machine writes it. The fake machine is a
/// Linux one (`/home/u`), but on a Windows host the joins the modules make put a `\` in
/// them; the questions the probe records and the real paths it answers with are read with
/// `/`, so a test says the same thing on every system.
pub fn posix(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().replace('\\', "/")
}

/// Everything a launch context borrows from, owned in one place.
pub struct World {
    pub gateway: Gateway,
    pub catalog: Vec<ModelSpec>,
    pub home: PathBuf,
    /// The launch directory (`SharedCx::cwd`).
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub choices: Choices,
    pub detection: Detection,
    pub trace: bool,
    /// `[defaults] attribution`: on unless a test turns it off.
    pub attribution: bool,
}

impl World {
    pub fn new(catalog: Vec<ModelSpec>) -> World {
        World {
            gateway: Gateway::default_gateway(),
            catalog,
            home: PathBuf::from("/home/u"),
            cwd: PathBuf::from("/work/proj"),
            env: BTreeMap::new(),
            choices: Choices::default(),
            detection: Detection {
                installed: true,
                binary: None,
                ..Detection::default()
            },
            trace: false,
            attribution: true,
        }
    }

    /// `[harness.<id>.roles]` as the CLI hands it over.
    pub fn roles(mut self, roles: Value) -> World {
        self.choices.options.insert("roles".to_string(), roles);
        self
    }

    pub fn env(mut self, name: &str, value: &str) -> World {
        self.env.insert(name.to_string(), value.to_string());
        self
    }

    pub fn detection(mut self, detection: Detection) -> World {
        self.detection = detection;
        self
    }

    pub fn extra(mut self, extra: Value) -> World {
        self.detection.extra = extra;
        self
    }

    pub fn shared(&self) -> SharedCx<'_> {
        SharedCx {
            gateway: &self.gateway,
            catalog: &self.catalog,
            now: NOW,
            os: Os::Linux,
            home: &self.home,
            cwd: &self.cwd,
            env: &self.env,
            choices: &self.choices,
            client: "kenari/0.1.0",
            attribution: self.attribution,
            key_env: TEST_KEY_ENV,
        }
    }

    /// The persistent install plan of `harness` holding the key the way `placement` says.
    #[allow(dead_code)] // for the persistent targets (docs/m4-platform.md)
    pub fn install(
        &self,
        harness: &dyn Harness,
        placement: kenari_plan::KeyPlacement,
    ) -> Result<kenari_plan::InstallPlan, PlanError> {
        harness.install(&kenari_plan::InstallCx {
            shared: self.shared(),
            detection: &self.detection,
            placement,
        })
    }

    /// This world at a different HOME, for a plan that will really be applied to one.
    #[allow(dead_code)]
    pub fn at_home(mut self, home: &Path) -> World {
        self.home = home.to_path_buf();
        self
    }

    pub fn launch(&self, harness: &dyn Harness, args: &[&str]) -> Result<LaunchPlan, PlanError> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        harness.launch(&LaunchCx {
            shared: self.shared(),
            detection: &self.detection,
            args: &args,
            trace: self.trace,
        })
    }

    /// The environment the harness would start with: this world's environment, the
    /// plan's removals, then its assignments, in the order the executor applies them.
    pub fn resolved_env(&self, plan: &LaunchPlan) -> BTreeMap<String, String> {
        let mut env = self.env.clone();
        for name in &plan.env_remove {
            env.remove(name);
        }
        for (name, value) in &plan.env_set {
            env.insert(name.clone(), render_env(value));
        }
        env
    }
}

impl World {
    /// The environment the child process really gets (R81): this world's environment
    /// without the legacy key names and without any inherited name shaped like a launch
    /// key variable, then the plan's removals and assignments, then the legacy names
    /// removed once more. It mirrors `kenari_exec::launch`, which this crate cannot
    /// call; the executor's own tests pin the original.
    pub fn child_env(&self, plan: &LaunchPlan) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = self
            .env
            .iter()
            .filter(|(name, _)| {
                !kenari_core::endpoint::LEGACY_KEY_ENVS.contains(&name.as_str())
                    && !kenari_core::endpoint::is_launch_key_env(name)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for name in &plan.env_remove {
            env.remove(name);
        }
        for (name, value) in &plan.env_set {
            env.insert(name.clone(), render_env(value));
        }
        for name in kenari_core::endpoint::LEGACY_KEY_ENVS {
            env.remove(*name);
        }
        env
    }
}

/// Stand-ins for the values only the executor knows, readable in assertions.
pub const ROUTER: &str = "http://127.0.0.1:9";
pub const TOKEN: &str = "capability";
/// The per-launch key variable name the testkit's `SharedCx` carries (R81): fixed so
/// snapshots stay stable, shaped like a real one (`kenari_core::endpoint::is_launch_key_env`).
pub const TEST_KEY_ENV: &str = "KENARI_KEY_0123456789ABCDEF";
pub const STAND_IN: &str = "stand-in-token";
pub const RUN_DIR: &str = "/run/kenari/1-ab";

/// A shadow home as assertions read it: `<shadow>` for the single one every harness had
/// before R63 (id `home`), `<shadow:ID>` for any other.
fn render_shadow(id: kenari_plan::ShadowId) -> String {
    match id.0 {
        "home" => "<shadow>".to_string(),
        other => format!("<shadow:{other}>"),
    }
}

fn render_part(part: &Part) -> String {
    match part {
        Part::Lit(text) => text.clone(),
        Part::TempPath(id) => format!("{RUN_DIR}/{}", id.0),
        Part::TempPathToml(id) => format!("{RUN_DIR}/{}", id.0),
        Part::ShadowPath(id) => render_shadow(*id),
        Part::RouterUrl { suffix } => format!("{ROUTER}{suffix}"),
        Part::RouterToken => TOKEN.to_string(),
        Part::StandIn => STAND_IN.to_string(),
    }
}

pub fn render_env(value: &EnvValue) -> String {
    match value {
        EnvValue::Lit(text) => text.clone(),
        EnvValue::Key => "<key>".to_string(),
        EnvValue::TempPath(id) => format!("{RUN_DIR}/{}", id.0),
        EnvValue::ShadowPath(id) => render_shadow(*id),
        EnvValue::RouterUrl { suffix } => format!("{ROUTER}{suffix}"),
        EnvValue::RouterToken => TOKEN.to_string(),
        EnvValue::StandIn => STAND_IN.to_string(),
        EnvValue::Concat(parts) => parts.iter().map(render_part).collect(),
    }
}

/// The arguments as the harness would receive them.
pub fn render_args(plan: &LaunchPlan) -> Vec<String> {
    plan.args
        .iter()
        .map(|arg| match arg {
            Arg::Lit(text) => text.clone(),
            Arg::TempPath(id) => format!("{RUN_DIR}/{}", id.0),
            Arg::ShadowPath(id) => render_shadow(*id),
            Arg::Concat(parts) => parts.iter().map(render_part).collect(),
        })
        .collect()
}

pub fn notice_texts(plan: &LaunchPlan, level: NoticeLevel) -> Vec<&str> {
    plan.notices
        .iter()
        .filter(|n: &&Notice| n.level == level)
        .map(|n| n.text.as_str())
        .collect()
}

pub fn all_notice_text(plan: &LaunchPlan) -> String {
    plan.notices
        .iter()
        .map(|n| n.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    // R82: the fake can plant a file that exists and is not read, and says so through
    // every question a detection can ask.
    #[test]
    fn an_unread_file_exists_and_has_no_text() {
        let probe = FakeProbe::new()
            .with_file("/home/u/.env", "A=1")
            .with_unread_file("/home/u/.op.env", UnreadReason::TooLarge { limit: 7 })
            .with_unread_project_file(".env", UnreadReason::PermissionDenied);
        let op = Path::new("/home/u/.op.env");
        assert!(probe.exists(op));
        assert_eq!(probe.read_to_string(op), None);
        assert_eq!(
            probe.read_file(op),
            FileState::Unread(UnreadReason::TooLarge { limit: 7 })
        );
        assert_eq!(
            probe.read_file(Path::new("/home/u/.env")),
            FileState::Text("A=1".into())
        );
        assert_eq!(
            probe.read_file(Path::new("/home/u/none")),
            FileState::Absent
        );
        assert_eq!(
            probe.read_project_file_state(Path::new(".env")),
            FileState::Unread(UnreadReason::PermissionDenied)
        );
        let mut detection = Detection::default();
        assert_eq!(detection.read(&probe, op), None);
        assert!(detection.refuse_if_unread(&[op], "references").is_err());
    }
}
