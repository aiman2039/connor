//! Adapted from Pi OAuth tests at a276dabe; see docs/testing/PI-BASELINE.md.

use std::sync::{Arc, Mutex};

use axum::{Router, body::Bytes, extract::State, http::HeaderMap, routing::post};
use serde_json::{Value, json};

use crate::{
    CredentialsError, DevicePoll, EndpointKind, ExchangeRequest, PollRequest, ProviderId,
    StartRequest,
};

#[derive(Default)]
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

async fn fixture(status: u16, response: Value) -> Fixture {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let app = Router::new()
        .route(
            "/token",
            post(
                move |State(seen): State<Arc<Mutex<Seen>>>, headers: HeaderMap, body: Bytes| {
                    let response = response.clone();
                    async move {
                        seen.lock()
                            .expect("requests")
                            .requests
                            .push((headers, body));
                        (
                            axum::http::StatusCode::from_u16(status).expect("status"),
                            axum::Json(response),
                        )
                    }
                },
            ),
        )
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}/token", listener.local_addr().expect("address"));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    Fixture { url, seen, task }
}

fn tokens() -> Value {
    json!({"access_token":"new-access", "refresh_token":"new-refresh", "expires_in":3600})
}

#[tokio::test]
async fn pi_device_start_accepts_string_interval_and_sends_client_id() {
    let fixture = fixture(
        200,
        json!({"device_auth_id":"device-auth-id", "user_code":"ABCD-1234", "interval":"5"}),
    )
    .await;
    let result = crate::start(&StartRequest {
        url: &fixture.url,
        client_id: "app_EMoamEEZ73f0CkXaXp7hrann",
    })
    .await
    .expect("start");
    assert_eq!(result.interval, 5);
    assert_eq!(result.user_code, "ABCD-1234");
    let seen = fixture.seen.lock().expect("requests");
    assert_eq!(seen.requests.len(), 1);
    assert_eq!(seen.requests[0].0["content-type"], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&seen.requests[0].1).expect("json"),
        json!({"client_id":"app_EMoamEEZ73f0CkXaXp7hrann"})
    );
}

#[tokio::test]
async fn pi_device_poll_403_and_404_are_pending_without_token_exchange() {
    for status in [403, 404] {
        let fixture = fixture(status, json!({})).await;
        let result = crate::poll(&PollRequest {
            poll_url: &fixture.url,
            token_url: &fixture.url,
            client_id: "client",
            redirect_uri: "https://auth.openai.com/deviceauth/callback",
            device_auth_id: "device-auth-id",
            user_code: "ABCD-1234",
            interval_seconds: 5,
        })
        .await
        .expect("pending");
        assert_eq!(result, DevicePoll::Pending { retry_after: 5 });
        let seen = fixture.seen.lock().expect("requests");
        assert_eq!(seen.requests.len(), 1);
        assert_eq!(
            serde_json::from_slice::<Value>(&seen.requests[0].1).expect("json"),
            json!({"device_auth_id":"device-auth-id", "user_code":"ABCD-1234"})
        );
    }
}

#[tokio::test]
async fn pi_device_approval_exchanges_code_and_verifier_once() {
    let token = fixture(200, tokens()).await;
    let approval = fixture(
        200,
        json!({"authorization_code":"oauth-code", "code_verifier":"device-code-verifier"}),
    )
    .await;
    let result = crate::poll(&PollRequest {
        poll_url: &approval.url,
        token_url: &token.url,
        client_id: "client",
        redirect_uri: "https://auth.openai.com/deviceauth/callback",
        device_auth_id: "device-auth-id",
        user_code: "ABCD-1234",
        interval_seconds: 5,
    })
    .await
    .expect("approved");
    let DevicePoll::Authorized(result) = result else {
        panic!("expected authorization");
    };
    assert_eq!(result.access_token, "new-access");
    let seen = token.seen.lock().expect("requests");
    assert_eq!(seen.requests.len(), 1);
    assert_eq!(
        seen.requests[0].0["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        String::from_utf8_lossy(&seen.requests[0].1),
        crate::form_encode(&[
            ("grant_type", "authorization_code"),
            ("code", "oauth-code"),
            ("code_verifier", "device-code-verifier"),
            ("client_id", "client"),
            (
                "redirect_uri",
                "https://auth.openai.com/deviceauth/callback"
            )
        ])
    );
}

async fn browser_exchange(
    fixture: &Fixture,
    provider: ProviderId,
    code: &str,
) -> Result<crate::ProviderTokens, CredentialsError> {
    let config = crate::browser_flow_config(provider, EndpointKind::Subscription).expect("config");
    crate::exchange(&ExchangeRequest {
        config: &config,
        token_url: &fixture.url,
        client_id: "client",
        code,
        code_verifier: "verifier",
        state: "state",
    })
    .await
}

#[tokio::test]
async fn pi_anthropic_copy_code_login_uses_json_and_provider_redirect() {
    let fixture = fixture(200, tokens()).await;
    let result = browser_exchange(&fixture, ProviderId::Anthropic, "oauth-code#state")
        .await
        .expect("exchange");
    assert_eq!(result.access_token, "new-access");
    assert_eq!(result.refresh_token.as_deref(), Some("new-refresh"));
    let seen = fixture.seen.lock().expect("requests");
    assert_eq!(seen.requests.len(), 1);
    assert_eq!(seen.requests[0].0["content-type"], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&seen.requests[0].1).expect("json"),
        json!({"grant_type":"authorization_code", "client_id":"client", "code":"oauth-code", "state":"state", "code_verifier":"verifier", "redirect_uri":"https://platform.claude.com/oauth/code/callback"})
    );
}

#[tokio::test]
async fn pi_anthropic_state_mismatch_never_exchanges_tokens() {
    let fixture = fixture(200, tokens()).await;
    assert!(
        browser_exchange(&fixture, ProviderId::Anthropic, "oauth-code#wrong")
            .await
            .is_err()
    );
    assert!(fixture.seen.lock().expect("requests").requests.is_empty());
}

#[tokio::test]
async fn pi_codex_browser_exchange_preserves_localhost_redirect() {
    let fixture = fixture(200, tokens()).await;
    browser_exchange(&fixture, ProviderId::OpenAi, "oauth-code")
        .await
        .expect("exchange");
    let seen = fixture.seen.lock().expect("requests");
    assert_eq!(
        seen.requests[0].0["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        String::from_utf8_lossy(&seen.requests[0].1),
        crate::form_encode(&[
            ("grant_type", "authorization_code"),
            ("client_id", "client"),
            ("code", "oauth-code"),
            ("redirect_uri", "http://localhost:1455/auth/callback"),
            ("code_verifier", "verifier")
        ])
    );
}

#[tokio::test]
async fn pi_refresh_rotates_tokens_without_requesting_scope() {
    let fixture = fixture(200, tokens()).await;
    let result = crate::exchange_form(
        &fixture.url,
        crate::form_encode(&[
            ("grant_type", "refresh_token"),
            ("client_id", "client"),
            ("refresh_token", "old-refresh"),
        ]),
    )
    .await
    .expect("refresh");
    assert_eq!(result.access_token, "new-access");
    assert_eq!(result.refresh_token.as_deref(), Some("new-refresh"));
    assert_eq!(result.expires_in, Some(3600));
    let seen = fixture.seen.lock().expect("requests");
    assert_eq!(seen.requests.len(), 1);
    assert!(!String::from_utf8_lossy(&seen.requests[0].1).contains("scope="));
}

#[tokio::test]
async fn pi_refresh_failure_returns_error_without_replaying_request() {
    let fixture = fixture(
        400,
        json!({"error":"invalid_grant", "error_description":"secret-fixture"}),
    )
    .await;
    let error = crate::exchange_form(&fixture.url, "grant_type=refresh_token".into())
        .await
        .expect_err("rejected");
    assert_eq!(error, CredentialsError::Reconnect);
    assert!(!error.to_string().contains("secret-fixture"));
    assert_eq!(fixture.seen.lock().expect("requests").requests.len(), 1);
}
