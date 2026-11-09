//! Inspect commands (#263 P1) in the web UI: a thread's MCP servers and hooks, the
//! component list, and the thread's goal and title.

use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::agent::AgentThreadView;
use super::{RouteHelpers, SharedState};
use crate::agent::{
    AgentThread, HookHelpers, HookView, McpServerState, McpStart, McpTools, StoreError,
    ThreadHeader, ThreadStore, WorktreeHelpers,
};
use crate::check::{CheckHelpers, ComponentSummary};
use crate::error::BackendError;

/// `GET /api/agent/threads/{id}/mcp`.
#[derive(Debug, Serialize)]
pub struct McpView {
    pub servers: Vec<McpServerState>,
    /// Configs that could not be read.
    pub notes: Vec<String>,
}

/// `GET /api/agent/threads/{id}/hooks`.
#[derive(Debug, Serialize)]
pub struct HooksView {
    pub hooks: Vec<HookView>,
    /// Configs that could not be read.
    pub notes: Vec<String>,
}

/// `POST /api/agent/threads/{id}/goal`.
#[derive(Debug, Deserialize)]
pub struct AgentGoalBody {
    pub goal: String,
}

/// `POST /api/agent/threads/{id}/title`; empty or `-` removes the title.
#[derive(Debug, Deserialize)]
pub struct AgentTitleBody {
    pub title: String,
}

/// A thread loaded for an inspect view: its root (worktree or main tree) and state.
struct Loaded {
    header: ThreadHeader,
    thread: AgentThread,
    thread_root: std::path::PathBuf,
}

impl RouteHelpers {
    /// The routes of this file, merged into `/api`.
    pub(super) fn inspect_routes() -> Router<Arc<SharedState>> {
        Router::new()
            .route("/agent/threads/{id}/mcp", get(Self::agent_thread_mcp))
            .route(
                "/agent/threads/{id}/mcp/{name}/restart",
                post(Self::restart_agent_mcp),
            )
            .route("/agent/threads/{id}/hooks", get(Self::agent_thread_hooks))
            .route("/agent/threads/{id}/goal", post(Self::set_agent_goal))
            .route("/agent/threads/{id}/title", post(Self::set_agent_title))
            .route("/components", get(Self::list_components))
    }

    /// `/mcp`: the thread's configured MCP servers, their state and tools.
    async fn agent_thread_mcp(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<McpView>, BackendError> {
        let t = Self::load_for_inspect(&state, &id)?;
        let (servers, notes) = McpTools::status(McpStart {
            workspace_root: &t.thread_root,
            thread_id: &t.header.id,
            scope: &t.thread.scope,
        });
        Ok(Json(McpView { servers, notes }))
    }

    /// `/mcp restart <name>`: stops the server and starts it again. 404 for an unknown name.
    async fn restart_agent_mcp(
        State(state): State<Arc<SharedState>>,
        AxumPath((id, name)): AxumPath<(String, String)>,
    ) -> Result<Json<McpServerState>, BackendError> {
        let t = Self::load_for_inspect(&state, &id)?;
        let server = McpTools::restart(
            McpStart {
                workspace_root: &t.thread_root,
                thread_id: &t.header.id,
                scope: &t.thread.scope,
            },
            &name,
        )
        .await
        .map_err(|item| BackendError::NotFound { item })?;
        Ok(Json(server))
    }

    /// `/hooks`: the thread's hooks and the last result of each in this server process.
    async fn agent_thread_hooks(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<HooksView>, BackendError> {
        let t = Self::load_for_inspect(&state, &id)?;
        let (hooks, notes) = HookHelpers::list(&t.thread_root, &t.thread.scope);
        Ok(Json(HooksView { hooks, notes }))
    }

    /// `/goal <text>`: appends a header record; the next model call uses the new goal.
    async fn set_agent_goal(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentGoalBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let goal = body.goal.trim().to_string();
        Self::change_header(&state, &id, |old| ThreadHeader { goal, ..old }).await
    }

    /// `/rename <title>`: appends a header record with the thread's title.
    async fn set_agent_title(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentTitleBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let title = ThreadHeader::clean_title(&body.title);
        Self::change_header(&state, &id, |old| ThreadHeader { title, ..old }).await
    }

    /// `/components`: every component with its title, one-liner and file findings.
    async fn list_components(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<Vec<ComponentSummary>>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let list = tokio::task::spawn_blocking(move || CheckHelpers::component_list(&root))
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("component list stopped: {err}"),
            })??;
        Ok(Json(list))
    }

    /// Writes a changed header after the thread's current run (the agent lock).
    async fn change_header(
        state: &Arc<SharedState>,
        id: &str,
        change: impl FnOnce(ThreadHeader) -> ThreadHeader,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let lock = state.agent_lock(id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(id).map_err(Self::inspect_store_error)?;
        let (old, mut thread, _) = store.load(id).map_err(Self::inspect_store_error)?;
        let header = change(old);
        store
            .set_header(&header)
            .map_err(Self::inspect_store_error)?;
        thread.goal.clone_from(&header.goal);
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    fn load_for_inspect(state: &SharedState, id: &str) -> Result<Loaded, BackendError> {
        let root = Self::canonical_root(state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(id)
            .map_err(Self::inspect_store_error)?;
        let thread_root =
            WorktreeHelpers::thread_root(&root, header.worktree.as_ref()).map_err(|err| {
                BackendError::Provider {
                    reason: err.to_string(),
                }
            })?;
        Ok(Loaded {
            header,
            thread,
            thread_root,
        })
    }

    fn inspect_store_error(err: StoreError) -> BackendError {
        match err {
            StoreError::NotFound { id } => BackendError::NotFound {
                item: format!("agent thread {id}"),
            },
            other => Self::store_error(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{call, repo, scripted, write};
    use super::*;

    async fn new_thread(state: &Arc<SharedState>, scope: &str) -> String {
        let (status, created) = call(
            Arc::clone(state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": scope, "goal": "first goal", "worktree": false })),
        )
        .await;
        assert_eq!(status, 200, "{created}");
        created["id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn goal_and_title_append_headers_and_show_in_lists() {
        let root = repo();
        let state = SharedState::new(root.clone(), scripted(&[]));
        let id = new_thread(&state, ".").await;
        let (status, view) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/goal"),
            Some(json!({ "goal": "  second goal " })),
        )
        .await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["goal"], json!("second goal"));
        assert_eq!(view["title"], json!(null));
        let (status, view) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/title"),
            Some(json!({ "title": "Inspect work" })),
        )
        .await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["title"], json!("Inspect work"));
        assert_eq!(view["goal"], json!("second goal"), "the goal stays");
        let (_, list) = call(Arc::clone(&state), "GET", "/api/agent/threads", None).await;
        assert_eq!(list[0]["title"], json!("Inspect work"));
        assert_eq!(list[0]["goal"], json!("second goal"));
        let (_, thread, _) = ThreadStore::new(&root.canonicalize().unwrap())
            .load(&id)
            .unwrap();
        assert_eq!(thread.goal, "second goal");

        let (status, view) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/title"),
            Some(json!({ "title": "-" })),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(view["title"], json!(null), "`-` removes the title");
        let (status, _) = call(
            state,
            "POST",
            "/api/agent/threads/nope/goal",
            Some(json!({ "goal": "x" })),
        )
        .await;
        assert_eq!(status, 404);
    }

    #[tokio::test]
    async fn mcp_hooks_and_components_views() {
        let root = repo();
        write(
            &root,
            ".connor.jsonc",
            &json!({ "title": "Root", "oneLiner": "the root",
                "hooks": [ { "event": "turn_end", "command": ["true"] } ],
                "mcp": { "docs": { "command": ["/nonexistent/docs-mcp"], "tools": ["search"] } } })
            .to_string(),
        );
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "the a" }"#,
        );
        let state = SharedState::new(root, scripted(&[]));
        let id = new_thread(&state, "a").await;

        let (status, mcp) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}/mcp"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{mcp}");
        assert_eq!(mcp["servers"][0]["name"], json!("docs"));
        assert_eq!(mcp["servers"][0]["state"], json!("stopped"));
        assert_eq!(mcp["servers"][0]["allowed"], json!(["search"]));
        let (status, restarted) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/mcp/docs/restart"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{restarted}");
        assert_eq!(restarted["state"], json!("failed"));
        assert!(
            restarted["error"]
                .as_str()
                .unwrap()
                .contains("cannot run `/nonexistent/docs-mcp`"),
            "{restarted}"
        );
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/mcp/nope/restart"),
            None,
        )
        .await;
        assert_eq!(status, 404);

        let (status, hooks) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}/hooks"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{hooks}");
        assert_eq!(hooks["hooks"][0]["folder"], json!("."));
        assert_eq!(hooks["hooks"][0]["event"], json!("turn_end"));
        assert_eq!(hooks["hooks"][0]["command"], json!(["true"]));

        let (status, components) = call(state, "GET", "/api/components", None).await;
        assert_eq!(status, 200, "{components}");
        let folders: Vec<&str> = components
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["folder"].as_str().unwrap())
            .collect();
        assert_eq!(folders, [".", "a"]);
        assert_eq!(components[1]["oneLiner"], json!("the a"));
    }
}
