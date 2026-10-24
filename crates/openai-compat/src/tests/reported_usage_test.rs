use super::*;
use serde_json::json;

#[test]
fn only_reported_nonnegative_integer_totals_are_known() {
    for usage in [
        json!(null),
        json!({}),
        json!({"input_tokens": 1}),
        json!({"input_tokens": -1, "output_tokens": 2}),
        json!({"input_tokens": 1.5, "output_tokens": 2}),
    ] {
        assert!(!ReportedUsage::from_value(&usage).known());
    }
    assert!(ReportedUsage::from_value(&json!({"input_tokens": 0, "output_tokens": 0})).known());
}

#[test]
fn terminal_usage_is_preserved_for_completed_incomplete_and_failed_responses() {
    for kind in [
        "response.completed",
        "response.incomplete",
        "response.failed",
    ] {
        let mut usage = ReportedUsage::default();
        usage.observe_event(
            &json!({"type": kind, "response": {"usage": {"input_tokens": 3, "output_tokens": 2}}}),
        );
        assert_eq!(usage.input_tokens, Some(3));
        assert_eq!(usage.output_tokens, Some(2));
        usage.observe_event(&json!({"type": kind, "response": {"usage": null}}));
        assert!(usage.known());
    }
}

#[test]
fn initial_zeroes_do_not_claim_final_usage() {
    let mut usage = ReportedUsage::default();
    usage.observe_event(&json!({"type": "response.created", "response": {"usage": {"input_tokens": 0, "output_tokens": 0}}}));
    assert!(!usage.known());
}
