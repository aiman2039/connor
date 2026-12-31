//! Streamed model calls: server-sent events in, the full reply out.
//!
//! The adapter's [`StreamAssembler`] reads each event, reports text and reasoning pieces
//! for display, and rebuilds the body a non-streamed call returns. So a streamed turn has
//! the same [`super::RawTurn`] as a non-streamed one.
//!
//! Retries: until the 2xx header arrives, as for a non-streamed call. A stream that then
//! breaks before its last event is started again once; pieces already shown are withdrawn
//! with [`ModelDelta::Reset`]. An error event from the provider is not retried.

use futures_util::StreamExt as _;
use serde_json::Value;

use super::retry::{RetryHelpers, RetryPolicy};
use super::{HttpHelpers, LlmError, ModelDelta, RateLimit};

/// Tries for one call when the stream breaks after it started.
const STREAM_TRIES: u32 = 2;

/// Rebuilds one provider's reply from its stream events.
pub(super) trait StreamAssembler: Default + Send {
    /// Takes one event's JSON data. `Err` holds the provider's error body and ends the call.
    fn event(
        &mut self,
        data: &Value,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<(), Value>;

    /// True after the provider's last event.
    fn done(&self) -> bool;

    /// The reply in the shape of the non-streamed body.
    fn finish(self) -> Value;
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct SseEvent {
    pub(super) event: String,
    pub(super) data: String,
}

/// Splits a byte stream into events. Chunks may end anywhere, also inside a character.
#[derive(Default)]
pub(super) struct SseParser {
    pending: Vec<u8>,
    event: String,
    data: String,
}

impl SseParser {
    pub(super) fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        let mut start = 0;
        while let Some(len) = self.pending[start..].iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&self.pending[start..start + len]).into_owned();
            start += len + 1;
            if let Some(event) = self.line(line.strip_suffix('\r').unwrap_or(&line)) {
                events.push(event);
            }
        }
        self.pending.drain(..start);
        events
    }

    /// One line; a blank line ends the event.
    fn line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            if self.event.is_empty() && self.data.is_empty() {
                return None;
            }
            return Some(SseEvent {
                event: std::mem::take(&mut self.event),
                data: std::mem::take(&mut self.data),
            });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = value.to_string(),
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        None
    }
}

/// How reading one stream ended.
enum StreamEnd {
    Complete(Value),
    /// The connection ended before the last event.
    Broken(String),
}

pub(super) struct SseHelpers;

impl SseHelpers {
    /// Sends a JSON POST that asks for a stream and returns the rebuilt reply body. A
    /// server that answers with plain JSON (no stream) gives that body, with no deltas.
    pub(super) async fn post<A: StreamAssembler>(
        request: reqwest::RequestBuilder,
        url: &str,
        body: &Value,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<Value, LlmError> {
        Self::post_with::<A>(request, url, body, &RetryPolicy::STANDARD, on_delta).await
    }

    pub(super) async fn post_with<A: StreamAssembler>(
        request: reqwest::RequestBuilder,
        url: &str,
        body: &Value,
        policy: &RetryPolicy,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<Value, LlmError> {
        let request = request.json(body);
        let mut shown = false;
        let mut broken = String::new();
        for attempt in 0..STREAM_TRIES {
            if shown {
                on_delta(ModelDelta::Reset);
                shown = false;
            }
            let Some(current) = request.try_clone() else {
                break;
            };
            let response = RetryHelpers::open(current, url, policy).await?;
            if !Self::is_event_stream(&response) {
                let text = tokio::time::timeout(HttpHelpers::TIMEOUT, response.text())
                    .await
                    .map_err(|_| RetryHelpers::stalled(url, HttpHelpers::TIMEOUT))?
                    .map_err(|err| Self::transport(url, &err.to_string()))?;
                return HttpHelpers::decode(url, &text);
            }
            let mut track = |delta: ModelDelta| {
                shown = true;
                on_delta(delta);
            };
            match Self::read::<A>(response, url, policy.idle, &mut track).await? {
                StreamEnd::Complete(value) => return Ok(value),
                StreamEnd::Broken(reason) => {
                    tracing::warn!("model stream broke (try {}): {reason}", attempt + 1);
                    broken = reason;
                }
            }
        }
        Err(Self::transport(url, &broken))
    }

    fn is_event_stream(response: &reqwest::Response) -> bool {
        response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"))
    }

    async fn read<A: StreamAssembler>(
        response: reqwest::Response,
        url: &str,
        idle: std::time::Duration,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<StreamEnd, LlmError> {
        let mut parser = SseParser::default();
        let mut assembler = A::default();
        let mut stream = response.bytes_stream();
        // A stall already cost the user minutes: no second try.
        while let Some(chunk) = tokio::time::timeout(idle, stream.next())
            .await
            .map_err(|_| RetryHelpers::stalled(url, idle))?
        {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(err) => return Ok(StreamEnd::Broken(err.to_string())),
            };
            for event in parser.push(&chunk) {
                let Ok(data) = serde_json::from_str::<Value>(&event.data) else {
                    // OpenAI-compatible servers end with `data: [DONE]`.
                    continue;
                };
                assembler
                    .event(&data, on_delta)
                    .map_err(|error| Self::provider_error(url, &error))?;
            }
            // Do not wait for the server to close the connection.
            if assembler.done() {
                break;
            }
        }
        Ok(if assembler.done() {
            StreamEnd::Complete(assembler.finish())
        } else {
            StreamEnd::Broken("the stream ended before the reply was complete".to_string())
        })
    }

    /// An error the provider sent inside a 2xx stream.
    fn provider_error(url: &str, error: &Value) -> LlmError {
        match RateLimit::from_json(error, std::time::SystemTime::now()) {
            Some(limit) => LlmError::RateLimited {
                url: url.to_string(),
                limit,
            },
            None => LlmError::Http {
                url: url.to_string(),
                status: 200,
                body: error.to_string(),
            },
        }
    }

    fn transport(url: &str, reason: &str) -> LlmError {
        LlmError::Transport {
            url: url.to_string(),
            reason: reason.to_string(),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    const FAST: RetryPolicy = RetryPolicy {
        max_attempts: 2,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(4),
        max_retry_after: Duration::from_secs(5),
        idle: Duration::from_secs(5),
    };

    /// Shows `{"text": …}` events, is done at `{"end": true}`, fails on `{"error": …}`.
    #[derive(Default)]
    struct Words {
        text: String,
        done: bool,
    }

    impl StreamAssembler for Words {
        fn event(
            &mut self,
            data: &Value,
            on_delta: &mut (dyn FnMut(ModelDelta) + Send),
        ) -> Result<(), Value> {
            if data.get("error").is_some() {
                return Err(data.clone());
            }
            if let Some(text) = data.get("text").and_then(Value::as_str) {
                self.text.push_str(text);
                on_delta(ModelDelta::Text(text.to_string()));
            }
            self.done |= data.get("end").is_some();
            Ok(())
        }

        fn done(&self) -> bool {
            self.done
        }

        fn finish(self) -> Value {
            json!({ "text": self.text })
        }
    }

    /// The events as one SSE body.
    pub(in crate::llm) fn sse_body(events: &[Value]) -> String {
        events.iter().fold(String::new(), |mut out, event| {
            out.push_str(&format!("data: {event}\n\n"));
            out
        })
    }

    /// A full HTTP reply that holds `body` as an event stream and closes.
    pub(in crate::llm) fn sse_reply(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn read_request(stream: &mut std::net::TcpStream) {
        let mut seen = Vec::new();
        let mut chunk = [0u8; 1024];
        while let Ok(read) = stream.read(&mut chunk) {
            if read == 0 {
                break;
            }
            seen.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&seen).to_ascii_lowercase();
            let Some(head_end) = text.find("\r\n\r\n") else {
                continue;
            };
            let length = text
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            if seen.len() >= head_end + 4 + length {
                break;
            }
        }
    }

    /// Answers one connection per reply, in order. Returns the base URL (`…/v1`) and the
    /// count of requests seen.
    pub(in crate::llm) fn serve(replies: Vec<String>) -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                read_request(&mut stream);
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, hits)
    }

    async fn call(replies: Vec<String>) -> (Result<Value, LlmError>, Vec<ModelDelta>, usize) {
        let (url, hits) = serve(replies);
        let client = HttpHelpers::client(&url).unwrap();
        let mut deltas = Vec::new();
        let result = SseHelpers::post_with::<Words>(
            client.post(&url),
            &url,
            &json!({ "stream": true }),
            &FAST,
            &mut |delta| deltas.push(delta),
        )
        .await;
        (result, deltas, hits.load(Ordering::SeqCst))
    }

    fn text(t: &str) -> ModelDelta {
        ModelDelta::Text(t.to_string())
    }

    #[test]
    fn the_parser_joins_chunks_split_anywhere() {
        let body = "event: a\r\ndata: {\"t\":\"h\u{e9}llo\"}\r\n\r\n: ping\n\ndata: one\ndata: two\n\nevent: end\ndata: x\n\n";
        let whole = SseParser::default().push(body.as_bytes());
        assert_eq!(
            whole,
            vec![
                SseEvent {
                    event: "a".to_string(),
                    data: "{\"t\":\"h\u{e9}llo\"}".to_string()
                },
                SseEvent {
                    event: String::new(),
                    data: "one\ntwo".to_string()
                },
                SseEvent {
                    event: "end".to_string(),
                    data: "x".to_string()
                },
            ]
        );
        // One byte at a time: also splits the two-byte `é`.
        let mut parser = SseParser::default();
        let bytes: Vec<SseEvent> = body
            .as_bytes()
            .iter()
            .flat_map(|byte| parser.push(&[*byte]))
            .collect();
        assert_eq!(bytes, whole);
    }

    #[tokio::test]
    async fn a_stream_gives_its_deltas_and_the_rebuilt_reply() {
        let body = sse_body(&[
            json!({ "text": "Hel" }),
            json!({ "text": "lo" }),
            json!({ "end": true }),
        ]);
        let (result, deltas, hits) =
            call(vec![sse_reply(&format!("{body}data: [DONE]\n\n"))]).await;
        assert_eq!(result.unwrap(), json!({ "text": "Hello" }));
        assert_eq!(deltas, [text("Hel"), text("lo")]);
        assert_eq!(hits, 1);
    }

    #[tokio::test]
    async fn a_broken_stream_is_reset_and_tried_once_more() {
        let cut = sse_reply(&sse_body(&[json!({ "text": "Hel" })]));
        let full = sse_reply(&sse_body(&[
            json!({ "text": "Hello" }),
            json!({ "end": true }),
        ]));
        let (result, deltas, hits) = call(vec![cut.clone(), full]).await;
        assert_eq!(result.unwrap(), json!({ "text": "Hello" }));
        assert_eq!(deltas, [text("Hel"), ModelDelta::Reset, text("Hello")]);
        assert_eq!(hits, 2);

        let (result, _, hits) = call(vec![cut.clone(), cut]).await;
        assert!(matches!(result, Err(LlmError::Transport { .. })));
        assert_eq!(hits, 2);
    }

    #[tokio::test]
    async fn only_a_silent_stream_times_out() {
        // Sends each piece after `gap`, then stays open until the client leaves.
        async fn slow(gap: Duration, pieces: Vec<String>) -> Result<Value, LlmError> {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                read_request(&mut stream);
                for piece in pieces {
                    let _ = stream.write_all(piece.as_bytes());
                    std::thread::sleep(gap);
                }
                let _ = stream.read(&mut [0u8; 1]);
            });
            let policy = RetryPolicy {
                idle: Duration::from_millis(600),
                ..FAST
            };
            let client = HttpHelpers::client(&url).unwrap();
            let body = json!({ "stream": true });
            let post = client.post(&url);
            SseHelpers::post_with::<Words>(post, &url, &body, &policy, &mut |_| {}).await
        }
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let mut pieces = vec![head.to_string()];
        pieces.extend((0..8).map(|_| sse_body(&[json!({ "text": "a" })])));
        pieces.push(sse_body(&[json!({ "end": true })]));
        // Longer than the idle limit in total, never silent for that long.
        let result = slow(Duration::from_millis(100), pieces).await;
        assert_eq!(result.unwrap(), json!({ "text": "aaaaaaaa" }));

        for pieces in [vec![], vec![head.to_string()]] {
            let result = slow(Duration::ZERO, pieces).await;
            let Err(LlmError::Transport { reason, .. }) = result else {
                panic!("{result:?}");
            };
            assert!(reason.contains("sent nothing"), "{reason}");
        }
    }

    #[tokio::test]
    async fn a_provider_error_event_ends_the_call_without_a_retry() {
        let limit = sse_reply(&sse_body(&[
            json!({ "text": "x" }),
            json!({ "error": { "type": "rate_limit_error", "message": "slow down" } }),
        ]));
        let (result, _, hits) = call(vec![limit]).await;
        assert!(matches!(result, Err(LlmError::RateLimited { .. })));
        assert_eq!(hits, 1);

        let other = sse_reply(&sse_body(&[
            json!({ "error": { "type": "overloaded_error" } }),
        ]));
        let (result, _, _) = call(vec![other]).await;
        assert!(matches!(result, Err(LlmError::Http { status: 200, .. })));
    }

    #[tokio::test]
    async fn a_plain_json_reply_and_a_retried_status_work_as_without_a_stream() {
        let busy = "HTTP/1.1 529 Overloaded\r\ncontent-length: 4\r\nconnection: close\r\n\r\nbusy";
        let plain = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\nconnection: close\r\n\r\n{\"ok\":true}";
        let (result, deltas, hits) = call(vec![busy.to_string(), plain.to_string()]).await;
        assert_eq!(result.unwrap(), json!({ "ok": true }));
        assert!(deltas.is_empty());
        assert_eq!(hits, 2);
    }
}
