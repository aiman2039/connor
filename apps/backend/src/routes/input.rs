//! Composer input helpers: `GET /api/files` (the `@` file picker), `POST
//! /api/agent/threads/{id}/mentions` (attach `@path` files before a send), and `GET
//! /api/agent/threads/{id}/export.md` (`/export`).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};

use super::agent::{AgentMessageBody, AgentThreadView};
use super::{RouteHelpers, SharedState};
use crate::agent::{
    FILE_SEARCH_LIMIT, FileQuery, FileSearch, MentionHelpers, MentionInput, MentionSkip,
    ThreadExport, ThreadStore, WorktreeHelpers,
};
use crate::error::BackendError;

/// `GET /api/files?query=&scope=&thread=`.
#[derive(Deserialize)]
pub struct FilesQuery {
    #[serde(default)]
    pub query: String,
    /// Repo-relative folder whose files come first.
    #[serde(default)]
    pub scope: String,
    /// Search this thread's worktree instead of the main tree.
    #[serde(default)]
    pub thread: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FilesResponse {
    /// At most 50 repo-relative paths, best first.
    pub files: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionsResponse {
    /// The text to send (`@@` is now `@`).
    pub message: String,
    pub attached: Vec<String>,
    pub skipped: Vec<MentionSkip>,
    /// One line for the user, e.g. `attached: 2 files (a.rs, b.md)`; `None` = no files.
    pub summary: Option<String>,
    pub thread: AgentThreadView,
}

impl RouteHelpers {
    pub(super) async fn list_files(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<FilesQuery>,
    ) -> Result<Json<FilesResponse>, BackendError> {
        let FilesQuery {
            query,
            scope,
            thread,
        } = query;
        let root = Self::canonical_root(&state)?;
        let search_root = match thread {
            Some(id) if !id.is_empty() => {
                let (header, _, _) = ThreadStore::new(&root)
                    .load(&id)
                    .map_err(Self::store_error)?;
                WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
                    .map_err(Self::worktree_error)?
            }
            _ => root,
        };
        let files = tokio::task::spawn_blocking(move || {
            FileSearch::search(
                &search_root,
                &FileQuery {
                    query: &query,
                    scope: &scope,
                    limit: FILE_SEARCH_LIMIT,
                },
            )
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("file search failed: {err}"),
        })?;
        Ok(Json(FilesResponse { files }))
    }

    /// Attaches the files `text` mentions to the thread's next message. The client then
    /// sends `message`.
    pub(super) async fn attach_mentions(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentMessageBody>,
    ) -> Result<Json<MentionsResponse>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (header, mut thread, saved) = store.load(&id).map_err(Self::store_error)?;
        if thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::worktree_error)?;
        let before = thread.messages.clone();
        let report = MentionHelpers::attach(MentionInput {
            thread: &mut thread,
            thread_root: &thread_root,
            text: &body.text,
        });
        if thread.messages != before {
            store.save(&mut thread, saved).map_err(Self::store_error)?;
        }
        let summary = report.summary();
        Ok(Json(MentionsResponse {
            message: report.message,
            attached: report.attached,
            skipped: report.skipped,
            summary,
            thread: Self::view(&root, &header, &thread),
        }))
    }

    /// The thread as a Markdown file.
    pub(super) async fn export_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<impl IntoResponse, BackendError> {
        let root = Self::canonical_root(&state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        let disposition = format!(
            "attachment; filename=\"{}\"",
            ThreadExport::file_name(&header.id)
        );
        Ok((
            [
                (
                    header::CONTENT_TYPE,
                    "text/markdown; charset=utf-8".to_string(),
                ),
                (header::CONTENT_DISPOSITION, disposition),
            ],
            ThreadExport::markdown(&thread, &header),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::StatusCode;
    use serde_json::json;

    use super::super::SharedState;
    use super::super::tests::{call, repo, scripted};

    #[tokio::test]
    async fn files_mentions_and_export() {
        let root = repo();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("notes.md"), "main notes\n").unwrap();
        let state = SharedState::new(root.clone(), scripted(&["ok"]));

        let (status, body) = call(
            Arc::clone(&state),
            "GET",
            "/api/files?query=main&scope=src",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["files"][0], "src/main.rs");

        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "Export me", "worktree": false })),
        )
        .await;
        let id = created["id"].as_str().unwrap().to_string();
        let (status, body) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/mentions"),
            Some(json!({ "text": "look at @src/main.rs and @@me" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["message"], "look at @src/main.rs and @me");
        assert_eq!(body["attached"], json!(["src/main.rs"]));
        assert_eq!(body["summary"], "attached: 1 file (src/main.rs)");
        assert!(
            body["thread"]["pendingContext"]
                .as_str()
                .unwrap()
                .starts_with("[file src/main.rs]\nfn main() {}")
        );

        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/messages"),
            Some(json!({ "text": "look at @src/main.rs" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let response = {
            use tower::ServiceExt as _;
            let request = axum::http::Request::builder()
                .uri(format!("/api/agent/threads/{id}/export.md"))
                .body(axum::body::Body::empty())
                .unwrap();
            super::super::RouteHelpers::build_router(
                Arc::clone(&state),
                super::super::AccessGate::disabled(),
            )
            .oneshot(request)
            .await
            .unwrap()
        };
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-disposition"],
            format!("attachment; filename=\"connor-thread-{id}.md\"").as_str()
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.starts_with("# Export me\n"), "{text}");
        assert!(text.contains("<details><summary>Context: [file src/main.rs]</summary>"));
        assert!(text.contains("### Assistant\n\nok\n"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
