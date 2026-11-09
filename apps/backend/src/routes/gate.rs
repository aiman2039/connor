//! Access gate for the local server: a per-session token and a Host check.
//!
//! - Every request must name a loopback host (`localhost`, `127.0.0.1`, `[::1]`), so a
//!   page on another site cannot reach the server through DNS rebinding.
//! - `/api/*` needs the session token in the `x-connor-token` header or the
//!   `connor_token` cookie. Opening `/?token=<token>` once sets the cookie (HttpOnly,
//!   SameSite=Strict) and redirects to the same page without the token.
//! - Static files (the built UI) need no token; they hold no repo data.
//!
//! `CONNOR_TOKEN` sets the token (the dev script shares it with the Vite proxy);
//! `CONNOR_TOKEN=off` disables the token check (the Host check stays).

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

pub const TOKEN_HEADER: &str = "x-connor-token";
pub const TOKEN_COOKIE: &str = "connor_token";

#[derive(Clone, Debug)]
pub struct AccessGate {
    /// `None` = token check disabled.
    token: Option<String>,
}

impl AccessGate {
    /// From `CONNOR_TOKEN`: unset or empty = a fresh random token, `off` = no token.
    pub fn from_env() -> Self {
        match std::env::var("CONNOR_TOKEN") {
            Ok(v) if crate::config::EnvFlag::is_off(&v) => Self { token: None },
            Ok(v) if !v.trim().is_empty() => Self::with_token(v.trim()),
            _ => Self::random(),
        }
    }

    pub fn random() -> Self {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        Self { token: Some(token) }
    }

    pub fn with_token(token: &str) -> Self {
        Self {
            token: Some(token.to_string()),
        }
    }

    pub fn disabled() -> Self {
        Self { token: None }
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// The URL to open: carries the token when the check is on.
    pub fn url(&self, base: &str) -> String {
        match &self.token {
            Some(token) => format!("{base}/?token={token}"),
            None => format!("{base}/"),
        }
    }

    pub async fn guard(State(gate): State<Self>, request: Request, next: Next) -> Response {
        if !Self::loopback_host(request.headers()) {
            return (StatusCode::FORBIDDEN, "connor: host not allowed").into_response();
        }
        let Some(token) = gate.token.as_deref() else {
            return next.run(request).await;
        };
        let path = request.uri().path();
        if path == "/api" || path.starts_with("/api/") {
            if Self::presented(request.headers()).is_some_and(|t| Self::same(t, token)) {
                return next.run(request).await;
            }
            return (
                StatusCode::UNAUTHORIZED,
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"error":"missing or wrong session token; open the URL the server printed"}"#,
            )
                .into_response();
        }
        if let Some(given) = Self::query_token(request.uri().query()) {
            if !Self::same(&given, token) {
                return (StatusCode::UNAUTHORIZED, "connor: wrong token in the URL")
                    .into_response();
            }
            let cookie = format!("{TOKEN_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/");
            let mut response = (StatusCode::SEE_OTHER, "").into_response();
            let headers = response.headers_mut();
            if let (Ok(cookie), Ok(location)) =
                (HeaderValue::from_str(&cookie), HeaderValue::from_str(path))
            {
                headers.insert(header::SET_COOKIE, cookie);
                headers.insert(header::LOCATION, location);
            }
            return response;
        }
        next.run(request).await
    }

    fn loopback_host(headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            // HTTP/1.1 requires Host; requests without one come from in-process tests.
            return true;
        };
        let name = match host.strip_prefix('[') {
            Some(rest) => rest.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        };
        matches!(name, "localhost" | "127.0.0.1" | "::1")
    }

    fn presented(headers: &HeaderMap) -> Option<&str> {
        if let Some(value) = headers.get(TOKEN_HEADER).and_then(|v| v.to_str().ok()) {
            return Some(value);
        }
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .find_map(|pair| pair.trim().strip_prefix(TOKEN_COOKIE)?.strip_prefix('='))
    }

    fn query_token(query: Option<&str>) -> Option<String> {
        query?
            .split('&')
            .find_map(|pair| pair.strip_prefix("token="))
            .map(str::to_string)
    }

    /// Compares digests so the time taken does not depend on how much of the token matched.
    fn same(given: &str, token: &str) -> bool {
        Sha256::digest(given.as_bytes()) == Sha256::digest(token.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::routing::get;
    use tower::ServiceExt;

    fn app(gate: AccessGate) -> Router {
        Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .route("/", get(|| async { "index" }))
            .layer(axum::middleware::from_fn_with_state(
                gate,
                AccessGate::guard,
            ))
    }

    async fn call(gate: &AccessGate, uri: &str, headers: &[(&str, &str)]) -> Response {
        let mut req = Request::builder().uri(uri).header("host", "127.0.0.1:3001");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        app(gate.clone())
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn api_needs_the_token_in_a_header_or_cookie() {
        let gate = AccessGate::with_token("s3cret");
        assert_eq!(
            call(&gate, "/api/health", &[]).await.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&gate, "/api/health", &[(TOKEN_HEADER, "nope")])
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&gate, "/api/health", &[(TOKEN_HEADER, "s3cret")])
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            call(
                &gate,
                "/api/health",
                &[("cookie", "a=b; connor_token=s3cret")]
            )
            .await
            .status(),
            StatusCode::OK
        );
        assert_eq!(
            call(&gate, "/", &[]).await.status(),
            StatusCode::OK,
            "static needs no token"
        );
        let off = AccessGate::disabled();
        assert_eq!(
            call(&off, "/api/health", &[]).await.status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn token_link_sets_the_cookie_and_redirects() {
        let gate = AccessGate::with_token("s3cret");
        let res = call(&gate, "/?token=s3cret", &[]).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()[header::LOCATION], "/");
        let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(
            cookie.starts_with("connor_token=s3cret;") && cookie.contains("HttpOnly"),
            "{cookie}"
        );
        assert_eq!(
            call(&gate, "/?token=bad", &[]).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn foreign_hosts_are_rejected() {
        let gate = AccessGate::disabled();
        let req = Request::builder()
            .uri("/api/health")
            .header("host", "evil.example:3001")
            .body(Body::empty())
            .unwrap();
        let res = app(gate.clone()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        for host in ["localhost:5173", "[::1]:3001", "127.0.0.1"] {
            let req = Request::builder()
                .uri("/api/health")
                .header("host", host)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                app(gate.clone()).oneshot(req).await.unwrap().status(),
                StatusCode::OK,
                "{host}"
            );
        }
        assert!(
            AccessGate::random()
                .url("http://127.0.0.1:3001")
                .contains("/?token=")
        );
    }
}
