//! Change requests an agent filed for another component (`request_change`). The user
//! opens one as a new thread scoped to that component, or dismisses it.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use serde::{Deserialize, Serialize};

use super::agent::{AgentThreadView, NewAgentThread};
use super::{RouteHelpers, SharedState};
use crate::agent::{ChangeRequest, RequestError, RequestStatus, RequestStore};
use crate::error::BackendError;
use crate::scope::META_FILE;

#[derive(Deserialize)]
pub struct RequestsQuery {
    /// Only requests with this status; omitted = all.
    #[serde(default)]
    pub status: Option<RequestStatus>,
}

/// `POST /api/requests/{id}/accept`.
#[derive(Serialize)]
pub struct AcceptedRequest {
    pub request: ChangeRequest,
    pub thread: AgentThreadView,
}

impl RouteHelpers {
    /// `GET /api/requests?status=open`, newest first.
    pub(super) async fn list_requests(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<RequestsQuery>,
    ) -> Result<Json<Vec<ChangeRequest>>, BackendError> {
        let root = Self::canonical_root(&state)?;
        Ok(Json(RequestStore::new(&root).list(query.status)))
    }

    /// Opens an open request as a new thread scoped to its component: goal = title, the
    /// details go with the first message as a `[context]` note.
    pub(super) async fn accept_request(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AcceptedRequest>, BackendError> {
        let lock = state.agent_lock(&format!("request:{id}")).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = RequestStore::new(&root);
        let mut request = Self::open_request(&store, &id)?;
        if !root.join(&request.component).join(META_FILE).is_file() {
            return Err(BackendError::Conflict {
                reason: format!(
                    "`{}` is no longer a component folder (no `{META_FILE}`)",
                    request.component
                ),
            });
        }
        let (root, header, thread) = Self::new_agent_thread(
            &state,
            NewAgentThread {
                scope: &request.component,
                goal: request.title.clone(),
                worktree: None,
                context: Some(Self::request_context(&request)),
                model: None,
            },
        )?;
        request.status = RequestStatus::Accepted;
        request.thread_id = Some(header.id.clone());
        store.save(&request).map_err(Self::request_error)?;
        Ok(Json(AcceptedRequest {
            request,
            thread: Self::view(&root, &header, &thread),
        }))
    }

    pub(super) async fn dismiss_request(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ChangeRequest>, BackendError> {
        let lock = state.agent_lock(&format!("request:{id}")).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = RequestStore::new(&root);
        let mut request = Self::open_request(&store, &id)?;
        request.status = RequestStatus::Dismissed;
        store.save(&request).map_err(Self::request_error)?;
        Ok(Json(request))
    }

    /// The request, when it is still open.
    fn open_request(store: &RequestStore, id: &str) -> Result<ChangeRequest, BackendError> {
        let request = store.load(id).map_err(Self::request_error)?;
        if request.status != RequestStatus::Open {
            return Err(BackendError::Conflict {
                reason: format!("change request `{id}` is not open"),
            });
        }
        Ok(request)
    }

    fn request_context(request: &ChangeRequest) -> String {
        let ChangeRequest {
            id,
            from_thread,
            from_scope,
            title,
            details,
            ..
        } = request;
        format!(
            "Change request `{id}` from thread `{from_thread}` (scope `{from_scope}`): {title}\n{details}"
        )
    }

    fn request_error(err: RequestError) -> BackendError {
        match err {
            RequestError::NotFound { id } => BackendError::NotFound {
                item: format!("change request {id}"),
            },
            other => BackendError::Provider {
                reason: other.to_string(),
            },
        }
    }
}
