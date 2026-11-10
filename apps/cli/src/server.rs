//! A client for a running `connor serve`: its HTTP API with the session token.
//!
//! Trust: the token comes from `CONNOR_TOKEN` or the `?token=` of `CONNOR_URL` / `--url`
//! (the URL `connor serve` prints), never from a flag of its own, so it does not show
//! in `ps`. The client talks to loopback hosts only and ignores proxy settings, so the
//! token never leaves this machine.

use reqwest::{Client, Method, StatusCode, Url};
use serde_json::Value;

/// The server `connor serve` starts by default.
const DEFAULT_URL: &str = "http://127.0.0.1:3001";
const TOKEN_HEADER: &str = "x-connor-token";

/// Why a request failed.
#[derive(Debug)]
pub enum ServerError {
    /// No server, a refused token, or a reply that is not JSON: could not run.
    Unreachable(String),
    /// The server answered with an error status.
    Status { status: StatusCode, reason: String },
}

impl ServerError {
    pub fn reason(&self) -> String {
        match self {
            Self::Unreachable(reason) => reason.clone(),
            Self::Status { reason, .. } => reason.clone(),
        }
    }
}

/// A running `connor serve`.
pub struct Server {
    base: Url,
    token: Option<String>,
    http: Client,
}

impl Server {
    /// `url` (`--url`), else `CONNOR_URL`, else `http://127.0.0.1:3001`; the token from
    /// the URL's `?token=`, else `CONNOR_TOKEN`.
    pub fn connect(url: Option<&str>) -> Result<Self, String> {
        let raw = url
            .map(str::to_string)
            .or_else(|| {
                std::env::var("CONNOR_URL")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_URL.to_string());
        let mut base = Url::parse(raw.trim()).map_err(|err| format!("bad server URL: {err}"))?;
        Self::check_loopback(&base)?;
        let from_url = base
            .query_pairs()
            .find(|(key, _)| key == "token")
            .map(|(_, value)| value.into_owned());
        base.set_query(None);
        base.set_path("/");
        let token = from_url.or_else(|| {
            std::env::var("CONNOR_TOKEN")
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
        });
        let http = Client::builder()
            .no_proxy()
            .build()
            .map_err(|err| format!("cannot start the HTTP client: {err}"))?;
        Ok(Self { base, token, http })
    }

    /// The server only answers loopback hosts; sending the token elsewhere would leak it.
    fn check_loopback(url: &Url) -> Result<(), String> {
        let host = url.host_str().unwrap_or_default();
        if url.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Ok(());
        }
        Err(format!(
            "`{url}` is not a local Connor server; use http://127.0.0.1:<port> (or localhost)"
        ))
    }

    pub async fn get(&self, path: &str) -> Result<Value, ServerError> {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value, ServerError> {
        self.send(Method::POST, path, Some(body)).await
    }

    /// A streaming `GET` (Server-Sent Events); the caller reads the body.
    pub async fn stream(&self, path: &str) -> Result<reqwest::Response, ServerError> {
        let response = self.request(Method::GET, path, None).await?;
        Self::checked(response).await
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ServerError> {
        let response = self.request(method, path, body).await?;
        let response = Self::checked(response).await?;
        response.json().await.map_err(|err| {
            ServerError::Unreachable(format!("the server's reply is not JSON: {err}"))
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<reqwest::Response, ServerError> {
        let url = self
            .base
            .join(path.trim_start_matches('/'))
            .map_err(|err| ServerError::Unreachable(format!("bad path `{path}`: {err}")))?;
        let mut request = self.http.request(method, url);
        if let Some(token) = &self.token {
            request = request.header(TOKEN_HEADER, token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        request.send().await.map_err(|err| {
            ServerError::Unreachable(format!(
                "no Connor server at {}: {err}. Start `connor serve`, or set CONNOR_URL to the URL it printed",
                self.base
            ))
        })
    }

    /// An error status as [`ServerError`]: 401 explains the token; others carry the
    /// server's `error` text.
    async fn checked(response: reqwest::Response) -> Result<reqwest::Response, ServerError> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(ServerError::Unreachable(
                "the server refused the session token: set CONNOR_URL to the URL `connor serve` printed (it carries `?token=`), or CONNOR_TOKEN to the server's token".to_string(),
            ));
        }
        let text = response.text().await.unwrap_or_default();
        let reason = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or(text);
        Err(ServerError::Status {
            status,
            reason: format!("{status}: {reason}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_servers_get_the_token() {
        let ok = |u: &str| Server::check_loopback(&Url::parse(u).unwrap()).is_ok();
        assert!(ok("http://127.0.0.1:3001"));
        assert!(ok("http://localhost:4000/?token=x"));
        assert!(ok("http://[::1]:3001"));
        assert!(!ok("http://example.com:3001"));
        assert!(!ok("https://127.0.0.1:3001"));
        assert!(!ok("http://127.0.0.2:3001"));
    }
}
