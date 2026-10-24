//! Anthropic Messages <-> Codex Responses translation (pure; no I/O).
//!
//! Anything with no Codex equivalent and model-visible semantics is
//! rejected (`top_k`, `stop_sequences`, enabled `thinking`, unknown roles,
//! missing or malformed content, thinking/document/server-managed blocks,
//! server tools, non-text and error `tool_result` results, unknown block and
//! `tool_choice` types) so requests fail loudly instead of degrading
//! silently. `metadata`, `service_tier`, and `cache_control` only tune
//! routing and caching, so they stay dropped. `max_tokens` is validated by
//! the caller, archived with the attempt, and omitted here like the OpenAI
//! limit aliases.

use serde_json::{Map, Value, json};

use openai_compat::CompatError;
use openai_compat::{ContentSegment, ResponsesAccumulator, ToolCall, anthropic_output_limit};

fn bad_request(message: &str) -> CompatError {
    CompatError::InvalidRequest(message.to_string())
}

/// Block text for Anthropic `text` blocks. Callers validate the block type
/// first, so a missing field is empty text rather than a coercion.
fn block_text(block: &Value) -> &str {
    block.get("text").and_then(Value::as_str).unwrap_or("")
}

/// One Anthropic image block as a Responses `input_image` part. Only the
/// documented `base64` and `url` sources translate; anything else is an
/// explicit rejection instead of a silently dropped image.
fn image_part(block: &Value) -> Result<Value, CompatError> {
    let source = block.get("source");
    if let Some(url) = source
        .and_then(|source| source.get("url"))
        .and_then(Value::as_str)
    {
        return Ok(json!({ "type": "input_image", "image_url": url }));
    }
    if let Some(data) = source
        .and_then(|source| source.get("data"))
        .and_then(Value::as_str)
    {
        let media = source
            .and_then(|source| source.get("media_type"))
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        return Ok(
            json!({ "type": "input_image", "image_url": format!("data:{media};base64,{data}") }),
        );
    }
    Err(bad_request(
        "unsupported image source; expected base64 or url",
    ))
}

/// Translates a Messages request body into a Codex Responses body.
/// Upstream always streams; the facade synthesizes the client shape.
pub fn messages_to_responses(body: &Value) -> Result<Value, CompatError> {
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
    if let Some(system) = body.get("system") {
        instructions.extend(system_text(system)?);
    }
    let mut input: Vec<Value> = Vec::new();
    for message in messages {
        push_message(message, &mut instructions, &mut input)?;
    }

    // Sampling and stop behavior with no Codex equivalent is rejected, not
    // dropped: silently changing where or how generation stops would corrupt
    // benchmarks. `metadata`, `service_tier`, and `cache_control` only tune
    // routing and caching, so they stay dropped.
    if body
        .get("stop_sequences")
        .and_then(Value::as_array)
        .is_some_and(|sequences| !sequences.is_empty())
    {
        return Err(bad_request(
            "stop_sequences is not supported by the Codex upstream",
        ));
    }
    if body.get("top_k").is_some() {
        return Err(bad_request("top_k is not supported by the Codex upstream"));
    }
    // Extended thinking directs the model to reason under a token budget,
    // which has no Codex equivalent (`reasoning.effort` tiers cannot
    // represent an explicit budget), so anything but explicit `disabled`
    // is rejected instead of silently running unthinking.
    if let Some(thinking) = body.get("thinking") {
        let disabled = thinking.get("type").and_then(Value::as_str) == Some("disabled");
        if !disabled {
            return Err(bad_request(
                "thinking is not supported by the Codex upstream",
            ));
        }
    }

    // The caller's `max_tokens` rides the relayed request: the provider
    // enforces it as `max_output_tokens` with its own token accounting
    // (verified live 2026-10-03). Required by the Anthropic spec, so a
    // missing value is rejected here as well as by the route.
    let limit = anthropic_output_limit(body)?;

    let mut object = Map::with_capacity(10);
    object.insert("model".to_string(), json!(model));
    object.insert("input".to_string(), json!(input));
    object.insert("max_output_tokens".to_string(), json!(limit.value));
    object.insert("stream".to_string(), json!(true));
    // The proxy archives responses itself; the provider must not store.
    object.insert("store".to_string(), json!(false));
    object.insert("instructions".to_string(), json!(instructions.join("\n\n")));
    // The official client always asks for encrypted reasoning content so a
    // later turn can resume reasoning; without it stitched histories lose
    // the payload upstream needs.
    object.insert(
        "include".to_string(),
        json!(["reasoning.encrypted_content"]),
    );
    for key in ["temperature", "top_p"] {
        if let Some(value) = body.get(key) {
            object.insert(key.to_string(), value.clone());
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let mut mapped = Vec::with_capacity(tools.len());
        for tool in tools {
            mapped.push(map_tool(tool)?);
        }
        if !mapped.is_empty() {
            object.insert("tools".to_string(), json!(mapped));
        }
    }
    if let Some(choice) = body.get("tool_choice") {
        let (mapped, serial) = map_tool_choice(choice)?;
        object.insert("tool_choice".to_string(), mapped);
        if let Some(serial) = serial {
            object.insert("parallel_tool_calls".to_string(), json!(!serial));
        }
    }
    Ok(Value::Object(object))
}

/// System prompt text: a string or a list of `text` blocks. Anything else
/// is rejected so prompt content can never vanish silently.
fn system_text(system: &Value) -> Result<Vec<String>, CompatError> {
    match system {
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(blocks) => {
            let mut out = Vec::with_capacity(blocks.len());
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("text") {
                    return Err(bad_request("system supports text blocks only"));
                }
                out.push(block_text(block).to_string());
            }
            Ok(out)
        }
        _ => Err(bad_request("system must be text")),
    }
}

/// Appends one Anthropic message to the Responses `input` list.
/// One message into instructions or input. Roles outside
/// `user`/`assistant`/`system` are rejected instead of coerced to user, and
/// missing or malformed content is rejected instead of vanishing: either
/// would silently shift what the model sees.
fn push_message(
    message: &Value,
    instructions: &mut Vec<String>,
    input: &mut Vec<Value>,
) -> Result<(), CompatError> {
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("message missing role"))?;
    let content = message
        .get("content")
        .ok_or_else(|| bad_request("message missing content"))?;
    if let Some(blocks) = content.as_array() {
        if blocks.is_empty() {
            return Err(bad_request("message content must not be empty"));
        }
    } else if !content.is_string() {
        return Err(bad_request("message content must be text or blocks"));
    }
    if role == "system" {
        instructions.extend(system_text(content)?);
        return Ok(());
    }
    if role == "assistant" {
        push_assistant(content, input)?;
    } else if role == "user" {
        push_user(content, input)?;
    } else {
        return Err(bad_request(&format!("unsupported role '{role}'")));
    }
    Ok(())
}

/// Assistant text becomes `output_text` message items; `tool_use` blocks
/// become `function_call` items in block order. Thinking, document, and
/// server-managed blocks have no Responses equivalent: dropping them would
/// silently corrupt multi-turn reasoning, so they are rejected.
fn push_assistant(content: &Value, input: &mut Vec<Value>) -> Result<(), CompatError> {
    match content {
        Value::String(text) => input.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }],
        })),
        Value::Array(blocks) => {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": block_text(block) }],
                    })),
                    Some("tool_use") => {
                        let arguments = block
                            .get("input")
                            .filter(|input| input.is_object())
                            .ok_or_else(|| bad_request("tool_use input must be an object"))?;
                        input.push(json!({
                            "type": "function_call",
                            "call_id": block.get("id").cloned().unwrap_or(Value::Null),
                            "name": block.get("name").cloned().unwrap_or(Value::Null),
                            "arguments": json!(arguments.to_string()),
                        }));
                    }
                    Some(other) => {
                        return Err(bad_request(&format!(
                            "unsupported assistant content block type '{other}'"
                        )));
                    }
                    None => return Err(bad_request("assistant content block missing type")),
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// User text and images accumulate into message items in wire order: each
/// `tool_result` flushes pending parts first, then becomes a
/// `function_call_output` item. Anything without a Responses equivalent is
/// rejected rather than reordered or dropped.
fn push_user(content: &Value, input: &mut Vec<Value>) -> Result<(), CompatError> {
    match content {
        Value::String(text) => input.push(json!({
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": text }],
        })),
        Value::Array(blocks) => {
            let mut parts: Vec<Value> = Vec::new();
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        parts.push(json!({ "type": "input_text", "text": block_text(block) }));
                    }
                    Some("image") => parts.push(image_part(block)?),
                    Some("tool_result") => {
                        flush_parts(input, &mut parts);
                        // `function_call_output` carries a bare output
                        // string with no error channel, so an error result
                        // would read as success upstream. Fail loudly
                        // instead of flipping the signal.
                        match block.get("is_error") {
                            None | Some(Value::Null | Value::Bool(false)) => {}
                            Some(Value::Bool(true)) => {
                                return Err(bad_request(
                                    "tool_result error results are unsupported",
                                ));
                            }
                            Some(_) => {
                                return Err(bad_request("tool_result is_error must be a boolean"));
                            }
                        }
                        let tool_use_id = block
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| bad_request("tool_result missing tool_use_id"))?;
                        input.push(json!({
                            "type": "function_call_output",
                            "call_id": tool_use_id,
                            "output": tool_result_output(block)?,
                        }));
                    }
                    Some(other) => {
                        return Err(bad_request(&format!(
                            "unsupported user content block type '{other}'"
                        )));
                    }
                    None => return Err(bad_request("user content block missing type")),
                }
            }
            flush_parts(input, &mut parts);
        }
        _ => {}
    }
    Ok(())
}

/// Moves accumulated text/image parts into one message item, preserving
/// their position ahead of the `tool_result` that triggered the flush.
fn flush_parts(input: &mut Vec<Value>, parts: &mut Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    input.push(json!({
        "type": "message",
        "role": "user",
        "content": std::mem::take(parts),
    }));
}

/// `tool_result` output text: a string, or a list of `text` parts.
/// Non-text parts (images, documents) have no `function_call_output`
/// equivalent, so they are rejected instead of silently dropped.
fn tool_result_output(block: &Value) -> Result<String, CompatError> {
    match block.get("content") {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if part.get("type").and_then(Value::as_str) != Some("text") {
                    return Err(bad_request("tool_result supports text content only"));
                }
                out.push_str(block_text(part));
            }
            Ok(out)
        }
        _ => Ok(String::new()),
    }
}

/// Anthropic custom `{name, description, input_schema}` tool to a Responses
/// function tool. The SDK spells custom tools with an absent, null, or
/// explicit `"custom"` type; all three translate. Server-managed tools
/// (`computer`, `web_search`, code execution, ...) carry any other `type`
/// discriminator and have no function-tool equivalent: forwarding one as a
/// plain function would silently change what the model can call, so they
/// are rejected.
fn map_tool(tool: &Value) -> Result<Value, CompatError> {
    match tool.get("type") {
        None | Some(Value::Null) => {}
        Some(Value::String(kind)) if kind == "custom" => {}
        Some(Value::String(kind)) => {
            return Err(bad_request(&format!(
                "unsupported tool type '{kind}'; only custom function tools translate"
            )));
        }
        Some(_) => {
            return Err(bad_request(
                "tool type must be a string; only custom function tools translate",
            ));
        }
    }
    let name = tool
        .get("name")
        .filter(|name| name.is_string())
        .ok_or_else(|| bad_request("tool missing name"))?
        .clone();
    let mut mapped = json!({
        "type": "function",
        "name": name,
        "description": tool.get("description").cloned().unwrap_or(Value::Null),
        "parameters": tool.get("input_schema").cloned().unwrap_or(json!({"type": "object"})),
    });
    // Strict mode is part of the function tool contract; forward it only
    // when the caller set it, mirroring the OpenAI translator.
    if let Some(strict) = tool.get("strict") {
        mapped["strict"] = strict.clone();
    }
    Ok(mapped)
}

/// Anthropic `auto` / `any` / `none` / `{type: tool}` to a Responses choice.
/// Returns the choice plus `disable_parallel_tool_use` when the caller set
/// it, so the caller can mirror it onto `parallel_tool_calls` instead of
/// dropping the constraint. Unknown choice types are rejected.
fn map_tool_choice(choice: &Value) -> Result<(Value, Option<bool>), CompatError> {
    let serial = choice
        .get("disable_parallel_tool_use")
        .and_then(Value::as_bool);
    let mapped = match choice.get("type").and_then(Value::as_str) {
        Some("auto") => json!("auto"),
        Some("none") => json!("none"),
        Some("any") => json!("required"),
        Some("tool") => match choice.get("name") {
            Some(name) => json!({ "type": "function", "name": name }),
            None => return Err(bad_request("tool_choice tool missing name")),
        },
        Some(other) => {
            return Err(bad_request(&format!(
                "unsupported tool_choice type '{other}'"
            )));
        }
        None => return Err(bad_request("tool_choice missing type")),
    };
    Ok((mapped, serial))
}

/// Maps an OpenAI-style finish reason (see the accumulator) to Anthropic's
/// `stop_reason`. Unknown upstream reasons end the turn normally.
pub fn stop_reason(finish: &str) -> &'static str {
    match finish {
        "tool_calls" => "tool_use",
        "length" => "max_tokens",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}

/// Stable `msg_` id for one response: the upstream id when known, else a
/// generated one.
pub fn message_id(accumulator: &ResponsesAccumulator, fallback: &str) -> String {
    match accumulator.response_id() {
        Some(id) => format!("msg-{id}"),
        None => format!("msg-{fallback}"),
    }
}

/// Input for rendering one Anthropic message and its stream events.
/// `segments` carries text runs and tool calls in first-seen order so the
/// message matches the streaming event order; `tool_calls` backs the
/// segment tool indexes.
pub struct MessageRender<'a> {
    pub id: &'a str,
    pub model: &'a str,
    pub segments: &'a [ContentSegment],
    pub tool_calls: &'a [ToolCall],
    pub stop_reason: &'a str,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// Full non-streaming `message` object. Content blocks follow first-seen
/// order, matching the streaming path. Tool arguments must be JSON
/// objects: anything else is a truncated or malformed provider payload and
/// is rejected instead of being served as an executable empty call.
pub fn anthropic_message(render: &MessageRender<'_>) -> Result<Value, CompatError> {
    let MessageRender {
        id,
        model,
        segments,
        tool_calls,
        stop_reason,
        input_tokens,
        output_tokens,
    } = render;
    let mut content: Vec<Value> = Vec::new();
    for segment in *segments {
        match segment {
            ContentSegment::Text(text) => {
                if !text.is_empty() {
                    content.push(json!({ "type": "text", "text": text }));
                }
            }
            ContentSegment::Tool(index) => {
                if let Some(call) = tool_calls.get(*index) {
                    content.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": tool_arguments(&call.arguments)?,
                    }));
                }
            }
        }
    }
    Ok(json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": { "input_tokens": input_tokens, "output_tokens": output_tokens },
    }))
}

/// Parses tool arguments. Empty means a zero-parameter call (`{}`); a
/// non-empty fragment that is not a JSON object is a cut-off or malformed
/// provider payload and fails so the caller returns 503 instead of an
/// executable empty call.
fn tool_arguments(arguments: &str) -> Result<Value, CompatError> {
    if arguments.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(arguments) if arguments.is_object() => Ok(arguments),
        _ => Err(CompatError::UpstreamFault(
            "upstream tool call arguments were truncated or malformed".to_string(),
        )),
    }
}

/// `message_start` with the usage known so far (input tokens arrive first;
/// output totals land in `message_delta`).
pub fn anthropic_start_event(id: &str, model: &str, input_tokens: i64) -> Value {
    json!({
        "type": "message_start",
        "message": {
            "id": id,
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [],
            "stop_reason": Value::Null,
            "stop_sequence": Value::Null,
            "usage": { "input_tokens": input_tokens, "output_tokens": 0 },
        },
    })
}

/// `content_block_start` for the text block. The caller assigns the block
/// index in first-emission order (starting at 0): the Anthropic SDK appends
/// start events but resolves deltas by index, so a tool-first turn must
/// still number its first block 0 or every delta is dropped.
pub fn text_block_start(block: usize) -> Value {
    json!({
        "type": "content_block_start",
        "index": block,
        "content_block": { "type": "text", "text": "" },
    })
}

/// `content_block_start` for one tool call, with the caller-assigned block
/// index (see [`text_block_start`]).
pub fn tool_block_start(block: usize, call: &ToolCall) -> Value {
    json!({
        "type": "content_block_start",
        "index": block,
        "content_block": { "type": "tool_use", "id": call.id, "name": call.name, "input": json!({}) },
    })
}

/// A text fragment for the text block.
pub fn text_delta_event(block: usize, text: &str) -> Value {
    json!({
        "type": "content_block_delta",
        "index": block,
        "delta": { "type": "text_delta", "text": text },
    })
}

/// An argument fragment for one tool block.
pub fn input_json_delta_event(block: usize, partial: &str) -> Value {
    json!({
        "type": "content_block_delta",
        "index": block,
        "delta": { "type": "input_json_delta", "partial_json": partial },
    })
}

/// `content_block_stop` for one block index.
pub fn content_block_stop(index: usize) -> Value {
    json!({ "type": "content_block_stop", "index": index })
}

/// Terminal `message_delta` (stop reason plus the final input/output usage)
/// and `message_stop`, in order. Input totals only arrive with the terminal
/// usage event, so the final input count is reported here, not in
/// `message_start`.
pub fn anthropic_stop_events(
    stop_reason: &str,
    input_tokens: i64,
    output_tokens: i64,
) -> [Value; 2] {
    [
        json!({
            "type": "message_delta",
            "delta": { "stop_reason": stop_reason, "stop_sequence": Value::Null },
            "usage": { "input_tokens": input_tokens, "output_tokens": output_tokens },
        }),
        json!({ "type": "message_stop" }),
    ]
}
