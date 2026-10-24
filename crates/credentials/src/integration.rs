//! Legacy integration slugs and provider wire identity.
//!
//! Storage and the API still speak the two legacy slugs
//! (`codex_subscription`, `claude_subscription`); internally each is the
//! subscription pair of [`ProviderId`] and [`EndpointKind`]. Any storage or
//! API vocabulary migration is a separate change.

use super::{EndpointKind, ProviderId};

/// A legacy integration slug was not `codex_subscription` or
/// `claude_subscription`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("unsupported integration")]
pub struct UnknownIntegration;

/// Strict legacy-slug parse: exactly the two stored slugs. Anything else,
/// including provider names and API pairs, is rejected.
///
/// # Errors
///
/// Returns [`UnknownIntegration`] for any other string.
pub fn parse_integration(value: &str) -> Result<(ProviderId, EndpointKind), UnknownIntegration> {
    match value {
        "codex_subscription" => Ok((ProviderId::OpenAi, EndpointKind::Subscription)),
        "claude_subscription" => Ok((ProviderId::Anthropic, EndpointKind::Subscription)),
        _ => Err(UnknownIntegration),
    }
}

/// Request-boundary parse with the historical case-insensitive aliases:
/// `openai`, `codex`, and `codex_subscription` select the Codex
/// subscription pair; `anthropic`, `claude`, and `claude_subscription`
/// select the Claude subscription pair.
///
/// # Errors
///
/// Returns [`UnknownIntegration`] for any other string.
pub fn parse_integration_alias(
    value: &str,
) -> Result<(ProviderId, EndpointKind), UnknownIntegration> {
    match value.to_ascii_lowercase().as_str() {
        "openai" | "codex" | "codex_subscription" => {
            Ok((ProviderId::OpenAi, EndpointKind::Subscription))
        }
        "anthropic" | "claude" | "claude_subscription" => {
            Ok((ProviderId::Anthropic, EndpointKind::Subscription))
        }
        _ => Err(UnknownIntegration),
    }
}

/// Legacy slug for a subscription pair. API pairs have no slug and return
/// `None`: they must never silently serialize as subscription integrations.
#[must_use]
pub const fn integration_slug(
    provider: ProviderId,
    endpoint: EndpointKind,
) -> Option<&'static str> {
    match (provider, endpoint) {
        (ProviderId::OpenAi, EndpointKind::Subscription) => Some("codex_subscription"),
        (ProviderId::Anthropic, EndpointKind::Subscription) => Some("claude_subscription"),
        _ => None,
    }
}

/// Codex client version. Keep [`CODEX_USER_AGENT`] in sync; `concat!`
/// cannot reference this. Covered by `user_agent_tracks_client_version`.
pub const CODEX_CLIENT_VERSION: &str = "0.155.1";
pub const CODEX_USER_AGENT: &str = "codex-tui/0.155.1 (Ubuntu 22.4.0; x86_64) xterm-256color";

/// Claude Code client surfaced to the Anthropic backend. Mirrors the
/// subscription probe identity; staleness only risks backend feature
/// gates, never auth, so a mismatch fails loudly upstream.
pub const CLAUDE_CLIENT_VERSION: &str = "2.1.0";
pub const CLAUDE_USER_AGENT: &str = "claude-code/2.1.0";
/// OAuth beta header the Anthropic subscription backend requires.
pub const CLAUDE_OAUTH_BETA: &str = "oauth-2025-04-20";

/// Wire identity a provider expects on model calls (client version, UA,
/// paths). One block per provider so a new integration only needs its own
/// constants, not new plumbing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClientIdentity {
    pub models_path: &'static str,
    pub responses_path: &'static str,
    pub client_version: &'static str,
    pub originator: &'static str,
    pub user_agent: &'static str,
    /// Header carrying the account identity (e.g. `chatgpt-account-id`).
    /// `None` means the provider has no such header and the local
    /// `account_id` is not sent.
    pub account_header: Option<&'static str>,
    /// Whether `x-openai-internal-codex-residency` is meaningful.
    pub supports_residency: bool,
}

/// Model-call wire identity. `None` for pairs whose model-call shape is
/// not configured yet, so the caller reports a clear "unsupported
/// integration" instead of a confusing upstream failure.
#[must_use]
pub const fn client_identity(
    provider: ProviderId,
    endpoint: EndpointKind,
) -> Option<ClientIdentity> {
    match (provider, endpoint) {
        (ProviderId::OpenAi, EndpointKind::Subscription) => Some(ClientIdentity {
            models_path: "/backend-api/codex/models",
            responses_path: "/backend-api/codex/responses",
            client_version: CODEX_CLIENT_VERSION,
            originator: "codex-tui",
            user_agent: CODEX_USER_AGENT,
            account_header: Some("chatgpt-account-id"),
            supports_residency: true,
        }),
        (ProviderId::Anthropic, EndpointKind::Subscription) => Some(ClientIdentity {
            models_path: "/v1/models",
            responses_path: "/v1/messages",
            client_version: CLAUDE_CLIENT_VERSION,
            originator: "claude-code",
            user_agent: CLAUDE_USER_AGENT,
            account_header: None,
            supports_residency: false,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        UnknownIntegration, client_identity, integration_slug, parse_integration,
        parse_integration_alias,
    };
    use crate::{EndpointKind, ProviderId};

    #[test]
    fn strict_parse_accepts_only_the_two_stored_slugs() {
        assert_eq!(
            parse_integration("codex_subscription"),
            Ok((ProviderId::OpenAi, EndpointKind::Subscription))
        );
        assert_eq!(
            parse_integration("claude_subscription"),
            Ok((ProviderId::Anthropic, EndpointKind::Subscription))
        );
        for rejected in [
            "",
            "openai",
            "codex",
            "anthropic",
            "claude",
            "Codex_Subscription",
            "CODEX_SUBSCRIPTION",
            "api",
            "nope",
        ] {
            assert_eq!(
                parse_integration(rejected),
                Err(UnknownIntegration),
                "{rejected}"
            );
        }
    }

    #[test]
    fn alias_parse_keeps_the_request_aliases_case_insensitive() {
        for alias in ["openai", "codex", "codex_subscription"] {
            assert_eq!(
                parse_integration_alias(alias),
                Ok((ProviderId::OpenAi, EndpointKind::Subscription)),
                "{alias}"
            );
        }
        for alias in ["anthropic", "claude", "claude_subscription"] {
            assert_eq!(
                parse_integration_alias(alias),
                Ok((ProviderId::Anthropic, EndpointKind::Subscription))
            );
        }
        for alias in ["OpenAI", "CODEX", "Claude_Subscription", "ANTHROPIC"] {
            assert!(parse_integration_alias(alias).is_ok(), "{alias}");
        }
        for rejected in ["", "api", "api_key", "subscription", "nope"] {
            assert_eq!(
                parse_integration_alias(rejected),
                Err(UnknownIntegration),
                "{rejected}"
            );
        }
    }

    #[test]
    fn slugs_round_trip_and_api_pairs_have_none() {
        assert_eq!(
            integration_slug(ProviderId::OpenAi, EndpointKind::Subscription),
            Some("codex_subscription")
        );
        assert_eq!(
            integration_slug(ProviderId::Anthropic, EndpointKind::Subscription),
            Some("claude_subscription")
        );
        assert_eq!(
            integration_slug(ProviderId::OpenAi, EndpointKind::Api),
            None
        );
        assert_eq!(
            integration_slug(ProviderId::Anthropic, EndpointKind::Api),
            None
        );
        for slug in ["codex_subscription", "claude_subscription"] {
            let (provider, endpoint) = parse_integration(slug).expect("stored slug");
            assert_eq!(integration_slug(provider, endpoint), Some(slug));
        }
    }

    #[test]
    fn client_identity_is_codex_subscription_only() {
        let identity = client_identity(ProviderId::OpenAi, EndpointKind::Subscription)
            .expect("codex identity");
        assert_eq!(identity.models_path, "/backend-api/codex/models");
        assert_eq!(identity.responses_path, "/backend-api/codex/responses");
        assert_eq!(identity.account_header, Some("chatgpt-account-id"));
        assert!(identity.supports_residency);
        assert!(client_identity(ProviderId::OpenAi, EndpointKind::Api).is_none());
    }

    #[test]
    fn client_identity_covers_the_claude_subscription() {
        let identity = client_identity(ProviderId::Anthropic, EndpointKind::Subscription)
            .expect("claude identity");
        assert_eq!(identity.responses_path, "/v1/messages");
        assert_eq!(identity.account_header, None);
        assert!(!identity.supports_residency);
        assert!(identity.user_agent.starts_with(&format!(
            "{}/{}",
            identity.originator, identity.client_version
        )));
        assert!(client_identity(ProviderId::Anthropic, EndpointKind::Api).is_none());
    }

    #[test]
    fn user_agent_tracks_client_version() {
        let identity = client_identity(ProviderId::OpenAi, EndpointKind::Subscription)
            .expect("codex identity");
        assert!(
            identity.user_agent.starts_with(&format!(
                "{}/{} ",
                identity.originator, identity.client_version
            )),
            "{}",
            identity.user_agent
        );
    }
}
