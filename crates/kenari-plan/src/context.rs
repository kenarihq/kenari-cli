use std::collections::BTreeMap;
use std::path::Path;

use kenari_core::catalog;
use kenari_core::endpoint::Gateway;
use kenari_core::paths::Os;
use kenari_core::{Effort, ModelSpec, Preset};

use crate::Detection;

/// What the user chose for this run, resolved from flags > profile > `[harness.<id>]`
/// > `[defaults]` by the CLI before any harness sees it.
#[derive(Debug, Clone, Default)]
pub struct Choices {
    /// A Kenari model id (no `kenari/` prefix), already checked against the catalog.
    pub model: Option<String>,
    pub small_model: Option<String>,
    pub preset: Preset,
    pub effort: Option<Effort>,
    /// `effort` was typed on the command line for this run (`--effort`), not read from
    /// the saved config (R80). A harness that cannot express an explicit level refuses
    /// the launch; for a saved default it says so and leaves the level out.
    pub effort_explicit: bool,
    /// The raw `[harness.<id>]` table. The CLI validates it against the harness's
    /// `OptionSchema` (`Harness::validate_options`) before any plan is built, so a
    /// harness sees only keys it declared.
    pub options: BTreeMap<String, serde_json::Value>,
}

/// Everything a harness may know. Plain data: the environment and home directory are
/// snapshots taken by the executor, so plans are reproducible in tests.
pub struct SharedCx<'a> {
    pub gateway: &'a Gateway,
    pub catalog: &'a [ModelSpec],
    /// Epoch seconds.
    pub now: i64,
    pub os: Os,
    pub home: &'a Path,
    /// The directory the harness is launched in (the process's working directory), so a
    /// module can say where a project-level file lives. To *read* one during detection
    /// use [`Probe::read_project_file`](crate::Probe::read_project_file), which resolves
    /// against the same directory without any I/O in `launch`.
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub choices: &'a Choices,
    /// `kenari/<version>`.
    pub client: &'a str,
    /// `[defaults] attribution`. When false, no `X-Kenari-Client` header anywhere.
    pub attribution: bool,
    /// The name of the environment variable that carries the Kenari key in this launch
    /// (R81): `KENARI_KEY_` and 16 random uppercase hex characters, new for every launch
    /// (`kenari_core::endpoint::new_key_env`). A harness uses it in every reference it
    /// writes (`{env:NAME}`, `$NAME`, `${NAME}`, `key_env`, `envKey`, `api_key_env_var`,
    /// `apiKeyEnv`, `env: [NAME]`) and in the `.env(name, EnvValue::Key)` assignment,
    /// never the `KEY_ENV` constant. The executor removes `KENARI_API_KEY` from the
    /// child environment, so a reference a user wrote to that name resolves to nothing.
    pub key_env: &'a str,
}

impl<'a> SharedCx<'a> {
    /// The models this harness should be given, preset applied, catalog order kept.
    pub fn models(&self) -> Vec<&'a ModelSpec> {
        catalog::select(self.catalog, &self.choices.preset, self.now)
    }

    pub fn model(&self, id: &str) -> Option<&'a ModelSpec> {
        self.catalog.iter().find(|m| m.id == id)
    }

    pub fn chosen_model(&self) -> Option<&'a ModelSpec> {
        self.choices.model.as_deref().and_then(|id| self.model(id))
    }

    pub fn chosen_small_model(&self) -> Option<&'a ModelSpec> {
        self.choices
            .small_model
            .as_deref()
            .and_then(|id| self.model(id))
    }

    /// `X-Kenari-Client: kenari/0.1.0 opencode/1.18.35`. Empty when attribution is off.
    /// DESIGN.md §10 and §12.4.
    pub fn attribution_headers(
        &self,
        harness_id: &str,
        detection: &Detection,
    ) -> Vec<(String, String)> {
        if !self.attribution {
            return Vec::new();
        }
        let harness = match &detection.version {
            Some(v) => format!("{harness_id}/{v}"),
            None => harness_id.to_string(),
        };
        vec![(
            "X-Kenari-Client".to_string(),
            format!("{} {harness}", self.client),
        )]
    }

    pub fn env(&self, name: &str) -> Option<&'a str> {
        self.env
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }
}

pub struct LaunchCx<'a> {
    pub shared: SharedCx<'a>,
    pub detection: &'a Detection,
    /// Arguments after the harness name, passed through untouched unless the harness
    /// must reject an unsafe override (as Codex does today).
    pub args: &'a [String],
    /// `kenari trace`: the plan should include the router so requests are logged.
    pub trace: bool,
}

impl LaunchCx<'_> {
    /// The router every per-run launch has (R90): `RouterSpec::gateway` with the gateway
    /// origin and this run's `--trace`. A module sets `plan.router = Some(cx.router_spec())`
    /// and points its endpoint at `EnvValue::router_url(protocol, style)`.
    pub fn router_spec(&self) -> crate::RouterSpec {
        crate::RouterSpec::gateway(self.shared.gateway.origin(), self.trace)
    }
}

pub struct InstallCx<'a> {
    pub shared: SharedCx<'a>,
    pub detection: &'a Detection,
    /// How the key reaches this target in this run, chosen by the CLI from the module's
    /// own [`Harness::key_placements`](crate::Harness::key_placements) and the person's
    /// consent (docs/m4-spec.md D2). `Literal` means the person agreed to a plain-text copy
    /// of the child key in the target's file; `Paste` that the key is shown once for the
    /// person to paste; `Env` that the target reads a variable. A module renders exactly
    /// this and nothing else: it never writes a copy the person did not agree to.
    pub placement: crate::KeyPlacement,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use kenari_core::endpoint::{Gateway, Protocol, UrlStyle};

    use super::*;
    use crate::{CallerAuth, EnvValue, Part};

    // R90 item 1 and 4: what every module builds. The router forwards to the gateway
    // origin, takes no native upstream, and authenticates callers by the launch's stand-in;
    // `--trace` is the plan's trace flag; the endpoint suffix is what the style adds.
    #[test]
    fn a_module_builds_its_router_and_endpoints_from_the_context() {
        let gateway = Gateway::parse("https://kenari.id/", false).unwrap();
        let choices = Choices::default();
        let env = BTreeMap::new();
        let detection = Detection::default();
        let shared = SharedCx {
            gateway: &gateway,
            catalog: &[],
            now: 0,
            os: kenari_core::paths::Os::Linux,
            home: Path::new("/home/u"),
            cwd: Path::new("/work"),
            env: &env,
            choices: &choices,
            client: "kenari/0.1.0",
            attribution: true,
            key_env: "KENARI_KEY_0123456789ABCDEF",
        };
        let cx = LaunchCx {
            shared,
            detection: &detection,
            args: &[],
            trace: true,
        };
        let spec = cx.router_spec();
        assert_eq!(spec.kenari_base, "https://kenari.id");
        assert_eq!(spec.native_base, None);
        assert_eq!(spec.hooks, "passthrough");
        assert_eq!(spec.caller_auth, CallerAuth::StandIn);
        assert!(spec.trace);

        assert_eq!(
            EnvValue::router_url(Protocol::OpenAiChat, UrlStyle::V1),
            EnvValue::RouterUrl { suffix: "/v1" }
        );
        assert_eq!(
            Part::router_url(Protocol::AnthropicMessages, UrlStyle::Root),
            Part::RouterUrl { suffix: "" }
        );
        assert_eq!(
            crate::router_url_placeholder(Protocol::OpenAiResponses, UrlStyle::Full),
            "{{kenari:router-url}}/v1/responses"
        );
    }
}
