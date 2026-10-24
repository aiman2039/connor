use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::CredentialsError;

/// Codex device-start call. The backend supplies the URL and client id.
pub struct StartRequest<'a> {
    pub url: &'a str,
    pub client_id: &'a str,
}

/// Approved device-code exchange plus the token endpoint.
pub struct PollRequest<'a> {
    pub poll_url: &'a str,
    pub token_url: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub device_auth_id: &'a str,
    pub user_code: &'a str,
    pub interval_seconds: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceAuthorization {
    pub device_auth_id: String,
    pub user_code: String,
    pub interval: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
    /// Provider-supplied account identity, when the token response carries
    /// one (Claude returns an organization/account UUID). Codex derives the
    /// account id from the access-token JWT instead.
    pub account_id: Option<String>,
    /// Quota headers on the token response (`x-ratelimit-*`, `x-codex-*`).
    /// Real capacity evidence from an independent path; may be empty.
    pub quota: Vec<(String, String)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DevicePoll {
    Pending { retry_after: i64 },
    Authorized(ProviderTokens),
}

#[derive(Deserialize)]
struct TokenBody {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

/// Bearer value from an `Authorization` header, without the `Bearer ` prefix.
///
/// # Errors
///
/// Returns [`CredentialsError::MissingPollToken`] when the header is absent or empty.
pub fn poll_token(authorization: Option<&str>) -> Result<&str, CredentialsError> {
    authorization
        .and_then(|header| header.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty())
        .ok_or(CredentialsError::MissingPollToken)
}

/// One device-start request. No retry.
///
/// # Errors
///
/// Returns [`CredentialsError::RateLimited`] on HTTP 429, and
/// [`CredentialsError::Unavailable`] or [`CredentialsError::Incomplete`] otherwise.
pub async fn start(request: &StartRequest<'_>) -> Result<DeviceAuthorization, CredentialsError> {
    let StartRequest { url, client_id } = *request;
    let response = post_json(url, &json!({"client_id": client_id})).await?;
    let status = response.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(CredentialsError::RateLimited);
    }
    if !status.is_success() {
        return Err(CredentialsError::Unavailable);
    }
    let data = read_json(response).await?;
    Ok(DeviceAuthorization {
        device_auth_id: required_string(&data, "device_auth_id")?.to_owned(),
        user_code: required_string(&data, "user_code")?.to_owned(),
        interval: interval(data.get("interval")),
    })
}

/// One approval poll and, when approved, one token exchange. Never retries codes.
///
/// # Errors
///
/// Returns [`CredentialsError::Unavailable`] when the poll or token endpoint fails,
/// and [`CredentialsError::Reconnect`] when the grant is rejected.
pub async fn poll(request: &PollRequest<'_>) -> Result<DevicePoll, CredentialsError> {
    let PollRequest {
        poll_url,
        token_url,
        client_id,
        redirect_uri,
        device_auth_id,
        user_code,
        interval_seconds,
    } = *request;
    let Ok(response) = post_json(
        poll_url,
        &json!({"device_auth_id": device_auth_id, "user_code": user_code}),
    )
    .await
    else {
        return Ok(DevicePoll::Pending {
            retry_after: interval_seconds.max(5),
        });
    };
    let status = response.status();
    if matches!(status.as_u16(), 403 | 404 | 429) || status.is_server_error() {
        return Ok(DevicePoll::Pending {
            retry_after: pending_delay(request, &response),
        });
    }
    if !status.is_success() {
        return Err(CredentialsError::Reconnect);
    }
    let data = read_json(response).await?;
    let code = required_string(&data, "authorization_code")?;
    let verifier = required_string(&data, "code_verifier")?;
    let body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
    ]);
    let tokens = exchange_form(token_url, body).await?;
    if tokens.access_token.trim().is_empty() {
        return Err(CredentialsError::MissingToken);
    }
    Ok(DevicePoll::Authorized(tokens))
}

/// Form POST to a provider token endpoint. Provider bodies are not copied into errors.
///
/// # Errors
///
/// Returns [`CredentialsError::Reconnect`] for a rejected grant, and
/// [`CredentialsError::Unavailable`] for any other failure.
pub async fn exchange_form(url: &str, body: String) -> Result<ProviderTokens, CredentialsError> {
    let response = client()?
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|_| CredentialsError::Unavailable)?;
    let status = response.status();
    if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::UNAUTHORIZED {
        return grant_error(response).await;
    }
    if !status.is_success() {
        return Err(CredentialsError::Unavailable);
    }
    let quota = quota_headers(response.headers());
    let tokens: TokenBody = read_json(response).await?;
    if tokens.access_token.trim().is_empty()
        || tokens
            .refresh_token
            .as_ref()
            .is_some_and(std::string::String::is_empty)
        || tokens
            .expires_in
            .is_some_and(|seconds| seconds <= 0 || seconds > 31_536_000)
    {
        return Err(CredentialsError::Unavailable);
    }
    Ok(ProviderTokens {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_in: tokens.expires_in,
        scope: tokens.scope,
        account_id: None,
        quota,
    })
}

pub(crate) fn quota_headers(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(name, value)| {
            let name = name.as_str();
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("x-ratelimit-") || lower.starts_with("x-codex-") {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.to_owned(), value.to_owned()))
            } else {
                None
            }
        })
        .collect()
}

fn pending_delay(request: &PollRequest<'_>, response: &reqwest::Response) -> i64 {
    if response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS {
        return request.interval_seconds;
    }
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(request.interval_seconds, 900)
}

async fn grant_error(response: reqwest::Response) -> Result<ProviderTokens, CredentialsError> {
    let value = read_json::<Value>(response).await.unwrap_or(Value::Null);
    let code = value
        .get("error")
        .and_then(|error| {
            error
                .as_str()
                .or_else(|| error.get("code").and_then(Value::as_str))
        })
        .unwrap_or("");
    if matches!(
        code,
        "invalid_grant"
            | "refresh_token_reused"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
    ) {
        return Err(CredentialsError::Reconnect);
    }
    Err(CredentialsError::Unavailable)
}

fn interval(value: Option<&Value>) -> i64 {
    value
        .and_then(|item| item.as_i64().or_else(|| item.as_str()?.parse().ok()))
        .unwrap_or(5)
        .clamp(3, 60)
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str, CredentialsError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|item| !item.trim().is_empty())
        .ok_or(CredentialsError::Incomplete)
}

/// Percent-encodes `pairs` as `name=value&name=value` for a form body or a
/// query string. Only the RFC 3986 unreserved set is left literal.
#[must_use]
pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut body = String::new();
    for (index, (name, value)) in pairs.iter().enumerate() {
        if index > 0 {
            body.push('&');
        }
        push_encoded(&mut body, name);
        body.push('=');
        push_encoded(&mut body, value);
    }
    body
}

fn push_encoded(body: &mut String, value: &str) {
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            body.push(char::from(byte));
        } else {
            let _ = std::fmt::Write::write_fmt(body, format_args!("%{byte:02X}"));
        }
    }
}

fn client() -> Result<reqwest::Client, CredentialsError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| CredentialsError::Unavailable)
}

async fn post_json(url: &str, body: &Value) -> Result<reqwest::Response, CredentialsError> {
    client()?
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| CredentialsError::Unavailable)
}

async fn read_json<T: serde::de::DeserializeOwned>(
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Bytes;
    use axum::extract::State;
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::{interval, required_string};

    #[test]
    fn provider_intervals_accept_strings_and_numbers_and_are_bounded() {
        assert_eq!(interval(Some(&json!("7"))), 7);
        assert_eq!(interval(Some(&json!(9))), 9);
        assert_eq!(interval(None), 5);
        assert_eq!(interval(Some(&json!("bad"))), 5);
        assert_eq!(interval(Some(&json!(-1))), 3);
        assert_eq!(interval(Some(&json!(100_000))), 60);
    }

    #[test]
    fn incomplete_approval_cannot_be_exchanged() {
        for value in [
            json!({}),
            json!({"authorization_code": ""}),
            json!({"authorization_code": 1}),
        ] {
            assert!(required_string(&value, "authorization_code").is_err());
        }
    }

    #[test]
    fn form_encodes_reserved_characters() {
        assert_eq!(
            super::form_encode(&[("grant_type", "authorization code")]),
            "grant_type=authorization%20code"
        );
    }

    #[tokio::test]
    async fn device_start_then_poll_exchanges_once() {
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let recorded = Arc::clone(&seen);
        let app = axum::Router::new()
            .route(
                "/start",
                axum::routing::post(|| async {
                    axum::Json(json!({
                        "device_auth_id": "dev-1",
                        "user_code": "user-code",
                        "interval": 5,
                    }))
                }),
            )
            .route(
                "/poll",
                axum::routing::post(|| async {
                    axum::Json(json!({
                        "authorization_code": "auth-code",
                        "code_verifier": "verifier-1",
                    }))
                }),
            )
            .route(
                "/token",
                axum::routing::post(
                    |State(seen): State<Arc<std::sync::Mutex<String>>>, body: Bytes| async move {
                        *seen.lock().expect("lock") = String::from_utf8_lossy(&body).into_owned();
                        axum::Json(json!({
                            "access_token": "access-1",
                            "refresh_token": "refresh-1",
                            "expires_in": 3600,
                        }))
                    },
                ),
            )
            .with_state(recorded);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        let base = format!("http://{address}");
        let started = super::start(&super::StartRequest {
            url: &format!("{base}/start"),
            client_id: "client",
        })
        .await
        .expect("start");
        assert_eq!(started.user_code, "user-code");
        let polled = super::poll(&super::PollRequest {
            poll_url: &format!("{base}/poll"),
            token_url: &format!("{base}/token"),
            client_id: "client",
            redirect_uri: "https://example.test/cb",
            device_auth_id: &started.device_auth_id,
            user_code: &started.user_code,
            interval_seconds: started.interval,
        })
        .await
        .expect("poll");
        let super::DevicePoll::Authorized(tokens) = polled else {
            panic!("expected tokens");
        };
        assert_eq!(tokens.access_token, "access-1");
        let body = seen.lock().expect("lock").clone();
        assert!(body.contains("code=auth-code"));
        assert!(body.contains("code_verifier=verifier-1"));
        assert!(!body.contains("access-1"));
    }

    #[tokio::test]
    async fn device_poll_pending_does_not_exchange() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let app = axum::Router::new()
            .route(
                "/poll",
                axum::routing::post(|| async { axum::http::StatusCode::FORBIDDEN }),
            )
            .route(
                "/token",
                axum::routing::post(
                    |State(calls): State<Arc<std::sync::atomic::AtomicUsize>>| async move {
                        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        axum::http::StatusCode::OK
                    },
                ),
            )
            .with_state(counted);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        let polled = super::poll(&super::PollRequest {
            poll_url: &format!("http://{address}/poll"),
            token_url: &format!("http://{address}/token"),
            client_id: "client",
            redirect_uri: "https://example.test/cb",
            device_auth_id: "dev-1",
            user_code: "user-code",
            interval_seconds: 5,
        })
        .await
        .expect("pending");
        assert!(matches!(
            polled,
            super::DevicePoll::Pending { retry_after: 5 }
        ));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
