use super::{
    MessageRender, anthropic_message, anthropic_start_event, anthropic_stop_events,
    content_block_stop, input_json_delta_event, message_id, messages_to_responses, stop_reason,
    text_block_start, text_delta_event, tool_block_start,
};
use openai_compat::{ContentSegment, ResponsesAccumulator, ToolCall};
use serde_json::{Value, json};

fn claude_request() -> Value {
    json!({
        "model": "gpt-5.6-terra",
        "max_tokens": 512,
        "system": "be terse",
        "messages": [
            {"role": "user", "content": "what is 2+2?"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "let me check"},
                {"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {"q": "2+2"}},
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "4"},
            ]},
        ],
        "tools": [{"name": "lookup", "description": "d", "input_schema": {"type": "object"}}],
        "tool_choice": {"type": "auto"},
        "temperature": 0.2,
    })
}

#[test]
fn claude_request_translates_messages_tools_and_system() {
    let out = messages_to_responses(&claude_request()).expect("translate");
    assert_eq!(out["model"], "gpt-5.6-terra");
    assert_eq!(out["stream"], true);
    assert_eq!(out["store"], false);
    assert_eq!(out["instructions"], "be terse");
    assert_eq!(out["max_output_tokens"], 512);
    assert_eq!(out["temperature"], 0.2);
    let input = out["input"].as_array().expect("input list");
    assert_eq!(input[0]["content"][0]["text"], "what is 2+2?");
    assert_eq!(input[1]["content"][0]["text"], "let me check");
    assert_eq!(input[2]["name"], "lookup");
    assert_eq!(input[2]["arguments"], "{\"q\":\"2+2\"}");
    assert_eq!(input[3]["call_id"], "toolu_1");
    assert_eq!(input[3]["output"], "4");
    assert_eq!(out["tools"][0]["name"], "lookup");
    assert_eq!(out["tool_choice"], "auto");
}

#[test]
fn claude_custom_typed_tools_translate() {
    // The SDK spells custom tools with an explicit "custom" (or null)
    // type; both translate like an untyped tool.
    let body = json!({
        "model": "m",
        "max_tokens": 8,
        "messages": [{"role": "user", "content": "hi"}],
        "tools": [
            {"type": "custom", "name": "lookup", "description": "d",
             "input_schema": {"type": "object"}, "strict": true},
            {"type": Value::Null, "name": "other",
             "input_schema": {"type": "object"}},
        ],
    });
    let out = messages_to_responses(&body).expect("custom tools translate");
    let tools = out["tools"].as_array().expect("tools list");
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["type"], "function");
    assert_eq!(tools[0]["name"], "lookup");
    assert_eq!(tools[0]["strict"], true);
    assert_eq!(tools[1]["name"], "other");
    assert!(tools[1].get("strict").is_none());
    // Any other explicit type stays rejected.
    let mut server_tool = body.clone();
    server_tool["tools"] = json!([{"type": "web_search_20260201", "name": "web"}]);
    assert!(messages_to_responses(&server_tool).is_err());
}

#[test]
fn claude_tool_choice_any_requires_tools() {
    let mut body = claude_request();
    body["tool_choice"] = json!({"type": "any"});
    let out = messages_to_responses(&body).expect("translate");
    assert_eq!(out["tool_choice"], "required");
}

#[test]
fn claude_request_requires_model_and_messages() {
    assert!(messages_to_responses(&json!({"max_tokens": 1})).is_err());
    assert!(messages_to_responses(&json!({"model": "m"})).is_err());
}

#[test]
fn claude_roles_and_content_are_strict() {
    let base = || {
        json!({
            "model": "m",
            "max_tokens": 8,
            "messages": [{"role": "user", "content": "hi"}],
        })
    };
    // Unknown roles are rejected, not coerced to user.
    let mut role = base();
    role["messages"] = json!([{"role": "tool", "content": "hi"}]);
    assert!(messages_to_responses(&role).is_err());
    // Missing role or content is rejected, not defaulted or skipped.
    let mut no_role = base();
    no_role["messages"] = json!([{"content": "hi"}]);
    assert!(messages_to_responses(&no_role).is_err());
    let mut no_content = base();
    no_content["messages"] = json!([{"role": "user"}]);
    assert!(messages_to_responses(&no_content).is_err());
    // Malformed or empty content is rejected, not vanished.
    for content in [json!(42), json!([]), json!({"type": "text"})] {
        let mut body = base();
        body["messages"] = json!([{"role": "user", "content": content}]);
        assert!(messages_to_responses(&body).is_err());
    }
}

#[test]
fn claude_enabled_thinking_is_rejected() {
    let mut body = json!({
        "model": "m",
        "max_tokens": 8,
        "messages": [{"role": "user", "content": "hi"}],
        "thinking": {"type": "enabled", "budget_tokens": 1000},
    });
    assert!(messages_to_responses(&body).is_err());
    body["thinking"] = json!({"type": "disabled"});
    assert!(messages_to_responses(&body).is_ok());
}

#[test]
fn claude_stop_reasons_map() {
    assert_eq!(stop_reason("tool_calls"), "tool_use");
    assert_eq!(stop_reason("length"), "max_tokens");
    assert_eq!(stop_reason("content_filter"), "refusal");
    assert_eq!(stop_reason("stop"), "end_turn");
}

#[test]
fn claude_message_carries_tool_use_and_usage() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({
        "type": "response.created",
        "response": {"id": "resp_9", "model": "gpt-6", "created_at": 7}
    }));
    accumulator.ingest(&json!({"type": "response.output_text.delta", "delta": "Hi"}));
    accumulator.ingest(&json!({
        "type": "response.output_item.done",
        "item": {"type": "function_call", "id": "item_1", "call_id": "call_1", "name": "f", "arguments": "{\"a\":1}"}
    }));
    accumulator.ingest(&json!({
        "type": "response.completed",
        "response": {"id": "resp_9", "status": "completed",
            "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5}}
    }));
    let id = message_id(&accumulator, "fallback");
    assert_eq!(id, "msg-resp_9");
    let message = anthropic_message(&MessageRender {
        id: &id,
        model: "gpt-6",
        segments: &accumulator.segments,
        tool_calls: &accumulator.tool_calls,
        stop_reason: stop_reason(accumulator.finish_reason()),
        input_tokens: accumulator.input_tokens().unwrap_or(0),
        output_tokens: accumulator.output_tokens().unwrap_or(0),
    })
    .expect("message");
    assert_eq!(message["type"], "message");
    assert_eq!(message["role"], "assistant");
    assert_eq!(message["content"][0]["text"], "Hi");
    assert_eq!(message["content"][1]["type"], "tool_use");
    assert_eq!(message["content"][1]["input"], json!({"a": 1}));
    assert_eq!(message["stop_reason"], "tool_use");
    assert_eq!(
        message["usage"],
        json!({"input_tokens": 3, "output_tokens": 2})
    );
}

#[test]
fn claude_stream_events_frame_one_turn() {
    let start = anthropic_start_event("msg-1", "m", 3);
    assert_eq!(start["type"], "message_start");
    assert_eq!(
        start["message"]["usage"],
        json!({"input_tokens": 3, "output_tokens": 0})
    );
    let block = text_block_start(0);
    assert_eq!(
        (block["type"].clone(), block["index"].clone()),
        (json!("content_block_start"), json!(0))
    );
    let delta = text_delta_event(0, "Hi");
    assert_eq!(delta["index"], 0);
    assert_eq!(delta["delta"], json!({"type": "text_delta", "text": "Hi"}));
    let call = ToolCall {
        index: 0,
        id: "toolu_1".to_string(),
        name: "lookup".to_string(),
        arguments: String::new(),
        streamed: false,
    };
    let tool = tool_block_start(1, &call);
    assert_eq!(tool["index"], 1);
    assert_eq!(tool["content_block"]["type"], "tool_use");
    let stop = content_block_stop(0);
    assert_eq!(stop, json!({"type": "content_block_stop", "index": 0}));
    let [delta_event, stop_event] = anthropic_stop_events("end_turn", 3, 2);
    assert_eq!(delta_event["delta"]["stop_reason"], "end_turn");
    assert_eq!(
        delta_event["usage"],
        json!({"input_tokens": 3, "output_tokens": 2})
    );
    assert_eq!(stop_event, json!({"type": "message_stop"}));
    let partial = input_json_delta_event(1, "{\"a\":");
    assert_eq!(partial["index"], 1);
    assert_eq!(partial["delta"]["type"], "input_json_delta");
}

#[test]
fn claude_message_keeps_text_tool_text_order() {
    // Interleaved runs must render in first-seen order on both paths, not
    // as all text first. The terminal output array re-reports the call
    // without duplicating its block.
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({"type": "response.output_text.delta", "delta": "Hi"}));
    accumulator.ingest(&json!({
        "type": "response.output_item.added",
        "item": {"type": "function_call", "id": "item_1", "call_id": "call_1",
                 "name": "f", "arguments": ""}
    }));
    accumulator.ingest(&json!({
        "type": "response.function_call_arguments.delta",
        "item_id": "item_1", "delta": "{\"a\":1}"
    }));
    accumulator.ingest(&json!({"type": "response.output_text.delta", "delta": "Bye"}));
    accumulator.ingest(&json!({
        "type": "response.completed",
        "response": {"id": "resp_1", "status": "completed",
            "output": [{"type": "function_call", "id": "item_1", "call_id": "call_1",
                        "name": "f", "arguments": "{\"a\":1}"}],
            "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5}}
    }));
    let message = anthropic_message(&MessageRender {
        id: "msg-1",
        model: "m",
        segments: &accumulator.segments,
        tool_calls: &accumulator.tool_calls,
        stop_reason: stop_reason(accumulator.finish_reason()),
        input_tokens: accumulator.input_tokens().unwrap_or(0),
        output_tokens: accumulator.output_tokens().unwrap_or(0),
    })
    .expect("message");
    let content = message["content"].as_array().expect("content list");
    assert_eq!(content.len(), 3);
    assert_eq!(content[0]["text"], "Hi");
    assert_eq!(content[1]["type"], "tool_use");
    assert_eq!(content[1]["input"], json!({"a": 1}));
    assert_eq!(content[2]["text"], "Bye");
}

#[test]
fn claude_tool_first_turn_numbers_first_block_zero() {
    // A tool-first turn (no text block) must still number its first block
    // 0: the SDK appends starts but resolves deltas by index, so a start
    // at 1 would orphan every argument delta.
    let call = ToolCall {
        index: 0,
        id: "toolu_1".to_string(),
        name: "lookup".to_string(),
        arguments: String::new(),
        streamed: false,
    };
    let tool = tool_block_start(0, &call);
    assert_eq!(tool["index"], 0);
    let partial = input_json_delta_event(0, "{\"a\":");
    assert_eq!(partial["index"], 0);
    let text = text_block_start(1);
    assert_eq!(text["index"], 1);
}

#[test]
fn claude_message_rejects_malformed_tool_arguments() {
    let render = |arguments: &str| {
        let call = ToolCall {
            index: 0,
            id: "toolu_1".to_string(),
            name: "lookup".to_string(),
            arguments: arguments.to_string(),
            streamed: false,
        };
        anthropic_message(&MessageRender {
            id: "msg-1",
            model: "m",
            segments: &[ContentSegment::Tool(0)],
            tool_calls: std::slice::from_ref(&call),
            stop_reason: "max_tokens",
            input_tokens: 3,
            output_tokens: 2,
        })
    };
    // A cut-off fragment must fail, not become an executable empty call.
    assert!(render("{\"q\":\"hi").is_err());
    // A scalar is not valid function input either.
    assert!(render("5").is_err());
    // Empty means a zero-parameter call.
    let empty = render("").expect("empty args");
    assert_eq!(empty["content"][0]["input"], json!({}));
    let intact = render("{\"q\":\"hi\"}").expect("intact args");
    assert_eq!(intact["content"][0]["input"], json!({"q": "hi"}));
}

#[test]
fn claude_message_id_falls_back_without_upstream_id() {
    let accumulator = ResponsesAccumulator::default();
    assert_eq!(message_id(&accumulator, "abc"), "msg-abc");
}

#[test]
fn claude_tool_results_keep_wire_order() {
    let body = json!({
        "model": "m",
        "max_tokens": 8,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "before"},
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "done"},
            {"type": "text", "text": "after"},
        ]}],
    });
    let out = messages_to_responses(&body).expect("translate");
    let input = out["input"].as_array().expect("input list");
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["content"][0]["text"], "before");
    assert_eq!(input[1]["type"], "function_call_output");
    assert_eq!(input[1]["output"], "done");
    assert_eq!(input[2]["content"][0]["text"], "after");
}

#[test]
fn claude_serial_tool_choice_maps_to_parallel_calls() {
    let body = json!({
        "model": "m",
        "max_tokens": 8,
        "messages": [{"role": "user", "content": "hi"}],
        "tool_choice": {"type": "tool", "name": "lookup", "disable_parallel_tool_use": true},
    });
    let out = messages_to_responses(&body).expect("translate");
    assert_eq!(
        out["tool_choice"],
        json!({"type": "function", "name": "lookup"})
    );
    assert_eq!(out["parallel_tool_calls"], false);
}

#[test]
fn claude_unsupported_semantics_are_rejected() {
    let base = || {
        json!({
            "model": "m",
            "max_tokens": 8,
            "messages": [{"role": "user", "content": "hi"}],
        })
    };
    // Unsupported sampling / stop behavior.
    let mut top_k = base();
    top_k["top_k"] = json!(40);
    assert!(messages_to_responses(&top_k).is_err());
    let mut stops = base();
    stops["stop_sequences"] = json!(["END"]);
    assert!(messages_to_responses(&stops).is_err());
    // Server-managed tool.
    let mut server_tool = base();
    server_tool["tools"] = json!([{"type": "computer_20250124", "name": "computer"}]);
    assert!(messages_to_responses(&server_tool).is_err());
    // Unknown tool_choice type.
    let mut choice = base();
    choice["tool_choice"] = json!({"type": "web_search"});
    assert!(messages_to_responses(&choice).is_err());
    // Thinking and document blocks have no upstream equivalent.
    for block in [
        json!({"type": "thinking", "thinking": "hmm"}),
        json!({"type": "document", "source": {"type": "text", "data": "eA=="}}),
        json!({"type": "server_tool_use", "id": "s1", "name": "web_search"}),
    ] {
        let mut body = base();
        body["messages"] = json!([{"role": "assistant", "content": [block]}]);
        assert!(messages_to_responses(&body).is_err());
    }
    // Non-text tool_result parts and missing ids.
    let mut image_result = base();
    image_result["messages"] = json!([{"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "eA=="}},
        ]},
    ]}]);
    assert!(messages_to_responses(&image_result).is_err());
    let mut no_id = base();
    no_id["messages"] =
        json!([{"role": "user", "content": [{"type": "tool_result", "content": "x"}]}]);
    assert!(messages_to_responses(&no_id).is_err());
    // Error results have no upstream equivalent: without a rejection the
    // failure would read as success.
    let mut error_result = base();
    error_result["messages"] = json!([{"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "boom", "is_error": true},
    ]}]);
    assert!(messages_to_responses(&error_result).is_err());
    let mut bad_flag = base();
    bad_flag["messages"] = json!([{"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "x", "is_error": "yes"},
    ]}]);
    assert!(messages_to_responses(&bad_flag).is_err());
    // Absent or explicit-false flags still translate as success.
    let mut ok_result = base();
    ok_result["messages"] = json!([{"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "4", "is_error": false},
    ]}]);
    assert!(messages_to_responses(&ok_result).is_ok());
    // Non-object tool_use input and bad image source.
    let mut bad_input = base();
    bad_input["messages"] = json!([{"role": "assistant", "content": [
        {"type": "tool_use", "id": "toolu_1", "name": "f", "input": "oops"},
    ]}]);
    assert!(messages_to_responses(&bad_input).is_err());
    let mut bad_image = base();
    bad_image["messages"] = json!([{"role": "user", "content": [
        {"type": "image", "source": {"type": "file", "file_id": "f1"}},
    ]}]);
    assert!(messages_to_responses(&bad_image).is_err());
}

#[test]
fn translated_messages_ask_for_encrypted_reasoning_content() {
    let out = messages_to_responses(&claude_request()).expect("translate");
    assert_eq!(out["include"], json!(["reasoning.encrypted_content"]));
}
