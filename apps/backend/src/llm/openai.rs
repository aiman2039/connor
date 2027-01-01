//! OpenAI Responses API adapter (`POST /v1/responses`), stateless (`store: false`).
//! Output items (including encrypted reasoning) are replayed verbatim as input items.
//! [`OpenAiClient::stream`] reads the reply as server-sent events; the last event holds the
//! full response, so the raw turn is the same as without a stream ([`OpenAiStream`]).

use serde_json::{Value, json};

use super::sse::{SseHelpers, StreamAssembler};
use super::{
    ContentBlock, HttpHelpers, LlmError, Message, ModelDelta, ModelRequest, ModelResponse,
    Provider, RawTurn, Role, StopReason, Usage,
};

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// OpenRouter app attribution headers (optional; they name Connor on openrouter.ai).
const OPENROUTER_REFERER: &str = "https://github.com/aiman2039/connor";
const OPENROUTER_TITLE: &str = "Connor";

/// Where an OpenAI-compatible Responses endpoint lives and how to call it. `Debug` never
/// prints the key.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenAiConfig {
    /// `OpenAi` or `OpenRouter`; tags the raw turns this client returns.
    pub provider: Provider,
    /// Without the trailing `/responses`.
    pub base_url: String,
    pub api_key: String,
    /// Extra request headers (OpenRouter attribution).
    pub headers: Vec<(&'static str, String)>,
}

impl std::fmt::Debug for OpenAiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiConfig")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &"***")
            .field("headers", &self.headers)
            .finish()
    }
}

impl OpenAiConfig {
    /// `OpenAi`: `OPENAI_API_KEY`, `OPENAI_BASE_URL`. `OpenRouter`: `OPENROUTER_API_KEY`,
    /// `OPENROUTER_BASE_URL` (default `https://openrouter.ai/api/v1`) and the attribution
    /// headers. `var` reads one variable; empty counts as unset.
    pub fn resolve(
        provider: Provider,
        var: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, LlmError> {
        let (key_var, base_var, default_base) = match provider {
            Provider::OpenRouter => (
                "OPENROUTER_API_KEY",
                "OPENROUTER_BASE_URL",
                OPENROUTER_BASE_URL,
            ),
            Provider::OpenAi => ("OPENAI_API_KEY", "OPENAI_BASE_URL", DEFAULT_BASE_URL),
            Provider::Anthropic => {
                return Err(LlmError::Config {
                    reason: "anthropic does not use the OpenAI-compatible adapter".to_string(),
                });
            }
        };
        let read = |name: &str| var(name).filter(|v| !v.trim().is_empty());
        let api_key = read(key_var).ok_or(LlmError::MissingKey { var: key_var })?;
        let base_url = read(base_var)
            .unwrap_or_else(|| default_base.to_string())
            .trim_end_matches('/')
            .to_string();
        let headers = if provider == Provider::OpenRouter {
            vec![
                ("HTTP-Referer", OPENROUTER_REFERER.to_string()),
                ("X-Title", OPENROUTER_TITLE.to_string()),
            ]
        } else {
            Vec::new()
        };
        Ok(Self {
            provider,
            base_url,
            api_key,
            headers,
        })
    }
}

pub struct OpenAiClient {
    http: reqwest::Client,
    url: String,
    config: OpenAiConfig,
}

impl OpenAiClient {
    /// Reads `OPENAI_API_KEY`, and `OPENAI_BASE_URL` when set (for proxies).
    pub fn from_env() -> Result<Self, LlmError> {
        Self::provider_from_env(Provider::OpenAi)
    }

    /// The OpenAI or OpenRouter client from the environment (see [`OpenAiConfig::resolve`]).
    pub fn provider_from_env(provider: Provider) -> Result<Self, LlmError> {
        let config = OpenAiConfig::resolve(provider, &|name| std::env::var(name).ok())?;
        Self::new(config)
    }

    pub fn new(config: OpenAiConfig) -> Result<Self, LlmError> {
        let url = format!("{}/responses", config.base_url);
        Ok(Self {
            http: HttpHelpers::client(&url)?,
            url,
            config,
        })
    }

    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        let provider = self.config.provider;
        let body = OpenAiMapping::request_body(request, provider);
        let value = HttpHelpers::post_json(self.builder(), &self.url, &body)
            .await
            .map_err(|err| HttpHelpers::image_error(request, err))?;
        OpenAiMapping::parse_response(&value, provider)
    }

    /// [`Self::complete`] over a stream: `on_delta` gets the text and reasoning pieces as
    /// they arrive; the response is the full one the stream ends with.
    pub async fn stream(
        &self,
        request: &ModelRequest<'_>,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<ModelResponse, LlmError> {
        let provider = self.config.provider;
        let mut body = OpenAiMapping::request_body(request, provider);
        body["stream"] = json!(true);
        let value = SseHelpers::post::<OpenAiStream>(self.builder(), &self.url, &body, on_delta)
            .await
            .map_err(|err| HttpHelpers::image_error(request, err))?;
        OpenAiMapping::parse_response(&value, provider)
    }

    /// `GET <base>/models`: the request, its URL and the provider (for [`super::ModelCatalog`]).
    pub(crate) fn models_request(&self) -> (reqwest::RequestBuilder, String, Provider) {
        let url = format!("{}/models", self.config.base_url);
        let mut request = self.http.get(&url).bearer_auth(&self.config.api_key);
        for (name, value) in &self.config.headers {
            request = request.header(*name, value);
        }
        (request, url, self.config.provider)
    }

    fn builder(&self) -> reqwest::RequestBuilder {
        let mut builder = self.http.post(&self.url).bearer_auth(&self.config.api_key);
        for (name, value) in &self.config.headers {
            builder = builder.header(*name, value);
        }
        builder
    }
}

/// Reads a Responses stream: the delta events are shown, and `response.completed` (or
/// `response.incomplete`) carries the full response. A server that leaves `output` out of
/// that event gets it from the `response.output_item.done` events.
#[derive(Default)]
struct OpenAiStream {
    response: Option<Value>,
    /// Finished output items by `output_index`.
    items: std::collections::BTreeMap<u64, Value>,
    /// True once a reasoning piece was shown: the next summary part starts a new paragraph.
    reasoned: bool,
    /// The output item and content part of the last text piece: the first piece of the
    /// next one starts a new paragraph on screen.
    last_text: Option<(u64, u64)>,
}

impl StreamAssembler for OpenAiStream {
    fn event(
        &mut self,
        data: &Value,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<(), Value> {
        let delta = || HttpHelpers::str_field(data, "delta");
        match data.get("type").and_then(Value::as_str) {
            Some("response.output_text.delta") => {
                let index = |key: &str| data.get(key).and_then(Value::as_u64).unwrap_or(0);
                let part = (index("output_index"), index("content_index"));
                if self
                    .last_text
                    .replace(part)
                    .is_some_and(|last| last != part)
                {
                    on_delta(ModelDelta::Text("\n\n".to_string()));
                }
                on_delta(ModelDelta::Text(delta()));
            }
            Some("response.reasoning_summary_text.delta" | "response.reasoning_text.delta") => {
                self.reasoned = true;
                on_delta(ModelDelta::Reasoning(delta()));
            }
            Some("response.reasoning_summary_part.added") if self.reasoned => {
                on_delta(ModelDelta::Reasoning("\n\n".to_string()));
            }
            Some("response.output_item.done") => {
                if let (Some(index), Some(item)) = (
                    data.get("output_index").and_then(Value::as_u64),
                    data.get("item"),
                ) {
                    self.items.insert(index, item.clone());
                }
            }
            Some("response.completed" | "response.incomplete") => {
                self.response = Some(data.get("response").cloned().unwrap_or_else(|| json!({})));
            }
            Some("response.failed") => {
                return Err(json!({ "error": data.pointer("/response/error") }));
            }
            Some("error") => return Err(data.clone()),
            _ => {}
        }
        Ok(())
    }

    fn done(&self) -> bool {
        self.response.is_some()
    }

    fn finish(self) -> Value {
        let Self {
            response,
            items,
            reasoned: _,
            last_text: _,
        } = self;
        let mut response = response.unwrap_or_else(|| json!({}));
        let empty = response
            .get("output")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
        if empty && !items.is_empty() {
            response["output"] = items.into_values().collect();
        }
        response
    }
}

struct OpenAiMapping;

impl OpenAiMapping {
    fn request_body(request: &ModelRequest<'_>, provider: Provider) -> Value {
        let ModelRequest {
            model,
            system,
            messages,
            tools,
            max_tokens,
        } = *request;
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema,
                })
            })
            .collect();
        let mut body = json!({
            "model": model,
            "instructions": system,
            "input": Self::input_items(messages, provider),
            "tools": tools,
            "store": false,
            "include": ["reasoning.encrypted_content"],
        });
        if max_tokens > 0 {
            body["max_output_tokens"] = json!(max_tokens);
        }
        body
    }

    fn input_items(messages: &[Message], provider: Provider) -> Vec<Value> {
        let mut items = Vec::new();
        for message in messages {
            if let Some(raw) = message.raw_for(provider) {
                items.extend(raw.iter().cloned());
                continue;
            }
            for block in &message.content {
                items.push(Self::canonical_item(message.role, block));
            }
        }
        items
    }

    fn canonical_item(role: Role, block: &ContentBlock) -> Value {
        match block {
            ContentBlock::Text { text } => match role {
                Role::User => json!({
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": text }],
                }),
                Role::Assistant => json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": text }],
                }),
            },
            ContentBlock::ToolUse { id, name, input } => json!({
                "type": "function_call",
                "call_id": id,
                "name": name,
                "arguments": match input {
                    Value::String(raw) => raw.clone(),
                    other => other.to_string(),
                },
            }),
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => json!({
                "type": "function_call_output",
                "call_id": tool_use_id,
                "output": if *is_error {
                    format!("error: {content}")
                } else {
                    content.clone()
                },
            }),
            ContentBlock::Image(image) => match (&image.data, role) {
                (Some(data), Role::User) => json!({
                    "type": "message",
                    "role": "user",
                    "content": [{
                        "type": "input_image",
                        "image_url": format!("data:{};base64,{data}", image.media_type),
                    }],
                }),
                (_, role) => Self::canonical_item(
                    role,
                    &ContentBlock::Text {
                        text: if image.data.is_some() {
                            image.label()
                        } else {
                            image.missing_note()
                        },
                    },
                ),
            },
        }
    }

    fn parse_response(value: &Value, provider: Provider) -> Result<ModelResponse, LlmError> {
        let output = value
            .get("output")
            .and_then(Value::as_array)
            .ok_or_else(|| LlmError::Decode {
                reason: format!("response has no `output` array: {value}"),
            })?;
        let mut content = Vec::new();
        let mut refusal = None;
        for item in output {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    for part in item
                        .get("content")
                        .and_then(Value::as_array)
                        .map_or_default(Vec::as_slice)
                    {
                        match part.get("type").and_then(Value::as_str) {
                            Some("output_text") => content.push(ContentBlock::Text {
                                text: HttpHelpers::str_field(part, "text"),
                            }),
                            Some("refusal") => {
                                refusal = Some(HttpHelpers::str_field(part, "refusal"));
                            }
                            _ => {}
                        }
                    }
                }
                Some("function_call") => {
                    let raw = HttpHelpers::str_field(item, "arguments");
                    content.push(ContentBlock::ToolUse {
                        id: HttpHelpers::str_field(item, "call_id"),
                        name: HttpHelpers::str_field(item, "name"),
                        input: serde_json::from_str(&raw).unwrap_or(Value::String(raw)),
                    });
                }
                _ => {}
            }
        }
        let stop = Self::stop_reason(value, &content, refusal);
        Ok(ModelResponse {
            message: Message {
                role: Role::Assistant,
                content,
                raw: Some(RawTurn {
                    provider,
                    items: output.clone(),
                }),
            },
            stop,
            usage: Self::usage(value),
            notices: Vec::new(),
        })
    }

    fn stop_reason(value: &Value, content: &[ContentBlock], refusal: Option<String>) -> StopReason {
        if let Some(reason) = refusal {
            return StopReason::Refusal(reason);
        }
        if content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolUse { .. }))
        {
            return StopReason::ToolUse;
        }
        let incomplete = value
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str);
        if incomplete == Some("max_output_tokens") {
            StopReason::MaxTokens
        } else {
            StopReason::EndTurn
        }
    }

    fn usage(value: &Value) -> Usage {
        let n = |path: &str| value.pointer(path).and_then(Value::as_u64).unwrap_or(0);
        Usage {
            input_tokens: n("/usage/input_tokens"),
            output_tokens: n("/usage/output_tokens"),
            cache_read_tokens: n("/usage/input_tokens_details/cached_tokens"),
            cache_write_tokens: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolSpec;

    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            input_schema: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        }]
    }

    fn text(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        }
    }

    /// After an intra-turn compaction the history starts with Connor's user note, then
    /// replayed assistant items and pruned tool results.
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
    fn images_become_input_image_data_urls() {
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
            OpenAiMapping::input_items(&messages, Provider::OpenRouter),
            vec![
                json!({ "type": "message", "role": "user", "content": [
                    { "type": "input_image", "image_url": "data:image/png;base64,aGk=" },
                ] }),
                json!({ "type": "message", "role": "user", "content": [
                    { "type": "input_text", "text": "[image: shot.png, 2x3] (the attachment file is missing)" },
                ] }),
                json!({ "type": "message", "role": "user", "content": [
                    { "type": "input_text", "text": "what is this?" },
                ] }),
            ]
        );
    }

    #[test]
    fn mid_turn_compacted_history_is_a_valid_request() {
        let pruned = "head\n[… 160 lines / 4000 chars pruned by Connor to save context …]\ntail";
        let raw = vec![
            json!({ "type": "reasoning", "id": "rs_5", "encrypted_content": "enc" }),
            json!({ "type": "function_call", "id": "fc_5", "call_id": "call_5", "name": "read_file", "arguments": "{}" }),
        ];
        let messages = vec![
            text(Role::User, "[Connor] note\n\ndo it"),
            Message {
                role: Role::Assistant,
                content: vec![],
                raw: Some(RawTurn {
                    provider: Provider::OpenAi,
                    items: raw.clone(),
                }),
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_5".to_string(),
                    content: pruned.to_string(),
                    is_error: false,
                }],
                raw: None,
            },
        ];
        assert_eq!(
            OpenAiMapping::input_items(&messages, Provider::OpenAi),
            vec![
                json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "[Connor] note\n\ndo it" }] }),
                raw[0].clone(),
                raw[1].clone(),
                json!({ "type": "function_call_output", "call_id": "call_5", "output": pruned }),
            ]
        );
    }

    #[test]
    fn request_replays_own_raw_items_and_maps_the_rest() {
        let own_raw = vec![
            json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "enc" }),
            json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"a.rs\"}" }),
        ];
        let messages = vec![
            text(Role::User, "fix it"),
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "a.rs" }),
                }],
                raw: Some(RawTurn {
                    provider: Provider::OpenAi,
                    items: own_raw.clone(),
                }),
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".to_string(),
                    content: "no such file".to_string(),
                    is_error: true,
                }],
                raw: None,
            },
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: "from claude".to_string(),
                }],
                raw: Some(RawTurn {
                    provider: Provider::Anthropic,
                    items: vec![json!({ "type": "thinking", "thinking": "", "signature": "s" })],
                }),
            },
        ];
        let tools = tools();
        let body = OpenAiMapping::request_body(
            &ModelRequest {
                model: "gpt-test",
                system: "RULES",
                messages: &messages,
                tools: &tools,
                max_tokens: 1000,
            },
            Provider::OpenAi,
        );
        let expected = json!({
            "model": "gpt-test",
            "instructions": "RULES",
            "input": [
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "fix it" }] },
                own_raw[0],
                own_raw[1],
                { "type": "function_call_output", "call_id": "call_1", "output": "error: no such file" },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "from claude" }] },
            ],
            "tools": [{
                "type": "function",
                "name": "read_file",
                "description": "Read a file",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } } },
            }],
            "max_output_tokens": 1000,
            "store": false,
            "include": ["reasoning.encrypted_content"],
        });
        assert_eq!(body, expected);
    }

    #[test]
    fn response_with_tool_call_parses_blocks_raw_and_usage() {
        let output = json!([
            { "type": "reasoning", "id": "rs_2", "encrypted_content": "e2" },
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "let me look" }] },
            { "type": "function_call", "call_id": "call_9", "name": "read_file", "arguments": "{\"path\":\"b.rs\"}" },
            { "type": "function_call", "call_id": "call_10", "name": "read_file", "arguments": "{bad" },
        ]);
        let value = json!({
            "status": "completed",
            "output": output,
            "usage": { "input_tokens": 120, "output_tokens": 30, "input_tokens_details": { "cached_tokens": 100 } },
        });
        let response = OpenAiMapping::parse_response(&value, Provider::OpenAi).unwrap();
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(response.usage.cache_read_tokens, 100);
        assert_eq!(
            response.message.raw,
            Some(RawTurn {
                provider: Provider::OpenAi,
                items: output.as_array().unwrap().clone(),
            })
        );
        assert_eq!(
            response.message.content,
            vec![
                ContentBlock::Text {
                    text: "let me look".to_string()
                },
                ContentBlock::ToolUse {
                    id: "call_9".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "b.rs" }),
                },
                ContentBlock::ToolUse {
                    id: "call_10".to_string(),
                    name: "read_file".to_string(),
                    input: Value::String("{bad".to_string()),
                },
            ]
        );
    }

    #[test]
    fn response_stop_reasons() {
        let text_only = json!({ "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "done" }] }] });
        assert_eq!(
            OpenAiMapping::parse_response(&text_only, Provider::OpenAi)
                .unwrap()
                .stop,
            StopReason::EndTurn
        );
        let truncated = json!({ "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" }, "output": [] });
        assert_eq!(
            OpenAiMapping::parse_response(&truncated, Provider::OpenAi)
                .unwrap()
                .stop,
            StopReason::MaxTokens
        );
        let refused = json!({ "output": [{ "type": "message", "content": [{ "type": "refusal", "refusal": "no" }] }] });
        assert_eq!(
            OpenAiMapping::parse_response(&refused, Provider::OpenAi)
                .unwrap()
                .stop,
            StopReason::Refusal("no".to_string())
        );
    }

    fn stream_events(output: &Value, in_last_event: bool) -> Vec<Value> {
        let items = output.as_array().unwrap();
        let mut events = vec![
            json!({ "type": "response.created", "response": { "status": "in_progress", "output": [] } }),
            json!({ "type": "response.reasoning_summary_part.added", "summary_index": 0 }),
            json!({ "type": "response.reasoning_summary_text.delta", "delta": "Plan." }),
            json!({ "type": "response.reasoning_summary_part.added", "summary_index": 1 }),
            json!({ "type": "response.reasoning_summary_text.delta", "delta": "Read." }),
            json!({ "type": "response.output_text.delta", "output_index": 1, "delta": "let me " }),
            json!({ "type": "response.output_text.delta", "output_index": 1, "delta": "look" }),
            json!({ "type": "response.output_text.delta", "output_index": 3, "delta": "More." }),
            json!({ "type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{\"path\"" }),
        ];
        // Out of order on purpose: the index decides the place.
        for (index, item) in items.iter().enumerate().rev() {
            events.push(
                json!({ "type": "response.output_item.done", "output_index": index, "item": item }),
            );
        }
        events.push(json!({ "type": "response.completed", "response": {
            "status": "completed",
            "output": if in_last_event { output.clone() } else { json!([]) },
            "usage": { "input_tokens": 120, "output_tokens": 30, "input_tokens_details": { "cached_tokens": 100 } },
        } }));
        events
    }

    #[test]
    fn stream_events_give_the_deltas_and_the_full_response() {
        let output = json!([
            { "type": "reasoning", "id": "rs_2", "encrypted_content": "e2", "summary": [{ "type": "summary_text", "text": "Plan." }, { "type": "summary_text", "text": "Read." }] },
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "let me look" }] },
            { "type": "function_call", "call_id": "call_9", "name": "read_file", "arguments": "{\"path\":\"b.rs\"}" },
        ]);
        for in_last_event in [true, false] {
            let mut stream = OpenAiStream::default();
            let mut deltas = Vec::new();
            for event in stream_events(&output, in_last_event) {
                assert!(!stream.done());
                stream.event(&event, &mut |d| deltas.push(d)).unwrap();
            }
            assert!(stream.done());
            assert_eq!(
                deltas,
                [
                    ModelDelta::Reasoning("Plan.".to_string()),
                    ModelDelta::Reasoning("\n\n".to_string()),
                    ModelDelta::Reasoning("Read.".to_string()),
                    ModelDelta::Text("let me ".to_string()),
                    ModelDelta::Text("look".to_string()),
                    ModelDelta::Text("\n\n".to_string()),
                    ModelDelta::Text("More.".to_string()),
                ]
            );
            let response =
                OpenAiMapping::parse_response(&stream.finish(), Provider::OpenAi).unwrap();
            assert_eq!(response.stop, StopReason::ToolUse);
            assert_eq!(response.usage.cache_read_tokens, 100);
            assert_eq!(
                response.message.raw,
                Some(RawTurn {
                    provider: Provider::OpenAi,
                    items: output.as_array().unwrap().clone(),
                })
            );
        }
    }

    #[test]
    fn stream_failures_are_errors_and_a_cut_reply_is_max_tokens() {
        let mut stream = OpenAiStream::default();
        let failed = json!({ "type": "response.failed", "response": { "error": { "code": "rate_limit_exceeded", "message": "slow" } } });
        assert_eq!(
            stream.event(&failed, &mut |_| {}),
            Err(json!({ "error": { "code": "rate_limit_exceeded", "message": "slow" } }))
        );
        let error = json!({ "type": "error", "code": "server_error", "message": "x" });
        assert_eq!(stream.event(&error, &mut |_| {}), Err(error.clone()));

        let cut = json!({ "type": "response.incomplete", "response": { "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" }, "output": [] } });
        stream.event(&cut, &mut |_| {}).unwrap();
        assert!(stream.done());
        let response = OpenAiMapping::parse_response(&stream.finish(), Provider::OpenAi).unwrap();
        assert_eq!(response.stop, StopReason::MaxTokens);
    }

    /// A local server stands in for the API: the client asks for a stream, shows the
    /// pieces, and returns the full turn.
    #[tokio::test]
    async fn the_client_streams_a_turn_end_to_end() {
        use crate::llm::sse::tests::{serve, sse_body, sse_reply};
        let output = json!([
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "let me look" }] },
        ]);
        let body = format!(
            "{}data: [DONE]\n\n",
            sse_body(&stream_events(&output, true))
        );
        let (base, hits) = serve(vec![sse_reply(&body)]);
        let config = OpenAiConfig::resolve(
            Provider::OpenAi,
            &vars(&[("OPENAI_API_KEY", "k"), ("OPENAI_BASE_URL", &base)]),
        )
        .unwrap();
        let messages = vec![text(Role::User, "hello")];
        let mut deltas = Vec::new();
        let response = OpenAiClient::new(config)
            .unwrap()
            .stream(
                &ModelRequest {
                    model: "gpt-test",
                    system: "S",
                    messages: &messages,
                    tools: &[],
                    max_tokens: 100,
                },
                &mut |d| deltas.push(d),
            )
            .await
            .unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(deltas.len(), 7);
        assert_eq!(response.stop, StopReason::EndTurn);
        assert_eq!(
            response.message.content,
            vec![ContentBlock::Text {
                text: "let me look".to_string()
            }]
        );
    }

    #[test]
    fn response_without_output_is_decode_error() {
        let err =
            OpenAiMapping::parse_response(&json!({ "error": "x" }), Provider::OpenAi).unwrap_err();
        assert!(matches!(err, LlmError::Decode { .. }));
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn openrouter_config_resolves_key_base_and_headers() {
        let config = OpenAiConfig::resolve(
            Provider::OpenRouter,
            &vars(&[("OPENROUTER_API_KEY", "or-key"), ("OPENAI_API_KEY", "oa")]),
        )
        .unwrap();
        assert_eq!(config.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(config.api_key, "or-key");
        assert!(config.headers.contains(&("X-Title", "Connor".to_string())));
        assert!(
            config
                .headers
                .iter()
                .any(|(name, _)| *name == "HTTP-Referer")
        );

        let custom = OpenAiConfig::resolve(
            Provider::OpenRouter,
            &vars(&[
                ("OPENROUTER_API_KEY", "k"),
                ("OPENROUTER_BASE_URL", "http://proxy/v1/"),
            ]),
        )
        .unwrap();
        assert_eq!(custom.base_url, "http://proxy/v1");

        let missing = OpenAiConfig::resolve(
            Provider::OpenRouter,
            &vars(&[("OPENAI_API_KEY", "oa"), ("OPENROUTER_API_KEY", " ")]),
        )
        .unwrap_err();
        assert!(matches!(
            missing,
            LlmError::MissingKey {
                var: "OPENROUTER_API_KEY"
            }
        ));

        let openai =
            OpenAiConfig::resolve(Provider::OpenAi, &vars(&[("OPENAI_API_KEY", "oa")])).unwrap();
        assert_eq!(openai.base_url, "https://api.openai.com/v1");
        assert!(openai.headers.is_empty());
    }

    /// A local HTTP server stands in for OpenRouter: checks the path, key, headers and
    /// that the raw turn is tagged `openrouter`.
    #[tokio::test]
    async fn openrouter_client_calls_responses_with_headers() {
        use axum::http::HeaderMap;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = std::sync::Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/v1/responses",
            axum::routing::post(move |headers: HeaderMap, body: axum::Json<Value>| {
                let log = std::sync::Arc::clone(&log);
                async move {
                    let header = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string()
                    };
                    log.lock().unwrap().extend([
                        header("authorization"),
                        header("x-title"),
                        header("http-referer"),
                        body.0["model"].as_str().unwrap_or_default().to_string(),
                    ]);
                    axum::Json(json!({
                        "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "hi" }] }],
                        "usage": { "input_tokens": 3, "output_tokens": 1 },
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let config = OpenAiConfig::resolve(
            Provider::OpenRouter,
            &vars(&[
                ("OPENROUTER_API_KEY", "test-key"),
                ("OPENROUTER_BASE_URL", &format!("http://{addr}/api/v1")),
            ]),
        )
        .unwrap();
        let client = OpenAiClient::new(config).unwrap();
        let messages = vec![text(Role::User, "hello")];
        let response = client
            .complete(&ModelRequest {
                model: "openai/gpt-5-nano",
                system: "S",
                messages: &messages,
                tools: &[],
                max_tokens: 100,
            })
            .await
            .unwrap();
        assert_eq!(
            response.message.raw.map(|raw| raw.provider),
            Some(Provider::OpenRouter)
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "Bearer test-key",
                "Connor",
                OPENROUTER_REFERER,
                "openai/gpt-5-nano"
            ]
        );
    }
}
