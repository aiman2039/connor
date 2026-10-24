//! Provider refresh wire format. A fixture that receives the wrong content
//! type rejects it, so a fallback retry cannot pass.

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::refresh;
use crate::CredentialsError;
use crate::provider::{BrowserFlowConfig, BrowserFlowProtocol};
use crate::refresh::RefreshRequest;

const CODEX: BrowserFlowConfig = BrowserFlowConfig {
    protocol: BrowserFlowProtocol::Codex,
    authorize_url: "https://auth.openai.com/oauth/authorize",
    token_url: "https://auth.openai.com/oauth/token",
    redirect_uri: "http://localhost:1455/auth/callback",
    scopes: "openid profile email offline_access",
};

const CLAUDE: BrowserFlowConfig = BrowserFlowConfig {
    protocol: BrowserFlowProtocol::Claude,
    authorize_url: "https://claude.ai/oauth/authorize",
    token_url: "https://platform.claude.com/v1/oauth/token",
    redirect_uri: "https://platform.claude.com/oauth/code/callback",
    scopes: "user:inference",
};

struct Seen {
    requests: Vec<(HeaderMap, Bytes)>,
}

struct Fixture {
    url: String,
    seen: Arc<Mutex<Seen>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fixture(protocol: BrowserFlowProtocol, success: StatusCode, body: Value) -> Fixture {
    let seen = Arc::new(Mutex::new(Seen {
        requests: Vec::new(),
    }));
    let recorded = Arc::clone(&seen);
    let app = axum::Router::new()
        .route(
            "/token",
            post(
                move |State(seen): State<Arc<Mutex<Seen>>>,
                      headers: HeaderMap,
                      body_bytes: Bytes| {
                    let success = success;
                    let body = body.clone();
                    async move {
                        seen.lock()
                            .expect("lock")
                            .requests
                            .push((headers.clone(), body_bytes));
                        let content_type = headers
                            .get("content-type")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or("");
                        let json_body = content_type.starts_with("application/json");
                        let wrong = match protocol {
                            BrowserFlowProtocol::Claude => !json_body,
                            BrowserFlowProtocol::Codex => json_body,
                        };
                        if wrong {
                            return (
                                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                                axum::Json(json!({"error": "unsupported_content_type"})),
                            )
                                .into_response();
                        }
                        (success, axum::Json(body)).into_response()
                    }
                },
            ),
        )
        .with_state(recorded);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    Fixture {
        url: format!("http://{address}/token"),
        seen,
        task,
    }
}

fn request<'a>(config: &'a BrowserFlowConfig, url: &'a str, token: &'a str) -> RefreshRequest<'a> {
    RefreshRequest {
        config,
        token_url: url,
        client_id: "client",
        refresh_token: token,
    }
}

#[tokio::test]
async fn claude_refresh_posts_json_without_scope_and_does_not_retry() {
    let fixture = fixture(
        BrowserFlowProtocol::Claude,
        StatusCode::OK,
        json!({"access_token": "access-1", "refresh_token": "refresh-1", "expires_in": 3600}),
    )
    .await;
    let tokens = refresh(&request(&CLAUDE, &fixture.url, "old-refresh"))
        .await
        .expect("refresh");
    assert_eq!(tokens.access_token, "access-1");
    assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
    let seen = fixture.seen.lock().expect("lock");
    assert_eq!(seen.requests.len(), 1);
    assert_eq!(seen.requests[0].0["content-type"], "application/json");
    let body: Value = serde_json::from_slice(&seen.requests[0].1).expect("json");
    assert_eq!(
        body,
        json!({"grant_type": "refresh_token", "client_id": "client", "refresh_token": "old-refresh"})
    );
    assert!(body.get("scope").is_none());
}

#[tokio::test]
async fn codex_refresh_posts_form_without_scope_and_rejects_json() {
    let fixture = fixture(
        BrowserFlowProtocol::Codex,
        StatusCode::OK,
        json!({"access_token": "access-1", "expires_in": 3600}),
    )
    .await;
    let tokens = refresh(&request(&CODEX, &fixture.url, "old-refresh"))
        .await
        .expect("refresh");
    assert_eq!(tokens.access_token, "access-1");
    assert!(tokens.refresh_token.is_none());
    let seen = fixture.seen.lock().expect("lock");
    assert_eq!(seen.requests.len(), 1);
    assert_eq!(
        seen.requests[0].0["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        String::from_utf8_lossy(&seen.requests[0].1),
        crate::form_encode(&[
            ("grant_type", "refresh_token"),
            ("client_id", "client"),
            ("refresh_token", "old-refresh"),
        ])
    );
}

#[tokio::test]
async fn invalid_grant_is_reconnect_without_the_provider_body_or_a_retry() {
    let fixture = fixture(
        BrowserFlowProtocol::Claude,
        StatusCode::BAD_REQUEST,
        json!({"error": "invalid_grant", "error_description": "secret-fixture-do-not-leak"}),
    )
    .await;
    let error = refresh(&request(&CLAUDE, &fixture.url, "old-refresh"))
        .await
        .expect_err("rejected");
    assert_eq!(error, CredentialsError::Reconnect);
    let rendered = error.to_string();
    assert!(!rendered.contains("secret-fixture-do-not-leak"));
    assert!(!rendered.contains("old-refresh"));
    assert_eq!(fixture.seen.lock().expect("lock").requests.len(), 1);
}

#[tokio::test]
async fn transient_failure_is_unavailable_and_is_not_retried() {
    let fixture = fixture(
        BrowserFlowProtocol::Codex,
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error": "temporarily_unavailable"}),
    )
    .await;
    let error = refresh(&request(&CODEX, &fixture.url, "old-refresh"))
        .await
        .expect_err("unavailable");
    assert_eq!(error, CredentialsError::Unavailable);
    assert!(!error.to_string().contains("old-refresh"));
    assert_eq!(fixture.seen.lock().expect("lock").requests.len(), 1);
}
