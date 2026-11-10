use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("invalid request: {reason}")]
    BadRequest { reason: String },
    #[error("invalid path: {reason}")]
    InvalidPath { reason: String },
    #[error("not found: {item}")]
    NotFound { item: String },
    #[error("scope violation on path '{path}' outside active scope '{scope}'")]
    ScopeApprovalRequired { path: String, scope: String },
    #[error("filesystem error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("jsonc parse error in '{path}': {reason}")]
    Jsonc { path: String, reason: String },
    #[error("provider error: {reason}")]
    Provider { reason: String },
    #[error("model unavailable: {reason}")]
    ModelUnavailable { reason: String },
    #[error("conflict: {reason}")]
    Conflict { reason: String },
    #[error("code index unavailable: {reason}")]
    Index { reason: String },
    #[error("cannot walk '{path}': {reason}")]
    Walk { path: String, reason: String },
}

impl IntoResponse for BackendError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest { .. } | Self::InvalidPath { .. } | Self::Jsonc { .. } => {
                StatusCode::BAD_REQUEST
            }
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::ScopeApprovalRequired { .. } | Self::Conflict { .. } => StatusCode::CONFLICT,
            Self::ModelUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::Io { .. } | Self::Provider { .. } | Self::Walk { .. } | Self::Index { .. } => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let body = json!({
            "error": self.to_string(),
        });
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_approval_required_is_409() {
        let error = BackendError::ScopeApprovalRequired {
            path: "b/x.rs".to_string(),
            scope: "a".to_string(),
        };
        assert_eq!(error.into_response().status(), StatusCode::CONFLICT);
    }
}
