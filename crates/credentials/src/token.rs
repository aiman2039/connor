//! Shared token-response parsing and the provider HTTP client.
//!
//! Browser login and refresh both exchange a grant at a token endpoint.
//! Wire format stays in those modules. This module owns response validation,
//! bounded JSON reads, sanitized grant errors, and the no-redirect client.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::ProviderTokens;
use crate::error::CredentialsError;

#[derive(Deserialize)]
pub(crate) struct TokenBody {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

impl TokenBody {
    pub(crate) fn into_provider_tokens(
        self,
        account_id: Option<String>,
        quota: Vec<(String, String)>,
    ) -> Result<ProviderTokens, CredentialsError> {
        if self.access_token.trim().is_empty()
            || self
                .refresh_token
                .as_ref()
                .is_some_and(std::string::String::is_empty)
            || self
                .expires_in
                .is_some_and(|seconds| seconds <= 0 || seconds > 31_536_000)
        {
            return Err(CredentialsError::Unavailable);
        }
        Ok(ProviderTokens {
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_in: self.expires_in,
            scope: self.scope,
            account_id,
            quota,
        })
    }
}

pub(crate) async fn grant_error(response: reqwest::Response) -> CredentialsError {
    let value = read_json::<Value>(response).await.unwrap_or(Value::Null);
    let code = value
        .get("error")
        .and_then(|error| {
            error
                .as_str()
                .or_else(|| error.get("code").and_then(Value::as_str))
                .or_else(|| error.get("type").and_then(Value::as_str))
        })
        .unwrap_or("");
    if matches!(
        code,
        "invalid_grant"
            | "refresh_token_reused"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
    ) {
        return CredentialsError::Reconnect;
    }
    CredentialsError::Unavailable
}

pub(crate) fn client() -> Result<reqwest::Client, CredentialsError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| CredentialsError::Unavailable)
}

pub(crate) async fn read_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, CredentialsError> {
    const LIMIT: usize = 256_000;
    let bytes = response
        .bytes()
        .await
        .map_err(|_| CredentialsError::Invalid)?;
    if bytes.len() > LIMIT {
        return Err(CredentialsError::Invalid);
    }
    serde_json::from_slice(&bytes).map_err(|_| CredentialsError::Invalid)
}
