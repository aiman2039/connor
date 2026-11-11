//! How the errors of the layers behind the routes become HTTP errors. These impls live
//! here because `error` must not depend on `agent` or `review`.

use crate::agent::{
    AgentError, AttachmentError, DeleteError, RequestError, StoreError, WorktreeError,
};
use crate::error::BackendError;
use crate::queue::{QueueError, QueueStoreError};
use crate::review::ReviewError;

impl From<StoreError> for BackendError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound { id } => Self::NotFound {
                item: format!("agent thread {id}"),
            },
            StoreError::Locked { .. } => Self::Conflict {
                reason: err.to_string(),
            },
            StoreError::QueueRefused { reason } => Self::BadRequest { reason },
            StoreError::NotLead { .. } => Self::BadRequest {
                reason: err.to_string(),
            },
            other => Self::Provider {
                reason: other.to_string(),
            },
        }
    }
}

impl From<QueueError> for BackendError {
    fn from(err: QueueError) -> Self {
        match err {
            QueueError::NoItem { id } => Self::NotFound {
                item: format!("review item {id}"),
            },
            QueueError::ItemLocked { .. } => Self::Conflict {
                reason: err.to_string(),
            },
        }
    }
}

impl From<QueueStoreError> for BackendError {
    fn from(err: QueueStoreError) -> Self {
        Self::Provider {
            reason: err.to_string(),
        }
    }
}

impl From<WorktreeError> for BackendError {
    fn from(err: WorktreeError) -> Self {
        match err {
            WorktreeError::Dirty { .. }
            | WorktreeError::BranchGone { .. }
            | WorktreeError::ApplyRefused { .. }
            | WorktreeError::ApplyFailed { .. } => Self::Conflict {
                reason: err.to_string(),
            },
            other => Self::Provider {
                reason: other.to_string(),
            },
        }
    }
}

impl From<AgentError> for BackendError {
    fn from(err: AgentError) -> Self {
        match err {
            AgentError::Llm(err) => Self::Provider {
                reason: err.to_string(),
            },
            other => Self::Conflict {
                reason: other.to_string(),
            },
        }
    }
}

impl From<AttachmentError> for BackendError {
    fn from(err: AttachmentError) -> Self {
        match err {
            AttachmentError::Io { .. } => Self::Provider {
                reason: err.to_string(),
            },
            other => Self::BadRequest {
                reason: other.to_string(),
            },
        }
    }
}

impl From<RequestError> for BackendError {
    fn from(err: RequestError) -> Self {
        match err {
            RequestError::NotFound { id } => Self::NotFound {
                item: format!("change request {id}"),
            },
            RequestError::NotOpen { .. } | RequestError::NotComponent { .. } => Self::Conflict {
                reason: err.to_string(),
            },
            other => Self::Provider {
                reason: other.to_string(),
            },
        }
    }
}

impl From<ReviewError> for BackendError {
    fn from(err: ReviewError) -> Self {
        match err {
            ReviewError::Target { .. } | ReviewError::NoChanges { .. } => Self::BadRequest {
                reason: err.to_string(),
            },
            ReviewError::Model { .. } => Self::ModelUnavailable {
                reason: err.to_string(),
            },
            ReviewError::Diff { .. } | ReviewError::Check { .. } => Self::Provider {
                reason: err.to_string(),
            },
        }
    }
}

impl From<DeleteError> for BackendError {
    fn from(err: DeleteError) -> Self {
        match err {
            DeleteError::Store(err) => err.into(),
            DeleteError::Worktree(err) => err.into(),
            DeleteError::Delegated { .. } => Self::BadRequest {
                reason: err.to_string(),
            },
            DeleteError::Dirty { .. } => Self::Conflict {
                reason: err.to_string(),
            },
        }
    }
}
