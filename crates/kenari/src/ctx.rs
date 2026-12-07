//! What every command needs: resolved paths, the gateway, the credential store, and
//! the output helpers that honor `--quiet` and `--no-color`.

use std::io::IsTerminal;
use std::time::{SystemTime, UNIX_EPOCH};

use kenari_core::config::Config;
use kenari_core::credentials::{self, ApiKey, CredentialStore, KeySource, STORE_ENV};
use kenari_core::endpoint::Gateway;
use kenari_core::gateway::Client;
use kenari_core::paths::{EnvSource, Paths, RealEnv};
use kenari_core::redact::redact;
use kenari_core::Result;

use crate::i18n::t;

/// The one redaction boundary of everything the CLI prints (R36): the line, formatted,
/// with every key-shaped run replaced. `say!` and `sayerr!` both go through it, so a
/// command cannot print a key by forgetting to redact.
pub(crate) fn redacted_line(args: std::fmt::Arguments<'_>) -> String {
    redact(&args.to_string())
}

/// `println!` that does not panic when the reader went away (`kenari models | head`).
macro_rules! say {
    () => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout());
    }};
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "{}", $crate::ctx::redacted_line(format_args!($($arg)*)));
    }};
}

/// `eprintln!` with the same property.
macro_rules! sayerr {
    () => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr());
    }};
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "{}", $crate::ctx::redacted_line(format_args!($($arg)*)));
    }};
}

pub(crate) use say;
pub(crate) use sayerr;

/// Output policy: `--quiet`, and whether to color each stream.
#[derive(Debug, Clone, Copy)]
pub struct Out {
    pub quiet: bool,
    color_out: bool,
    color_err: bool,
}

impl Out {
    pub fn new(quiet: bool, no_color_flag: bool) -> Out {
        let allowed = !no_color_flag && color_allowed(&RealEnv);
        Out {
            quiet,
            color_out: allowed && std::io::stdout().is_terminal(),
            color_err: allowed && std::io::stderr().is_terminal(),
        }
    }

    /// `ok: <message>` on stdout. Silent with `--quiet`.
    pub fn ok(&self, message: &str) {
        if !self.quiet {
            say!(
                "{} {}",
                paint(self.color_out, GREEN, &t!("label.ok")),
                redact(message)
            );
        }
    }

    /// An informational line on stderr. Silent with `--quiet`.
    pub fn note(&self, message: &str) {
        if !self.quiet {
            sayerr!("{}", redact(message));
        }
    }

    /// `warning: <message>` on stderr. Not silenced by `--quiet`.
    pub fn warn(&self, message: &str) {
        sayerr!(
            "{} {}",
            paint(self.color_err, YELLOW, &t!("label.warning")),
            redact(message)
        );
    }

    /// The `error:` prefix for stderr.
    pub fn error_label(&self) -> String {
        paint(self.color_err, RED, &t!("label.error"))
    }

    /// A section label for human output on stdout.
    pub fn label(&self, text: &str) -> String {
        paint(self.color_out, BOLD, text)
    }
}

const GREEN: &str = "32";
const YELLOW: &str = "33";
const RED: &str = "31";
const BOLD: &str = "1";

fn paint(on: bool, code: &str, text: &str) -> String {
    if on {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

/// `NO_COLOR` (any non-empty value) and `TERM=dumb` turn color off.
fn color_allowed(env: &dyn EnvSource) -> bool {
    if env.var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    env.var("TERM").as_deref() != Some("dumb")
}

pub struct Ctx {
    pub paths: Paths,
    pub gateway: Gateway,
    pub out: Out,
}

impl Ctx {
    pub fn load(out: Out) -> Result<Ctx> {
        let env = RealEnv;
        let paths = Paths::resolve(&env)?;
        let allow_http = env.var("KENARI_ALLOW_HTTP").as_deref() == Some("1");
        let gateway = match env.var("KENARI_BASE_URL").filter(|v| !v.is_empty()) {
            Some(raw) => Gateway::parse(&raw, allow_http)?,
            None => Gateway::default_gateway(),
        };
        Ok(Ctx {
            paths,
            gateway,
            out,
        })
    }

    /// The config, or the defaults when there is no file. Its warnings are printed once
    /// per command, however many times the file is read: a first `run` reads it up to
    /// four times, and `configure` re-reads it under the lock on purpose (R49).
    pub fn load_config(&self) -> Result<Config> {
        match Config::load_with_warnings(&self.paths.config_file())? {
            Some(parsed) => {
                for warning in &parsed.warnings {
                    self.warn_once(warning);
                }
                Ok(parsed.config)
            }
            None => Ok(Config::default()),
        }
    }

    /// `warning: <message>` the first time this process says it, and nothing after.
    pub fn warn_once(&self, message: &str) {
        static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.iter().any(|m| m == message) {
            said.push(message.to_string());
            self.out.warn(message);
        }
    }

    pub fn var(&self, name: &str) -> Option<String> {
        RealEnv.var(name).filter(|v| !v.is_empty())
    }

    /// The store `login` writes to. `logout` does not use it: it clears every store
    /// ([`credentials::clear_all`]).
    pub fn credential_store(&self) -> Box<dyn CredentialStore> {
        credentials::default_store(&RealEnv, &self.paths)
    }

    /// Where the per-tool child keys are kept: the keychain when there is one, else a
    /// private file.
    pub fn child_secrets(&self) -> kenari_core::childkeys::ChildSecrets {
        kenari_core::childkeys::ChildSecrets::open(&RealEnv, &self.paths)
    }

    /// `KENARI_CREDENTIAL_STORE=file`: login writes the file and resolution skips the
    /// keychain. Logout still clears both stores.
    pub fn file_store_forced(&self) -> bool {
        self.var(STORE_ENV)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("file"))
    }

    /// The key and where it came from: env, keychain, then file.
    pub fn key(&self) -> Result<Option<(ApiKey, KeySource)>> {
        credentials::resolve_key(&RealEnv, &self.paths)
    }

    pub fn client(&self, key: Option<ApiKey>) -> Client {
        Client::new(self.gateway.clone(), key)
    }

    /// Where a key from `source` lives, for people.
    pub fn describe_source(&self, source: KeySource) -> String {
        describe_key_source(&self.paths, source)
    }
}

/// Where a key from `source` lives, for people.
pub fn describe_key_source(paths: &Paths, source: KeySource) -> String {
    match source {
        KeySource::Env => t!("key_source.env"),
        KeySource::Keychain => t!("key_source.keychain"),
        KeySource::File => t!("key_source.file", path = paths.credentials_file().display()),
    }
}

/// Epoch seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

pub fn stdin_is_tty() -> bool {
    std::io::stdin().is_terminal()
}

pub fn stdout_is_tty() -> bool {
    std::io::stdout().is_terminal()
}

pub fn stderr_is_tty() -> bool {
    std::io::stderr().is_terminal()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use kenari_core::paths::Os;

    use super::*;

    struct MapEnv(BTreeMap<&'static str, &'static str>);

    impl EnvSource for MapEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.0.get(name).map(|v| v.to_string())
        }
        fn home_dir(&self) -> Option<PathBuf> {
            None
        }
        fn os(&self) -> Os {
            Os::Linux
        }
    }

    fn env(pairs: &[(&'static str, &'static str)]) -> MapEnv {
        MapEnv(pairs.iter().copied().collect())
    }

    #[test]
    fn no_color_and_dumb_terminals_turn_color_off() {
        assert!(color_allowed(&env(&[])));
        assert!(!color_allowed(&env(&[("NO_COLOR", "1")])));
        assert!(color_allowed(&env(&[("NO_COLOR", "")])));
        assert!(!color_allowed(&env(&[("TERM", "dumb")])));
    }

    // R36: every line the CLI prints goes through `redacted_line`.
    #[test]
    fn a_printed_line_never_carries_a_key() {
        let line = redacted_line(format_args!("{} has {}", "x", "kn-testkey1234abcdWXYZ"));
        assert_eq!(line, "x has kn-****");
        assert_eq!(redacted_line(format_args!("kn-abcd…wxyz")), "kn-abcd…wxyz");
    }

    #[test]
    fn paint_is_plain_when_off() {
        assert_eq!(paint(false, GREEN, "ok:"), "ok:");
        assert_eq!(paint(true, GREEN, "ok:"), "\x1b[32mok:\x1b[0m");
    }
}
