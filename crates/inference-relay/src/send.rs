use std::time::Duration;

use futures_util::StreamExt;

/// Already-filtered request plus the caller-supplied authorization value.
pub struct RelayRequest<'a> {
    pub url: &'a str,
    pub method: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
    pub authorization: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelayMeta {
    pub status: u16,
    pub quota: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    #[error("relay transport failed")]
    Transport,
    #[error("client closed the relay")]
    ClientClosed(RelayMeta),
    #[error("capture sink failed")]
    Capture(RelayMeta),
    /// The upstream reported a failure (e.g. `response.failed`) but the
    /// response arrived, so its status and quota headers are preserved.
    #[error("upstream response failed")]
    UpstreamFailed(RelayMeta),
}

pub trait ByteSink {
    /// # Errors
    ///
    /// Returns an error when the sink can take no more bytes.
    fn write_chunk(
        &mut self,
        chunk: &[u8],
    ) -> impl std::future::Future<Output = Result<(), std::io::Error>> + Send;
}

/// Sends one request. Hop headers are dropped. `authorization` is not written to either sink.
///
/// # Errors
///
/// Returns [`RelayError::Transport`] when the provider cannot be called, and a sink error
/// after any bytes already written.
pub async fn send_once<C, K>(
    request: &RelayRequest<'_>,
    client_sink: &mut C,
    capture_sink: &mut K,
) -> Result<RelayMeta, RelayError>
where
    C: ByteSink,
    K: ByteSink,
{
    start_relay(request)
        .await?
        .pump(client_sink, capture_sink)
        .await
}

/// Sends the request and returns the upstream headers without reading the
/// body. The caller sets the client status from [`PendingRelay::status`]
/// and drives the body with [`PendingRelay::pump`], usually in a background
/// task so chunks stream to the client as they arrive.
///
/// # Errors
///
/// Returns [`RelayError::Transport`] when the provider cannot be called.
pub async fn start_relay(request: &RelayRequest<'_>) -> Result<PendingRelay, RelayError> {
    let method =
        reqwest::Method::from_bytes(request.method.as_bytes()).unwrap_or(reqwest::Method::POST);
    let mut builder = client()?.request(method, request.url);
    for (name, value) in request.headers {
        if keep_request_header(name) {
            builder = builder.header(*name, *value);
        }
    }
    builder = builder.header("authorization", request.authorization);
    let response = builder
        .body(request.body.to_vec())
        .send()
        .await
        .map_err(|_| RelayError::Transport)?;
    let status = response.status().as_u16();
    let quota = quota_headers(response.headers());
    Ok(PendingRelay {
        status,
        quota,
        response,
    })
}

/// An upstream response with headers received and the body still unread.
pub struct PendingRelay {
    status: u16,
    quota: Vec<(String, String)>,
    response: reqwest::Response,
}

impl PendingRelay {
    /// Upstream status, for the client response line.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// Rate-limit headers captured with the upstream headers. Read before
    /// pumping so finalization still records provider telemetry when the
    /// body never completes (for example, a client disconnect mid-stall).
    #[must_use]
    pub fn quota(&self) -> &[(String, String)] {
        &self.quota
    }

    /// Provider correlation identifier only; no other upstream headers are exposed.
    pub fn upstream_request_id(&self) -> Option<&str> {
        self.response
            .headers()
            .get("x-request-id")?
            .to_str()
            .ok()
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 200
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            })
    }

    /// Upstream backoff from `retry-after-ms` / `retry-after`, if valid.
    /// See [`crate::parse_retry_after`].
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        let headers = self.response.headers();
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        crate::parse_retry_after(
            header("retry-after-ms"),
            header("retry-after"),
            std::time::SystemTime::now(),
        )
    }

    /// Pumps the body to both sinks.
    ///
    /// # Errors
    ///
    /// Returns [`RelayError::Transport`] when the body stream breaks, and a
    /// sink error after any bytes already written.
    pub async fn pump<C, K>(
        self,
        client_sink: &mut C,
        capture_sink: &mut K,
    ) -> Result<RelayMeta, RelayError>
    where
        C: ByteSink,
        K: ByteSink,
    {
        let meta = RelayMeta {
            status: self.status,
            quota: self.quota,
        };
        let mut stream = self.response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| RelayError::Transport)?;
            if client_sink.write_chunk(&chunk).await.is_err() {
                return Err(RelayError::ClientClosed(meta));
            }
            if capture_sink.write_chunk(&chunk).await.is_err() {
                return Err(RelayError::Capture(meta));
            }
        }
        Ok(meta)
    }
}

fn keep_request_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !matches!(
        name.as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "te"
            | "trailer"
            | "upgrade"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "authorization"
            | "x-api-key"
            | "x-goog-api-key"
    ) && !name.starts_with("x-proxy-")
}

fn quota_headers(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(name, value)| {
            let name = name.as_str();
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("x-ratelimit-")
                || lower.starts_with("x-codex-")
                || lower.starts_with("anthropic-ratelimit-")
            {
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

fn client() -> Result<reqwest::Client, RelayError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| RelayError::Transport)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{Router, body::Bytes, extract::State, http::HeaderMap, routing::any};
    use tokio::net::TcpListener;

    use super::{ByteSink, RelayRequest, keep_request_header, send_once};

    #[test]
    fn provider_api_key_headers_are_dropped_without_a_server() {
        assert!(!keep_request_header("x-api-key"));
        assert!(!keep_request_header("X-API-Key"));
        assert!(!keep_request_header("x-goog-api-key"));
        assert!(!keep_request_header("authorization"));
        assert!(keep_request_header("content-type"));
        assert!(keep_request_header("user-agent"));
    }

    struct Mem(Vec<u8>);

    impl ByteSink for Mem {
        async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), std::io::Error> {
            self.0.extend_from_slice(chunk);
            Ok(())
        }
    }

    struct Seen {
        auth: String,
        body: Bytes,
        hop: bool,
        leaked_key: bool,
    }

    async fn record(
        State(seen): State<Arc<Mutex<Seen>>>,
        headers: HeaderMap,
        body: Bytes,
    ) -> axum::response::Response {
        let auth = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let hop = headers.contains_key("connection") || headers.contains_key("x-proxy-token");
        let leaked_key =
            headers.contains_key("x-api-key") || headers.contains_key("x-goog-api-key");
        *seen.lock().expect("lock") = Seen {
            auth,
            body,
            hop,
            leaked_key,
        };
        axum::response::Response::builder()
            .header("x-codex-primary-used-percent", "10")
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from("event: a\n\ndata: 1\n\n"))
            .expect("response")
    }

    #[tokio::test]
    async fn relays_exact_body_and_hides_auth_from_capture() {
        let seen = Arc::new(Mutex::new(Seen {
            auth: String::new(),
            body: Bytes::new(),
            hop: false,
            leaked_key: false,
        }));
        let app = Router::new()
            .route("/v1/responses", any(record))
            .with_state(Arc::clone(&seen));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        let mut client = Mem(Vec::new());
        let mut capture = Mem(Vec::new());
        let meta = send_once(
            &RelayRequest {
                url: &format!("http://{address}/v1/responses"),
                method: "POST",
                headers: &[
                    ("connection", "close"),
                    ("x-proxy-token", "secret"),
                    ("content-type", "application/json"),
                ],
                body: br#"{"model":"gpt"}"#,
                authorization: "Bearer provider-secret",
            },
            &mut client,
            &mut capture,
        )
        .await
        .expect("relay");
        assert_eq!(meta.status, 200);
        assert_eq!(
            meta.quota,
            vec![("x-codex-primary-used-percent".to_owned(), "10".to_owned())]
        );
        assert_eq!(client.0, b"event: a\n\ndata: 1\n\n");
        assert_eq!(capture.0, client.0);
        assert!(
            !capture
                .0
                .windows(15)
                .any(|window| window == b"provider-secret")
        );
        let recorded = seen.lock().expect("lock");
        assert_eq!(recorded.auth, "Bearer provider-secret");
        assert_eq!(recorded.body.as_ref(), br#"{"model":"gpt"}"#);
        assert!(!recorded.hop);
    }

    #[tokio::test]
    async fn strips_provider_api_key_headers() {
        let seen = Arc::new(Mutex::new(Seen {
            auth: String::new(),
            body: Bytes::new(),
            hop: false,
            leaked_key: true,
        }));
        let app = Router::new()
            .route("/v1/responses", any(record))
            .with_state(Arc::clone(&seen));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        let mut client = Mem(Vec::new());
        let mut capture = Mem(Vec::new());
        send_once(
            &RelayRequest {
                url: &format!("http://{address}/v1/responses"),
                method: "POST",
                headers: &[
                    ("x-api-key", "caller-key"),
                    ("x-goog-api-key", "caller-google-key"),
                    ("content-type", "application/json"),
                ],
                body: br#"{"model":"gpt"}"#,
                authorization: "Bearer [REDACTED]",
            },
            &mut client,
            &mut capture,
        )
        .await
        .expect("relay");
        let recorded = seen.lock().expect("lock");
        assert!(!recorded.leaked_key);
    }

    struct FailAfter {
        seen: usize,
        body: Vec<u8>,
    }

    impl ByteSink for FailAfter {
        async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), std::io::Error> {
            self.body.extend_from_slice(chunk);
            self.seen += 1;
            if self.seen > 1 {
                return Err(std::io::Error::other("client closed"));
            }
            Ok(())
        }
    }

    async fn serve(status: u16, chunks: &'static [&'static str]) -> String {
        let app = Router::new().route(
            "/upstream",
            any(move || async move {
                let stream = futures_util::stream::iter(chunks.iter().map(|chunk| {
                    Ok::<axum::body::Bytes, std::io::Error>(axum::body::Bytes::from(*chunk))
                }));
                axum::response::Response::builder()
                    .status(status)
                    .body(axum::body::Body::from_stream(stream))
                    .expect("response")
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        format!("http://{address}/upstream")
    }

    #[tokio::test]
    async fn split_relay_exposes_the_status_before_the_body() {
        let url = serve(429, &["slow down"]).await;
        let mut client = Mem(Vec::new());
        let mut capture = Mem(Vec::new());
        let pending = super::start_relay(&RelayRequest {
            url: &url,
            method: "POST",
            headers: &[],
            body: b"{}",
            authorization: "Bearer [REDACTED]",
        })
        .await
        .expect("headers");
        assert_eq!(pending.status(), 429);
        let meta = pending.pump(&mut client, &mut capture).await.expect("pump");
        assert_eq!(meta.status, 429);
        assert_eq!(client.0, b"slow down");
        assert_eq!(capture.0, b"slow down");
    }

    #[tokio::test]
    async fn upstream_error_status_is_returned_with_the_body() {
        let url = serve(429, &["slow down"]).await;
        let mut client = Mem(Vec::new());
        let mut capture = Mem(Vec::new());
        let meta = send_once(
            &RelayRequest {
                url: &url,
                method: "POST",
                headers: &[],
                body: b"{}",
                authorization: "Bearer secret",
            },
            &mut client,
            &mut capture,
        )
        .await
        .expect("relay");
        assert_eq!(meta.status, 429);
        assert_eq!(client.0, b"slow down");
        assert_eq!(capture.0, b"slow down");
    }

    #[tokio::test]
    async fn client_cancel_keeps_the_captured_prefix() {
        let url = serve(200, &["one", "two"]).await;
        let mut client = FailAfter {
            seen: 0,
            body: Vec::new(),
        };
        let mut capture = Mem(Vec::new());
        let error = send_once(
            &RelayRequest {
                url: &url,
                method: "POST",
                headers: &[],
                body: b"{}",
                authorization: "Bearer secret",
            },
            &mut client,
            &mut capture,
        )
        .await
        .expect_err("closed");
        assert!(matches!(error, super::RelayError::ClientClosed(_)));
        assert_eq!(capture.0, b"one");
    }

    struct FailCapture {
        body: Vec<u8>,
        limit: usize,
    }

    impl ByteSink for FailCapture {
        async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), std::io::Error> {
            if self.body.len() + chunk.len() > self.limit {
                return Err(std::io::Error::other("capture failed"));
            }
            self.body.extend_from_slice(chunk);
            Ok(())
        }
    }

    #[tokio::test]
    async fn capture_failure_keeps_bytes_already_delivered() {
        let url = serve(200, &["one", "two"]).await;
        let mut client = Mem(Vec::new());
        let mut capture = FailCapture {
            body: Vec::new(),
            limit: 3,
        };
        let error = send_once(
            &RelayRequest {
                url: &url,
                method: "POST",
                headers: &[],
                body: b"{}",
                authorization: "Bearer secret",
            },
            &mut client,
            &mut capture,
        )
        .await
        .expect_err("capture");
        assert!(matches!(error, super::RelayError::Capture(meta) if meta.status == 200));
        assert_eq!(client.0, b"onetwo");
        assert_eq!(capture.body, b"one");
    }
}
