//! `/review` in the web UI (#263 P2): `POST /api/agent/threads/{id}/review`.
//! "Send to agent" adds the report's `contextNote` with `POST …/context`.

use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{ThreadStore, WorktreeHelpers};
use crate::error::BackendError;
use crate::review::{AskReviewInput, ReviewError, ReviewHelpers, ReviewReport, TargetInput};

/// `POST /api/agent/threads/{id}/review`.
#[derive(Debug, Default, Deserialize)]
pub struct AgentReviewBody {
    /// A git rev to diff against; default: the worktree's base commit.
    #[serde(default)]
    pub base: Option<String>,
}

impl RouteHelpers {
    /// The routes of this file, merged into `/api`.
    pub(super) fn review_routes() -> Router<Arc<SharedState>> {
        Router::new().route(
            "/agent/threads/{id}/review",
            post(Self::review_agent_thread),
        )
    }

    /// Diff + `connor check` + the thread's model → findings. Refused during a run.
    async fn review_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        body: Option<Json<AgentReviewBody>>,
    ) -> Result<Json<ReviewReport>, BackendError> {
        let AgentReviewBody { base } = body.map(|Json(b)| b).unwrap_or_default();
        let root = Self::canonical_root(&state)?;
        let header = {
            let lock = state.agent_lock(&id).await;
            let Ok(_guard) = lock.try_lock() else {
                return Err(BackendError::Conflict {
                    reason: "a run is in progress; /review waits for it".to_string(),
                });
            };
            let (header, _, _) = ThreadStore::new(&root)
                .load(&id)
                .map_err(Self::store_error)?;
            header
        };
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::worktree_error)?;
        let target = ReviewHelpers::target(TargetInput {
            thread_root: &thread_root,
            worktree: header.worktree.as_ref(),
            base: base.as_deref(),
        })
        .map_err(Self::review_error)?;
        let client = Self::thread_client(&state, &header)?;
        let gather_state = Arc::clone(&state);
        let material =
            tokio::task::spawn_blocking(move || ReviewHelpers::gather(&target, &gather_state.scip))
                .await
                .map_err(|err| BackendError::Provider {
                    reason: format!("the review task failed: {err}"),
                })?
                .map_err(Self::review_error)?;
        let findings = ReviewHelpers::ask(AskReviewInput {
            client: &client,
            model: &header.model,
            material: &material,
        })
        .await
        .map_err(Self::review_error)?;
        Ok(Json(ReviewHelpers::report(material, findings)))
    }

    fn review_error(err: ReviewError) -> BackendError {
        match err {
            ReviewError::Target { .. } | ReviewError::NoChanges { .. } => {
                BackendError::BadRequest {
                    reason: err.to_string(),
                }
            }
            ReviewError::Model { .. } => BackendError::ModelUnavailable {
                reason: err.to_string(),
            },
            ReviewError::Diff { .. } | ReviewError::Check { .. } => BackendError::Provider {
                reason: err.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use serde_json::{Value, json};

    use super::super::tests::call;
    use super::super::{ModelHandle, SharedState};
    use crate::agent::{AgentThread, ThreadHeader, ThreadStore};
    use crate::llm::{
        ContentBlock, Message, ModelClient, ModelPool, ModelResponse, ModelSettings, Provider,
        Role, ScriptedClient, StopReason, Usage,
    };

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn reply(text: &str) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                raw: None,
            },
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn review_route_returns_findings_and_a_context_note() {
        let dir = std::env::temp_dir().join(format!("connor-review-route-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join(".connor.jsonc"), "{}").unwrap();
        std::fs::write(dir.join(".gitignore"), ".connor-state/\n").unwrap();
        std::fs::write(dir.join("a/.connor.jsonc"), "{}").unwrap();
        std::fs::write(dir.join("a/f.txt"), "one\n").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
            &["add", "-A"],
            &["commit", "-qm", "base"],
        ] {
            git(&dir, args);
        }
        let root = dir.canonicalize().unwrap();
        std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
        let store = ThreadStore::new(&root);
        let header = ThreadHeader {
            title: None,
            id: "t1".into(),
            goal: "g".into(),
            provider: "anthropic".into(),
            model: "m".into(),
            effort: None,
            created_ms: 0,
            parent: None,
            worktree: None,
            delegated_by_call: None,
            archived: false,
        };
        store
            .create(
                &header,
                &AgentThread::new("t1".into(), "a".into(), "g".into()),
            )
            .unwrap();
        let client = std::sync::Arc::new(ModelClient::Scripted(ScriptedClient::new(vec![reply(
            r#"{"findings":[{"file":"a/f.txt","line":2,"severity":"high","title":"Wrong line","detail":"two is wrong"}]}"#,
        )])));
        let pool = ModelPool::offline();
        pool.insert(Provider::Anthropic, client.clone());
        let settings = ModelSettings::new(Provider::Anthropic, Some("m".into()), "high").unwrap();
        let state = SharedState::with_models(
            root.clone(),
            Ok(ModelHandle {
                settings,
                client: client.clone(),
            }),
            pool,
        );

        // A thread in the main tree needs a base.
        let (status, body) =
            call(state.clone(), "POST", "/api/agent/threads/t1/review", None).await;
        assert_eq!(status, 400, "{body}");
        assert!(body.to_string().contains("/review <rev>"));

        let (status, body) = call(
            state.clone(),
            "POST",
            "/api/agent/threads/t1/review",
            Some(json!({ "base": "HEAD" })),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["files"], json!(["a/f.txt"]));
        assert_eq!(body["components"], json!(["a"]));
        assert_eq!(body["findings"][0]["severity"], "high");
        assert_eq!(body["findings"][0]["line"], 2);
        let note = body["contextNote"].as_str().unwrap();
        assert!(note.contains("1. [high] a/f.txt:2 — Wrong line"));

        // "Send to agent": the note becomes the thread's pending context.
        let (status, view) = call(
            state.clone(),
            "POST",
            "/api/agent/threads/t1/context",
            Some(json!({ "text": note })),
        )
        .await;
        assert_eq!(status, 200, "{view}");
        let (_, thread, _) = store.load("t1").unwrap();
        let pending = thread.pending_context().unwrap();
        assert!(pending.contains("Review of the working tree vs HEAD"));
        let _: Value = view;
        let _ = std::fs::remove_dir_all(&root);
    }
}
