//! "Apply to main checkout" (#648): `GET /api/agent/threads/{id}/apply` previews it,
//! `POST` applies it only with the preview's `tip` and `target`, so the user confirms what
//! they saw. Refused during a run, for a delegated thread, and when the main checkout is
//! dirty; a conflict aborts and leaves the main checkout as it was.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use serde::{Deserialize, Serialize};

use super::agent::AgentThreadView;
use super::{RouteHelpers, SharedState};
use crate::agent::{
    ApplyAsk, ApplyConfirm, ApplyMethod, ApplyOutcome, ApplyPreview, ThreadHeader, ThreadOrigin,
    WorktreeHelpers,
};
use crate::error::BackendError;

/// `GET /api/agent/threads/{id}/apply?method=…`.
#[derive(Deserialize)]
pub struct ApplyQuery {
    /// `fast-forward`, `merge` or `cherry-pick`; absent = the default.
    pub method: Option<ApplyMethod>,
}

/// `POST /api/agent/threads/{id}/apply`: the confirmed preview.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApplyBody {
    pub method: ApplyMethod,
    /// `tip` of the preview.
    pub tip: String,
    /// `target` of the preview.
    pub target: String,
    /// Remove the worktree folder after the apply (the branch stays).
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub remove_worktree: bool,
}

/// What `POST …/apply` did, and the thread after it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ApplyReply {
    pub outcome: ApplyOutcome,
    pub thread: AgentThreadView,
}

impl RouteHelpers {
    /// What applying the thread branch to the main checkout will do; writes nothing.
    pub(super) async fn preview_worktree_apply(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Query(query): Query<ApplyQuery>,
    ) -> Result<Json<ApplyPreview>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        Self::not_delegated(&header)?;
        let worktree = Self::require_worktree(&header)?.clone();
        let running = state.agent_runs.is_running(&id);
        let preview = Self::off_loop(move || {
            WorktreeHelpers::apply_preview(ApplyAsk {
                root: &root,
                worktree: &worktree,
                method: query.method,
                running,
            })
        })
        .await??;
        Ok(Json(preview))
    }

    /// Applies the thread branch to the main checkout as the user confirmed it. Holds the
    /// thread's locks, so no run starts meanwhile.
    pub(super) async fn apply_worktree(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<ApplyBody>,
    ) -> Result<Json<ApplyReply>, BackendError> {
        let ApplyBody {
            method,
            tip,
            target,
            remove_worktree,
        } = body;
        let open = Self::open_thread(&state, &id).await?;
        Self::not_delegated(&open.header)?;
        let worktree = Self::require_worktree(&open.header)?.clone();
        let root = open.root.clone();
        let outcome = Self::off_loop(move || {
            WorktreeHelpers::apply(ApplyConfirm {
                root: &root,
                worktree: &worktree,
                method,
                tip: &tip,
                target: &target,
                running: false,
                remove_worktree,
            })
        })
        .await??;
        let mut thread = Self::view(&open.root, &open.header, &open.thread);
        thread.notices.push(outcome.notice.clone());
        Ok(Json(ApplyReply { outcome, thread }))
    }

    /// A delegated child shares its parent's worktree: it is applied from the parent.
    fn not_delegated(header: &ThreadHeader) -> Result<(), BackendError> {
        if let ThreadOrigin::Delegated { parent, .. } = &header.origin {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "thread `{}` was delegated by `{parent}` and shares its worktree; apply it from the parent thread",
                    header.id
                ),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::tests::{call, git, repo, scripted, write};
    use super::*;

    async fn preview(state: &Arc<SharedState>, id: &str, method: &str) -> (u16, Value) {
        let uri = format!("/api/agent/threads/{id}/apply{method}");
        let (status, body) = call(Arc::clone(state), "GET", &uri, None).await;
        (status.as_u16(), body)
    }

    async fn apply(state: &Arc<SharedState>, id: &str, body: Value) -> (u16, Value) {
        let uri = format!("/api/agent/threads/{id}/apply");
        let (status, body) = call(Arc::clone(state), "POST", &uri, Some(body)).await;
        (status.as_u16(), body)
    }

    fn confirm(shown: &Value, remove: bool) -> Value {
        json!({
            "method": shown["method"],
            "tip": shown["tip"],
            "target": shown["target"],
            "removeWorktree": remove,
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn apply_route_previews_refuses_a_dirty_main_checkout_and_applies_on_confirm() {
        let root = repo().canonical();
        for args in [
            &["init", "-q", "-b", "main"][..],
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
        let dir = root.join(created["worktree"]["path"].as_str().unwrap());
        write(&dir, "a/new.txt", "new\n");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "thread work"]);

        let (status, shown) = preview(&state, &id, "").await;
        assert_eq!(status, 200, "{shown}");
        assert_eq!(shown["method"], "fast-forward");
        assert_eq!(shown["files"], json!(["a/new.txt"]));
        assert_eq!(shown["commits"][0]["summary"], "thread work");
        assert_eq!(shown["blockers"], json!([]));
        let (status, merge) = preview(&state, &id, "?method=merge").await;
        assert_eq!((status, &merge["method"]), (200, &json!("merge")));

        // A dirty main checkout: the preview says why, the confirm is refused.
        write(&root, "dirty.txt", "x\n");
        let (_, blocked) = preview(&state, &id, "").await;
        assert!(
            blocked["blockers"][0]
                .as_str()
                .unwrap()
                .contains("uncommitted changes"),
            "{blocked}"
        );
        let (status, refused) = apply(&state, &id, confirm(&shown, true)).await;
        assert_eq!(status, 409, "{refused}");
        assert!(!root.join("a/new.txt").exists());
        std::fs::remove_file(root.join("dirty.txt")).unwrap();

        let (status, done) = apply(&state, &id, confirm(&shown, true)).await;
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["outcome"]["removed"], true);
        assert_eq!(done["thread"]["worktree"]["exists"], false);
        assert!(root.join("a/new.txt").is_file());
        assert!(!dir.exists());
        // Applied: nothing more to apply.
        let (_, again) = preview(&state, &id, "").await;
        assert!(
            again["blockers"][0]
                .as_str()
                .unwrap()
                .starts_with("nothing to apply")
        );
    }
}
