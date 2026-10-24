//! Pi message scenarios adapted to the existing OpenAI facade (see PI-BASELINE.md).

use serde_json::{Value, json};

use super::{ResponsesAccumulator, SseDecoder, chat_to_responses};

fn completed() -> Value {
    json!({"type":"response.completed", "response":{"id":"resp_pi", "model":"serving-model", "status":"completed", "usage":{"input_tokens":12, "output_tokens":8, "total_tokens":20, "input_tokens_details":{"cached_tokens":4}, "output_tokens_details":{"reasoning_tokens":3}}}})
}

#[test]
fn pi_streams_text_and_uses_returned_serving_model() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_text.delta", "delta":"Hello"}));
    accumulator.ingest(&completed());
    let response = accumulator.to_chat_completion("requested-model");
    assert_eq!(response["choices"][0]["message"]["content"], "Hello");
    assert_eq!(response["model"], "serving-model");
    assert_eq!(response["usage"]["total_tokens"], 20);
}

#[test]
fn pi_terminal_sse_event_without_trailing_blank_line_is_processed() {
    let payload = completed().to_string();
    let mut decoder = SseDecoder::default();
    let mut events = decoder.push(format!("data: {payload}").as_bytes());
    assert!(events.is_empty());
    assert!(
        decoder.push(b"").is_empty(),
        "an empty chunk is input, not EOF"
    );
    events.extend(decoder.finish());
    assert_eq!(
        events,
        vec![payload],
        "terminal event must survive EOF without a separator"
    );
    assert!(decoder.finish().is_empty(), "finish is idempotent");
}

#[test]
fn pi_fragmented_sse_preserves_event_order_and_utf8() {
    let payloads = [
        json!({"type":"response.output_text.delta", "delta":"שלום"}).to_string(),
        completed().to_string(),
    ];
    let bytes = format!("data: {}\r\n\r\ndata: {}\r\n\r\n", payloads[0], payloads[1]);
    let mut decoder = SseDecoder::default();
    let events: Vec<_> = bytes
        .as_bytes()
        .chunks(1)
        .flat_map(|chunk| decoder.push(chunk))
        .collect();
    assert_eq!(events, payloads);
}

#[test]
fn pi_unknown_provider_events_do_not_destroy_text_or_usage() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_text.delta", "delta":"Hello"}));
    accumulator.ingest(&completed());
    accumulator.ingest(&json!({"type":"future_event", "usage":null}));
    assert_eq!(accumulator.text, "Hello");
    assert_eq!(accumulator.usage()["total_tokens"], 20);
}

#[test]
fn pi_usage_event_without_usage_preserves_previous_usage() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed"}}));
    accumulator.ingest(
        &json!({"type":"response.completed", "response":{"status":"completed", "usage": null}}),
    );
    assert_eq!(accumulator.usage()["total_tokens"], 20);
    assert_eq!(
        accumulator.usage()["prompt_tokens_details"]["cached_tokens"],
        4
    );
    assert_eq!(
        accumulator.usage()["completion_tokens_details"]["reasoning_tokens"],
        3
    );
}

#[test]
fn pi_incomplete_max_output_tokens_maps_to_length() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.incomplete", "response":{"status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"}}}));
    assert_eq!(accumulator.finish_reason(), "length");
}

#[test]
fn pi_failed_response_is_not_successful_completion() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.failed", "response":{"status":"failed", "error":{"message":"failed"}}}));
    assert!(accumulator.failed());
}

#[test]
fn pi_tool_arguments_are_assembled_from_fragments() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_item.added", "item":{"type":"function_call", "id":"item_pi", "call_id":"call_pi", "name":"lookup", "arguments":""}}));
    for delta in ["{\"query\":", "\"hello\"}"] {
        accumulator.ingest(&json!({"type":"response.function_call_arguments.delta", "item_id":"item_pi", "delta":delta}));
    }
    let response = accumulator.to_chat_completion("model");
    assert_eq!(response["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"query\":\"hello\"}"
    );
}

#[test]
fn pi_required_tool_choice_and_strict_schema_are_preserved() {
    let response = chat_to_responses(&json!({"model":"codex", "messages":[{"role":"user", "content":"lookup"}], "tool_choice":"required", "tools":[{"type":"function", "function":{"name":"lookup", "parameters":{"type":"object"}, "strict":true}}]})).expect("translate");
    assert_eq!(response["tool_choice"], "required");
    assert_eq!(response["tools"][0]["strict"], true);
    assert_eq!(response["store"], false);
    assert_eq!(response["stream"], true);
}

#[test]
fn pi_xhigh_reasoning_effort_is_preserved() {
    let response = chat_to_responses(&json!({"model":"codex", "messages":[{"role":"user", "content":"reason"}], "reasoning_effort":"xhigh"})).expect("translate");
    assert_eq!(response["reasoning"]["effort"], "xhigh");
}

#[test]
fn pi_cached_input_usage_is_preserved() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    assert_eq!(
        accumulator.usage()["prompt_tokens_details"]["cached_tokens"],
        4
    );
}

#[test]
fn pi_reasoning_usage_is_preserved_as_subset_of_output() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    assert_eq!(
        accumulator.usage()["completion_tokens_details"]["reasoning_tokens"],
        3
    );
    assert_eq!(accumulator.usage()["completion_tokens"], 8);
    assert_eq!(accumulator.usage()["prompt_tokens"], 12);
    assert!(accumulator.successful_terminal());
    assert!(!accumulator.failed());
}

#[test]
fn pi_unreported_usage_details_are_omitted() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "usage":{"input_tokens":2, "output_tokens":1, "total_tokens":3}}}));
    let usage = accumulator.usage();
    assert!(usage.get("prompt_tokens_details").is_none());
    assert!(usage.get("completion_tokens_details").is_none());
}

#[test]
fn pi_explicit_zero_usage_details_are_preserved() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "usage":{"input_tokens":2, "output_tokens":1, "total_tokens":3, "input_tokens_details":{"cached_tokens":0}, "output_tokens_details":{"reasoning_tokens":0}}}}));
    assert_eq!(
        accumulator.usage()["prompt_tokens_details"]["cached_tokens"],
        0
    );
    assert_eq!(
        accumulator.usage()["completion_tokens_details"]["reasoning_tokens"],
        0
    );
    assert_eq!(accumulator.usage()["prompt_tokens"], 2);
    assert_eq!(accumulator.usage()["completion_tokens"], 1);
}

#[test]
fn pi_later_usage_details_replace_earlier_ones_without_adding() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "usage":{"input_tokens":9, "output_tokens":5, "total_tokens":14, "input_tokens_details":{"cached_tokens":1}, "output_tokens_details":{"reasoning_tokens":2}}}}));
    assert_eq!(accumulator.usage()["prompt_tokens"], 9);
    assert_eq!(accumulator.usage()["completion_tokens"], 5);
    assert_eq!(
        accumulator.usage()["prompt_tokens_details"]["cached_tokens"],
        1
    );
    assert_eq!(
        accumulator.usage()["completion_tokens_details"]["reasoning_tokens"],
        2
    );
}

#[test]
fn pi_finish_reassembles_lf_crlf_and_split_utf8() {
    let payload = json!({"type":"response.output_text.delta", "delta":"שלום"}).to_string();
    let frames = [
        format!("data: {payload}"),
        format!("data: {payload}\n"),
        format!("data: {payload}\r\n"),
        format!("event: response.output_text.delta\ndata: {payload}"),
        format!("event: response.output_text.delta\r\ndata: {payload}\r\n"),
    ];
    for framed in frames {
        let mut decoder = SseDecoder::default();
        let mut events: Vec<_> = framed
            .as_bytes()
            .chunks(1)
            .flat_map(|chunk| decoder.push(chunk))
            .collect();
        events.extend(decoder.finish());
        assert_eq!(events, vec![payload.clone()]);
        assert!(decoder.finish().is_empty());
    }
}

#[test]
fn pi_truncated_final_json_is_not_a_terminal_success() {
    let mut decoder = SseDecoder::default();
    assert!(
        decoder
            .push(br#"data: {"type":"response.completed","response":{"id":"resp""#)
            .is_empty()
    );
    let events = decoder.finish();
    assert_eq!(events.len(), 1);
    assert!(serde_json::from_str::<Value>(&events[0]).is_err());
    let mut accumulator = ResponsesAccumulator::default();
    if let Ok(event) = serde_json::from_str::<Value>(&events[0]) {
        accumulator.ingest(&event);
    }
    assert!(!accumulator.successful_terminal());
    assert!(!accumulator.failed());
    assert!(accumulator.response_id().is_none());
}

#[test]
fn pi_final_incomplete_event_without_separator_maps_to_length() {
    let payload = json!({"type":"response.incomplete", "response":{"status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"}}}).to_string();
    let mut accumulator = ResponsesAccumulator::default();
    ingest_finished(&mut accumulator, &format!("data: {payload}"));
    assert!(accumulator.successful_terminal());
    assert!(!accumulator.failed());
    assert_eq!(accumulator.finish_reason(), "length");
}

#[test]
fn pi_final_failed_event_without_separator_is_not_success() {
    let payload = json!({"type":"response.failed", "response":{"status":"failed", "error":{"message":"failed"}}}).to_string();
    let mut accumulator = ResponsesAccumulator::default();
    ingest_finished(&mut accumulator, &format!("data: {payload}"));
    assert!(accumulator.failed());
    assert!(!accumulator.successful_terminal());
}

#[test]
fn pi_clean_eof_without_a_terminal_event_is_not_completion() {
    let payload = json!({"type":"response.output_text.delta", "delta":"Hi"}).to_string();
    let mut accumulator = ResponsesAccumulator::default();
    ingest_finished(&mut accumulator, &format!("data: {payload}\n\n"));
    assert_eq!(accumulator.text, "Hi");
    assert!(!accumulator.successful_terminal());
    assert!(!accumulator.failed());
}

#[test]
fn pi_terminal_response_requires_a_matching_status() {
    let mut missing = ResponsesAccumulator::default();
    missing.ingest(&json!({"type":"response.created"}));
    missing.ingest(&json!({"type":"response.completed"}));
    assert!(missing.failed());
    assert!(!missing.successful_terminal());

    let mut null_response = ResponsesAccumulator::default();
    null_response.ingest(&json!({"type":"response.completed", "response": null}));
    assert!(null_response.failed());
    assert!(!null_response.successful_terminal());

    let mut empty = ResponsesAccumulator::default();
    empty.ingest(&json!({"type":"response.completed", "response": {}}));
    assert!(empty.failed());
    assert!(!empty.successful_terminal());

    for event in [
        json!({"type":"response.completed", "response":{"status":"incomplete"}}),
        json!({"type":"response.completed", "response":{"status":"failed"}}),
        json!({"type":"response.incomplete", "response":{"status":"completed"}}),
        json!({"type":"response.incomplete", "response":[]}),
    ] {
        let mut accumulator = ResponsesAccumulator::default();
        accumulator.ingest(&event);
        assert!(accumulator.failed(), "{event}");
        assert!(!accumulator.successful_terminal(), "{event}");
    }

    let mut completed_accumulator = ResponsesAccumulator::default();
    completed_accumulator.ingest(&completed());
    assert!(completed_accumulator.successful_terminal());
    assert!(!completed_accumulator.failed());

    let mut incomplete = ResponsesAccumulator::default();
    incomplete.ingest(&json!({"type":"response.incomplete", "response":{"status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"}}}));
    assert!(incomplete.successful_terminal());
    assert!(!incomplete.failed());
    assert_eq!(incomplete.finish_reason(), "length");
}

#[test]
fn pi_malformed_terminal_overrides_an_earlier_success() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    assert!(accumulator.successful_terminal());
    accumulator.ingest(&json!({"type":"response.completed", "response": null}));
    assert!(accumulator.failed());
    assert!(!accumulator.successful_terminal());
    assert_eq!(accumulator.usage()["total_tokens"], 20);
    accumulator.ingest(&completed());
    assert!(accumulator.failed());
    assert!(!accumulator.successful_terminal());
}

fn ingest_finished(accumulator: &mut ResponsesAccumulator, framed: &str) {
    let mut decoder = SseDecoder::default();
    let mut events = decoder.push(framed.as_bytes());
    events.extend(decoder.finish());
    for event in events {
        let Ok(value) = serde_json::from_str::<Value>(&event) else {
            continue;
        };
        accumulator.ingest(&value);
    }
}

#[test]
fn truncated_tool_call_reports_length_not_tool_calls() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_item.added", "item":{"type":"function_call", "id":"item_t", "call_id":"call_t", "name":"lookup"}}));
    accumulator.ingest(&json!({"type":"response.function_call_arguments.delta", "item_id":"item_t", "delta":"{\"q\":"}));
    accumulator.ingest(&json!({"type":"response.incomplete", "response":{"status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"}}}));
    assert_eq!(accumulator.finish_reason(), "length");
}

#[test]
fn text_only_in_terminal_output_is_kept_once() {
    let message = json!({"id":"msg_1", "type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"Final."}]});
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_item.done", "item": message}));
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "output":[message]}}));
    assert_eq!(accumulator.text, "Final.");
    assert_eq!(
        accumulator.take_unstreamed_text().as_deref(),
        Some("Final.")
    );
    assert_eq!(accumulator.take_unstreamed_text(), None);
}

#[test]
fn streamed_text_is_not_repeated_from_terminal_output() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_text.delta", "delta":"Once."}));
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "output":[{"id":"m", "type":"message", "content":[{"type":"output_text", "text":"Once."}]}]}}));
    assert_eq!(accumulator.text, "Once.");
    assert_eq!(accumulator.take_unstreamed_text(), None);
}

#[test]
fn refusal_delta_fills_the_chat_refusal_field() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.refusal.delta", "delta":"No."}));
    accumulator.ingest(&completed());
    let message = &accumulator.to_chat_completion("model")["choices"][0]["message"];
    assert_eq!(message["refusal"], "No.");
    assert!(message["content"].is_null());
}

#[test]
fn later_partial_usage_clears_stale_counts_like_the_ledger() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "usage":{"input_tokens":3}}}));
    assert!(
        accumulator.usage().is_null(),
        "output is unknown now, not the stale 8"
    );
    assert_eq!(accumulator.input_tokens(), Some(3));
    assert_eq!(
        accumulator.output_tokens(),
        accumulator.reported_usage.output_tokens
    );
}

#[test]
fn malformed_usage_counts_are_unknown_not_kept() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&completed());
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed", "usage":{"input_tokens":-1, "output_tokens":"8"}}}));
    assert!(accumulator.usage().is_null());
    assert_eq!(accumulator.input_tokens(), None);
}

#[test]
fn unknown_usage_is_left_out_of_buffered_bodies() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type":"response.output_text.delta", "delta":"ok"}));
    accumulator.ingest(&json!({"type":"response.completed", "response":{"status":"completed"}}));
    assert!(
        accumulator
            .to_chat_completion("model")
            .get("usage")
            .is_none()
    );
    assert!(accumulator.to_completion("model").get("usage").is_none());
}
