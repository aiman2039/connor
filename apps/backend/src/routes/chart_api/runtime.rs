//! `POST /api/graph/runtime`: runtime edges from a `tracing` JSON-lines trace.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use serde::Deserialize;

use crate::error::BackendError;
use crate::routes::{RouteHelpers, SharedState};
use crate::runtime::{ImportInput, MAX_TRACE_BYTES, RuntimeHelpers, RuntimeReport};

/// Request body limit: the trace cap plus room for the JSON wrapper.
pub(in crate::routes) const RUNTIME_BODY_LIMIT: usize = MAX_TRACE_BYTES as usize + 1024;

/// `{ "path": "traces/run.jsonl" }`: a repo-relative trace file instead of the trace.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TracePath {
    path: String,
}

impl RouteHelpers {
    /// The body is the JSON-lines trace, or `{ "path" }` (repo-relative) to read one.
    pub(in crate::routes) async fn import_runtime(
        State(state): State<Arc<SharedState>>,
        body: Bytes,
    ) -> Result<Json<RuntimeReport>, BackendError> {
        let root = state.workspace_root.clone();
        let path = serde_json::from_slice::<TracePath>(&body).ok();
        let report = tokio::task::spawn_blocking(move || match path {
            Some(TracePath { path }) => RuntimeHelpers::import_path(&root, &path),
            None => RuntimeHelpers::import(ImportInput {
                workspace_root: &root,
                reader: body.as_ref(),
                max_bytes: MAX_TRACE_BYTES,
            }),
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("trace import task failed: {err}"),
        })??;
        Ok(Json(report))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tower::ServiceExt as _;

    use super::*;
    use crate::routes::AccessGate;
    use crate::runtime::fixture::{self, alpha, beta};

    async fn post(state: Arc<SharedState>, body: Vec<u8>) -> (axum::http::StatusCode, Value) {
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/api/graph/runtime")
            .header("content-type", "application/x-ndjson")
            .body(axum::body::Body::from(body))
            .unwrap();
        let response = RouteHelpers::build_router(state, AccessGate::disabled())
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn runtime_route_takes_a_trace_or_a_path() {
        let root = fixture::repo("route");
        let trace = fixture::capture(true, false);
        fixture::write(&root, "traces/run.jsonl", &trace);
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let edges = json!([{
            "from": fixture::folder(alpha::FILE),
            "to": fixture::folder(beta::FILE),
            "count": 3,
            "examples": ["inner", "outer"],
        }]);

        let (status, body) = post(Arc::clone(&state), trace.into_bytes()).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({ "edges": edges, "unmapped": 0, "records": 5, "skipped": 0 })
        );

        let path = json!({ "path": "traces/run.jsonl" })
            .to_string()
            .into_bytes();
        let (status, body) = post(Arc::clone(&state), path).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert_eq!(body["edges"], edges);

        let escape = json!({ "path": "../x.jsonl" }).to_string().into_bytes();
        let (status, _) = post(Arc::clone(&state), escape).await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);

        let huge = vec![b'\n'; RUNTIME_BODY_LIMIT + 1];
        let (status, _) = post(state, huge).await;
        assert_eq!(status, axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }
}
