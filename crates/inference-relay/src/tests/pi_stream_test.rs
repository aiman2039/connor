//! Raw provider-event preservation adapted from Pi SSE tests; no normalization.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Router,
    body::{Body, Bytes},
    routing::post,
};

use crate::{ByteSink, RelayRequest, send_once};

#[derive(Default)]
struct Sink(Vec<u8>);

impl ByteSink for Sink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), std::io::Error> {
        self.0.extend_from_slice(chunk);
        Ok(())
    }
}

struct Fixture {
    url: String,
    calls: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fixture(status: u16, chunks: Vec<Vec<u8>>) -> Fixture {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let app = Router::new().route(
        "/responses",
        post(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            let chunks = chunks.clone();
            async move {
                let stream = futures_util::stream::iter(
                    chunks
                        .into_iter()
                        .map(|chunk| Ok::<_, std::io::Error>(Bytes::from(chunk))),
                );
                axum::response::Response::builder()
                    .status(status)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(stream))
                    .expect("response")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!(
        "http://{}/responses",
        listener.local_addr().expect("address")
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    Fixture { url, calls, task }
}

async fn relay(fixture: &Fixture) -> (Sink, Sink, crate::RelayMeta) {
    let mut client = Sink::default();
    let mut capture = Sink::default();
    let meta = send_once(
        &RelayRequest {
            url: &fixture.url,
            method: "POST",
            headers: &[("content-type", "application/json")],
            body: b"{}",
            authorization: "Bearer fixture-only",
        },
        &mut client,
        &mut capture,
    )
    .await
    .expect("relay");
    (client, capture, meta)
}

#[tokio::test]
async fn pi_raw_codex_events_survive_fragmentation_and_missing_final_separator() {
    let sse = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}";
    let fixture = fixture(200, sse.chunks(3).map(<[u8]>::to_vec).collect()).await;
    let (client, capture, meta) = relay(&fixture).await;
    assert_eq!(meta.status, 200);
    assert_eq!(client.0, sse);
    assert_eq!(capture.0, sse);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn pi_raw_anthropic_initial_content_thinking_and_stop_details_survive() {
    // This verifies generic transport only. Claude provider routing is absent.
    let sse = concat!(
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"Initial text\"}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"reason\",\"signature\":\"signed-fixture\"}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":8}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
    ).as_bytes();
    let fixture = fixture(200, sse.chunks(7).map(<[u8]>::to_vec).collect()).await;
    let (client, capture, _) = relay(&fixture).await;
    assert_eq!(client.0, sse);
    assert_eq!(capture.0, sse);
}

#[tokio::test]
async fn pi_zero_retry_policy_preserves_error_body_and_one_attempt() {
    let fixture = fixture(429, vec![b"{\"error\":\"rate_limited\"}".to_vec()]).await;
    let (client, capture, meta) = relay(&fixture).await;
    assert_eq!(meta.status, 429);
    assert_eq!(client.0, b"{\"error\":\"rate_limited\"}");
    assert_eq!(capture.0, client.0);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
}
