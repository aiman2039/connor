use serde_json::json;

use super::{error_body, error_kind};
use openai_compat::CompatError;

#[test]
fn invalid_request_maps_to_the_official_envelope() {
    let error = CompatError::InvalidRequest("model required".to_string());
    assert_eq!(error_kind(&error), "invalid_request_error");
    assert_eq!(
        error_body("invalid_request_error", "model required"),
        json!({
            "type": "error",
            "error": { "type": "invalid_request_error", "message": "model required" },
        })
    );
}

#[test]
fn upstream_fault_stays_a_generic_api_error() {
    let error = CompatError::UpstreamFault("truncated".to_string());
    assert_eq!(error_kind(&error), "api_error");
}
