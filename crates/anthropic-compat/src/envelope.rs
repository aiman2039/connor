use serde_json::{Value, json};

/// Official Anthropic error body for one `(type, message)` pair.
/// Hosts choose the HTTP status; the shape here never changes per host.
#[must_use]
pub fn error_body(kind: &str, message: &str) -> Value {
    json!({
        "type": "error",
        "error": { "type": kind, "message": message },
    })
}

/// `type` for a spec-surface failure. Unknown failures stay `api_error`
/// so hosts cannot leak internals.
#[must_use]
pub fn error_kind(error: &openai_compat::CompatError) -> &'static str {
    match error {
        openai_compat::CompatError::InvalidRequest(_) => "invalid_request_error",
        openai_compat::CompatError::UpstreamFault(_) => "api_error",
    }
}
