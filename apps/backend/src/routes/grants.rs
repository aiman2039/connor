//! `/scope` and `/check` in the web UI: a thread's scope and remembered approvals
//! ("allow always"), revoking one, and the query of `GET /api/check`. Also
//! `GET`/`PUT /api/agent/permissions` (#848): the `permissions` mode, where it comes from,
//! and the user's command rules, saved in `~/.connor/permissions.jsonc`, never in the repo.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Deserialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{
    CommandRule, GrantError, GrantHelpers, GrantKind, PermissionFile, PermissionStore,
    PermissionsView, ScopeView,
};
use crate::check::CheckTarget;
use crate::error::BackendError;

/// `GET /api/check?component=…` or `?scope=…`, and `&thread=…`.
#[derive(Debug, Default, Deserialize)]
pub struct CheckQuery {
    /// A component folder: only its findings (and those of components inside it).
    #[serde(default)]
    pub component: Option<String>,
    /// A folder: only the findings of the component that holds it.
    #[serde(default)]
    pub scope: Option<String>,
    /// A thread id: check the thread's worktree instead of the main tree.
    #[serde(default)]
    pub thread: Option<String>,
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
#[cfg_attr(test, derive(ts_rs::TS))]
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
        let (root, _, thread) = Self::read_thread(&state, &id)?;
        Ok(Json(GrantHelpers::scope_view(&root, &thread)))
    }

    /// Forgets one remembered approval; a path narrows the scope back. Waits for a run.
    pub(super) async fn revoke_agent_grant(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<RevokeGrantBody>,
    ) -> Result<Json<ScopeView>, BackendError> {
        let mut open = Self::open_thread(&state, &id).await?;
        GrantHelpers::revoke(&mut open.thread, body.kind, &body.value).map_err(
            |err| match err {
                GrantError::NotFound { .. } => BackendError::NotFound {
                    item: err.to_string(),
                },
            },
        )?;
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(GrantHelpers::scope_view(&open.root, &open.thread)))
    }
}

/// `PUT /api/agent/permissions`. A field that is absent keeps its saved value.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct PermissionsBody {
    /// `auto` or `ask`.
    #[serde(default)]
    pub mode: Option<String>,
    /// The whole list, first match wins; it replaces the saved list.
    #[serde(default)]
    pub rules: Option<Vec<CommandRule>>,
}

impl RouteHelpers {
    /// `GET /api/agent/permissions`.
    pub(super) async fn get_permissions() -> Result<Json<PermissionsView>, BackendError> {
        let store = Self::permission_store()?;
        Ok(Json(PermissionsView::of(&store)))
    }

    /// `PUT /api/agent/permissions`: saves the mode, the rules or both. A mode that a
    /// higher source sets is saved too, and the reply says why it does not apply.
    pub(super) async fn save_permissions(
        Json(body): Json<PermissionsBody>,
    ) -> Result<Json<PermissionsView>, BackendError> {
        let store = Self::permission_store()?;
        let PermissionsBody { mode, rules } = body;
        // An unreadable file is replaced only by a full save (mode and rules).
        let saved = match (&mode, &rules, store.load()) {
            (_, _, Ok(saved)) => saved,
            (Some(_), Some(_), Err(_)) => PermissionFile::default(),
            (_, _, Err(reason)) => return Err(BackendError::BadRequest { reason }),
        };
        let file = PermissionFile {
            mode: mode.map(|m| m.trim().to_ascii_lowercase()).or(saved.mode),
            rules: rules.map_or(saved.rules, |rules| {
                rules
                    .into_iter()
                    .map(|rule| CommandRule {
                        prefix: rule.prefix.trim().to_string(),
                        ..rule
                    })
                    .collect()
            }),
        };
        store
            .save(&file)
            .map_err(|reason| BackendError::BadRequest { reason })?;
        Ok(Json(PermissionsView::of(&store)))
    }

    fn permission_store() -> Result<PermissionStore, BackendError> {
        PermissionStore::user().ok_or_else(|| BackendError::BadRequest {
            reason: "no user home folder: the permissions file cannot be found".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{call, repo, scripted, write};
    use super::*;
    use crate::agent::{AgentThread, ThreadStore};

    #[test]
    fn check_query_prefers_the_named_component() {
        let q = CheckQuery {
            component: Some("a".into()),
            scope: Some("b".into()),
            ..CheckQuery::default()
        };
        assert_eq!(q.target(), Some(CheckTarget::Named("a".into())));
        let q = CheckQuery {
            component: Some(" ".into()),
            scope: Some("b/c".into()),
            ..CheckQuery::default()
        };
        assert_eq!(q.target(), Some(CheckTarget::Holding("b/c".into())));
        assert_eq!(CheckQuery::default().target(), None);
    }

    #[tokio::test]
    async fn grants_list_and_revoke_narrows_the_scope() {
        let root = repo();
        write(&root, "a/.connor.jsonc", r#"{ "oneLiner": "the a" }"#);
        write(&root, "a/x/f.txt", "x");
        let state = SharedState::new(root.to_path_buf(), scripted(&[]));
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
        let state = SharedState::new(root.to_path_buf(), scripted(&[]));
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
