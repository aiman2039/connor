use serde_json::{Map, Value, json};

use crate::CompatError;

use crate::mapping_chat::{bad_request, chat_to_responses, reject_unsupported_fields};

/// Legacy `completions` prompt: a string, an array of strings/tokens, or an
/// array of `{text}` parts. Array entries join with newlines.
fn prompt_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Object(object) => object
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Translates a legacy `completions` request into a Codex Responses body.
/// Insert/speculative fields with no Responses equivalent (`suffix`,
/// `best_of`, `echo`, logprobs) are rejected, not dropped; sampling and
/// candidate-count fields ride the chat shape and hit its own rejection.
pub fn completions_to_responses(body: &Value) -> Result<Value, CompatError> {
    for field in ["suffix", "best_of", "echo"] {
        if let Some(value) = body.get(field)
            && !value.is_null()
        {
            return Err(bad_request(&format!(
                "{field} is not supported by the Codex upstream"
            )));
        }
    }
    if body
        .get("logprobs")
        .and_then(Value::as_u64)
        .is_some_and(|logprobs| logprobs > 0)
    {
        return Err(bad_request(
            "logprobs output is not supported by the Codex upstream",
        ));
    }
    // Sampling, stop, and candidate-count fields ride the chat shape, so
    // the shared rejection sees the original body, not the whitelisted copy.
    reject_unsupported_fields(body)?;
    let prompt = body
        .get("prompt")
        .map(prompt_text)
        .filter(|prompt| !prompt.is_empty())
        .ok_or_else(|| bad_request("prompt required"))?;
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| bad_request("model required"))?;
    // Built as a map (not `json!` + `as_object_mut`) so no `expect` is needed:
    // the object shape is constructed, never assumed.
    let mut chat_object = Map::with_capacity(6);
    chat_object.insert("model".to_string(), json!(model));
    chat_object.insert(
        "messages".to_string(),
        json!([{ "role": "user", "content": prompt }]),
    );
    for key in [
        "max_tokens",
        "max_completion_tokens",
        "temperature",
        "top_p",
    ] {
        if let Some(value) = body.get(key) {
            chat_object.insert(key.to_string(), value.clone());
        }
    }
    let chat = Value::Object(chat_object);
    chat_to_responses(&chat)
}
