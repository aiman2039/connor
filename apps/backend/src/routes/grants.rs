//! `/scope` and `/check` in the web UI: a thread's scope and remembered approvals
//! ("allow always"), revoking one, and the query of `GET /api/check`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Deserialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{GrantError, GrantHelpers, GrantKind, ScopeView, StoreError, ThreadStore};
use crate::check::CheckTarget;
use crate::error::BackendError;

/// `GET /api/check?component=…` or `?scope=…`.
#[derive(Debug, Default, Deserialize)]
pub struct CheckQuery {
    /// A component folder: only its findings (and those of components inside it).
    #[serde(default)]
    pub component: Option<String>,
    /// A folder: only the findings of the component that holds it.
    #[serde(default)]
    pub scope: Option<String>,
}

impl CheckQuery {
    /// `None` = every finding.
    pub fn target(&self) -> Option<CheckTarget> {
        let given = |v: &Option<String>| v.clone().filter(|s| !s.trim().is_empty());
        given(&self.component)
            .map(CheckTarget::Named)
            .or_else(|| given(&self.scope).map(CheckTarget::Holding))
    }
}

/// `DELETE /api/agent/threads/{id}/grants`.
#[derive(Debug, Deserialize)]
pub struct RevokeGrantBody {
    pub kind: GrantKind,
    /// The grant's `value` from the list.
    pub value: String,
}

impl RouteHelpers {
    /// `GET /api/agent/threads/{id}/grants`: scope, component chain, what may be written
    /// without asking, and the remembered approvals.
    pub(super) async fn agent_thread_grants(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ScopeView>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let (_, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::grant_store_error)?;
        Ok(Json(GrantHelpers::scope_view(&root, &thread)))
    }

    /// Forgets one remembered approval; a path narrows the scope back. Waits for a run.
    pub(super) async fn revoke_agent_grant(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<RevokeGrantBody>,
    ) -> Result<Json<ScopeView>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::grant_store_error)?;
        let (_, mut thread, saved) = store.load(&id).map_err(Self::grant_store_error)?;
        GrantHelpers::revoke(&mut thread, body.kind, &body.value).map_err(|err| match err {
            GrantError::NotFound { .. } => BackendError::NotFound {
                item: err.to_string(),
            },
        })?;
        store
            .save(&mut thread, saved)
            .map_err(Self::grant_store_error)?;
        Ok(Json(GrantHelpers::scope_view(&root, &thread)))
    }

    fn grant_store_error(err: StoreError) -> BackendError {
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
    use crate::agent::AgentThread;

    #[test]
    fn check_query_prefers_the_named_component() {
        let q = CheckQuery {
            component: Some("a".into()),
            scope: Some("b".into()),
        };
        assert_eq!(q.target(), Some(CheckTarget::Named("a".into())));
        let q = CheckQuery {
            component: Some(" ".into()),
            scope: Some("b/c".into()),
        };
        assert_eq!(q.target(), Some(CheckTarget::Holding("b/c".into())));
        assert_eq!(CheckQuery::default().target(), None);
    }

    #[tokio::test]
    async fn grants_list_and_revoke_narrows_the_scope() {
        let root = repo();
        write(&root, "a/.connor.jsonc", r#"{ "oneLiner": "the a" }"#);
        write(&root, "a/x/f.txt", "x");
        let state = SharedState::new(root.clone(), scripted(&[]));
        let (status, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a/x", "goal": "g" })),
        )
        .await;
        assert_eq!(status, 200, "{created}");
        let id = created["id"].as_str().unwrap().to_string();
        // What "allow always" leaves behind, saved as a run would.
        let canonical = root.canonicalize().unwrap();
        let store = ThreadStore::new(&canonical);
        let (_, mut thread, saved): (_, AgentThread, _) = store.load(&id).unwrap();
        GrantHelpers::grant_path(&mut thread, "b");
        thread
            .allowed_commands
            .insert(vec!["make".into(), "test".into()]);
        store.save(&mut thread, saved).unwrap();

        let uri = format!("/api/agent/threads/{id}/grants");
        let (status, view) = call(Arc::clone(&state), "GET", &uri, None).await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["scope"], json!("."));
        assert_eq!(view["baseScope"], json!("a/x"));
        assert_eq!(view["chain"][0]["folder"], json!("."));
        assert_eq!(
            view["grants"],
            json!([
                { "kind": "path", "value": "b", "label": "b" },
                { "kind": "command", "value": "[\"make\",\"test\"]", "label": "make test" },
            ])
        );

        let (status, view) = call(
            Arc::clone(&state),
            "DELETE",
            &uri,
            Some(json!({ "kind": "path", "value": "b" })),
        )
        .await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["scope"], json!("a/x"));
        assert_eq!(view["grants"].as_array().unwrap().len(), 1);
        let chain: Vec<&str> = view["chain"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["folder"].as_str().unwrap())
            .collect();
        assert_eq!(chain, [".", "a"]);
        assert_eq!(view["chain"][1]["oneLiner"], json!("the a"));
        let (_, reloaded, _) = store.load(&id).unwrap();
        assert_eq!(reloaded.scope, "a/x");

        let (status, _) = call(
            Arc::clone(&state),
            "DELETE",
            &uri,
            Some(json!({ "kind": "path", "value": "b" })),
        )
        .await;
        assert_eq!(status, 404);
        let (status, _) = call(state, "GET", "/api/agent/threads/nope/grants", None).await;
        assert_eq!(status, 404);
    }

    #[tokio::test]
    async fn check_route_filters_by_component() {
        let root = repo();
        write(&root, "a/.connor.jsonc", "{ broken");
        write(&root, "b/.connor.jsonc", "{ broken");
        let state = SharedState::new(root, scripted(&[]));
        let (status, all) = call(Arc::clone(&state), "GET", "/api/check", None).await;
        assert_eq!(status, 200, "{all}");
        let files = |v: &serde_json::Value| -> Vec<String> {
            v["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["file"].as_str().unwrap().to_string())
                .collect()
        };
        assert!(files(&all).iter().any(|f| f.starts_with("b/")));
        let (status, a) = call(Arc::clone(&state), "GET", "/api/check?scope=a/deep", None).await;
        assert_eq!(status, 200, "{a}");
        assert_eq!(a["component"], json!("a"));
        assert!(!files(&a).is_empty());
        assert!(files(&a).iter().all(|f| f.starts_with("a/")), "{a}");
        let (status, _) = call(state, "GET", "/api/check?component=zzz", None).await;
        assert_eq!(status, 404);
    }
}
