//! Background index watcher start-up and `GET /api/index`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use super::{RouteHelpers, SharedState};

impl RouteHelpers {
    /// Starts the SCIP index watcher unless `CONNOR_WATCH=off`. A watcher error only
    /// warns: indexes then rebuild on the next request, as without a watcher.
    pub(super) fn watch_index(state: &Arc<SharedState>) {
        if std::env::var("CONNOR_WATCH").is_ok_and(|v| v.trim().eq_ignore_ascii_case("off")) {
            tracing::info!("index watcher off (CONNOR_WATCH=off)");
            return;
        }
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || match state.scip.watch(&state.workspace_root) {
            Ok(folders) => tracing::info!("index watcher on ({folders} folders)"),
            Err(err) => tracing::warn!("index watcher off: {err}"),
        });
    }

    /// Each SCIP index: key, timing, cache use, and whether it is stale, rebuilding or
    /// failed its last background rebuild. Never waits for a build.
    pub(super) async fn index_status(State(state): State<Arc<SharedState>>) -> Json<Value> {
        Json(json!({
            "watching": state.scip.watching(),
            "indexes": state.scip.status(),
        }))
    }
}
