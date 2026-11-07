//! OpenAI Responses API adapter (`POST /v1/responses`), stateless (`store: false`).
//! Reasoning items come back encrypted and are replayed verbatim.

use serde_json::{Value, json};

use super::{
    ContentBlock, HttpHelpers, LlmError, Message, ModelRequest, ModelResponse, Provider, Role,
    StopReason, Usage,
};

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

pub struct OpenAiClient {
    http: reqwest::Client,
    url: String,
    api_key: String,
}

impl OpenAiClient {
    /// Reads `OPENAI_API_KEY`, and `OPENAI_BASE_URL` when set (for proxies).
    pub fn from_env() -> Result<Self, LlmError> {
        let api_key = HttpHelpers::env_key("OPENAI_API_KEY")?;
        let base = std::env::var("OPENAI_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        let url = format!("{}/responses", base.trim_end_matches('/'));
        Ok(Self {
            http: HttpHelpers::client(&url)?,
            url,
            api_key,
        })
    }

    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        let body = OpenAiMapping::request_body(request);
        let builder = self.http.post(&self.url).bearer_auth(&self.api_key);
        let value = HttpHelpers::post_json(builder, &self.url, &body).await?;
        OpenAiMapping::parse_response(&value)
    }
}

struct OpenAiMapping;

impl OpenAiMapping {
    fn request_body(request: &ModelRequest<'_>) -> Value {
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
            "input": Self::input_items(messages),
            "tools": tools,
            "max_output_tokens": max_tokens,
            "store": false,
            "include": ["reasoning.encrypted_content"],
        })
    }

    fn input_items(messages: &[Message]) -> Vec<Value> {
        let mut items = Vec::new();
        for message in messages {
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } => items.push(match message.role {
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
                    }),
                    ContentBlock::ToolUse { id, name, input } => items.push(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": match input {
                            Value::String(raw) => raw.clone(),
                            other => other.to_string(),
                        },
                    })),
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => items.push(json!({
                        "type": "function_call_output",
                        "call_id": tool_use_id,
                        "output": if *is_error {
                            format!("error: {content}")
                        } else {
                            content.clone()
                        },
                    })),
                    ContentBlock::Opaque {
                        provider: Provider::OpenAi,
                        value,
                    } => items.push(value.clone()),
                    ContentBlock::Opaque { .. } => {}
                }
            }
        }
        items
    }

    fn parse_response(value: &Value) -> Result<ModelResponse, LlmError> {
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
                                text: Self::str_field(part, "text"),
                            }),
                            Some("refusal") => refusal = Some(Self::str_field(part, "refusal")),
                            _ => {}
                        }
                    }
                }
                Some("function_call") => {
                    let raw = Self::str_field(item, "arguments");
                    content.push(ContentBlock::ToolUse {
                        id: Self::str_field(item, "call_id"),
                        name: Self::str_field(item, "name"),
                        input: serde_json::from_str(&raw).unwrap_or(Value::String(raw)),
                    });
                }
                _ => content.push(ContentBlock::Opaque {
                    provider: Provider::OpenAi,
                    value: item.clone(),
                }),
            }
        }
        let stop = Self::stop_reason(value, &content, refusal);
        Ok(ModelResponse {
            content,
            stop,
            usage: Self::usage(value),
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

    fn str_field(value: &Value, key: &str) -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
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

    #[test]
    fn request_maps_history_tools_and_replays_reasoning() {
        let reasoning = json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "enc" });
        let messages = vec![
            Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "fix it".to_string(),
                }],
            },
            Message {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::Opaque {
                        provider: Provider::OpenAi,
                        value: reasoning.clone(),
                    },
                    ContentBlock::Opaque {
                        provider: Provider::Anthropic,
                        value: json!({ "type": "thinking" }),
                    },
                    ContentBlock::Text {
                        text: "reading".to_string(),
                    },
                    ContentBlock::ToolUse {
                        id: "call_1".to_string(),
                        name: "read_file".to_string(),
                        input: json!({ "path": "a.rs" }),
                    },
                ],
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".to_string(),
                    content: "no such file".to_string(),
                    is_error: true,
                }],
            },
        ];
        let tools = tools();
        let body = OpenAiMapping::request_body(&ModelRequest {
            model: "gpt-test",
            system: "RULES",
            messages: &messages,
            tools: &tools,
            max_tokens: 1000,
        });
        let expected = json!({
            "model": "gpt-test",
            "instructions": "RULES",
            "input": [
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "fix it" }] },
                reasoning,
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "reading" }] },
                { "type": "function_call", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"a.rs\"}" },
                { "type": "function_call_output", "call_id": "call_1", "output": "error: no such file" },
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
    fn response_with_tool_call_parses_blocks_and_usage() {
        let value = json!({
            "status": "completed",
            "output": [
                { "type": "reasoning", "id": "rs_2", "encrypted_content": "e2" },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "let me look" }] },
                { "type": "function_call", "call_id": "call_9", "name": "read_file", "arguments": "{\"path\":\"b.rs\"}" },
                { "type": "function_call", "call_id": "call_10", "name": "read_file", "arguments": "{bad" },
            ],
            "usage": { "input_tokens": 120, "output_tokens": 30, "input_tokens_details": { "cached_tokens": 100 } },
        });
        let response = OpenAiMapping::parse_response(&value).unwrap();
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 120,
                output_tokens: 30,
                cache_read_tokens: 100,
                cache_write_tokens: 0,
            }
        );
        assert_eq!(
            response.content,
            vec![
                ContentBlock::Opaque {
                    provider: Provider::OpenAi,
                    value: json!({ "type": "reasoning", "id": "rs_2", "encrypted_content": "e2" }),
                },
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
            OpenAiMapping::parse_response(&text_only).unwrap().stop,
            StopReason::EndTurn
        );
        let truncated = json!({ "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" }, "output": [] });
        assert_eq!(
            OpenAiMapping::parse_response(&truncated).unwrap().stop,
            StopReason::MaxTokens
        );
        let refused = json!({ "output": [{ "type": "message", "content": [{ "type": "refusal", "refusal": "no" }] }] });
        assert_eq!(
            OpenAiMapping::parse_response(&refused).unwrap().stop,
            StopReason::Refusal("no".to_string())
        );
    }

    #[test]
    fn response_without_output_is_decode_error() {
        let err = OpenAiMapping::parse_response(&json!({ "error": "x" })).unwrap_err();
        assert!(matches!(err, LlmError::Decode { .. }));
    }
}
