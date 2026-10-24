use serde_json::{Value, json};

/// Official OpenAI error body for one `(type, code, message)` triple.
/// Hosts choose the HTTP status; the shape here never changes per host.
#[must_use]
pub fn error_body(kind: &str, code: &str, message: &str) -> Value {
    json!({
        "error": {
            "message": message,
            "type": kind,
            "param": Value::Null,
            "code": code,
        }
    })
}

/// `(type, code)` for a spec-surface failure. Unknown failures stay
/// `server_error`/`internal_error` so hosts cannot leak internals.
#[must_use]
pub fn error_class(error: &crate::CompatError) -> (&'static str, &'static str) {
    match error {
        crate::CompatError::InvalidRequest(_) => ("invalid_request_error", "invalid_request"),
        crate::CompatError::UpstreamFault(_) => ("server_error", "service_unavailable"),
    }
}
