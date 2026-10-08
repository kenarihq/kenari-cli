//! Launch plans: strategies Env, Flags, Overlay, ShadowHome and Router (DESIGN.md
//! §5.1–§5.5). Everything lives for one process and is cleaned up after it.

use std::path::PathBuf;

use kenari_core::endpoint::{Protocol, UrlStyle};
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
    /// The launch's stand-in credential. See [`EnvValue::StandIn`]. Not allowed in an
    /// argument: a command line is visible to other local users (R67), so the executor
    /// refuses a stand-in on argv like the key.
    StandIn,
}

impl Part {
    /// The router's URL for `protocol` in `style`: the `suffix` the style adds to the
    /// origin (R90 item 4), so a module never writes a path by hand.
    pub fn router_url(protocol: Protocol, style: UrlStyle) -> Part {
        Part::RouterUrl {
            suffix: style.router_suffix(protocol),
        }
    }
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
    /// `http://127.0.0.1:<port>` of the router, plus `suffix` (e.g. `/v1`). The suffix
    /// comes from the module's [`UrlStyle`]: see [`EnvValue::router_url`].
    RouterUrl {
        suffix: &'static str,
    },
    /// The router capability token, for harnesses that can send a custom header.
    RouterToken,
    /// The launch's stand-in credential (R90): what a harness holds instead of the Kenari
    /// key. One per launch, shared by every variable (and [`Part::StandIn`]) that carries
    /// it. Valid only on the loopback interface against this launch's router, which
    /// attaches the real key when it forwards. Never equal to the Kenari key and never
    /// `kn-` shaped.
    StandIn,
    /// Several pieces joined into one value, for example the existing
    /// `ANTHROPIC_CUSTOM_HEADERS` lines plus a header that carries the router token.
    Concat(Vec<Part>),
}

impl EnvValue {
    /// The router's URL for `protocol` in `style` (R90 item 4). Root gives the bare
    /// router URL, V1 adds `/v1`, Full adds the whole endpoint path.
    pub fn router_url(protocol: Protocol, style: UrlStyle) -> EnvValue {
        EnvValue::RouterUrl {
            suffix: style.router_suffix(protocol),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TempFile {
    pub id: TempId,
    /// File name inside the per-process runtime dir, e.g. `settings.json`.
    pub name: String,
    /// May contain [`STAND_IN_PLACEHOLDER`] when a format cannot reference an env var;
    /// the executor substitutes the launch's stand-in and keeps the file 0600. Together
    /// with [`ShadowContent::Replace`] the only place the placeholder is filled in (R72).
    /// A launch plan must not contain [`crate::install::KEY_PLACEHOLDER`] (R90): the
    /// Kenari key never enters a harness's files. (While the R90 transition switch is
    /// on, `KEY_PLACEHOLDER` is still filled in, as `key_slots` declares.)
    pub contents: String,
    /// How many times the plan put the placeholder in `contents` (R73). The executor
    /// counts the occurrences before it substitutes anything and refuses the launch,
    /// before the run directory exists, when the count differs: a placeholder that
    /// arrived any other way (text copied from a user's or a project's file) would
    /// otherwise be turned into the key.
    pub key_slots: usize,
}

/// Where a launch plan wants the launch's stand-in credential inside a text it writes
/// (a temp file, a [`ShadowContent::Replace`] file, the value of a shadow edit, an
/// environment literal): a format that cannot reference an environment variable (Cline's
/// provider settings) carries the stand-in literally. The executor substitutes it, once
/// per launch, with the same value every [`EnvValue::StandIn`] gets. See
/// [`ROUTER_URL_PLACEHOLDER`] for where it is and is not filled in. It is refused on a
/// command line (R67). An occurrence copied in from a user's or a project's file can only
/// ever become the stand-in, which is no credential anywhere else.
pub const STAND_IN_PLACEHOLDER: &str = "{{kenari:stand-in}}";

/// Where a launch plan wants the router's address (`http://127.0.0.1:<port>`, no trailing
/// slash) inside a text. The port is only known once the router is up, so a file or a
/// literal that must hold the router's URL carries this and the module appends the path
/// the harness expects (`format!("{ROUTER_URL_PLACEHOLDER}/v1")`; see
/// [`router_url_placeholder`] for the suffix of a protocol and URL style).
///
/// Filled in, with [`STAND_IN_PLACEHOLDER`], in every text the plan writes itself: a
/// [`TempFile`]'s contents, a [`ShadowContent::Replace`] file, the string values of the
/// edits of a [`ShadowContent::Merge`] or [`ShadowContent::MergeBack`], a
/// [`ShadowContent::ShellAppend`], an [`EnvValue::Lit`], an [`Arg::Lit`] and the literal
/// parts of a composite value. Never in the user's own text that a merge starts from, and
/// a plan that uses it without a router is refused.
pub const ROUTER_URL_PLACEHOLDER: &str = "{{kenari:router-url}}";

/// [`ROUTER_URL_PLACEHOLDER`] and the suffix `style` adds for `protocol`: the text for a
/// file, the counterpart of [`EnvValue::router_url`].
pub fn router_url_placeholder(protocol: Protocol, style: UrlStyle) -> String {
    format!("{ROUTER_URL_PLACEHOLDER}{}", style.router_suffix(protocol))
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

/// The header the capability token travels in ([`CallerAuth::Capability`] and
/// [`CallerAuth::KenariCapability`]). The router never forwards it.
pub const CAPABILITY_HEADER: &str = "x-kenari-capability";

/// How the router knows a request comes from the harness of this launch (R90 item 1, R93).
///
/// The router attaches the Kenari key to a request only when the request has authenticated
/// itself in the way this says; the one exception is [`CallerAuth::None`], a documented
/// residual. A request the router sends to a native provider is never given the key, and a
/// Kenari credential (the key, the stand-in, the capability token) is never forwarded to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallerAuth {
    /// Any local process may use the router, and a request the router routes to Kenari
    /// is given the key without proof of who sent it. Only for a router harness that
    /// cannot send any authenticator on a Kenari route, and then with the reason in the
    /// module doc and as a local-user residual in DESIGN §8 (R93). Codex and Grok use
    /// [`CallerAuth::KenariCapability`] or [`CallerAuth::KenariStandIn`] instead.
    None,
    /// `X-Kenari-Capability: <token>` on every request but the warmup probe (Claude
    /// Code, which can send a custom header). The token is `EnvValue::RouterToken`.
    Capability,
    /// The request must carry the launch's stand-in (`EnvValue::StandIn`) as a Bearer
    /// token or in `x-api-key`, `api-key` or `x-goog-api-key`; the router replaces it
    /// with the Kenari key on the way out. The mode of every third-party harness.
    StandIn,
    /// [`CallerAuth::Capability`] for a router that also has a native upstream (R93):
    /// only a request the router routes to Kenari must carry the token. A native request
    /// carries the harness's own credentials, is not checked, and has the header stripped.
    /// Deliver the token with `EnvValue::RouterToken` in a variable the harness is told to
    /// copy into a header (Codex: `env_http_headers`), never on a command line.
    KenariCapability,
    /// [`CallerAuth::StandIn`] for a router that also has a native upstream (R93): only a
    /// request the router routes to Kenari must carry the stand-in. A native request that
    /// carries the stand-in is refused (it is a Kenari credential, and is never forwarded
    /// to a provider). For a harness whose credential for its Kenari routes is the
    /// stand-in (Grok with every slot on Kenari, `XAI_API_KEY`).
    KenariStandIn,
}

impl CallerAuth {
    /// Whether the executor must hand the harness the stand-in.
    pub fn uses_stand_in(self) -> bool {
        matches!(self, CallerAuth::StandIn | CallerAuth::KenariStandIn)
    }

    /// Whether the router issues a capability token for the harness.
    pub fn uses_capability(self) -> bool {
        matches!(self, CallerAuth::Capability | CallerAuth::KenariCapability)
    }
}

/// DESIGN.md §5.5. Every per-run launch has one (R90): the harness is pointed at the
/// router and holds only the stand-in, and the router alone attaches the Kenari key.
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
    /// Who may use the router. Replaces the old `capability_token` flag, which is
    /// [`CallerAuth::Capability`].
    pub caller_auth: CallerAuth,
    /// Log requests and responses locally (redacted) for `kenari trace`.
    pub trace: bool,
}

impl RouterSpec {
    /// The router of a third-party harness (R90): no native upstream, the `passthrough`
    /// hooks, every request forwarded to `kenari_base` (the gateway origin,
    /// `SharedCx::gateway.origin()`) with its path and query as received, callers
    /// authenticated by the launch's stand-in. `trace` is `LaunchCx::trace`.
    pub fn gateway(kenari_base: impl Into<String>, trace: bool) -> RouterSpec {
        RouterSpec {
            native_base: None,
            kenari_base: kenari_base.into(),
            hooks: "passthrough",
            hooks_config: serde_json::Value::Null,
            caller_auth: CallerAuth::StandIn,
            trace,
        }
    }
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
