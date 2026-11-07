//! OpenAI Responses API adapter (`POST /v1/responses`), stateless (`store: false`).
//! Output items (including encrypted reasoning) are replayed verbatim as input items.

use serde_json::{Value, json};

use super::{
    ContentBlock, HttpHelpers, LlmError, Message, ModelRequest, ModelResponse, Provider, RawTurn,
    Role, StopReason, Usage,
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
        let mut builder = self.http.post(&self.url).bearer_auth(&self.config.api_key);
        for (name, value) in &self.config.headers {
            builder = builder.header(*name, value);
        }
        let value = HttpHelpers::post_json(builder, &self.url, &body)
            .await
            .map_err(|err| HttpHelpers::image_error(request, err))?;
        OpenAiMapping::parse_response(&value, provider)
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
        json!({
            "model": model,
            "instructions": system,
            "input": Self::input_items(messages, provider),
            "tools": tools,
            "max_output_tokens": max_tokens,
            "store": false,
            "include": ["reasoning.encrypted_content"],
        })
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
                        .map(Vec::as_slice)
                        .unwrap_or_default()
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
            path: ".connor-state/attachments/t/abc.png".to_string(),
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
