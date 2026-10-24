use serde_json::json;

use super::validate_cache_options;
use crate::{chat_to_responses, completions_to_responses};

#[test]
fn explicit_cache_options_and_breakpoints_are_rejected_before_translation() {
    for body in [
        json!({"prompt_cache_options": {"ttl": "12h"}}),
        json!({"messages": [{"role": "user", "content": [{"type": "text", "text": "hi", "prompt_cache_breakpoint": {"ttl": "30m"}}]}]}),
        json!({"input": [{"role": "user", "content": [{"type": "input_text", "text": "hi", "prompt_cache_breakpoint": {"ttl": "12h"}}]}]}),
        json!({"input": [{"type": "input_file", "prompt_cache_breakpoint": {}}]}),
    ] {
        let error = validate_cache_options(&body).expect_err("unsupported cache control");
        assert!(error.to_string().contains("not supported"));
    }
    let chat = json!({"model": "test", "messages": [{"role": "user", "content": "hi"}], "prompt_cache_options": {"ttl": "12h"}});
    assert!(chat_to_responses(&chat).is_err());
    let completion =
        json!({"model": "test", "prompt": "hi", "prompt_cache_options": {"ttl": "30m"}});
    assert!(completions_to_responses(&completion).is_err());
}

#[test]
fn ordinary_tool_data_and_null_controls_are_not_treated_as_cache_options() {
    let body = json!({
        "model": "test", "prompt_cache_options": null,
        "messages": [{"role": "user", "content": [{"type": "text", "text": "prompt_cache_breakpoint is an application field", "prompt_cache_breakpoint": null}]}],
        "tools": [{"type": "function", "function": {"name": "save", "parameters": {"type": "object", "properties": {"prompt_cache_breakpoint": {"type": "string"}}}}}],
        "input": [{"type": "function_call_output", "call_id": "call-1", "output": "{\"prompt_cache_options\":{\"ttl\":\"12h\"}}"}],
    });
    validate_cache_options(&body).expect("ordinary tool data");
    chat_to_responses(&body).expect("ordinary tool schema");
}
