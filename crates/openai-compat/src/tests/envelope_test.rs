use serde_json::json;

use super::{error_body, error_class};
use crate::CompatError;

#[test]
fn invalid_request_maps_to_the_official_envelope() {
    let error = CompatError::InvalidRequest("model required".to_string());
    let (kind, code) = error_class(&error);
    assert_eq!(
        error_body(kind, code, "model required"),
        json!({
            "error": {
                "message": "model required",
                "type": "invalid_request_error",
                "param": null,
                "code": "invalid_request",
            }
        })
    );
}

#[test]
fn upstream_fault_stays_a_server_error() {
    let error = CompatError::UpstreamFault("truncated".to_string());
    let (kind, code) = error_class(&error);
    assert_eq!((kind, code), ("server_error", "service_unavailable"));
    assert_eq!(error_body(kind, code, "x")["error"]["param"], json!(null));
}
