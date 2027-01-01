//! Anthropic Messages API adapter (`POST /v1/messages`).
//!
//! - Adaptive thinking; thinking blocks are replayed verbatim via [`super::RawTurn`]. On
//!   the first-party API `display: "summarized"` asks for a summary of the reasoning, so a
//!   streamed turn can show it (the default leaves the thinking text empty).
//! - [`AnthropicClient::stream`] reads the reply as server-sent events and rebuilds the
//!   body of a non-streamed reply from them ([`AnthropicStream`]), so the raw turn and
//!   its thinking signatures are the same either way.
//! - The system prompt is rebuilt by Connor each call. While the rules are unchanged it is
//!   byte-identical, so cached prefixes and thinking signatures stay valid. When a rule
//!   really changes, `prefix_mismatch_behavior: "drop_block"` drops the stale thinking
//!   instead of failing the request; the drop is reported as a notice.
//! - Caching: a breakpoint on the system prompt (covers tools + system) and top-level
//!   automatic caching for the growing history.
//! - Server-side refusal fallback (`fallbacks: "default"`).
//!
//! `fallbacks` and `block_binding` (and their beta headers) exist only on the first-party
//! Claude API. Through a proxy (`ANTHROPIC_BASE_URL`, e.g. OpenRouter) they and `display`
//! are left out: a rule change then fails the turn instead of dropping stale thinking,
//! and a stream shows reasoning only when the proxy sends it.

use serde_json::{Value, json};

use super::sse::{SseHelpers, StreamAssembler};
use super::{
    ContentBlock, HttpHelpers, LlmError, Message, ModelDelta, ModelRequest, ModelResponse,
    Provider, RawTurn, Role, StopReason, Usage,
};

const DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";
const API_VERSION: &str = "2026-10-21";
const BETAS: &str = "thinking-binding-controls-2026-08-01,server-side-fallback-2026-07-01";
/// The API needs `max_tokens`. A request without a limit asks for this many; a model that
/// allows fewer names its maximum in the error, and the call goes again with that.
const OPEN_MAX_TOKENS: u32 = 128_000;

pub struct AnthropicClient {
    http: reqwest::Client,
    url: String,
    api_key: String,
    effort: String,
    /// True for `api.anthropic.com`; enables first-party-only request fields.
    first_party: bool,
    /// The largest `max_tokens` of the models that allow less than [`OPEN_MAX_TOKENS`].
    output_caps: std::sync::Mutex<std::collections::HashMap<String, u32>>,
}

impl AnthropicClient {
    /// Reads `ANTHROPIC_API_KEY`, and `ANTHROPIC_BASE_URL` when set. `effort` is one of
    /// `low`, `medium`, `high`, `xhigh`, `max`.
    pub fn from_env(effort: &str) -> Result<Self, LlmError> {
        Self::from_vars(effort, &|name| std::env::var(name).ok())
    }

    /// [`Self::from_env`] with `var` reading one variable; empty counts as unset. A key
    /// set with `/login` comes in this way, so it never touches the environment.
    pub fn from_vars(effort: &str, var: &dyn Fn(&str) -> Option<String>) -> Result<Self, LlmError> {
        let read = |name: &str| var(name).filter(|v| !v.trim().is_empty());
        let api_key = read("ANTHROPIC_API_KEY").ok_or(LlmError::MissingKey {
            var: "ANTHROPIC_API_KEY",
        })?;
        let base = read("ANTHROPIC_BASE_URL")
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
            .trim_end_matches('/')
            .to_string();
        let url = format!("{base}/messages");
        Ok(Self {
            http: HttpHelpers::client(&url)?,
            url,
            api_key,
            effort: effort.to_string(),
            first_party: base == DEFAULT_BASE_URL,
            output_caps: std::sync::Mutex::default(),
        })
    }

    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        let mut body = self.body(request);
        let value = loop {
            match HttpHelpers::post_json(self.builder(), &self.url, &body).await {
                Err(err) if self.fit_output(request, &mut body, &err) => {}
                result => break result,
            }
        }
        .map_err(|err| HttpHelpers::image_error(request, err))?;
        AnthropicMapping::parse_response(&value, request.model)
    }

    fn body(&self, request: &ModelRequest<'_>) -> Value {
        let mut body = AnthropicMapping::request_body(request, &self.effort, self.first_party);
        if request.max_tokens == 0
            && let Ok(caps) = self.output_caps.lock()
            && let Some(cap) = caps.get(request.model)
        {
            body["max_tokens"] = json!(cap);
        }
        body
    }

    /// True when `err` says that `max_tokens` is too large for the model or its context and
    /// `body` now has the most that fits. It only gets smaller, so a retry loop ends.
    fn fit_output(&self, request: &ModelRequest<'_>, body: &mut Value, err: &LlmError) -> bool {
        let LlmError::Http {
            status: 400,
            body: reason,
            ..
        } = err
        else {
            return false;
        };
        let asked = body["max_tokens"].as_u64().unwrap_or(0);
        let Some(fit) = AnthropicMapping::output_room(reason)
            .filter(|room| request.max_tokens == 0 && room.tokens > 0)
            .filter(|room| u64::from(room.tokens) < asked)
        else {
            return false;
        };
        body["max_tokens"] = json!(fit.tokens);
        if fit.of_model
            && let Ok(mut caps) = self.output_caps.lock()
        {
            caps.insert(request.model.to_string(), fit.tokens);
        }
        true
    }

    /// [`Self::complete`] over a stream: `on_delta` gets the text and thinking pieces as
    /// they arrive; the response is rebuilt from the whole stream.
    pub async fn stream(
        &self,
        request: &ModelRequest<'_>,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<ModelResponse, LlmError> {
        let mut body = self.body(request);
        body["stream"] = json!(true);
        let value = loop {
            match SseHelpers::post::<AnthropicStream>(self.builder(), &self.url, &body, on_delta)
                .await
            {
                Err(err) if self.fit_output(request, &mut body, &err) => {}
                result => break result,
            }
        }
        .map_err(|err| HttpHelpers::image_error(request, err))?;
        AnthropicMapping::parse_response(&value, request.model)
    }

    /// `GET <base>/models`: the request, its URL and the provider (for [`super::ModelCatalog`]).
    pub(crate) fn models_request(&self) -> (reqwest::RequestBuilder, String, super::Provider) {
        let base = self.url.trim_end_matches("/messages");
        let url = format!("{base}/models?limit=1000");
        let request = self
            .http
            .get(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION);
        (request, url, super::Provider::Anthropic)
    }

    fn builder(&self) -> reqwest::RequestBuilder {
        let builder = self
            .http
            .post(&self.url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION);
        if self.first_party {
            builder.header("anthropic-beta", BETAS)
        } else {
            builder
        }
    }
}

/// Rebuilds the Messages reply from its stream events: `message_start` gives the message,
/// each content block is filled by its deltas, `message_delta` adds the stop reason and
/// the final usage.
#[derive(Default)]
struct AnthropicStream {
    message: Value,
    /// The JSON text of each `tool_use` input so far, by block index.
    inputs: std::collections::BTreeMap<usize, String>,
    /// The block of the last text piece and of the last thinking piece: the first piece
    /// of the next block starts a new paragraph on screen.
    last_text: Option<usize>,
    last_thinking: Option<usize>,
    done: bool,
}

impl AnthropicStream {
    fn block(&mut self, data: &Value) -> Option<(usize, &mut Value)> {
        let index = usize::try_from(data.get("index")?.as_u64()?).ok()?;
        let block = self.message.get_mut("content")?.get_mut(index)?;
        Some((index, block))
    }

    fn start_block(&mut self, data: &Value) {
        let Some(index) = data
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok())
        else {
            return;
        };
        if !self.message["content"].is_array() {
            self.message["content"] = json!([]);
        }
        if let Some(content) = self.message["content"].as_array_mut() {
            if content.len() <= index {
                content.resize(index + 1, Value::Null);
            }
            content[index] = data.get("content_block").cloned().unwrap_or(Value::Null);
        }
    }

    fn delta(&mut self, data: &Value, on_delta: &mut (dyn FnMut(ModelDelta) + Send)) {
        let Some(delta) = data.get("delta") else {
            return;
        };
        let piece = |key: &str| HttpHelpers::str_field(delta, key);
        let kind = piece("type");
        let Some((index, block)) = self.block(data) else {
            return;
        };
        let append = |block: &mut Value, key: &str, more: &str| {
            let text = format!("{}{more}", HttpHelpers::str_field(block, key));
            block[key] = json!(text);
        };
        match kind.as_str() {
            "text_delta" => {
                let text = piece("text");
                append(block, "text", &text);
                if self
                    .last_text
                    .replace(index)
                    .is_some_and(|last| last != index)
                {
                    on_delta(ModelDelta::Text("\n\n".to_string()));
                }
                on_delta(ModelDelta::Text(text));
            }
            "thinking_delta" => {
                let text = piece("thinking");
                append(block, "thinking", &text);
                if self
                    .last_thinking
                    .replace(index)
                    .is_some_and(|last| last != index)
                {
                    on_delta(ModelDelta::Reasoning("\n\n".to_string()));
                }
                on_delta(ModelDelta::Reasoning(text));
            }
            "signature_delta" => append(block, "signature", &piece("signature")),
            "citations_delta" => {
                if !block["citations"].is_array() {
                    block["citations"] = json!([]);
                }
                if let (Some(list), Some(citation)) =
                    (block["citations"].as_array_mut(), delta.get("citation"))
                {
                    list.push(citation.clone());
                }
            }
            "input_json_delta" => self
                .inputs
                .entry(index)
                .or_default()
                .push_str(&piece("partial_json")),
            other => tracing::warn!("unknown Anthropic stream delta `{other}` is left out"),
        }
    }

    /// The block is complete: its streamed input text becomes the `input` object.
    fn stop_block(&mut self, data: &Value) {
        let Some((index, _)) = self.block(data) else {
            return;
        };
        let Some(text) = self.inputs.remove(&index).filter(|t| !t.trim().is_empty()) else {
            return;
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(input) => self.message["content"][index]["input"] = input,
            // Cut off (e.g. `max_tokens`): the call keeps the empty input it started with.
            Err(err) => tracing::warn!("tool input in the stream is not JSON ({err}): {text}"),
        }
    }

    /// `message_delta`: `delta` holds message fields, `usage` the final counts; any other
    /// field (e.g. `input_transformations`) is a message field too.
    fn message_delta(&mut self, data: &Value) {
        let Some(fields) = data.as_object() else {
            return;
        };
        for (key, value) in fields {
            match (key.as_str(), value.as_object()) {
                ("type", _) => {}
                ("delta", Some(delta)) => {
                    for (key, value) in delta {
                        self.message[key] = value.clone();
                    }
                }
                ("usage", Some(usage)) => {
                    if !self.message["usage"].is_object() {
                        self.message["usage"] = json!({});
                    }
                    for (key, value) in usage.iter().filter(|(_, v)| !v.is_null()) {
                        self.message["usage"][key] = value.clone();
                    }
                }
                _ => self.message[key] = value.clone(),
            }
        }
    }
}

impl StreamAssembler for AnthropicStream {
    fn event(
        &mut self,
        data: &Value,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<(), Value> {
        match data.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                self.message = data.get("message").cloned().unwrap_or_else(|| json!({}));
            }
            Some("content_block_start") => self.start_block(data),
            Some("content_block_delta") => self.delta(data, on_delta),
            Some("content_block_stop") => self.stop_block(data),
            Some("message_delta") => self.message_delta(data),
            Some("message_stop") => self.done = true,
            Some("error") => return Err(data.clone()),
            _ => {}
        }
        Ok(())
    }

    fn done(&self) -> bool {
        self.done
    }

    fn finish(self) -> Value {
        self.message
    }
}

/// The output tokens an error message leaves room for.
#[derive(Debug, PartialEq, Eq)]
struct OutputRoom {
    tokens: u32,
    /// The model's own maximum, not what is left of the context for this request.
    of_model: bool,
}

struct AnthropicMapping;

impl AnthropicMapping {
    /// Reads `max_tokens: 128000 > 64000, which is the maximum …` and `input length and
    /// `max_tokens` exceed context limit: 150000 + 128000 > 200000, …`.
    fn output_room(reason: &str) -> Option<OutputRoom> {
        let (_, reason) = reason.split_once("max_tokens")?;
        let (left, right) = reason.split_once(" > ")?;
        let digits: String = right.chars().take_while(char::is_ascii_digit).collect();
        let limit: u32 = digits.parse().ok()?;
        let Some((input, _)) = left.rsplit_once(" + ") else {
            return Some(OutputRoom {
                tokens: limit,
                of_model: true,
            });
        };
        let input: u32 = input.rsplit(' ').next()?.parse().ok()?;
        Some(OutputRoom {
            tokens: limit.checked_sub(input)?,
            of_model: false,
        })
    }

    fn request_body(request: &ModelRequest<'_>, effort: &str, first_party: bool) -> Value {
        let ModelRequest {
            model,
            system,
            messages,
            tools,
            max_tokens,
        } = *request;
        let mut body = json!({
            "model": model,
            "max_tokens": if max_tokens == 0 { OPEN_MAX_TOKENS } else { max_tokens },
            "messages": Self::messages(messages),
            "thinking": { "type": "adaptive" },
            "output_config": { "effort": effort },
            "cache_control": { "type": "ephemeral" },
        });
        if first_party {
            body["thinking"]["display"] = json!("summarized");
            body["thinking"]["block_binding"] = json!({ "prefix_mismatch_behavior": "drop_block" });
            body["fallbacks"] = json!("default");
        }
        if !system.trim().is_empty() {
            body["system"] = json!([{
                "type": "text",
                "text": system,
                "cache_control": { "type": "ephemeral" },
            }]);
        }
        if !tools.is_empty() {
            body["tools"] = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.input_schema,
                    })
                })
                .collect();
        }
        body
    }

    fn messages(messages: &[Message]) -> Vec<Value> {
        messages
            .iter()
            .filter_map(|message| {
                let content: Vec<Value> = match message.raw_for(Provider::Anthropic) {
                    Some(raw) => raw.to_vec(),
                    None => message.content.iter().map(Self::canonical_block).collect(),
                };
                (!content.is_empty()).then(|| {
                    json!({
                        "role": match message.role {
                            Role::User => "user",
                            Role::Assistant => "assistant",
                        },
                        "content": content,
                    })
                })
            })
            .collect()
    }

    fn canonical_block(block: &ContentBlock) -> Value {
        match block {
            ContentBlock::Text { text } => json!({ "type": "text", "text": text }),
            ContentBlock::ToolUse { id, name, input } => json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                // Another provider may have sent arguments that are not a JSON object.
                "input": if input.is_object() { input.clone() } else { json!({ "raw": input }) },
            }),
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => json!({
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "content": content,
                "is_error": is_error,
            }),
            ContentBlock::Image(image) => match &image.data {
                Some(data) => json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": image.media_type,
                        "data": data.as_ref(),
                    },
                }),
                None => json!({ "type": "text", "text": image.missing_note() }),
            },
        }
    }

    fn parse_response(value: &Value, requested_model: &str) -> Result<ModelResponse, LlmError> {
        let items = value
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| LlmError::Decode {
                reason: format!("response has no `content` array: {value}"),
            })?;
        let content = items
            .iter()
            .filter_map(|item| match item.get("type").and_then(Value::as_str) {
                Some("text") => Some(ContentBlock::Text {
                    text: HttpHelpers::str_field(item, "text"),
                }),
                Some("tool_use") => Some(ContentBlock::ToolUse {
                    id: HttpHelpers::str_field(item, "id"),
                    name: HttpHelpers::str_field(item, "name"),
                    input: item.get("input").cloned().unwrap_or_else(|| json!({})),
                }),
                _ => None,
            })
            .collect();
        Ok(ModelResponse {
            message: Message {
                role: Role::Assistant,
                content,
                raw: Some(RawTurn {
                    provider: Provider::Anthropic,
                    items: items.clone(),
                }),
            },
            stop: Self::stop_reason(value),
            usage: Self::usage(value),
            notices: Self::notices(value, requested_model),
        })
    }

    /// Connor sends no server tools, no output schema and no strict tools, so the API does
    /// not answer with `pause_turn` or `schema_enforcement_failed`: a request that adds one
    /// of these must handle its stop reason here.
    fn stop_reason(value: &Value) -> StopReason {
        match value.get("stop_reason").and_then(Value::as_str) {
            Some("tool_use") => StopReason::ToolUse,
            Some("max_tokens") => StopReason::MaxTokens,
            Some("model_context_window_exceeded") => StopReason::ContextFull,
            Some("refusal") => {
                let details = value.get("stop_details");
                let explanation = details
                    .and_then(|d| d.get("explanation"))
                    .and_then(Value::as_str)
                    .or_else(|| {
                        details
                            .and_then(|d| d.get("category"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("declined by the provider");
                StopReason::Refusal(explanation.to_string())
            }
            _ => StopReason::EndTurn,
        }
    }

    fn usage(value: &Value) -> Usage {
        let n = |path: &str| value.pointer(path).and_then(Value::as_u64).unwrap_or(0);
        Usage {
            input_tokens: n("/usage/input_tokens"),
            output_tokens: n("/usage/output_tokens"),
            cache_read_tokens: n("/usage/cache_read_input_tokens"),
            cache_write_tokens: n("/usage/cache_creation_input_tokens"),
        }
    }

    fn notices(value: &Value, requested_model: &str) -> Vec<String> {
        let mut notices: Vec<String> = value
            .get("input_transformations")
            .and_then(Value::as_array)
            .map_or_default(Vec::as_slice)
            .iter()
            .map(|t| {
                format!(
                    "provider {} at {} ({})",
                    HttpHelpers::str_field(t, "type"),
                    HttpHelpers::str_field(t, "path"),
                    HttpHelpers::str_field(t, "reason")
                )
            })
            .collect();
        let served_by = HttpHelpers::str_field(value, "model");
        if !served_by.is_empty() && served_by != requested_model {
            notices.push(format!("turn served by fallback model `{served_by}`"));
        }
        notices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolSpec;

    /// After an intra-turn compaction the history starts with Connor's user note, then
    /// replayed assistant turns and pruned tool results.
    #[test]
    fn mid_turn_compacted_history_is_a_valid_request() {
        let pruned = "head\n[… 160 lines / 4000 chars pruned by Connor to save context …]\ntail";
        let raw = vec![
            json!({ "type": "thinking", "thinking": "", "signature": "sig" }),
            json!({ "type": "tool_use", "id": "toolu_5", "name": "read_file", "input": {} }),
        ];
        let messages = vec![
            Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "[Connor] note\n\ndo it".to_string(),
                }],
                raw: None,
            },
            Message {
                role: Role::Assistant,
                content: vec![],
                raw: Some(RawTurn {
                    provider: Provider::Anthropic,
                    items: raw.clone(),
                }),
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "toolu_5".to_string(),
                    content: pruned.to_string(),
                    is_error: false,
                }],
                raw: None,
            },
        ];
        assert_eq!(
            AnthropicMapping::messages(&messages),
            vec![
                json!({ "role": "user", "content": [{ "type": "text", "text": "[Connor] note\n\ndo it" }] }),
                json!({ "role": "assistant", "content": raw }),
                json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_5", "content": pruned, "is_error": false }] }),
            ]
        );
    }

    #[test]
    fn request_replays_raw_thinking_and_maps_canonical_turns() {
        let raw = vec![
            json!({ "type": "thinking", "thinking": "", "signature": "sig" }),
            json!({ "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "a.rs" } }),
        ];
        let messages = vec![
            Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "fix it".to_string(),
                }],
                raw: None,
            },
            Message {
                role: Role::Assistant,
                content: vec![],
                raw: Some(RawTurn {
                    provider: Provider::Anthropic,
                    items: raw.clone(),
                }),
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "toolu_1".to_string(),
                    content: "fn a() {}".to_string(),
                    is_error: false,
                }],
                raw: None,
            },
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "call_2".to_string(),
                    name: "read_file".to_string(),
                    input: Value::String("{bad".to_string()),
                }],
                raw: Some(RawTurn {
                    provider: Provider::OpenAi,
                    items: vec![json!({ "type": "reasoning" })],
                }),
            },
        ];
        let tools = vec![ToolSpec {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            input_schema: json!({ "type": "object" }),
        }];
        let body = AnthropicMapping::request_body(
            &ModelRequest {
                model: "claude-opus-5-5",
                system: "RULES",
                messages: &messages,
                tools: &tools,
                max_tokens: 16000,
            },
            "high",
            true,
        );
        let expected = json!({
            "model": "claude-opus-5-5",
            "max_tokens": 16000,
            "system": [{ "type": "text", "text": "RULES", "cache_control": { "type": "ephemeral" } }],
            "messages": [
                { "role": "user", "content": [{ "type": "text", "text": "fix it" }] },
                { "role": "assistant", "content": raw },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "fn a() {}", "is_error": false }] },
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "call_2", "name": "read_file", "input": { "raw": "{bad" } }] },
            ],
            "tools": [{ "name": "read_file", "description": "Read a file", "input_schema": { "type": "object" } }],
            "thinking": { "type": "adaptive", "display": "summarized", "block_binding": { "prefix_mismatch_behavior": "drop_block" } },
            "output_config": { "effort": "high" },
            "fallbacks": "default",
            "cache_control": { "type": "ephemeral" },
        });
        assert_eq!(body, expected);
    }

    fn image(data: Option<&str>) -> ContentBlock {
        ContentBlock::Image(crate::llm::ImageRef {
            media_type: "image/png".to_string(),
            path: "attachments/t/abc.png".to_string(),
            sha256: "abc".to_string(),
            name: Some("shot.png".to_string()),
            width: Some(2),
            height: Some(3),
            bytes: 2,
            data: data.map(std::sync::Arc::from),
        })
    }

    #[test]
    fn images_become_base64_image_blocks() {
        let messages = vec![Message {
            role: Role::User,
            content: vec![
                image(Some("aGk=")),
                image(None),
                ContentBlock::Text {
                    text: "what is this?".to_string(),
                },
            ],
            raw: None,
        }];
        assert_eq!(
            AnthropicMapping::messages(&messages),
            vec![json!({ "role": "user", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } },
                { "type": "text", "text": "[image: shot.png, 2x3] (the attachment file is missing)" },
                { "type": "text", "text": "what is this?" },
            ] })]
        );
    }

    #[test]
    fn empty_system_and_tools_are_omitted() {
        let body = AnthropicMapping::request_body(
            &ModelRequest {
                model: "m",
                system: " ",
                messages: &[],
                tools: &[],
                max_tokens: 10,
            },
            "low",
            false,
        );
        assert!(body.get("system").is_none());
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn proxy_requests_leave_out_first_party_fields() {
        let body = AnthropicMapping::request_body(
            &ModelRequest {
                model: "m",
                system: "S",
                messages: &[],
                tools: &[],
                max_tokens: 10,
            },
            "low",
            false,
        );
        assert_eq!(body["thinking"], json!({ "type": "adaptive" }));
        assert!(body.get("fallbacks").is_none());
        assert_eq!(body["output_config"], json!({ "effort": "low" }));
    }

    #[test]
    fn response_parses_blocks_raw_usage_and_notices() {
        let content = json!([
            { "type": "thinking", "thinking": "", "signature": "s2" },
            { "type": "text", "text": "reading" },
            { "type": "tool_use", "id": "toolu_2", "name": "read_file", "input": { "path": "b.rs" } },
        ]);
        let value = json!({
            "model": "claude-opus-4-8",
            "content": content,
            "stop_reason": "tool_use",
            "usage": { "input_tokens": 50, "output_tokens": 20, "cache_read_input_tokens": 400, "cache_creation_input_tokens": 30 },
            "input_transformations": [{ "type": "thinking_dropped", "path": "messages.1.content.0", "reason": "prefix_binding_mismatch" }],
        });
        let response = AnthropicMapping::parse_response(&value, "claude-opus-5-5").unwrap();
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 50,
                output_tokens: 20,
                cache_read_tokens: 400,
                cache_write_tokens: 30,
            }
        );
        assert_eq!(
            response.message.content,
            vec![
                ContentBlock::Text {
                    text: "reading".to_string()
                },
                ContentBlock::ToolUse {
                    id: "toolu_2".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "b.rs" }),
                },
            ]
        );
        assert_eq!(
            response.message.raw.unwrap().items,
            content.as_array().unwrap().clone()
        );
        assert_eq!(
            response.notices,
            [
                "provider thinking_dropped at messages.1.content.0 (prefix_binding_mismatch)",
                "turn served by fallback model `claude-opus-4-8`",
            ]
        );
    }

    #[test]
    fn output_errors_name_the_room() {
        let room = AnthropicMapping::output_room;
        assert_eq!(
            room("max_tokens: 128000 > 64000, which is the maximum allowed"),
            Some(OutputRoom {
                tokens: 64_000,
                of_model: true
            })
        );
        assert_eq!(
            room(
                "input length and `max_tokens` exceed context limit: 150000 + 128000 > 200000, decrease"
            ),
            Some(OutputRoom {
                tokens: 50_000,
                of_model: false
            })
        );
        assert_eq!(room("prompt is too long: 210000 > 200000"), None);
    }

    /// No limit: the client asks for much, and takes the model's maximum from the error.
    #[tokio::test]
    async fn an_open_limit_falls_back_to_the_maximum_of_the_model() {
        use crate::llm::sse::tests::{serve, sse_body, sse_reply};
        let error = r#"{"error":{"message":"max_tokens: 128000 > 64000, which is the maximum"}}"#;
        let refused = format!(
            "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{error}",
            error.len()
        );
        let (base, hits) = serve(vec![refused, sse_reply(&sse_body(&stream_events()))]);
        let client = AnthropicClient::from_vars("low", &|name| match name {
            "ANTHROPIC_API_KEY" => Some("k".to_string()),
            "ANTHROPIC_BASE_URL" => Some(base.clone()),
            _ => None,
        })
        .unwrap();
        let request = ModelRequest {
            model: "small",
            system: "S",
            messages: &[],
            tools: &[],
            max_tokens: 0,
        };
        client.stream(&request, &mut |_| {}).await.unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(client.body(&request)["max_tokens"], json!(64_000));
    }

    #[test]
    fn stop_reasons() {
        let stop = |v: Value| AnthropicMapping::stop_reason(&v);
        assert_eq!(
            stop(json!({ "stop_reason": "end_turn" })),
            StopReason::EndTurn
        );
        assert_eq!(
            stop(json!({ "stop_reason": "max_tokens" })),
            StopReason::MaxTokens
        );
        assert_eq!(
            stop(json!({ "stop_reason": "model_context_window_exceeded" })),
            StopReason::ContextFull
        );
        assert_eq!(
            stop(
                json!({ "stop_reason": "refusal", "stop_details": { "category": "cyber", "explanation": null } })
            ),
            StopReason::Refusal("cyber".to_string())
        );
    }

    /// The events of one streamed turn: thinking with its signature, text, and a tool call.
    fn stream_events() -> Vec<Value> {
        vec![
            json!({ "type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-4-8",
                "content": [], "stop_reason": null,
                "usage": { "input_tokens": 50, "output_tokens": 1, "cache_read_input_tokens": 400, "cache_creation_input_tokens": 30 },
                "input_transformations": [{ "type": "thinking_dropped", "path": "messages.1.content.0", "reason": "prefix_binding_mismatch" }],
            } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
            json!({ "type": "ping" }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "Look at " } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "b.rs." } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "s2" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "rea" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "ding" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_2", "name": "read_file", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "" } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"path\": " } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "\"b.rs\"}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "content_block_start", "index": 3, "content_block": { "type": "tool_use", "id": "toolu_3", "name": "list_dir", "input": {} } }),
            json!({ "type": "content_block_stop", "index": 3 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use", "stop_sequence": null }, "usage": { "output_tokens": 20 } }),
            json!({ "type": "message_stop" }),
        ]
    }

    #[test]
    fn stream_events_rebuild_the_non_streamed_reply() {
        let mut stream = AnthropicStream::default();
        let mut deltas = Vec::new();
        for event in stream_events() {
            assert!(!stream.done());
            stream.event(&event, &mut |d| deltas.push(d)).unwrap();
        }
        assert!(stream.done());
        assert_eq!(
            deltas,
            [
                ModelDelta::Reasoning("Look at ".to_string()),
                ModelDelta::Reasoning("b.rs.".to_string()),
                ModelDelta::Text("rea".to_string()),
                ModelDelta::Text("ding".to_string()),
            ]
        );
        let content = json!([
            { "type": "thinking", "thinking": "Look at b.rs.", "signature": "s2" },
            { "type": "text", "text": "reading" },
            { "type": "tool_use", "id": "toolu_2", "name": "read_file", "input": { "path": "b.rs" } },
            { "type": "tool_use", "id": "toolu_3", "name": "list_dir", "input": {} },
        ]);
        let value = stream.finish();
        assert_eq!(value["content"], content);
        let response = AnthropicMapping::parse_response(&value, "claude-opus-5-5").unwrap();
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 50,
                output_tokens: 20,
                cache_read_tokens: 400,
                cache_write_tokens: 30,
            }
        );
        assert_eq!(
            response.message.raw.unwrap().items,
            content.as_array().unwrap().clone()
        );
        assert_eq!(
            response.notices,
            [
                "provider thinking_dropped at messages.1.content.0 (prefix_binding_mismatch)",
                "turn served by fallback model `claude-opus-4-8`",
            ]
        );
    }

    #[test]
    fn the_pieces_of_a_second_block_start_a_new_paragraph() {
        let mut stream = AnthropicStream::default();
        let mut deltas = Vec::new();
        for event in [
            json!({ "type": "message_start", "message": { "content": [] } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "One" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "." } }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Two." } }),
        ] {
            stream.event(&event, &mut |d| deltas.push(d)).unwrap();
        }
        let shown: String = deltas
            .iter()
            .map(|d| match d {
                ModelDelta::Text(text) => text.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(shown, "One.\n\nTwo.");
        // The rebuilt blocks have no added text.
        assert_eq!(stream.finish()["content"][1]["text"], "Two.");
    }

    #[test]
    fn a_stream_error_event_and_a_refusal_are_kept() {
        let mut stream = AnthropicStream::default();
        let error =
            json!({ "type": "error", "error": { "type": "overloaded_error", "message": "busy" } });
        assert_eq!(stream.event(&error, &mut |_| {}), Err(error.clone()));

        let mut stream = AnthropicStream::default();
        for event in [
            json!({ "type": "message_start", "message": { "model": "m", "content": [], "usage": { "input_tokens": 1 } } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": "cyber", "explanation": null } }, "usage": { "output_tokens": 0 } }),
            json!({ "type": "message_stop" }),
        ] {
            stream.event(&event, &mut |_| {}).unwrap();
        }
        let response = AnthropicMapping::parse_response(&stream.finish(), "m").unwrap();
        assert_eq!(response.stop, StopReason::Refusal("cyber".to_string()));
    }

    /// A local server stands in for the API: the client asks for a stream, shows the
    /// pieces, and returns the rebuilt turn.
    #[tokio::test]
    async fn the_client_streams_a_turn_end_to_end() {
        use crate::llm::sse::tests::{serve, sse_body, sse_reply};
        let (base, hits) = serve(vec![sse_reply(&sse_body(&stream_events()))]);
        let client = AnthropicClient::from_vars("low", &|name| match name {
            "ANTHROPIC_API_KEY" => Some("k".to_string()),
            "ANTHROPIC_BASE_URL" => Some(base.clone()),
            _ => None,
        })
        .unwrap();
        let mut deltas = Vec::new();
        let response = client
            .stream(
                &ModelRequest {
                    model: "claude-opus-4-8",
                    system: "S",
                    messages: &[],
                    tools: &[],
                    max_tokens: 100,
                },
                &mut |d| deltas.push(d),
            )
            .await
            .unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(deltas.len(), 4);
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(response.message.raw.unwrap().items.len(), 4);
    }

    #[test]
    fn response_without_content_is_decode_error() {
        let err = AnthropicMapping::parse_response(&json!({ "type": "error" }), "m").unwrap_err();
        assert!(matches!(err, LlmError::Decode { .. }));
    }
}
