//! Provider OAuth configuration: catalog identifiers, device-flow and
//! browser-flow endpoints, and the local account identity derivable from a
//! stored access token.

use base64::Engine;
use serde::{Deserialize, Serialize};

/// Catalog identity. Wire behavior is [`EndpointKind`], not this name.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    OpenAi,
    Anthropic,
}

impl ProviderId {
    /// Stored vocabulary: `openai` or `anthropic`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }
}

impl std::fmt::Display for ProviderId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for ProviderId {
    type Err = UnknownProviderId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "openai" => Ok(Self::OpenAi),
            "anthropic" => Ok(Self::Anthropic),
            _ => Err(UnknownProviderId),
        }
    }
}

/// Provider catalog name was not `openai` or `anthropic`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("provider id must be openai or anthropic")]
pub struct UnknownProviderId;

/// Which provider endpoint a connection calls.
///
/// This is not the credential type. Subscription and API endpoints can each
/// use OAuth or an API key.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndpointKind {
    Subscription,
    Api,
}

impl EndpointKind {
    /// Stored vocabulary: `subscription` or `api`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subscription => "subscription",
            Self::Api => "api",
        }
    }
}

impl std::fmt::Display for EndpointKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for EndpointKind {
    type Err = UnknownEndpointKind;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "subscription" => Ok(Self::Subscription),
            "api" => Ok(Self::Api),
            _ => Err(UnknownEndpointKind),
        }
    }
}

/// Endpoint kind was not `subscription` or `api`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("endpoint kind must be subscription or api")]
pub struct UnknownEndpointKind;

/// Device protocols are explicit: a new provider need not use Codex's wire format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceFlowProtocol {
    Codex,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceFlowConfig {
    pub protocol: DeviceFlowProtocol,
    pub start_url: &'static str,
    pub poll_url: &'static str,
    pub verification_uri: &'static str,
    pub redirect_uri: &'static str,
}

/// Device-flow endpoints for one pair. `None` means the provider has no
/// device flow and the caller must reject the integration.
#[must_use]
pub const fn device_flow_config(
    provider: ProviderId,
    endpoint: EndpointKind,
) -> Option<DeviceFlowConfig> {
    match (provider, endpoint) {
        (ProviderId::OpenAi, EndpointKind::Subscription) => Some(DeviceFlowConfig {
            protocol: DeviceFlowProtocol::Codex,
            start_url: "https://auth.openai.com/api/accounts/deviceauth/usercode",
            poll_url: "https://auth.openai.com/api/accounts/deviceauth/token",
            verification_uri: "https://auth.openai.com/codex/device",
            redirect_uri: "https://auth.openai.com/deviceauth/callback",
        }),
        _ => None,
    }
}

/// Browser authorization-code protocols are explicit: the wire shape of the
/// authorize URL and the token exchange differ per provider.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserFlowProtocol {
    /// Form-encoded token exchange; `codex_cli_simplified_flow` on authorize.
    Codex,
    /// JSON token exchange; `code#state` paste.
    Claude,
}

/// Browser (authorization-code + PKCE) endpoints for one pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrowserFlowConfig {
    pub protocol: BrowserFlowProtocol,
    pub authorize_url: &'static str,
    pub token_url: &'static str,
    /// The redirect the provider will send the browser to. For public CLI
    /// clients these are provider-owned (loopback for Codex, Anthropic's own
    /// code page for Claude), so the code is shown to the user and pasted
    /// back rather than delivered to a server callback.
    pub redirect_uri: &'static str,
    pub scopes: &'static str,
}

/// Browser-flow endpoints for one pair. `None` means the provider has no
/// browser flow and the caller must reject the integration.
#[must_use]
pub const fn browser_flow_config(
    provider: ProviderId,
    endpoint: EndpointKind,
) -> Option<BrowserFlowConfig> {
    match (provider, endpoint) {
        (ProviderId::OpenAi, EndpointKind::Subscription) => Some(BrowserFlowConfig {
            protocol: BrowserFlowProtocol::Codex,
            authorize_url: "https://auth.openai.com/oauth/authorize",
            token_url: "https://auth.openai.com/oauth/token",
            redirect_uri: "http://localhost:1455/auth/callback",
            scopes: "openid profile email offline_access",
        }),
        (ProviderId::Anthropic, EndpointKind::Subscription) => Some(BrowserFlowConfig {
            protocol: BrowserFlowProtocol::Claude,
            authorize_url: "https://claude.ai/oauth/authorize",
            token_url: "https://platform.claude.com/v1/oauth/token",
            redirect_uri: "https://platform.claude.com/oauth/code/callback",
            scopes: "user:profile user:inference",
        }),
        _ => None,
    }
}

/// Account identity derivable locally from a stored access token, if
/// the provider encodes one. `None` means opaque (nothing to store).
/// Never logs or surfaces the token itself.
#[must_use]
pub fn account_id(provider: ProviderId, endpoint: EndpointKind, token: &str) -> Option<String> {
    match (provider, endpoint) {
        (ProviderId::OpenAi, EndpointKind::Subscription) => codex_account_id(token),
        _ => None,
    }
}

/// `chatgpt_account_id` claim from a Codex subscription JWT.
fn codex_account_id(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    claims
        .pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id")
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use base64::Engine;

    use super::{
        BrowserFlowProtocol, DeviceFlowProtocol, EndpointKind, ProviderId, account_id,
        browser_flow_config, device_flow_config,
    };

    fn codex_jwt() -> String {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"fixture-account"}}"#);
        format!("e30.{payload}.sig")
    }

    #[test]
    fn provider_id_and_endpoint_kind_round_trip() {
        assert_eq!(ProviderId::from_str("openai"), Ok(ProviderId::OpenAi));
        assert_eq!(ProviderId::from_str("anthropic"), Ok(ProviderId::Anthropic));
        assert!(ProviderId::from_str("codex").is_err());
        assert_eq!(
            EndpointKind::from_str("subscription"),
            Ok(EndpointKind::Subscription)
        );
        assert_eq!(EndpointKind::from_str("api"), Ok(EndpointKind::Api));
    }

    #[test]
    fn device_flow_is_codex_subscription_only() {
        let flow =
            device_flow_config(ProviderId::OpenAi, EndpointKind::Subscription).expect("codex flow");
        assert_eq!(flow.protocol, DeviceFlowProtocol::Codex);
        assert!(flow.start_url.starts_with("https://"));
        assert!(device_flow_config(ProviderId::Anthropic, EndpointKind::Subscription).is_none());
        assert!(device_flow_config(ProviderId::OpenAi, EndpointKind::Api).is_none());
    }

    #[test]
    fn browser_flow_covers_both_subscriptions_only() {
        let codex = browser_flow_config(ProviderId::OpenAi, EndpointKind::Subscription)
            .expect("codex browser flow");
        assert_eq!(codex.protocol, BrowserFlowProtocol::Codex);
        assert!(codex.authorize_url.starts_with("https://"));
        assert_eq!(codex.redirect_uri, "http://localhost:1455/auth/callback");
        let claude = browser_flow_config(ProviderId::Anthropic, EndpointKind::Subscription)
            .expect("claude browser flow");
        assert_eq!(claude.protocol, BrowserFlowProtocol::Claude);
        assert_eq!(
            claude.redirect_uri,
            "https://platform.claude.com/oauth/code/callback"
        );
        assert!(
            browser_flow_config(ProviderId::OpenAi, EndpointKind::Api).is_none(),
            "api pairs have no browser flow"
        );
    }

    #[test]
    fn account_id_reads_the_codex_claim_and_nothing_else() {
        assert_eq!(
            account_id(ProviderId::OpenAi, EndpointKind::Subscription, &codex_jwt()).as_deref(),
            Some("fixture-account")
        );
        assert!(account_id(ProviderId::OpenAi, EndpointKind::Subscription, "not-a-jwt").is_none());
        assert!(
            account_id(
                ProviderId::OpenAi,
                EndpointKind::Subscription,
                "e30.e30.sig"
            )
            .is_none()
        );
        assert!(
            account_id(
                ProviderId::Anthropic,
                EndpointKind::Subscription,
                &codex_jwt()
            )
            .is_none()
        );
        assert!(account_id(ProviderId::OpenAi, EndpointKind::Api, &codex_jwt()).is_none());
    }
}
