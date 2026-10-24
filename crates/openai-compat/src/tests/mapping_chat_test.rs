use super::{chat_to_responses, normalize_responses_request};
use serde_json::json;

#[test]
fn opencode_output_limits_are_forwarded_for_provider_enforcement() {
    for field in ["max_tokens", "max_completion_tokens"] {
        let mut body = json!({
            "model": "gpt-5.6-terra",
            "messages": [{"role": "user", "content": "hello"}],
            "stream": true,
        });
        body[field] = json!(32000);
        let out = chat_to_responses(&body).expect("translate OpenCode request");
        assert_eq!(out["max_output_tokens"], 32000);
        assert_eq!(out["input"][0]["content"][0]["text"], "hello");
    }
    // `max_completion_tokens` supersedes the deprecated alias.
    let out = chat_to_responses(&json!({
        "model": "gpt-5.6-terra",
        "messages": [{"role": "user", "content": "hello"}],
        "max_tokens": 10,
        "max_completion_tokens": 20,
    }))
    .expect("translate");
    assert_eq!(out["max_output_tokens"], 20);
}

/// Cross-checked against the AntSeed `api-adapter` tool-call vector
/// (`call_123`/`write`): in the chat-to-Responses direction the upstream
/// owns call ids, so they must survive verbatim. No `fc_` prefix is
/// invented here; that repair belongs to Responses-to-Responses
/// passthrough, which this proxy does not do.
#[test]
fn chat_assistant_tool_calls_keep_wire_ids_verbatim() {
    let out = chat_to_responses(&json!({
        "model": "gpt-4.1",
        "messages": [{
            "role": "assistant",
            "content": "Working on it",
            "tool_calls": [{
                "id": "call_123",
                "type": "function",
                "function": {"name": "write", "arguments": "{\"path\":\"hello.txt\"}"},
            }],
        }],
    }))
    .expect("translate");
    let call = &out["input"][0];
    assert_eq!(call["type"], "function_call");
    assert_eq!(call["call_id"], "call_123");
    assert_eq!(call["name"], "write");
    assert_eq!(call["arguments"], "{\"path\":\"hello.txt\"}");
}

#[test]
fn responses_output_limit_is_forwarded_for_provider_enforcement() {
    let out = normalize_responses_request(&json!({
        "model": "gpt-5.6-terra",
        "input": "hello",
        "max_output_tokens": 32000,
    }));
    assert_eq!(out["max_output_tokens"], 32000);
    assert_eq!(out["model"], "gpt-5.6-terra");
}

fn chat_body() -> serde_json::Value {
    json!({
        "model": "gpt-5.6-terra",
        "messages": [{"role": "user", "content": "hello"}],
    })
}

#[test]
fn model_visible_fields_fail_loudly_instead_of_dropping() {
    for (field, value) in [
        ("stop", json!(["end"])),
        ("stop", json!("end")),
        ("n", json!(2)),
        ("logit_bias", json!({"100": 5})),
        ("frequency_penalty", json!(0.5)),
        ("presence_penalty", json!(-0.5)),
        ("seed", json!(7)),
        ("logprobs", json!(true)),
        ("top_logprobs", json!(3)),
    ] {
        let mut body = chat_body();
        body[field] = value;
        assert!(
            chat_to_responses(&body).is_err(),
            "{field} must be rejected"
        );
    }
}

#[test]
fn routing_fields_stay_dropped_and_noops_pass() {
    let mut body = chat_body();
    body["store"] = json!(true);
    body["user"] = json!("researcher-1");
    body["stream_options"] = json!({"include_usage": true});
    body["metadata"] = json!({"run": "bias-3"});
    body["service_tier"] = json!("auto");
    body["n"] = json!(1);
    body["stop"] = json!([]);
    let out = chat_to_responses(&body).expect("translate");
    assert!(out.get("store").is_some());
    assert!(out.get("user").is_none());
}

#[test]
fn malformed_tool_entries_and_choices_are_rejected() {
    let mut body = chat_body();
    body["tools"] = json!([{"type": "function"}]);
    assert!(chat_to_responses(&body).is_err());

    let mut body = chat_body();
    body["tool_choice"] = json!({"type": "required_function"});
    assert!(chat_to_responses(&body).is_err());

    let mut body = chat_body();
    body["tool_choice"] = json!({"type": "none"});
    let out = chat_to_responses(&body).expect("translate");
    assert_eq!(out["tool_choice"], "none");
}

#[test]
fn completions_insert_fields_are_rejected() {
    for (field, value) in [
        ("suffix", json!(" tail")),
        ("best_of", json!(2)),
        ("echo", json!(true)),
        ("logprobs", json!(5)),
        ("stop", json!(["end"])),
    ] {
        let mut body = json!({"model": "codex", "prompt": "hello"});
        body[field] = value;
        assert!(
            super::completions_to_responses(&body).is_err(),
            "{field} must be rejected"
        );
    }
}

fn user_parts(parts: serde_json::Value) -> serde_json::Value {
    json!({"model": "codex", "messages": [{"role": "user", "content": parts}]})
}

#[test]
fn unsupported_content_parts_are_rejected_instead_of_dropped() {
    for parts in [
        json!([{"type": "video_url", "video_url": {"url": "https://example.com/v.mp4"}}]),
        json!([{"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "wav"}}]),
        json!([{"type": "refusal", "refusal": "no"}]),
        json!([{"image_url": {"url": "https://example.com/a.png"}}]),
        json!([]),
    ] {
        assert!(
            chat_to_responses(&user_parts(parts.clone())).is_err(),
            "{parts}"
        );
    }
    let system_image = json!({"model": "codex", "messages": [
        {"role": "system", "content": [{"type": "image_url", "image_url": {"url": "https://example.com/a.png"}}]},
        {"role": "user", "content": "hi"},
    ]});
    assert!(chat_to_responses(&system_image).is_err());
}

#[test]
fn file_and_image_parts_map_to_responses_inputs() {
    let out = chat_to_responses(&user_parts(json!([
        {"type": "image_url", "image_url": {"url": "https://example.com/a.png", "detail": "high"}},
        {"type": "file", "file": {"file_id": "file-abc"}},
        {"type": "file", "file": {"filename": "a.pdf", "file_data": "data:application/pdf;base64,JVBERi0="}},
    ])))
    .expect("translate");
    let content = &out["input"][0]["content"];
    assert_eq!(
        content[0],
        json!({"type": "input_image", "image_url": "https://example.com/a.png", "detail": "high"})
    );
    assert_eq!(
        content[1],
        json!({"type": "input_file", "file_id": "file-abc"})
    );
    assert_eq!(content[2]["filename"], "a.pdf");
    assert!(chat_to_responses(&user_parts(json!([{"type": "file", "file": {}}]))).is_err());
}

#[test]
fn assistant_refusal_history_is_kept() {
    let out = chat_to_responses(&json!({"model": "codex", "messages": [
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": [{"type": "refusal", "refusal": "I cannot help."}]},
    ]}))
    .expect("translate");
    assert_eq!(out["input"][1]["role"], "assistant");
    assert_eq!(
        out["input"][1]["content"][0],
        json!({"type": "refusal", "refusal": "I cannot help."})
    );
}
