//! One-shot model calls that must return a JSON object (review items, node proposals).
//! Provider-agnostic: a JSON-only instruction, tolerant extraction, one repair retry.

use serde_json::Value;

use super::{ContentBlock, LlmError, Message, ModelClient, ModelRequest, Role, Usage};

pub struct JsonAskInput<'a> {
    pub client: &'a ModelClient,
    pub model: &'a str,
    pub system: &'a str,
    pub user: &'a str,
    /// JSON Schema of the expected object. Its top-level `required` keys are checked.
    pub schema: &'a Value,
    pub max_tokens: u32,
}

pub struct StructuredHelpers;

impl StructuredHelpers {
    pub async fn ask_json(input: &JsonAskInput<'_>) -> Result<Value, LlmError> {
        Self::ask_json_counted(input).await.map(|(value, _)| value)
    }

    /// [`Self::ask_json`] with the tokens of every attempt, as the provider reported them.
    pub async fn ask_json_counted(input: &JsonAskInput<'_>) -> Result<(Value, Usage), LlmError> {
        let JsonAskInput {
            client,
            model,
            system,
            user,
            schema,
            max_tokens,
        } = *input;
        let mut messages = vec![Self::user(format!(
            "{user}\n\nReply with ONLY a JSON object that matches this JSON Schema. No prose, no code fences.\n{schema}"
        ))];
        let mut last_error = String::new();
        let mut usage = Usage::default();
        for _ in 0..2 {
            let response = client
                // Streamed: a long answer must not run into the timeout of a plain call.
                .stream(
                    &ModelRequest {
                        model,
                        system,
                        messages: &messages,
                        tools: &[],
                        max_tokens,
                    },
                    &mut |_| {},
                )
                .await?;
            usage.add(response.usage);
            let text = Self::text(&response.message);
            match Self::extract_object(&text).and_then(|value| Self::check_required(value, schema))
            {
                Ok(value) => return Ok((value, usage)),
                Err(reason) => last_error = reason,
            }
            messages.push(response.message);
            messages.push(Self::user(format!(
                "That reply was not usable: {last_error}. Reply with ONLY the JSON object."
            )));
        }
        Err(LlmError::Decode {
            reason: format!("model did not return a valid JSON object: {last_error}"),
        })
    }

    /// The first JSON object in `raw`: plain, fenced, or surrounded by prose.
    pub fn extract_object(raw: &str) -> Result<Value, String> {
        let cleaned = raw
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        let parsed = serde_json::from_str::<Value>(cleaned).ok().or_else(|| {
            let (start, end) = (cleaned.find('{')?, cleaned.rfind('}')?);
            (start < end)
                .then(|| serde_json::from_str::<Value>(&cleaned[start..=end]).ok())
                .flatten()
        });
        match parsed {
            Some(value) if value.is_object() => Ok(value),
            Some(_) => Err("the JSON is not an object".to_string()),
            None => Err("no JSON object found".to_string()),
        }
    }

    fn check_required(value: Value, schema: &Value) -> Result<Value, String> {
        let missing: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map_or_default(Vec::as_slice)
            .iter()
            .filter_map(Value::as_str)
            .filter(|key| value.get(*key).is_none())
            .collect();
        if missing.is_empty() {
            Ok(value)
        } else {
            Err(format!("missing required keys: {}", missing.join(", ")))
        }
    }

    fn text(message: &Message) -> String {
        message
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn user(text: String) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text }],
            raw: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::llm::{ModelResponse, ScriptedClient, StopReason, Usage};

    fn reply(text: &str) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                raw: None,
            },
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    async fn ask(replies: &[&str]) -> (Result<Value, LlmError>, usize) {
        let client = ModelClient::Scripted(ScriptedClient::new(
            replies.iter().map(|r| reply(r)).collect(),
        ));
        let schema = json!({ "type": "object", "required": ["items"] });
        let result = StructuredHelpers::ask_json(&JsonAskInput {
            client: &client,
            model: "m",
            system: "S",
            user: "make items",
            schema: &schema,
            max_tokens: 100,
        })
        .await;
        let ModelClient::Scripted(scripted) = &client else {
            unreachable!()
        };
        (result, scripted.requests().len())
    }

    #[tokio::test]
    async fn plain_and_fenced_json_parse_first_time() {
        let (value, calls) = ask(&["{\"items\": [1]}"]).await;
        assert_eq!(value.unwrap(), json!({ "items": [1] }));
        assert_eq!(calls, 1);
        let (value, _) = ask(&["Here:\n```json\n{\"items\": []}\n```"]).await;
        assert_eq!(value.unwrap(), json!({ "items": [] }));
    }

    #[tokio::test]
    async fn invalid_reply_gets_one_repair_retry() {
        let (value, calls) = ask(&["sorry, no", "{\"items\": [2]}"]).await;
        assert_eq!(value.unwrap(), json!({ "items": [2] }));
        assert_eq!(calls, 2);
    }

    #[tokio::test]
    async fn missing_required_key_fails_after_retry() {
        let (value, calls) = ask(&["{\"other\": 1}", "{\"other\": 2}"]).await;
        let err = value.unwrap_err().to_string();
        assert!(err.contains("missing required keys: items"), "{err}");
        assert_eq!(calls, 2);
    }

    #[test]
    fn extract_rejects_non_objects() {
        assert!(StructuredHelpers::extract_object("[1,2]").is_err());
        assert!(StructuredHelpers::extract_object("text {\"a\":1} text").is_ok());
    }
}
