//! OpenAI Responses API adapter (`POST /v1/responses`), stateless (`store: false`).
//! Output items (including encrypted reasoning) are replayed verbatim as input items.

use serde_json::{Value, json};

use super::{
    ContentBlock, HttpHelpers, LlmError, Message, ModelRequest, ModelResponse, Provider, RawTurn,
    Role, StopReason, Usage,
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
        let url = format!(
            "{}/responses",
            HttpHelpers::base_url("OPENAI_BASE_URL", DEFAULT_BASE_URL)
        );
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
            if let Some(raw) = message.raw_for(Provider::OpenAi) {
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
        }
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
                    provider: Provider::OpenAi,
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
        let response = OpenAiMapping::parse_response(&value).unwrap();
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
