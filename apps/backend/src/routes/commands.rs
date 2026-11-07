//! `GET /api/commands`: the slash-command catalog for the web UI. The web runs each
//! command itself (no execute endpoint).

use axum::Json;

use super::RouteHelpers;
use crate::commands::{CommandCatalog, CommandHelpers};

impl RouteHelpers {
    pub(super) async fn list_commands() -> Json<CommandCatalog> {
        Json(CommandHelpers::catalog_view())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::SharedState;
    use super::super::tests::{call, repo};

    #[tokio::test]
    async fn commands_route_serves_the_catalog() {
        let state = SharedState::new(repo(), Err("no model".to_string()));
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
    }
}
