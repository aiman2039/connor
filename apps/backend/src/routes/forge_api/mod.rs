//! GitHub for a thread (#526): its links, a drafted pull request, creating it after the
//! user confirms, and the checks panel. A new thread from an issue goes through
//! `POST /api/agent/threads` with `issue`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Serialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{
    CreatePr, ForgeError, Gh, PrDraft, PrHelpers, PrPanel, ThreadForge, TodoStatus,
};
use crate::error::BackendError;

/// `GET /api/agent/threads/{id}/pr/checks/{check}/prompt`.
#[derive(Debug, Serialize)]
pub struct PromptText {
    pub text: String,
}

impl RouteHelpers {
    /// `GET /api/agent/threads/{id}/forge`: the issue and pull request of the thread. No
    /// call to GitHub.
    pub(super) async fn thread_forge(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ThreadForge>, BackendError> {
        let (root, _, _) = Self::read_thread(&state, &id)?;
        Ok(Json(ThreadForge::load(&root, &id)))
    }

    /// `GET /api/agent/threads/{id}/pr/draft`: title, body, branch and base for the
    /// user to edit. Nothing is pushed.
    pub(super) async fn draft_pr(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<PrDraft>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let worktree = Self::require_worktree(&header)?.clone();
        let goal = header.goal.clone();
        let draft =
            Self::off_loop(move || PrHelpers::draft(&Gh::detect()?, &root, &id, &goal, &worktree))
                .await?
                .map_err(Self::forge_error)?;
        Ok(Json(draft))
    }

    /// `POST /api/agent/threads/{id}/pr`: the confirmed draft. Pushes the branch and opens
    /// the pull request (or only pushes when the thread has one). Refused during a run.
    pub(super) async fn create_pr(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<CreatePr>,
    ) -> Result<Json<ThreadForge>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        if state.agent_runs.is_running(&id) {
            return Err(BackendError::Conflict {
                reason: "the agent is working; create the pull request when it is done".to_string(),
            });
        }
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let worktree = Self::require_worktree(&header)?.clone();
        let forge =
            Self::off_loop(move || PrHelpers::create(&Gh::detect()?, &root, &id, &worktree, &body))
                .await?
                .map_err(Self::forge_error)?;
        Ok(Json(forge))
    }

    /// `GET /api/agent/threads/{id}/pr/checks`: CI, review comments that wait for an
    /// answer, and blockers.
    pub(super) async fn pr_checks(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<PrPanel>, BackendError> {
        let (root, _, thread) = Self::read_thread(&state, &id)?;
        let open_todos = thread
            .todos
            .iter()
            .filter(|t| t.status != TodoStatus::Done)
            .count();
        let panel =
            Self::off_loop(move || PrHelpers::panel(&Gh::detect()?, &root, &id, open_todos))
                .await?
                .map_err(Self::forge_error)?;
        Ok(Json(panel))
    }

    /// `GET /api/agent/threads/{id}/pr/checks/{check}/prompt`: "fix this check", with
    /// the end of its log.
    pub(super) async fn pr_check_prompt(
        State(state): State<Arc<SharedState>>,
        AxumPath((id, check)): AxumPath<(String, u64)>,
    ) -> Result<Json<PromptText>, BackendError> {
        let (root, _, _) = Self::read_thread(&state, &id)?;
        let text = Self::off_loop(move || PrHelpers::fix_prompt(&Gh::detect()?, &root, &id, check))
            .await?
            .map_err(Self::forge_error)?;
        Ok(Json(PromptText { text }))
    }

    pub(super) fn forge_error(err: ForgeError) -> BackendError {
        BackendError::BadRequest {
            reason: err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{call, repo, scripted};
    use super::*;

    #[tokio::test]
    async fn a_thread_without_a_pull_request_says_so() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), scripted(&[]));
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "g", "worktree": false })),
        )
        .await;
        let id = created["id"].as_str().unwrap();
        let (status, forge) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}/forge"),
            None,
        )
        .await;
        assert_eq!((status.as_u16(), forge), (200, json!({})));
        let (status, _) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}/pr/draft"),
            None,
        )
        .await;
        assert_eq!(
            status, 400,
            "a thread in the main tree has no branch to push"
        );
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "issue": "not an issue" })),
        )
        .await;
        assert_eq!(status, 400);
    }
}
