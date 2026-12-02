//! Tools kenari knows by name and cannot route (docs/m5-spec.md D1, DESIGN.md §13). They are
//! in the registry so that `kenari <id>`, `kenari setup <id>` and `kenari harnesses` can say in
//! one line why there is nothing to do and what to use instead, and not "unknown command".
//!
//! An entry here has **no strategy**: it cannot be launched, installed or shimmed, and no key is
//! ever made for it. Its [`Meta`] carries the reason (`unsupported_reason`) and the supported
//! alternative (`alternative`), which the command line prints.
//!
//! # What each reason rests on (read 2026-10-10)
//!
//! | Entry | Reason | Source |
//! |---|---|---|
//! | Gemini CLI | speaks only Google's Gemini API (Google sign-in, a Gemini API key, Vertex AI) | <https://geminicli.com/docs/get-started/authentication/> lists those three and no other protocol |
//! | Cursor CLI | no bring-your-own-key: `agent login` (a Cursor account) or `CURSOR_API_KEY` (a Cursor dashboard key) | <https://cursor.com/docs/cli/reference/authentication>; Cursor staff, 2026-01-17, on the forum thread <https://forum.cursor.com/t/can-i-use-provider-api-keys-with-cursor-cli-agent/149158> |
//! | Windsurf / Devin Desktop | no custom endpoint: the docs index (<https://docs.devin.ai/_llms/en/desktop.md>) has no bring-your-own-key page; renamed Devin Desktop on 2026-06-02 (<https://docs.devin.ai/desktop/devin-desktop-faq.md>) | docs index and FAQ |
//! | Roo Code | shut down: announced 2026-04-21, repository archived 2026-05-15 | the project's own notice, as reported by <https://kilo.ai/compare/roo-code-shutdown-roomote> |
//! | iFlow CLI | shut down: maintenance stopped 2026-03-20, service ended 2026-04-17 | <https://platform.iflow.cn/en/cli/changelog> |
//! | OpenHands CLI | unmaintained: the repository says it is no longer actively maintained and points to Agent Canvas; it can be pointed at a gateway with `--override-with-envs`, which is not worth a slot | `research/C-other.md` §4 (OpenHands-CLI 1.16.0, 2026-05-08) |
//! | Auggie CLI | no bring-your-own-key: signs in to an Augment account (`auggie auth login`) or an enterprise tenant token (`AUGMENT_SESSION_AUTH`), with no custom provider endpoint | <https://docs.augmentcode.com/cli/setup-auggie/authentication> (checked 2026-12-02) |
//! | Kiro CLI | no bring-your-own-key: routes only through Kiro's managed inference (`kiro-cli login` or `KIRO_API_KEY`), with no custom provider endpoint | <https://kiro.dev/docs/cli/authentication/> (checked 2026-12-02) |
//!
//! Detection looks for the program, so that `kenari harnesses` can show that the tool is
//! installed and unsupported. Nothing runs it.

use kenari_core::Protocol;
use kenari_plan::{
    Depth, Detection, Guide, Harness, Kind, Lifecycle, Meta, OptionSchema, Probe, SharedCx,
    Strategy, Tier,
};
use semver::{Version, VersionReq};

/// A tool kenari cannot route.
pub struct Unsupported {
    meta: &'static Meta,
    /// Programs whose presence on the PATH means the tool is installed.
    programs: &'static [&'static str],
    /// A page that shows the reason, for the guide.
    evidence: &'static str,
}

impl Harness for Unsupported {
    fn meta(&self) -> &'static Meta {
        self.meta
    }

    fn detect(&self, probe: &dyn Probe, _depth: Depth) -> Detection {
        match self.programs.iter().find_map(|name| probe.which(name)) {
            Some(binary) => Detection {
                installed: true,
                binary: Some(binary),
                ..Detection::default()
            },
            None => Detection::default(),
        }
    }

    /// Never verified, because there is nothing to verify.
    fn tested(&self) -> Option<VersionReq> {
        None
    }

    /// None: kenari speaks no protocol to a tool it does not drive.
    fn protocols(&self) -> &'static [Protocol] {
        &[]
    }

    /// None: no way to launch, install or guide the tool through its settings.
    fn strategies(&self, _version: Option<&Version>) -> &'static [Strategy] {
        &[]
    }

    /// No options: there is no model to choose, no preset to apply.
    fn options(&self) -> OptionSchema {
        OptionSchema { specs: Vec::new() }
    }

    fn guide(&self, _cx: &SharedCx<'_>) -> Guide {
        let meta = self.meta;
        let mut steps = vec![format!(
            "{} cannot be used with kenari: {}.",
            meta.name,
            meta.unsupported_reason.unwrap_or("it is not supported")
        )];
        if let Some(alternative) = meta.alternative {
            steps.push(format!("Use {alternative} instead."));
        }
        Guide {
            steps,
            links: vec![
                (format!("{} (home)", meta.name), meta.homepage.to_string()),
                ("Why".to_string(), self.evidence.to_string()),
            ],
        }
    }
}

macro_rules! entry {
    ($static:ident, $meta:ident, $id:literal, $name:literal, $aliases:expr, $kind:expr,
     $lifecycle:expr, $home:literal, $docs:literal, $reason:literal, $alternative:literal,
     $programs:expr) => {
        static $meta: Meta = Meta {
            id: $id,
            name: $name,
            aliases: $aliases,
            kind: $kind,
            lifecycle: $lifecycle,
            tier: Tier::Unsupported,
            homepage: $home,
            provider_docs: $docs,
            alternative: Some($alternative),
            unsupported_reason: Some($reason),
        };
        pub static $static: Unsupported = Unsupported {
            meta: &$meta,
            programs: $programs,
            evidence: $docs,
        };
    };
}

entry!(
    GEMINI,
    GEMINI_META,
    "gemini",
    "Gemini CLI",
    &["gemini-cli"],
    Kind::Cli,
    Lifecycle::Active,
    "https://github.com/google-gemini/gemini-cli",
    "https://geminicli.com/docs/get-started/authentication/",
    "it speaks only Google's Gemini API, and Kenari serves the OpenAI and Anthropic formats",
    "OpenCode, Pi or Kilo (`kenari opencode`), or another harness from `kenari harnesses`",
    &["gemini"]
);

entry!(
    CURSOR_CLI,
    CURSOR_CLI_META,
    "cursor-cli",
    "Cursor CLI",
    &["cursor-agent"],
    Kind::Cli,
    Lifecycle::Active,
    "https://cursor.com/docs/cli/overview",
    "https://cursor.com/docs/cli/reference/authentication",
    "it signs in to a Cursor account and has no bring-your-own-key setting, so it cannot be pointed at another provider",
    "OpenCode, Pi or Kilo (`kenari opencode`), or the Cursor editor, which takes an OpenAI key and base URL (`kenari setup cursor`)",
    &["cursor-agent"]
);

entry!(
    WINDSURF,
    WINDSURF_META,
    "windsurf",
    "Windsurf / Devin Desktop",
    &["devin-desktop"],
    Kind::App,
    Lifecycle::Active,
    "https://docs.devin.ai/desktop/",
    "https://docs.devin.ai/_llms/en/desktop.md",
    "it has no custom endpoint setting for a model provider",
    "Kilo Code, Cline or Zoo Code, installed from its Open VSX marketplace (`kenari setup kilo`, `kenari setup cline-vscode`, `kenari setup zoo-code`)",
    &["windsurf"]
);

entry!(
    ROO_CODE,
    ROO_CODE_META,
    "roo-code",
    "Roo Code",
    &["roo"],
    Kind::Extension,
    Lifecycle::Dead,
    "https://github.com/RooCodeInc/Roo-Code",
    "https://kilo.ai/compare/roo-code-shutdown-roomote",
    "it was shut down in May 2026 and its repository is archived",
    "Zoo Code (`kenari setup zoo-code`)",
    &[]
);

entry!(
    IFLOW,
    IFLOW_META,
    "iflow",
    "iFlow CLI",
    &["iflow-cli"],
    Kind::Cli,
    Lifecycle::Dead,
    "https://platform.iflow.cn/en/cli/changelog",
    "https://platform.iflow.cn/en/cli/changelog",
    "the service was shut down in April 2026",
    "Qwen Code or OpenCode (`kenari qwen`, `kenari opencode`)",
    &["iflow"]
);

entry!(
    OPENHANDS,
    OPENHANDS_META,
    "openhands",
    "OpenHands CLI",
    &["openhands-cli"],
    Kind::Cli,
    Lifecycle::Archived,
    "https://github.com/OpenHands/OpenHands-CLI",
    "https://github.com/OpenHands/OpenHands-CLI",
    "it is no longer maintained, so kenari does not carry a module for it",
    "OpenCode, Pi or Goose (`kenari opencode`)",
    &["openhands"]
);

entry!(
    AUGGIE,
    AUGGIE_META,
    "auggie",
    "Auggie CLI",
    &["augment", "augment-cli"],
    Kind::Cli,
    Lifecycle::Active,
    "https://docs.augmentcode.com/cli/overview",
    "https://docs.augmentcode.com/cli/setup-auggie/authentication",
    "it signs in to an Augment account or tenant token and has no custom provider endpoint",
    "OpenCode, Pi or Kilo (`kenari opencode`), or another harness from `kenari harnesses`",
    &["auggie"]
);

entry!(
    KIRO_CLI,
    KIRO_CLI_META,
    "kiro-cli",
    "Kiro CLI",
    &["kiro"],
    Kind::Cli,
    Lifecycle::Active,
    "https://kiro.dev/cli/",
    "https://kiro.dev/docs/cli/authentication/",
    "it routes only through Kiro's managed inference and has no custom provider endpoint",
    "OpenCode, Pi or Kilo (`kenari opencode`), or another harness from `kenari harnesses`",
    &["kiro-cli"]
);
