//! How a harness reaches Kenari. DESIGN.md §6.1.
//!
//! The shape follows the ACP `providers/set` draft (`providerId`, `apiType`,
//! `baseUrl`, `headers`), so a future ACP shim maps one to one.
//!
//! Base URLs are always derived from a `(Protocol, UrlStyle)` pair. Harnesses
//! disagree on where the path starts: the Anthropic SDK appends `/v1/messages` to
//! the root, `@ai-sdk/anthropic` appends `/messages` to `/v1`, and Copilot and Junie
//! want the full endpoint. Getting this wrong is a 405 (`/v1/v1/messages`) or a 404,
//! so no harness module builds a URL by hand.

use serde::{Deserialize, Serialize};
use url::Url;

use crate::{Error, Result};

pub const DEFAULT_GATEWAY: &str = "https://kenari.id";

/// The wire format a request is sent in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    /// `POST /v1/chat/completions`
    OpenAiChat,
    /// `POST /v1/responses`
    OpenAiResponses,
    /// `POST /v1/messages`
    AnthropicMessages,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [
        Protocol::OpenAiChat,
        Protocol::OpenAiResponses,
        Protocol::AnthropicMessages,
    ];

    /// The path after `/v1`.
    pub fn endpoint_path(self) -> &'static str {
        match self {
            Protocol::OpenAiChat => "/chat/completions",
            Protocol::OpenAiResponses => "/responses",
            Protocol::AnthropicMessages => "/messages",
        }
    }

    /// The value `/v1/models` uses in `protocols`.
    pub fn wire_name(self) -> &'static str {
        match self {
            Protocol::OpenAiChat => "openai-chat",
            Protocol::OpenAiResponses => "openai-responses",
            Protocol::AnthropicMessages => "anthropic-messages",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Protocol> {
        Protocol::ALL.into_iter().find(|p| p.wire_name() == name)
    }
}

/// Where a harness expects the base URL to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UrlStyle {
    /// `https://kenari.id`. The client appends `/v1/...` itself.
    Root,
    /// `https://kenari.id/v1`. The client appends `/chat/completions`, `/responses`
    /// or `/messages`.
    V1,
    /// `https://kenari.id/v1/messages` and so on: the complete endpoint.
    Full,
}

/// How the key is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthStyle {
    /// `Authorization: Bearer <key>`
    Bearer,
    /// `x-api-key: <key>` (Anthropic SDK default)
    XApiKey,
}

/// Where a harness reads the key from. Harness modules never see the key itself
/// unless a plan needs a literal copy, and then the executor fills it in and records
/// the copy (DESIGN.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum KeyRef {
    /// An environment variable name the harness resolves itself. Almost always
    /// `KENARI_API_KEY`, which the launcher sets in the child environment.
    Env(String),
    /// The literal key, substituted by the executor at apply time.
    Literal,
}

impl KeyRef {
    pub fn kenari_env() -> KeyRef {
        KeyRef::Env(KEY_ENV.to_string())
    }
}

/// The variable name users know: `kenari env` documents it and the credential lookup
/// reads it. A launched harness must NOT receive the key under this name (R81): a
/// configuration file the user wrote can name it (`${KENARI_API_KEY}`, `{env:..}`,
/// `key_env: ..`) and the harness would resolve it. The executor removes it from the
/// child environment; harnesses take the name for this launch from
/// `SharedCx::key_env` instead. The constant stays for the user-facing messages and
/// until every harness module has moved over.
pub const KEY_ENV: &str = "KENARI_API_KEY";

/// Every name the Kenari key has ever been exported under to a child. The old Node CLI
/// exported none (it used stand-in credentials and set only `KENARI_ROUTER_CHILD`,
/// `KENARI_BASE_URL`-style settings), so this is `KEY_ENV` alone.
pub const LEGACY_KEY_ENVS: &[&str] = &[KEY_ENV];

/// The prefix of a per-launch key variable name.
pub const KEY_ENV_PREFIX: &str = "KENARI_KEY_";

/// A name for the key variable of one launch: [`KEY_ENV_PREFIX`] and 16 random uppercase
/// hex characters (R81). Nothing a user wrote before the launch can name it, so a static
/// reference in an inherited file resolves to nothing.
pub fn new_key_env() -> crate::Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| {
        crate::Error::msg(format!(
            "the system random source failed ({e}). Check that /dev/urandom is readable, then run the command again"
        ))
    })?;
    let mut name = String::from(KEY_ENV_PREFIX);
    for b in bytes {
        name.push_str(&format!("{b:02X}"));
    }
    Ok(name)
}

/// Whether `name` has the shape [`new_key_env`] produces.
pub fn is_launch_key_env(name: &str) -> bool {
    name.strip_prefix(KEY_ENV_PREFIX).is_some_and(|hex| {
        hex.len() == 16
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    })
}

impl UrlStyle {
    /// What this style adds to an origin for `protocol`: the part of
    /// [`Gateway::base_url`] after the origin (R90). A harness module gives its
    /// endpoint as `EnvValue::RouterUrl { suffix }` with this suffix, and the router's
    /// URL then differs from the gateway's only in the origin.
    pub fn router_suffix(self, protocol: Protocol) -> &'static str {
        match (self, protocol) {
            (UrlStyle::Root, _) => "",
            (UrlStyle::V1, _) => "/v1",
            (UrlStyle::Full, Protocol::OpenAiChat) => "/v1/chat/completions",
            (UrlStyle::Full, Protocol::OpenAiResponses) => "/v1/responses",
            (UrlStyle::Full, Protocol::AnthropicMessages) => "/v1/messages",
        }
    }
}

/// The start of every per-launch stand-in credential (R90).
pub const STAND_IN_PREFIX: &str = "kenari-router-";

/// A stand-in credential for one launch: [`STAND_IN_PREFIX`] and 48 random lowercase hex
/// characters from the OS. It is what a harness holds instead of the Kenari key. It is
/// valid only against the launch's own router on the loopback interface and dies with the
/// session, and it is never shaped like a Kenari key (`kn-`).
pub fn new_stand_in() -> crate::Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| {
        crate::Error::msg(format!(
            "the system random source failed ({e}). Check that /dev/urandom is readable, then run the command again"
        ))
    })?;
    let mut text = String::from(STAND_IN_PREFIX);
    for b in bytes {
        text.push_str(&format!("{b:02x}"));
    }
    Ok(text)
}

/// Whether `text` has the shape [`new_stand_in`] produces.
pub fn is_stand_in_shaped(text: &str) -> bool {
    text.strip_prefix(STAND_IN_PREFIX).is_some_and(|hex| {
        hex.len() == 48
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    /// The id the harness shows and stores, e.g. `kenari` or `kenari-anthropic`.
    pub provider_id: String,
    pub protocol: Protocol,
    /// No trailing slash. See [`Gateway::base_url`].
    pub base_url: String,
    pub auth: AuthStyle,
    pub key: KeyRef,
    pub headers: Vec<(String, String)>,
}

/// The gateway origin, e.g. `https://kenari.id`, with no path and no trailing slash.
/// Comes from `KENARI_BASE_URL` when set (staging, local dev), else the default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    origin: Url,
}

impl Gateway {
    /// Validates the way the current CLI does: HTTPS only unless
    /// `allow_http` (set from `KENARI_ALLOW_HTTP=1`, for local development), no
    /// credentials in the URL, and no path, query or fragment.
    pub fn parse(raw: &str, allow_http: bool) -> Result<Gateway> {
        let url = Url::parse(raw.trim_end_matches('/'))
            .map_err(|_| Error::msg(format!("invalid Kenari gateway URL: {raw}")))?;
        match url.scheme() {
            "https" => {}
            "http" if allow_http => {}
            _ => {
                return Err(Error::msg(
                    "Kenari gateway must use HTTPS. Set KENARI_ALLOW_HTTP=1 only for local development.",
                ))
            }
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::msg(
                "Kenari gateway URL must not contain credentials.",
            ));
        }
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            return Err(Error::msg(
                "Kenari gateway URL must be an origin such as https://kenari.id, without a path.",
            ));
        }
        Ok(Gateway { origin: url })
    }

    pub fn default_gateway() -> Gateway {
        Gateway::parse(DEFAULT_GATEWAY, false).expect("default gateway is valid")
    }

    /// `https://kenari.id` (no trailing slash).
    pub fn origin(&self) -> String {
        self.origin.as_str().trim_end_matches('/').to_string()
    }

    /// The base URL a harness should be given for `protocol` in `style`, with no
    /// trailing slash (`https://kenari.id`, never `https://kenari.id/`).
    pub fn base_url(&self, protocol: Protocol, style: UrlStyle) -> String {
        let origin = self.origin();
        match style {
            UrlStyle::Root => origin,
            UrlStyle::V1 => format!("{origin}/v1"),
            UrlStyle::Full => format!("{origin}/v1{}", protocol.endpoint_path()),
        }
    }

    /// `GET /v1/models`
    pub fn models_url(&self) -> Url {
        Url::parse(&format!("{}/v1/models", self.origin())).expect("derived from a valid origin")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_styles_never_double_the_version() {
        let gw = Gateway::default_gateway();
        let m = Protocol::AnthropicMessages;
        assert_eq!(gw.base_url(m, UrlStyle::Root), "https://kenari.id");
        assert_eq!(gw.base_url(m, UrlStyle::V1), "https://kenari.id/v1");
        assert_eq!(
            gw.base_url(m, UrlStyle::Full),
            "https://kenari.id/v1/messages"
        );
        assert_eq!(
            gw.base_url(Protocol::OpenAiChat, UrlStyle::Full),
            "https://kenari.id/v1/chat/completions"
        );
    }

    // R90 item 4: a harness gets `EnvValue::RouterUrl { suffix }`, and the suffix is the part
    // of `Gateway::base_url` after the origin, so the router's URL and the gateway's differ
    // only in the origin.
    #[test]
    fn the_router_suffix_is_what_base_url_adds_to_the_origin() {
        let gw = Gateway::default_gateway();
        for protocol in Protocol::ALL {
            for style in [UrlStyle::Root, UrlStyle::V1, UrlStyle::Full] {
                assert_eq!(
                    format!("{}{}", gw.origin(), style.router_suffix(protocol)),
                    gw.base_url(protocol, style),
                    "{protocol:?} {style:?}"
                );
            }
        }
        assert_eq!(UrlStyle::Root.router_suffix(Protocol::OpenAiChat), "");
        assert_eq!(UrlStyle::V1.router_suffix(Protocol::OpenAiChat), "/v1");
        assert_eq!(
            UrlStyle::Full.router_suffix(Protocol::OpenAiResponses),
            "/v1/responses"
        );
    }

    #[test]
    fn a_stand_in_is_the_prefix_and_forty_eight_hex_digits_and_never_key_shaped() {
        let a = new_stand_in().unwrap();
        let b = new_stand_in().unwrap();
        assert!(a.starts_with(STAND_IN_PREFIX), "{a}");
        assert_eq!(a.len(), STAND_IN_PREFIX.len() + 48, "{a}");
        assert!(is_stand_in_shaped(&a), "{a}");
        assert_ne!(a, b, "two launches must not share a stand-in");
        assert!(crate::credentials::ApiKey::parse(&a).is_err());
        assert!(!a.starts_with("kn-"));
        assert!(!is_stand_in_shaped("kn-testkey1234abcdWXYZ"));
        assert!(!is_stand_in_shaped(&format!("{STAND_IN_PREFIX}xyz")));
        assert!(!is_stand_in_shaped(&format!("{a}0")));
    }

    #[test]
    fn gateway_rejects_http_paths_and_credentials() {
        assert!(Gateway::parse("http://kenari.id", false).is_err());
        assert!(Gateway::parse("http://localhost:8080", true).is_ok());
        assert!(Gateway::parse("https://kenari.id/v1", false).is_err());
        assert!(Gateway::parse("https://u:p@kenari.id", false).is_err());
        assert_eq!(
            Gateway::parse("https://kenari.id/", false)
                .unwrap()
                .origin(),
            "https://kenari.id"
        );
    }

    #[test]
    fn protocol_wire_names_round_trip() {
        for p in Protocol::ALL {
            assert_eq!(Protocol::from_wire_name(p.wire_name()), Some(p));
        }
    }

    #[test]
    fn a_launch_key_name_is_the_prefix_and_sixteen_uppercase_hex_digits() {
        let a = new_key_env().unwrap();
        let b = new_key_env().unwrap();
        assert!(a.starts_with("KENARI_KEY_"), "{a}");
        assert_eq!(a.len(), "KENARI_KEY_".len() + 16, "{a}");
        assert!(is_launch_key_env(&a), "{a}");
        assert_ne!(a, b, "two launches must not share a name");
        assert!(!is_launch_key_env(KEY_ENV));
        assert!(!is_launch_key_env("KENARI_KEY_0123456789abcdef"));
        assert!(!is_launch_key_env("KENARI_KEY_0123456789ABCDEF0"));
        assert!(!LEGACY_KEY_ENVS.iter().any(|n| is_launch_key_env(n)));
    }
}
