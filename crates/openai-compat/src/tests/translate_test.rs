use crate::{
    ChatChunkInput, ResponsesAccumulator, SseDecoder, chat_to_responses, completions_to_responses,
    normalize_responses_request,
};
use serde_json::{Value, json};

#[test]
fn chat_request_translates_messages_and_tools() {
    let body = json!({
        "model": "gpt-6",
        "max_completion_tokens": 64,
        "messages": [
            { "role": "system", "content": "be terse" },
            { "role": "user", "content": "hi" }
        ],
        "tools": [{
            "type": "function",
            "function": { "name": "lookup", "description": "d", "parameters": { "type": "object" } }
        }],
        "tool_choice": { "type": "function", "function": { "name": "lookup" } }
    });
    let out = chat_to_responses(&body).expect("translate");
    assert_eq!(out["model"], "gpt-6");
    assert_eq!(out["stream"], true);
    assert_eq!(out["max_output_tokens"], 64);
    assert_eq!(out["instructions"], "be terse");
    assert_eq!(out["input"][0]["type"], "message");
    assert_eq!(out["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(out["input"][0]["content"][0]["text"], "hi");
    assert_eq!(out["tools"][0]["type"], "function");
    assert_eq!(out["tools"][0]["name"], "lookup");
    assert_eq!(out["tool_choice"]["name"], "lookup");
}

#[test]
fn chat_request_sets_store_false_and_forwards_codex_fields() {
    let body = json!({
        "model": "gpt-6",
        "messages": [{ "role": "user", "content": "hi" }],
        "reasoning_effort": "high",
        "parallel_tool_calls": false,
        "tools": [{
            "type": "function",
            "function": {
                "name": "lookup",
                "parameters": { "type": "object" },
                "strict": true,
            }
        }],
    });
    let out = chat_to_responses(&body).expect("translate");
    // The proxy archives responses itself; the provider must not store.
    assert_eq!(out["store"], false);
    assert_eq!(out["reasoning"]["effort"], "high");
    assert_eq!(out["parallel_tool_calls"], false);
    assert_eq!(out["tools"][0]["strict"], true);
}

#[test]
fn chat_request_omits_unset_codex_fields() {
    let body = json!({
        "model": "gpt-6",
        "messages": [{ "role": "user", "content": "hi" }],
        "tools": [{
            "type": "function",
            "function": { "name": "lookup" }
        }],
    });
    let out = chat_to_responses(&body).expect("translate");
    assert!(out.get("reasoning").is_none());
    assert!(out.get("parallel_tool_calls").is_none());
    assert!(out["tools"][0].get("strict").is_none());
}

#[test]
fn responses_string_input_expands_to_a_user_message() {
    let out = normalize_responses_request(&json!({
        "model": "gpt-6",
        "input": "hello",
    }));
    assert_eq!(out["input"][0]["type"], "message");
    assert_eq!(out["input"][0]["role"], "user");
    assert_eq!(out["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(out["input"][0]["content"][0]["text"], "hello");
    assert_eq!(out["instructions"], "");
    assert_eq!(out["store"], false);
    assert_eq!(out["stream"], true);
}

#[test]
fn responses_list_input_and_instructions_are_left_alone() {
    let input = json!([{
        "type": "message",
        "role": "user",
        "content": [{ "type": "input_text", "text": "hi" }],
    }]);
    let out = normalize_responses_request(&json!({
        "model": "gpt-6",
        "input": input,
        "instructions": "be terse",
    }));
    assert_eq!(out["input"], input);
    assert_eq!(out["instructions"], "be terse");
    assert_eq!(out["store"], false);
}

#[test]
fn completions_request_translates_prompt() {
    let out = completions_to_responses(&json!({
        "model": "codex",
        "prompt": "hello",
        "max_tokens": 8
    }))
    .expect("translate");
    assert_eq!(out["input"][0]["content"][0]["text"], "hello");
    assert_eq!(out["max_output_tokens"], 8);
}

#[test]
fn completions_request_accepts_array_prompts() {
    let out = completions_to_responses(&json!({
        "model": "codex",
        "prompt": ["a", "b"]
    }))
    .expect("translate");
    assert_eq!(out["input"][0]["content"][0]["text"], "a\nb");
    assert!(completions_to_responses(&json!({ "prompt": "hi" })).is_err());
}

#[test]
fn accumulator_ids_are_stable_without_a_response_id() {
    let accumulator = ResponsesAccumulator::default();
    let first = accumulator
        .chat_chunk(ChatChunkInput {
            delta: Some("a"),
            first: true,
            finish: false,
        })
        .expect("chunk");
    let second = accumulator
        .chat_chunk(ChatChunkInput {
            delta: Some("b"),
            first: false,
            finish: false,
        })
        .expect("chunk");
    assert_eq!(first["id"], second["id"]);
}

#[test]
fn tool_arguments_from_done_only_are_recoverable_once() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({
            "type": "response.output_item.added",
            "item": { "type": "function_call", "id": "item_9", "call_id": "call_9", "name": "f", "arguments": "" }
        }));
    accumulator.ingest(&json!({
            "type": "response.output_item.done",
            "item": { "type": "function_call", "id": "item_9", "call_id": "call_9", "name": "f", "arguments": "{\"a\":1}" }
        }));
    let (call, arguments) = accumulator
        .take_unstreamed_arguments("item_9")
        .expect("arguments");
    assert_eq!(call.id, "call_9");
    assert_eq!(arguments, "{\"a\":1}");
    assert!(accumulator.take_unstreamed_arguments("item_9").is_none());
}

#[test]
fn accumulator_builds_chat_completion_from_events() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({
        "type": "response.created",
        "response": { "id": "resp_1", "model": "gpt-6", "created_at": 100 }
    }));
    accumulator.ingest(&json!({ "type": "response.output_text.delta", "delta": "Hel" }));
    accumulator.ingest(&json!({ "type": "response.output_text.delta", "delta": "lo" }));
    accumulator.ingest(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_1",
            "model": "gpt-6",
            "created_at": 100,
            "status": "completed",
            "usage": { "input_tokens": 3, "output_tokens": 2, "total_tokens": 5 }
        }
    }));
    let body = accumulator.to_chat_completion("fallback");
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["id"], "chatcmpl-resp_1");
    assert_eq!(body["model"], "gpt-6");
    assert_eq!(body["choices"][0]["message"]["content"], "Hello");
    assert_eq!(body["choices"][0]["finish_reason"], "stop");
    assert_eq!(body["usage"]["prompt_tokens"], 3);
    assert_eq!(body["usage"]["total_tokens"], 5);
    assert!(body["usage"].get("prompt_tokens_details").is_none());
    assert!(body["usage"].get("completion_tokens_details").is_none());
    assert_eq!(accumulator.response_id(), Some("resp_1"));
    assert!(accumulator.successful_terminal());
    assert!(!accumulator.failed());
}

#[test]
fn accumulator_collects_tool_calls() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({
        "type": "response.created",
        "response": { "id": "resp_2", "model": "gpt-6", "created_at": 1 }
    }));
    accumulator.ingest(&json!({
            "type": "response.output_item.added",
            "item": { "type": "function_call", "id": "item_1", "call_id": "call_1", "name": "lookup", "arguments": "" }
        }));
    accumulator.ingest(&json!({
        "type": "response.function_call_arguments.delta",
        "item_id": "item_1",
        "delta": "{\"q\":"
    }));
    accumulator.ingest(&json!({
        "type": "response.function_call_arguments.delta",
        "item_id": "item_1",
        "delta": "\"hi\"}"
    }));
    let body = accumulator.to_chat_completion("fallback");
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(body["choices"][0]["message"]["content"], Value::Null);
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["id"],
        "call_1"
    );
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "lookup"
    );
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"q\":\"hi\"}"
    );
}

#[test]
fn sse_decoder_splits_across_chunk_boundaries() {
    let mut decoder = SseDecoder::default();
    assert!(
        decoder
            .push(b"event: a\ndata: {\"type\":\"x\"}\n")
            .is_empty()
    );
    let events = decoder.push(b"\ndata: {\"type\":\"y\"}\n\n");
    assert_eq!(events, vec!["{\"type\":\"x\"}", "{\"type\":\"y\"}"]);
}

#[test]
fn sse_decoder_handles_crlf_framing() {
    let mut decoder = SseDecoder::default();
    let events = decoder.push(b"event: a\r\ndata: {\"type\":\"x\"}\r\n\r\n");
    assert_eq!(events, vec!["{\"type\":\"x\"}"]);
}

#[test]
fn chat_chunk_emits_role_then_content() {
    let mut accumulator = ResponsesAccumulator::default();
    accumulator.ingest(&json!({
        "type": "response.created",
        "response": { "id": "resp_1", "model": "gpt-6", "created_at": 100 }
    }));
    let first = accumulator
        .chat_chunk(ChatChunkInput {
            delta: Some("Hi"),
            first: true,
            finish: false,
        })
        .expect("chunk");
    assert_eq!(first["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(first["choices"][0]["delta"]["content"], "Hi");
    let last = accumulator
        .chat_chunk(ChatChunkInput {
            delta: None,
            first: false,
            finish: true,
        })
        .expect("final chunk");
    assert_eq!(last["choices"][0]["finish_reason"], "stop");
}

#[test]
fn translated_requests_ask_for_encrypted_reasoning_content() {
    let out = chat_to_responses(&json!({
        "model": "gpt-6",
        "messages": [{"role": "user", "content": "hi"}],
    }))
    .expect("translate");
    assert_eq!(out["include"], json!(["reasoning.encrypted_content"]));
    let out = normalize_responses_request(&json!({
        "model": "gpt-6",
        "input": "hello",
        "include": ["reasoning.encrypted_content", "extra"],
    }));
    assert_eq!(
        out["include"],
        json!(["reasoning.encrypted_content", "extra"])
    );
}
