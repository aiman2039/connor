use thiserror::Error;

/// Failure of the OpenAI spec surface: a caller rejection (400-class) or an
/// upstream fault the facade cannot reshape (503-class). Hosts map
/// [`CompatError::InvalidRequest`] to their bad-request error and
/// [`CompatError::UpstreamFault`] to their unavailable error.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CompatError {
    /// The caller sent a request this pool cannot run.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The upstream payload was truncated or malformed.
    #[error("upstream fault: {0}")]
    UpstreamFault(String),
}
