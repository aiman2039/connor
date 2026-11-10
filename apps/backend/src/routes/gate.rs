//! Access gate for the local server: a per-session token, a Host check and an Origin check.
//!
//! - Every request must name a loopback host (`localhost`, `127.0.0.1`, `[::1]`), so a
//!   page on another site cannot reach the server through DNS rebinding.
//! - A browser request from another origin is refused (403), also with `CONNOR_TOKEN=off`:
//!   an `Origin` header must be `http://<Host>` exactly (the origin the browser loaded the
//!   UI from; behind the Vite dev proxy the Host stays the dev server's). A request that
//!   is not GET or HEAD and has no `Origin` is checked on its `Referer`; a WebSocket
//!   upgrade must carry an `Origin`. Another port is another origin, so a page on
//!   `http://localhost:<other port>` (such as a worktree's `scripts.run.dev` server) is
//!   refused even though the browser sends it the cookie (same site). Requests with neither
//!   header (`connor thread`, `curl`) pass to the token check.
//! - `/api/*` needs the session token in the `x-connor-token` header or the
//!   `connor_token` cookie. Opening `/?token=<token>` once sets the cookie (HttpOnly,
//!   SameSite=Strict) and redirects to the same page without the token.
//! - Static files (the built UI) need no token; they hold no repo data.
//!
//! `CONNOR_TOKEN` sets the token (the dev script shares it with the Vite proxy);
//! `CONNOR_TOKEN=off` disables the token check (the Host check stays).

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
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
        if !Self::same_origin(&request) {
            return (
                StatusCode::FORBIDDEN,
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"error":"request from another origin refused"}"#,
            )
                .into_response();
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

    /// False for a browser request from another origin (see the module notes).
    fn same_origin(request: &Request) -> bool {
        let headers = request.headers();
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            // HTTP/1.1 requires Host; requests without one come from in-process tests.
            return true;
        };
        let own = format!("http://{host}");
        let text = |name: header::HeaderName| headers.get(name).map(|v| v.to_str().unwrap_or(""));
        if let Some(origin) = text(header::ORIGIN) {
            return origin.eq_ignore_ascii_case(&own);
        }
        if headers.contains_key(header::UPGRADE) {
            return false;
        }
        if matches!(*request.method(), Method::GET | Method::HEAD) {
            return true;
        }
        text(header::REFERER)
            .is_none_or(|referer| Self::origin_of(referer).eq_ignore_ascii_case(&own))
    }

    /// `scheme://host[:port]` of a URL: everything before the first `/` after `://`.
    fn origin_of(url: &str) -> &str {
        let Some(start) = url.find("://").map(|i| i + 3) else {
            return url;
        };
        let end = url[start..]
            .find(['/', '?', '#'])
            .map_or(url.len(), |i| start + i);
        &url[..end]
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
            cookie.starts_with("connor_token=s3cret;")
                && cookie.contains("; HttpOnly")
                && cookie.contains("; SameSite=Strict"),
            "{cookie}"
        );
        assert_eq!(
            call(&gate, "/?token=bad", &[]).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }

    async fn send(
        gate: &AccessGate,
        method: &str,
        host: &str,
        headers: &[(&str, &str)],
    ) -> StatusCode {
        let mut req = Request::builder()
            .method(method)
            .uri("/api/health")
            .header("host", host);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let app = Router::new()
            .route(
                "/api/health",
                get(|| async { "ok" }).post(|| async { "ok" }),
            )
            .layer(axum::middleware::from_fn_with_state(
                gate.clone(),
                AccessGate::guard,
            ));
        app.oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn requests_from_another_origin_are_refused() {
        let token = AccessGate::with_token("s3cret");
        let off = AccessGate::disabled();
        let host = "127.0.0.1:3001";
        let auth = (TOKEN_HEADER, "s3cret");
        for gate in [&token, &off] {
            // Refused: another port (a worktree dev server), another site, `null`, also
            // with the right token (the browser sends the cookie to every localhost port).
            for origin in [
                "http://127.0.0.1:5174",
                "http://localhost:3001",
                "https://evil.example",
                "null",
            ] {
                for method in ["POST", "GET"] {
                    assert_eq!(
                        send(gate, method, host, &[auth, ("origin", origin)]).await,
                        StatusCode::FORBIDDEN,
                        "{method} {origin}"
                    );
                }
            }
            assert_eq!(
                send(
                    gate,
                    "POST",
                    host,
                    &[auth, ("referer", "http://localhost:20001/app")]
                )
                .await,
                StatusCode::FORBIDDEN,
                "Referer is the fallback"
            );
            let upgrade = [auth, ("connection", "upgrade"), ("upgrade", "websocket")];
            assert_eq!(
                send(gate, "GET", host, &upgrade).await,
                StatusCode::FORBIDDEN,
                "an upgrade needs an Origin"
            );
            // Allowed: the server's own origin, and clients with neither header.
            let own = ("origin", "http://127.0.0.1:3001");
            assert_eq!(send(gate, "POST", host, &[auth, own]).await, StatusCode::OK);
            assert_eq!(send(gate, "GET", host, &[auth, own]).await, StatusCode::OK);
            assert_eq!(
                send(
                    gate,
                    "POST",
                    host,
                    &[auth, ("referer", "http://127.0.0.1:3001/?x=1")]
                )
                .await,
                StatusCode::OK
            );
            assert_eq!(
                send(gate, "POST", host, &[auth]).await,
                StatusCode::OK,
                "CLI"
            );
            assert_eq!(
                send(gate, "GET", host, &[auth, ("referer", "http://x.example/")]).await,
                StatusCode::OK
            );
            // Behind the Vite dev proxy the Host stays the dev server's.
            assert_eq!(
                send(
                    gate,
                    "POST",
                    "localhost:5173",
                    &[auth, ("origin", "http://localhost:5173")]
                )
                .await,
                StatusCode::OK
            );
        }
        assert_eq!(
            send(&token, "POST", host, &[("origin", "http://127.0.0.1:3001")]).await,
            StatusCode::UNAUTHORIZED,
            "the Origin check does not replace the token"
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
