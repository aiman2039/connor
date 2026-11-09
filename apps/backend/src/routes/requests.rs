//! Change requests an agent filed for another component (`request_change`). The user
//! opens one as a new thread scoped to that component, or dismisses it.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use serde::{Deserialize, Serialize};

use super::agent::{AgentThreadView, RequestedModel};
use super::{RouteHelpers, SharedState};
use crate::agent::{AcceptRequest, ChangeRequest, RequestStatus, RequestStore};
use crate::error::BackendError;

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
        let root = Self::canonical_root(&state)?;
        let store = RequestStore::new(&root);
        store.acceptable(&id)?;
        let choice = Self::choose_model(&state, RequestedModel::default(), None)?;
        let accepted = Self::off_loop(move || {
            store.accept(AcceptRequest {
                id: &id,
                provider: choice.provider.as_str().to_string(),
                model: choice.model,
                worktree: true,
            })
        })
        .await??;
        Ok(Json(AcceptedRequest {
            thread: Self::view(&root, &accepted.header, &accepted.thread),
            request: accepted.request,
        }))
    }

    pub(super) async fn dismiss_request(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ChangeRequest>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let request = RequestStore::new(&root).dismiss(&id)?;
        Ok(Json(request))
    }
}
