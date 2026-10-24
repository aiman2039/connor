use serde_json::json;

use super::{AnthropicStreamUsage, message_usage};

#[test]
fn message_object_yields_id_and_usage() {
    let (id, usage) = message_usage(&json!({
        "id": "msg_9",
        "type": "message",
        "usage": {"input_tokens": 12, "output_tokens": 34},
    }));
    assert_eq!(id.as_deref(), Some("msg_9"));
    assert_eq!(usage.input_tokens, Some(12));
    assert_eq!(usage.output_tokens, Some(34));
}

#[test]
fn message_object_without_usage_stays_unknown() {
    let (id, usage) = message_usage(&json!({"id": "msg_9", "type": "message"}));
    assert_eq!(id.as_deref(), Some("msg_9"));
    assert_eq!(usage.input_tokens, None);
    assert_eq!(usage.output_tokens, None);
}

#[test]
fn cached_request_reports_total_input_and_separate_cache_parts() {
    let (_, usage) = message_usage(&json!({
        "id": "msg_cache",
        "type": "message",
        "usage": {
            "input_tokens": 50,
            "cache_read_input_tokens": 100_000,
            "output_tokens": 7,
        },
    }));
    assert_eq!(usage.input_tokens, Some(50));
    assert_eq!(usage.cache_read_input_tokens, Some(100_000));
    assert_eq!(usage.cache_creation_input_tokens, None);
    assert_eq!(usage.total_input_tokens(), Some(100_050));
    assert_eq!(usage.cached_tokens(), Some(100_000));
}

#[test]
fn cache_writes_count_toward_total_input() {
    let (_, usage) = message_usage(&json!({
        "usage": {
            "input_tokens": 10,
            "cache_creation_input_tokens": 5_000,
            "cache_read_input_tokens": 20_000,
            "output_tokens": 3,
        },
    }));
    assert_eq!(usage.total_input_tokens(), Some(25_010));
    assert_eq!(usage.cached_tokens(), Some(25_000));
}

#[test]
fn total_input_stays_unknown_without_any_part() {
    let (_, usage) = message_usage(&json!({"usage": {"output_tokens": 3}}));
    assert_eq!(usage.total_input_tokens(), None);
    assert_eq!(usage.cached_tokens(), None);
}

#[test]
fn missing_plain_input_leaves_the_total_unknown() {
    let (_, usage) = message_usage(&json!({
        "usage": {
            "cache_read_input_tokens": 100_000,
            "output_tokens": 7,
        },
    }));
    assert_eq!(usage.input_tokens, None);
    assert!(!usage.input_malformed);
    assert_eq!(usage.total_input_tokens(), None);
    // The cache subtotal itself is still known coverage.
    assert_eq!(usage.cached_tokens(), Some(100_000));
}

#[test]
fn negative_cache_count_poisons_input_totals() {
    let (_, usage) = message_usage(&json!({
        "usage": {
            "input_tokens": 50,
            "cache_read_input_tokens": -5,
            "output_tokens": 7,
        },
    }));
    assert!(usage.input_malformed);
    assert_eq!(usage.total_input_tokens(), None);
    assert_eq!(usage.cached_tokens(), None);
    assert_eq!(usage.output_tokens, Some(7));
}

#[test]
fn non_integer_counter_poisons_input_totals() {
    let (_, usage) = message_usage(&json!({
        "usage": {"input_tokens": "many", "output_tokens": 7},
    }));
    assert!(usage.input_malformed);
    assert_eq!(usage.total_input_tokens(), None);
}

#[test]
fn stream_tracker_poison_sticks_across_events() {
    let mut tracker = AnthropicStreamUsage::default();
    tracker.feed(
        "message_start",
        &json!({
            "message": {
                "id": "msg_9",
                "usage": {"input_tokens": 50, "cache_read_input_tokens": 100_000},
            },
        }),
    );
    assert_eq!(tracker.usage().total_input_tokens(), Some(100_050));
    tracker.feed(
        "message_delta",
        &json!({"usage": {"cache_read_input_tokens": -1}}),
    );
    assert_eq!(tracker.usage().total_input_tokens(), None);
    assert_eq!(tracker.usage().cached_tokens(), None);
}

#[test]
fn message_object_rejects_negative_and_missing_shapes() {
    let (_, usage) = message_usage(&json!({
        "usage": {"input_tokens": -1, "output_tokens": "many"},
    }));
    assert_eq!(usage.input_tokens, None);
    assert_eq!(usage.output_tokens, None);
    let (id, _) = message_usage(&json!({"id": ""}));
    assert_eq!(id, None);
}

#[test]
fn stream_tracker_folds_start_delta_and_stop() {
    let mut tracker = AnthropicStreamUsage::default();
    assert!(!tracker.complete());
    tracker.feed(
        "message_start",
        &json!({
            "message": {"id": "msg_9", "usage": {"input_tokens": 12, "output_tokens": 1}},
        }),
    );
    assert_eq!(tracker.response_id(), Some("msg_9"));
    tracker.feed("content_block_delta", &json!({"delta": {"text": "Hi"}}));
    tracker.feed(
        "message_delta",
        &json!({"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 34}}),
    );
    let usage = tracker.usage();
    assert_eq!(usage.input_tokens, Some(12));
    assert_eq!(usage.output_tokens, Some(34));
    assert!(!tracker.complete());
    tracker.feed("message_stop", &json!({}));
    assert!(tracker.complete());
}

#[test]
fn stream_tracker_folds_cache_parts_from_start_and_delta() {
    let mut tracker = AnthropicStreamUsage::default();
    tracker.feed(
        "message_start",
        &json!({
            "message": {
                "id": "msg_9",
                "usage": {
                    "input_tokens": 50,
                    "cache_read_input_tokens": 100_000,
                },
            },
        }),
    );
    tracker.feed("message_delta", &json!({"usage": {"output_tokens": 34}}));
    let usage = tracker.usage();
    assert_eq!(usage.total_input_tokens(), Some(100_050));
    assert_eq!(usage.cached_tokens(), Some(100_000));
    assert_eq!(usage.output_tokens, Some(34));
}

#[test]
fn tracker_times_first_output_by_content_not_chunks() {
    let mut tracker = AnthropicStreamUsage::default();
    tracker.feed("ping", &json!({"type": "ping"}));
    tracker.feed(
        "message_start",
        &json!({"message": {"id": "msg_9", "usage": {"input_tokens": 1}}}),
    );
    assert_eq!(tracker.first_output_at(), None);
    assert_eq!(tracker.terminal_at(), None);
    tracker.feed(
        "content_block_delta",
        &json!({"type": "content_block_delta", "delta": {"text": "Hi"}}),
    );
    let first = tracker.first_output_at().expect("first output");
    assert_eq!(tracker.terminal_at(), None);
    tracker.feed("message_stop", &json!({}));
    assert!(tracker.complete());
    let terminal = tracker.terminal_at().expect("terminal");
    assert!(terminal >= first);
}

#[test]
fn tracker_without_events_leaves_both_times_unknown() {
    let tracker = AnthropicStreamUsage::default();
    assert_eq!(tracker.first_output_at(), None);
    assert_eq!(tracker.terminal_at(), None);
}

#[test]
fn invalid_final_output_discards_the_initial_count() {
    let mut tracker = AnthropicStreamUsage::default();
    tracker.feed(
        "message_start",
        &json!({
            "message": {
                "id": "msg_9",
                "usage": {"input_tokens": 50, "output_tokens": 1},
            },
        }),
    );
    tracker.feed("message_delta", &json!({"usage": {"output_tokens": -1}}));
    tracker.feed("message_stop", &json!({}));
    let usage = tracker.usage();
    assert_eq!(usage.output_tokens, None);
    assert!(tracker.complete());
}

#[test]
fn omitted_final_output_leaves_output_unknown() {
    let mut tracker = AnthropicStreamUsage::default();
    tracker.feed(
        "message_start",
        &json!({
            "message": {
                "id": "msg_9",
                "usage": {"input_tokens": 50, "output_tokens": 1},
            },
        }),
    );
    tracker.feed(
        "message_delta",
        &json!({"delta": {"stop_reason": "end_turn"}}),
    );
    tracker.feed("message_stop", &json!({}));
    let usage = tracker.usage();
    assert_eq!(usage.output_tokens, None);
    assert_eq!(usage.total_input_tokens(), Some(50));
    assert!(tracker.complete());
}

#[test]
fn explicit_null_cache_keeps_totals_unknown() {
    let (_, usage) = message_usage(&json!({
        "id": "msg_null",
        "usage": {
            "input_tokens": 50,
            "cache_read_input_tokens": null,
            "output_tokens": 7,
        },
    }));
    assert!(usage.input_malformed);
    assert_eq!(usage.total_input_tokens(), None);
    assert_eq!(usage.cached_tokens(), None);
    assert_eq!(usage.output_tokens, Some(7));
}

#[test]
fn stream_tracker_ignores_unknown_events_and_keeps_first_values() {
    let mut tracker = AnthropicStreamUsage::default();
    tracker.feed("ping", &json!({"type": "ping"}));
    tracker.feed("message_start", &json!({"message": {"id": "msg_9"}}));
    assert_eq!(tracker.usage().input_tokens, None);
    assert!(!tracker.complete());
    assert_eq!(tracker.response_id(), Some("msg_9"));
}
