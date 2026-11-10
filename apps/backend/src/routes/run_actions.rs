//! Run actions (`scripts.run.<name>` of the main checkout's root `.connor.jsonc`) in a
//! thread's worktree: list, start, stop. The web UI shows them as buttons in the worktree
//! row and polls the list for state and output.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Deserialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{RunActionView, RunActions};
use crate::error::BackendError;

/// `POST /api/agent/threads/{id}/run/{name}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum RunActionCommand {
    Start,
    /// SIGTERM to the process group, SIGKILL after 5 s.
    Stop,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunActionBody {
    pub action: RunActionCommand,
}

impl RouteHelpers {
    /// `GET /api/agent/threads/{id}/run`: the worktree's run actions, their state and the
    /// end of their output. Empty for a thread in the main tree.
    pub(super) async fn list_run_actions(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<Vec<RunActionView>>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let Some(worktree) = header.worktree else {
            return Ok(Json(Vec::new()));
        };
        let dir = root.join(&worktree.path);
        Ok(Json(
            Self::off_loop(move || Ok::<_, BackendError>(RunActions::list(&dir))).await??,
        ))
    }

    /// Starts or stops one run action. A refusal (untrusted repo, unknown name, already
    /// running, not running) is a 400.
    pub(super) async fn act_on_run_action(
        State(state): State<Arc<SharedState>>,
        AxumPath((id, name)): AxumPath<(String, String)>,
        Json(body): Json<RunActionBody>,
    ) -> Result<Json<RunActionView>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let worktree = Self::require_worktree(&header)?;
        let dir = root.join(&worktree.path);
        let result = Self::off_loop(move || match body.action {
            RunActionCommand::Start => RunActions::start(&dir, &name),
            RunActionCommand::Stop => RunActions::stop(&dir, &name),
        })
        .await?;
        result
            .map(Json)
            .map_err(|reason| BackendError::BadRequest { reason })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use super::super::tests::{call, git, repo, scripted, write};
    use super::*;

    async fn list(state: &Arc<SharedState>, id: &str) -> (axum::http::StatusCode, Value) {
        let uri = format!("/api/agent/threads/{id}/run");
        call(Arc::clone(state), "GET", &uri, None).await
    }

    async fn act(
        state: &Arc<SharedState>,
        id: &str,
        name: &str,
        action: &str,
    ) -> (axum::http::StatusCode, Value) {
        let uri = format!("/api/agent/threads/{id}/run/{name}");
        let body = Some(json!({ "action": action }));
        call(Arc::clone(state), "POST", &uri, body).await
    }

    /// Polls until the first action is in `want` and has printed `serving`.
    async fn until(state: &Arc<SharedState>, id: &str, want: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, listed) = list(state, id).await;
            let output = listed[0]["output"].as_str().unwrap_or_default();
            if listed[0]["state"] == want && output.contains("serving") {
                return;
            }
            assert!(Instant::now() < deadline, "{listed}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_actions_start_show_output_and_stop() {
        let root = repo().canonical();
        write(
            &root,
            ".connor.jsonc",
            r#"{ "title": "Root", "scripts": { "run": { "dev": "echo serving; exec sleep 30" } } }"#,
        );
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
            &["add", "-A"],
            &["commit", "-qm", "base"],
        ] {
            git(&root, args);
        }
        let state = SharedState::new(root.to_path_buf(), scripted(&[]));
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "g" })),
        )
        .await;
        let id = created["id"].as_str().unwrap().to_string();
        assert_eq!(created["worktree"]["setupFailed"], false);
        let (_, listed) = list(&state, &id).await;
        assert_eq!(listed[0]["name"], "dev");
        assert_eq!(listed[0]["state"], "idle");

        let (status, started) = act(&state, &id, "dev", "start").await;
        assert_eq!(status, 200, "{started}");
        assert_eq!(started["state"], "running");
        let (status, again) = act(&state, &id, "dev", "start").await;
        assert_eq!(status, 400, "{again}");
        assert_eq!(act(&state, &id, "nope", "start").await.0, 400);

        until(&state, &id, "running").await;
        let (status, stopping) = act(&state, &id, "dev", "stop").await;
        assert_eq!(status, 200, "{stopping}");
        // SIGTERM may end it before the reply is built.
        assert!(
            stopping["state"] == "stopping" || stopping["state"] == "stopped",
            "{stopping}"
        );
        until(&state, &id, "stopped").await;
        assert_eq!(act(&state, &id, "dev", "stop").await.0, 400);
    }
}
