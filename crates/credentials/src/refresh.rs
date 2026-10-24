//! One provider refresh exchange. The wire format follows the browser-flow
//! protocol already configured for the provider. A failed attempt is not
//! retried in another format: a rotated refresh token makes that unsafe.

use serde_json::json;

use crate::CredentialsError;
use crate::ProviderTokens;
use crate::device::{form_encode, quota_headers};
use crate::provider::{BrowserFlowConfig, BrowserFlowProtocol};
use crate::token::{TokenBody, client, grant_error, read_json};

/// Inputs for one refresh-token exchange.
pub struct RefreshRequest<'a> {
    pub config: &'a BrowserFlowConfig,
    /// Token endpoint. Usually `config.token_url`; a host may override it
    /// for a local fixture.
    pub token_url: &'a str,
    pub client_id: &'a str,
    pub refresh_token: &'a str,
}

/// One refresh exchange. Codex is form-encoded; Claude is JSON. Neither
/// body includes `scope`. No second attempt.
///
/// # Errors
///
/// Returns [`CredentialsError::Reconnect`] when the provider rejects the
/// grant, and [`CredentialsError::Unavailable`] or [`CredentialsError::Invalid`]
/// otherwise. The provider body is not copied into the error.
pub async fn refresh(request: &RefreshRequest<'_>) -> Result<ProviderTokens, CredentialsError> {
    let response = send(request).await?;
    let status = response.status();
    if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(grant_error(response).await);
    }
    if !status.is_success() {
        return Err(CredentialsError::Unavailable);
    }
    let quota = quota_headers(response.headers());
    let tokens: TokenBody = read_json(response).await?;
    tokens.into_provider_tokens(None, quota)
}

async fn send(request: &RefreshRequest<'_>) -> Result<reqwest::Response, CredentialsError> {
    let RefreshRequest {
        config,
        token_url,
        client_id,
        refresh_token,
    } = *request;
    let http = client()?;
    match config.protocol {
        BrowserFlowProtocol::Codex => {
            let body = form_encode(&[
                ("grant_type", "refresh_token"),
                ("client_id", client_id),
                ("refresh_token", refresh_token),
            ]);
            http.post(token_url)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept", "application/json")
                .body(body)
                .send()
                .await
                .map_err(|_| CredentialsError::Unavailable)
        }
        BrowserFlowProtocol::Claude => {
            let body = json!({
                "grant_type": "refresh_token",
                "client_id": client_id,
                "refresh_token": refresh_token,
            });
            http.post(token_url)
                .header("content-type", "application/json")
                .header("accept", "application/json, text/plain, */*")
                .body(body.to_string())
                .send()
                .await
                .map_err(|_| CredentialsError::Unavailable)
        }
    }
}

#[cfg(test)]
#[path = "tests/refresh_test.rs"]
mod tests;
