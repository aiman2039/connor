#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::print_stdout,
        clippy::print_stderr,
        reason = "test fixtures, assertions, and debug output may panic/print"
    )
)]
//! Stateless provider OAuth flows (PKCE browser, device code, and token refresh)
//! plus provider wire identities. Caller code owns credential persistence.

mod browser;
mod device;
mod error;
mod integration;
mod pkce;
mod provider;
mod refresh;
mod token;

pub use browser::{AuthorizeRequest, ExchangeRequest, authorize_url, exchange};
pub use device::{
    DeviceAuthorization, DevicePoll, PollRequest, ProviderTokens, StartRequest, exchange_form,
    form_encode, poll, poll_token, start,
};
pub use error::CredentialsError;
pub use integration::{
    CLAUDE_CLIENT_VERSION, CLAUDE_OAUTH_BETA, CLAUDE_USER_AGENT, CODEX_CLIENT_VERSION,
    CODEX_USER_AGENT, ClientIdentity, UnknownIntegration, client_identity, integration_slug,
    parse_integration, parse_integration_alias,
};
pub use pkce::Pkce;
pub use provider::{
    BrowserFlowConfig, BrowserFlowProtocol, DeviceFlowConfig, DeviceFlowProtocol, EndpointKind,
    ProviderId, UnknownEndpointKind, UnknownProviderId, account_id, browser_flow_config,
    device_flow_config,
};
pub use refresh::{RefreshRequest, refresh};

#[cfg(test)]
#[path = "tests/pi_auth_test.rs"]
mod pi_auth_test;
