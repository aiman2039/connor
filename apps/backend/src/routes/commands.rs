//! `GET /api/commands`: the slash-command catalog for the web UI, with the custom
//! commands of a thread's scope (`?thread=<id>`). The web runs each command itself; for
//! a custom command it asks `POST /api/commands/expand` for the prompt.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, SharedState};
use crate::agent::ThreadStore;
use crate::commands::{CommandCatalog, CommandHelpers, CustomCommands};
use crate::error::BackendError;

#[derive(Debug, Default, Deserialize)]
pub struct CommandsQuery {
    /// Load the custom commands of this thread's scope (else of the repo root).
    #[serde(default)]
    pub thread: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CommandExpandBody"))]
#[cfg_attr(test, ts(optional_fields))]
pub struct ExpandBody {
    #[serde(default)]
    pub thread: Option<String>,
    pub name: String,
    /// The text after `/name`.
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub args: String,
}

/// A custom command ready to run: the prompt, and what to switch first.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandedCommand {
    pub name: String,
    pub prompt: String,
    /// `provider/model` to switch the thread to before sending.
    pub model: Option<String>,
    /// The folder to run in; when it differs from the thread's scope the web starts a
    /// new thread there.
    pub scope: Option<String>,
    pub source: String,
}

impl RouteHelpers {
    pub(super) async fn list_commands(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<CommandsQuery>,
    ) -> Result<Json<CommandCatalog>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let scope = Self::command_scope(&root, query.thread.as_deref())?;
        let custom = CustomCommands::load(&root, &scope);
        Ok(Json(CommandHelpers::catalog_view(custom)))
    }

    /// Reads the custom command again and fills in its arguments.
    pub(super) async fn expand_command(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ExpandBody>,
    ) -> Result<Json<ExpandedCommand>, BackendError> {
        let ExpandBody { thread, name, args } = body;
        let root = Self::canonical_root(&state)?;
        let scope = Self::command_scope(&root, thread.as_deref())?;
        let set = CustomCommands::load(&root, &scope);
        let command = set.find(&name).ok_or_else(|| BackendError::NotFound {
            item: format!(
                "custom command `/{}` for scope `{scope}`",
                name.trim_start_matches('/')
            ),
        })?;
        Ok(Json(ExpandedCommand {
            name: command.name.clone(),
            prompt: CustomCommands::expand(&command.template, &args),
            model: command.model.clone(),
            scope: command.scope.clone(),
            source: command.source.clone(),
        }))
    }

    /// The thread's scope, or `.` without a thread.
    fn command_scope(root: &std::path::Path, thread: Option<&str>) -> Result<String, BackendError> {
        match thread.filter(|t| !t.is_empty()) {
            None => Ok(".".to_string()),
            Some(id) => {
                let (_, thread, _) = ThreadStore::new(root).load(id)?;
                Ok(thread.scope)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::SharedState;
    use super::super::tests::{call, repo, write};

    #[tokio::test]
    async fn commands_route_serves_the_catalog() {
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), Err("no model".to_string()));
        let (status, body) = call(Arc::clone(&state), "GET", "/api/commands", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["groups"][0]["id"], "thread");
        assert_eq!(body["groups"][0]["label"], "Thread");
        let commands = body["commands"].as_array().unwrap();
        let new = commands.iter().find(|c| c["name"] == "new").unwrap();
        assert_eq!(new["group"], "thread");
        assert_eq!(
            new["surfaces"],
            serde_json::json!({ "tui": true, "web": true })
        );
        assert_eq!(new["needsThread"], false);
        assert_eq!(new["readOnly"], false);
        assert_eq!(
            new["args"],
            serde_json::json!([{ "name": "goal", "kind": "text", "required": false }])
        );
        let quit = commands.iter().find(|c| c["name"] == "quit").unwrap();
        assert_eq!(quit["aliases"], serde_json::json!(["exit"]));
        assert_eq!(quit["surfaces"]["web"], false);
        assert_eq!(body["custom"]["commands"], json!([]));
    }

    #[tokio::test]
    async fn custom_commands_follow_the_thread_scope_and_expand() {
        let root = repo();
        write(&root, ".connor/commands/fix.md", "Fix $ARGUMENTS");
        write(
            &root,
            "a/.connor/commands/fix.md",
            "---\ndescription: Fix in a\nmodel: openai/gpt-5\nscope: a\n---\nFix $1 in a",
        );
        let state = SharedState::new(root.to_path_buf(), super::super::tests::scripted(&[]));
        let (status, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g", "worktree": false })),
        )
        .await;
        assert_eq!(status, 200, "{created}");
        let id = created["id"].as_str().unwrap();

        let (_, at_root) = call(Arc::clone(&state), "GET", "/api/commands", None).await;
        assert_eq!(at_root["custom"]["commands"][0]["description"], "");
        let uri = format!("/api/commands?thread={id}");
        let (_, in_a) = call(Arc::clone(&state), "GET", &uri, None).await;
        assert_eq!(in_a["custom"]["commands"][0]["description"], "Fix in a");
        assert_eq!(
            in_a["custom"]["commands"][0]["source"],
            "a/.connor/commands/fix.md"
        );

        let (status, expanded) = call(
            Arc::clone(&state),
            "POST",
            "/api/commands/expand",
            Some(json!({ "thread": id, "name": "/fix", "args": "parser.rs now" })),
        )
        .await;
        assert_eq!(status, 200, "{expanded}");
        assert_eq!(expanded["prompt"], "Fix parser.rs in a");
        assert_eq!(expanded["model"], "openai/gpt-5");
        assert_eq!(expanded["scope"], "a");
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            "/api/commands/expand",
            Some(json!({ "name": "nope" })),
        )
        .await;
        assert_eq!(status, 404);
    }
}
