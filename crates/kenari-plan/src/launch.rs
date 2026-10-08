//! Launch plans: strategies Env, Flags, Overlay, ShadowHome and Router (DESIGN.md
//! §5.1–§5.5). Everything lives for one process and is cleaned up after it.

use std::path::PathBuf;

use serde::Serialize;

use crate::install::{Edit, Format};

/// Names a temp file inside one plan, so args and env can point at its path before
/// the executor has created it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct TempId(pub &'static str);

/// Names a shadow home inside one plan, so args and env can point at its path before
/// the executor has built it. Lowercase letters, digits and `-`, unique in the plan; it
/// also names the directory (`shadow-<id>`) inside the per-process runtime dir and the
/// recovery directory for a file that could not be written back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct ShadowId(pub &'static str);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum Program {
    /// Resolved by detection. Preferred.
    Path(PathBuf),
    /// Resolved on PATH by the launcher, skipping kenari's own shims.
    Name(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum Arg {
    Lit(String),
    /// The absolute path of a temp file in this plan.
    TempPath(TempId),
    /// The absolute path of one of the plan's shadow homes.
    ShadowPath(ShadowId),
    /// One argument made of several pieces, for values that carry a path or the router
    /// URL inside a larger string, such as Codex's `-c model_catalog_json="<path>"`.
    Concat(Vec<Part>),
}

/// One piece of a composite [`Arg`] or [`EnvValue`]. Pieces are joined with nothing
/// between them, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum Part {
    Lit(String),
    /// The absolute path of a temp file in this plan.
    TempPath(TempId),
    /// The absolute path of one of the plan's shadow homes.
    ShadowPath(ShadowId),
    /// The same path, escaped for the inside of a TOML basic string (backslash and
    /// double quote), so `format!("key=\"{path}\"")` stays valid TOML on Windows.
    TempPathToml(TempId),
    /// `http://127.0.0.1:<port>` of the router, plus `suffix`. See [`EnvValue::RouterUrl`].
    RouterUrl {
        suffix: &'static str,
    },
    /// The router capability token. See [`EnvValue::RouterToken`].
    RouterToken,
}

/// A value for a child environment variable. The key itself never appears in a plan:
/// `Key` is substituted by the executor, so plans can be printed and snapshotted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum EnvValue {
    Lit(String),
    /// The Kenari key.
    Key,
    TempPath(TempId),
    /// The absolute path of one of the plan's shadow homes.
    ShadowPath(ShadowId),
    /// `http://127.0.0.1:<port>` of the router, plus `suffix` (e.g. `/v1`).
    RouterUrl {
        suffix: &'static str,
    },
    /// The router capability token, for harnesses that can send a custom header.
    RouterToken,
    /// A random stand-in credential for tools that insist on their own key. Never
    /// equal to the Kenari key; the router swaps it on the way out.
    StandIn,
    /// Several pieces joined into one value, for example the existing
    /// `ANTHROPIC_CUSTOM_HEADERS` lines plus a header that carries the router token.
    Concat(Vec<Part>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TempFile {
    pub id: TempId,
    /// File name inside the per-process runtime dir, e.g. `settings.json`.
    pub name: String,
    /// May contain [`crate::install::KEY_PLACEHOLDER`] when a format cannot reference
    /// an env var; the executor substitutes it and keeps the file 0600. Together with
    /// [`ShadowContent::Replace`] the only place the placeholder is filled in (R72).
    pub contents: String,
    /// How many times the plan put the placeholder in `contents` (R73). The executor
    /// counts the occurrences before it substitutes anything and refuses the launch,
    /// before the run directory exists, when the count differs: a placeholder that
    /// arrived any other way (text copied from a user's or a project's file) would
    /// otherwise be turned into the key.
    pub key_slots: usize,
}

/// How many times [`crate::install::KEY_PLACEHOLDER`] occurs in `text`. What a plan
/// declares as `key_slots` and what the executor counts before it substitutes.
pub fn count_key_slots(text: &str) -> usize {
    text.matches(crate::install::KEY_PLACEHOLDER).count()
}

/// DESIGN.md §5.4: a mirror of the harness's real home made of links, with only
/// `files` replaced. A plan may have several (R63): each is built, written back and
/// removed on its own, and told apart by its [`ShadowId`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShadowSpec {
    /// What `Arg::ShadowPath`, `EnvValue::ShadowPath` and `Part::ShadowPath` refer to.
    pub id: ShadowId,
    /// The real directory being mirrored, e.g. `~/.pi/agent`. May not exist yet.
    pub real: PathBuf,
    pub files: Vec<ShadowFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShadowFile {
    /// Relative to the home, e.g. `models.json` or `config/custom_providers/kenari.json`.
    pub rel: PathBuf,
    pub content: ShadowContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum ShadowContent {
    /// Write exactly this, with [`crate::install::KEY_PLACEHOLDER`] filled in. Use for
    /// files kenari owns entirely. `key_slots` is how many placeholders the plan put in
    /// `contents`; the executor refuses the launch when it finds another number (R73).
    Replace { contents: String, key_slots: usize },
    /// Parse the user's real file (or start empty when it is missing), apply `edits`,
    /// write the result. Comments may be lost: this is a temporary copy. The key
    /// placeholder is not filled in (R72): the text is the user's own.
    Merge { format: Format, edits: Vec<Edit> },
    /// [`ShadowContent::Merge`], and what the session saves in the file is kept. A harness
    /// that saves its own state in a file kenari also edits (a login, a key typed into a
    /// dialog, a refreshed token) would otherwise lose it, because an owned file is never
    /// copied back as it is: it holds the Kenari edits. After the session, what the harness
    /// changed in its copy, compared with the text kenari wrote, is applied to the real
    /// file, which keeps everything kenari removed or did not touch. Only when the real
    /// file is unchanged since launch, else the session's version is saved beside it as a
    /// conflict copy (R10). The real file is rewritten from its parsed form, so comments in
    /// it are lost, as in the copy. The key placeholder is not filled in (R72).
    MergeBack { format: Format, edits: Vec<Edit> },
    /// Crush's `crushrc` is a Bash script: write `source <real file>` (when it exists)
    /// followed by `append`. The key placeholder is not filled in (R72).
    ShellAppend { append: String },
}

/// A locking convention the harness itself follows for one file of a shadow home (R75).
/// Kenari takes its own lock around a write-back; where the harness's native writers
/// use another lock for the same file, the plan names it and the executor takes it too
/// (after its own), with a bounded wait, so a save the harness makes in another session
/// is never overwritten half way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NativeLock {
    /// The shadow home the file belongs to.
    pub shadow: ShadowId,
    /// The file, relative to the home, as in [`ShadowFile::rel`].
    pub rel: PathBuf,
    pub convention: LockConvention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum LockConvention {
    /// npm `proper-lockfile` with `realpath: false`: the lock is the directory
    /// `<real path of the file>.lock`, created with `mkdir`, which fails with
    /// `EEXIST` while somebody holds it. A holder keeps it alive by touching the
    /// directory's mtime, so a lock whose mtime is older than `stale_ms` is dead and is
    /// removed. Whoever cannot take it waits and retries for at most `wait_ms`.
    ProperLockfile { stale_ms: u64, wait_ms: u64 },
    /// An advisory `flock` on the file's sibling `<file>.lock` (Hermes's `.env.lock`:
    /// `hermes_cli/config.py::_env_write_lock` over `hermes_cli/auth.py::_file_lock`,
    /// which opens `<name>.lock` with `a+`, takes `flock(LOCK_EX | LOCK_NB)` and retries
    /// every 50 ms for 15 s). The lock file is never removed: its owner is the open file
    /// description, not the name. Whoever cannot take it waits for at most `wait_ms`.
    SiblingFlock { wait_ms: u64 },
}

/// DESIGN.md §5.5. Present only when the harness needs mixed routing, catalog
/// rewriting, or `kenari trace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouterSpec {
    /// Where non-Kenari requests go (Anthropic, OpenAI, xAI, ChatGPT backend), or
    /// None when every request is Kenari's.
    pub native_base: Option<String>,
    /// Gateway base the router forwards Kenari requests to.
    pub kenari_base: String,
    /// The router hook set, by id (`claude`, `codex`, `grok`, `passthrough`), plus its
    /// serialized configuration. Resolved by `kenari-router`.
    pub hooks: &'static str,
    pub hooks_config: serde_json::Value,
    /// Require `X-Kenari-Capability: <token>` on every request.
    pub capability_token: bool,
    /// Log requests and responses locally (redacted) for `kenari trace`.
    pub trace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoticeLevel {
    Info,
    Warning,
}

/// Printed to stderr before the harness takes the terminal, never after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notice {
    pub level: NoticeLevel,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchPlan {
    pub program: Program,
    pub args: Vec<Arg>,
    pub env_set: Vec<(String, EnvValue)>,
    pub env_remove: Vec<String>,
    pub temp_files: Vec<TempFile>,
    /// Every shadow home this launch needs, in build order (R63).
    pub shadows: Vec<ShadowSpec>,
    /// The harness's own lock conventions for files in those homes, taken around the
    /// write-back of each (R75). Left out of a printed plan when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub native_locks: Vec<NativeLock>,
    pub router: Option<RouterSpec>,
    pub notices: Vec<Notice>,
}

impl LaunchPlan {
    pub fn new(program: Program) -> LaunchPlan {
        LaunchPlan {
            program,
            args: Vec::new(),
            env_set: Vec::new(),
            env_remove: Vec::new(),
            temp_files: Vec::new(),
            shadows: Vec::new(),
            native_locks: Vec::new(),
            router: None,
            notices: Vec::new(),
        }
    }

    pub fn arg(mut self, value: impl Into<String>) -> Self {
        self.args.push(Arg::Lit(value.into()));
        self
    }

    pub fn args<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args
            .extend(values.into_iter().map(|v| Arg::Lit(v.into())));
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: EnvValue) -> Self {
        self.env_set.push((name.into(), value));
        self
    }

    pub fn env_lit(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env(name, EnvValue::Lit(value.into()))
    }

    pub fn unset(mut self, name: impl Into<String>) -> Self {
        self.env_remove.push(name.into());
        self
    }

    pub fn temp(
        mut self,
        id: TempId,
        name: impl Into<String>,
        contents: impl Into<String>,
        key_slots: usize,
    ) -> Self {
        self.temp_files.push(TempFile {
            id,
            name: name.into(),
            contents: contents.into(),
            key_slots,
        });
        self
    }

    pub fn shadow(mut self, spec: ShadowSpec) -> Self {
        self.shadows.push(spec);
        self
    }

    /// Declare the harness's own lock for `rel` in the shadow home `shadow` (R75).
    pub fn native_lock(
        mut self,
        shadow: ShadowId,
        rel: impl Into<PathBuf>,
        convention: LockConvention,
    ) -> Self {
        self.native_locks.push(NativeLock {
            shadow,
            rel: rel.into(),
            convention,
        });
        self
    }

    /// The shadow home with this id, if the plan has it.
    pub fn shadow_spec(&self, id: ShadowId) -> Option<&ShadowSpec> {
        self.shadows.iter().find(|s| s.id == id)
    }

    pub fn notice(mut self, level: NoticeLevel, text: impl Into<String>) -> Self {
        self.notices.push(Notice {
            level,
            text: text.into(),
        });
        self
    }
}
