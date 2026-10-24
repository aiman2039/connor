use serde_json::{Map, Value, json};

use crate::CompatError;
use crate::limits::chat_output_limit;

// ---------------------------------------------------------------------------
// OpenAI -> Codex Responses translation (pure; no I/O)
// ---------------------------------------------------------------------------

/// Which OpenAI response shape a translated call should emit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompatKind {
    ChatCompletions,
    Completions,
}

pub fn bad_request(message: &str) -> CompatError {
    CompatError::InvalidRequest(message.to_string())
}

/// The part's `type`. A typeless part that carries `text` is a text part,
/// as lenient clients send it.
fn part_type(part: &Value) -> Option<&str> {
    part.get("type").and_then(Value::as_str).or_else(|| {
        part.get("text")
            .filter(|text| text.is_string())
            .map(|_| "text")
    })
}

fn part_text(part: &Value) -> Result<&str, CompatError> {
    part.get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("text content part requires a text string"))
}

/// Text of a text-only message (`system`, `developer`, `tool`). Any other
/// part is rejected: dropping it would change what the model reads.
fn content_text(content: &Value, role: &str) -> Result<String, CompatError> {
    match content {
        Value::String(text) => Ok(text.clone()),
        Value::Null => Ok(String::new()),
        Value::Array(parts) => {
            let mut text = String::new();
            for part in parts {
                match part_type(part) {
                    Some("text") => text.push_str(part_text(part)?),
                    other => {
                        return Err(unsupported_part(other, role));
                    }
                }
            }
            Ok(text)
        }
        _ => Err(bad_request(&format!(
            "{role} message content must be a string or an array"
        ))),
    }
}

fn unsupported_part(kind: Option<&str>, role: &str) -> CompatError {
    match kind {
        Some(kind) => bad_request(&format!(
            "content part type {kind:?} is not supported in a {role} message"
        )),
        None => bad_request(&format!("{role} message content part requires a type")),
    }
}

/// One Chat `image_url` part as a Responses `input_image`. Accepts the
/// object form (`{url, detail}`) and the bare string form.
fn image_part(part: &Value) -> Result<Value, CompatError> {
    let image = part.get("image_url").unwrap_or(&Value::Null);
    let url = image
        .get("url")
        .or(Some(image))
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("image_url content part requires a url"))?;
    let mut mapped = json!({ "type": "input_image", "image_url": url });
    if let Some(detail) = image.get("detail").filter(|detail| detail.is_string()) {
        mapped["detail"] = detail.clone();
    }
    Ok(mapped)
}

/// One Chat `file` part as a Responses `input_file`. The fields keep their
/// names (`file_data`, `file_id`, `filename`) in both APIs.
fn file_part(part: &Value) -> Result<Value, CompatError> {
    let file = part
        .get("file")
        .filter(|file| file.is_object())
        .ok_or_else(|| bad_request("file content part requires a file object"))?;
    let mut mapped = json!({ "type": "input_file" });
    for key in ["file_data", "file_id", "filename"] {
        if let Some(value) = file.get(key).filter(|value| value.is_string()) {
            mapped[key] = value.clone();
        }
    }
    if mapped.get("file_data").is_none() && mapped.get("file_id").is_none() {
        return Err(bad_request(
            "file content part requires file_data or file_id",
        ));
    }
    Ok(mapped)
}

/// Responses content parts for a user or assistant message. Every part
/// maps or the request fails: a silently dropped part changes what the
/// model reads, which would corrupt benchmarks.
fn content_parts(content: &Value, assistant: bool) -> Result<Vec<Value>, CompatError> {
    let (role, text_type) = if assistant {
        ("assistant", "output_text")
    } else {
        ("user", "input_text")
    };
    match content {
        Value::String(text) => Ok(vec![json!({ "type": text_type, "text": text })]),
        Value::Null if assistant => Ok(Vec::new()),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match (part_type(part), assistant) {
                (Some("text"), _) => Ok(json!({ "type": text_type, "text": part_text(part)? })),
                (Some("image_url"), false) => image_part(part),
                (Some("file"), false) => file_part(part),
                (Some("refusal"), true) => {
                    let refusal = part.get("refusal").and_then(Value::as_str).ok_or_else(|| {
                        bad_request("refusal content part requires a refusal string")
                    })?;
                    Ok(json!({ "type": "refusal", "refusal": refusal }))
                }
                (Some("input_audio"), false) => Err(bad_request(
                    "input_audio content parts are not supported by the Codex upstream",
                )),
                (other, _) => Err(unsupported_part(other, role)),
            })
            .collect(),
        _ => Err(bad_request(&format!(
            "{role} message content must be a string or an array"
        ))),
    }
}

/// Fields with model-visible semantics and no Responses equivalent are
/// rejected, not dropped: silently changing sampling, candidate count, or
/// stop behavior would corrupt benchmarks. Routing/identity fields (`user`,
/// `metadata`, `store`, `service_tier`, `stream_options`,
/// `prompt_cache_key`, `safety_identifier`) only tune delivery, so they
/// stay dropped.
pub(crate) fn reject_unsupported_fields(body: &Value) -> Result<(), CompatError> {
    crate::validate_cache_options(body)?;
    if let Some(stop) = body.get("stop")
        && !stop.is_null()
        && stop != &json!("")
        && stop != &json!([])
    {
        return Err(bad_request("stop is not supported by the Codex upstream"));
    }
    if let Some(n) = body.get("n")
        && n != &json!(1)
    {
        return Err(bad_request("only n=1 is supported by the Codex upstream"));
    }
    if let Some(bias) = body.get("logit_bias")
        && bias.as_object().is_some_and(|bias| !bias.is_empty())
    {
        return Err(bad_request(
            "logit_bias is not supported by the Codex upstream",
        ));
    }
    for field in ["frequency_penalty", "presence_penalty"] {
        if let Some(penalty) = body.get(field)
            && penalty.as_f64().is_some_and(|penalty| penalty != 0.0)
        {
            return Err(bad_request(&format!(
                "{field} is not supported by the Codex upstream"
            )));
        }
    }
    if let Some(seed) = body.get("seed")
        && !seed.is_null()
    {
        return Err(bad_request("seed is not supported by the Codex upstream"));
    }
    if body
        .get("logprobs")
        .and_then(Value::as_bool)
        .is_some_and(|logprobs| logprobs)
        || body.get("top_logprobs").is_some()
    {
        return Err(bad_request(
            "logprobs output is not supported by the Codex upstream",
        ));
    }
    Ok(())
}

fn map_tools(tools: &Value) -> Result<Vec<Value>, CompatError> {
    if tools.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = tools.as_array() else {
        return Err(bad_request("tools must be an array"));
    };
    let mut mapped = Vec::with_capacity(items.len());
    for tool in items {
        // A tool entry without a named function has no Responses
        // equivalent: dropping it would silently remove a capability the
        // caller believes the model has.
        let name = tool
            .get("function")
            .and_then(|function| function.get("name"))
            .filter(|name| name.is_string())
            .ok_or_else(|| bad_request("every tool must be a function tool with a name"))?;
        let function = tool.get("function").unwrap_or(&Value::Null);
        let mut entry = json!({
            "type": "function",
            "name": name,
            "description": function.get("description").cloned().unwrap_or(Value::Null),
            "parameters": function.get("parameters").cloned().unwrap_or(json!({"type":"object"})),
        });
        // Strict mode is part of the function tool contract;
        // forward it only when the caller set it.
        if let Some(strict) = function.get("strict") {
            entry["strict"] = strict.clone();
        }
        mapped.push(entry);
    }
    Ok(mapped)
}

fn map_tool_choice(choice: &Value) -> Result<Value, CompatError> {
    match choice {
        Value::String(_) => Ok(choice.clone()),
        Value::Null => Ok(json!("auto")),
        Value::Object(_) => {
            if let Some(name) = choice
                .get("function")
                .and_then(|function| function.get("name"))
            {
                Ok(json!({ "type": "function", "name": name }))
            } else if let Some(kind) = choice.get("type").and_then(Value::as_str)
                && matches!(kind, "auto" | "none" | "required")
            {
                Ok(json!(kind))
            } else {
                Err(bad_request("unsupported tool_choice shape"))
            }
        }
        _ => Err(bad_request("unsupported tool_choice shape")),
    }
}

/// Translates a `chat.completions` request body into a Codex Responses body.
/// Upstream always streams; the facade synthesizes the client shape.
pub fn chat_to_responses(body: &Value) -> Result<Value, CompatError> {
    reject_unsupported_fields(body)?;
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| bad_request("model required"))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_request("messages required"))?;

    let mut instructions: Vec<String> = Vec::new();
    let mut input: Vec<Value> = Vec::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        let content = message.get("content").unwrap_or(&Value::Null);
        match role {
            "system" | "developer" => instructions.push(content_text(content, role)?),
            "tool" => input.push(json!({
                "type": "function_call_output",
                "call_id": message.get("tool_call_id").cloned().unwrap_or(Value::Null),
                "output": content_text(content, role)?,
            })),
            "assistant" => {
                if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let function = call.get("function").cloned().unwrap_or(Value::Null);
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call.get("id").cloned().unwrap_or(Value::Null),
                            "name": function.get("name").cloned().unwrap_or(Value::Null),
                            "arguments": function.get("arguments").cloned().unwrap_or(json!("{}")),
                        }));
                    }
                }
                let parts = content_parts(content, true)?;
                if !parts.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": parts,
                    }));
                }
            }
            _ => {
                let parts = content_parts(content, false)?;
                if parts.is_empty() {
                    return Err(bad_request("user message content must not be empty"));
                }
                input.push(json!({
                    "type": "message",
                    "role": "user",
                    "content": parts,
                }));
            }
        }
    }

    // Built as a map (not `json!` + `as_object_mut`) so no `expect` is needed:
    // the object shape is constructed, never assumed.
    let mut object = Map::with_capacity(8);
    object.insert("model".to_string(), json!(model));
    object.insert("input".to_string(), json!(input));
    object.insert("stream".to_string(), json!(true));
    // The proxy archives responses itself, so the provider must not
    // store them — the same `store: false` the Responses path sets.
    object.insert("store".to_string(), json!(false));
    // The Codex backend expects an `instructions` field even when the
    // request has no system message.
    object.insert("instructions".to_string(), json!(instructions.join("\n\n")));
    // The official client always asks for encrypted reasoning content so a
    // later turn can resume reasoning; without it stitched histories lose
    // the payload upstream needs.
    object.insert(
        "include".to_string(),
        json!(["reasoning.encrypted_content"]),
    );
    // Caller output caps ride the relayed request: the provider enforces
    // them with its own token accounting (verified live 2026-10-03 —
    // `incomplete/max_output_tokens`, reasoning included). `max_tokens`
    // stays accepted as the deprecated alias.
    if let Some(limit) = chat_output_limit(body)? {
        object.insert("max_output_tokens".to_string(), json!(limit.value));
    }
    // The Codex backend takes `reasoning.effort` and top-level
    // `parallel_tool_calls` on Responses requests (see the vendored Codex
    // client); `stop` has no Responses equivalent and stays unsupported.
    if let Some(effort) = body.get("reasoning_effort").and_then(Value::as_str) {
        object.insert("reasoning".to_string(), json!({ "effort": effort }));
    }
    if let Some(parallel) = body.get("parallel_tool_calls").and_then(Value::as_bool) {
        object.insert("parallel_tool_calls".to_string(), json!(parallel));
    }
    for key in ["temperature", "top_p"] {
        if let Some(value) = body.get(key) {
            object.insert(key.to_string(), value.clone());
        }
    }
    if let Some(format) = body.get("response_format") {
        let kind = format.get("type").and_then(Value::as_str).unwrap_or("text");
        let mapped = if kind == "json_schema" {
            let schema = format.get("json_schema").cloned().unwrap_or(json!({}));
            let mut mapped = json!({ "type": "json_schema" });
            for key in ["name", "description", "schema", "strict"] {
                if let Some(value) = schema.get(key) {
                    mapped[key] = value.clone();
                }
            }
            mapped
        } else {
            json!({ "type": kind })
        };
        object.insert("text".to_string(), json!({ "format": mapped }));
    }
    if let Some(tools) = body.get("tools") {
        let mapped = map_tools(tools)?;
        if !mapped.is_empty() {
            object.insert("tools".to_string(), json!(mapped));
        }
    }
    if let Some(choice) = body.get("tool_choice") {
        object.insert("tool_choice".to_string(), map_tool_choice(choice)?);
    }
    Ok(Value::Object(object))
}

/// Expands the Responses API `input` union for the Codex backend, which only
/// accepts the list form. Per the OpenAI spec a string input is equivalent to
/// one user text message, so a string is expanded into that item and an array
/// is left untouched. The Codex backend also expects `instructions` even when
/// the request carries none, and requires `store: false` plus a streamed
/// response (the proxy archives responses instead of the provider storing
/// them).
pub fn normalize_responses_request(request: &Value) -> Value {
    let mut out = request.clone();
    if let Some(object) = out.as_object_mut() {
        if let Some(Value::String(text)) = object.get("input") {
            object.insert(
                "input".to_string(),
                json!([{
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": text }],
                }]),
            );
        }
        // Caller output caps are enforced by the provider: `max_output_tokens`
        // is part of the relayed request (verified live 2026-10-03: the
        // provider stops with `incomplete/max_output_tokens` and counts
        // reasoning tokens toward the cap).
        object
            .entry("instructions".to_string())
            .or_insert_with(|| json!(""));
        // Same default as the translated paths: the official client always
        // asks for encrypted reasoning content. A caller that set `include`
        // keeps its own value.
        object
            .entry("include".to_string())
            .or_insert_with(|| json!(["reasoning.encrypted_content"]));
        object.insert("store".to_string(), json!(false));
        object.insert("stream".to_string(), json!(true));
    }
    out
}
