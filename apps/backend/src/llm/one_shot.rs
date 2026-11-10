//! A client for one-shot structured asks (review, `/init`, `/bisect`, refresh) that
//! answers through a text-in, text-out function: a CLI instance's read-only ACP turn
//! (`acp::client::CliOneShot`). The request becomes one prompt; the reply text becomes
//! the assistant message, so [`super::StructuredHelpers`] reads it as it reads any model.
//! A request with tools is refused: this client never runs an agent loop.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::{
    ContentBlock, LlmError, Message, ModelRequest, ModelResponse, Role, StopReason, Usage,
};

/// The answer of one prompt, or why there is none.
pub type OneShotFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// Sends one prompt and returns the reply text.
pub type OneShotFn = dyn Fn(String) -> OneShotFuture + Send + Sync;

pub struct OneShotClient {
    /// Names the source in errors (`cli:claude`).
    label: String,
    ask: Arc<OneShotFn>,
}

impl OneShotClient {
    pub fn new(label: impl Into<String>, ask: Arc<OneShotFn>) -> Self {
        Self {
            label: label.into(),
            ask,
        }
    }

    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        if !request.tools.is_empty() {
            return Err(LlmError::Config {
                reason: format!(
                    "{} answers one-shot asks only; it does not run tools",
                    self.label
                ),
            });
        }
        let text =
            (self.ask)(Self::prompt(request))
                .await
                .map_err(|reason| LlmError::Transport {
                    url: self.label.clone(),
                    reason,
                })?;
        Ok(ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text { text }],
                raw: None,
            },
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            notices: Vec::new(),
        })
    }

    /// The system text, then each message's text. Earlier turns (a repair retry) are
    /// labelled, so the agent sees its last reply and the correction.
    pub fn prompt(request: &ModelRequest<'_>) -> String {
        let mut out = String::from(
            "Answer from this message alone. Do not use tools, do not read or change files, and do not run commands.\n\n",
        );
        if !request.system.trim().is_empty() {
            out.push_str(request.system.trim());
            out.push_str("\n\n");
        }
        let labelled = request.messages.len() > 1;
        for message in request.messages {
            let text: Vec<&str> = message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            if labelled {
                out.push_str(match message.role {
                    Role::User => "[user]\n",
                    Role::Assistant => "[your earlier reply]\n",
                });
            }
            out.push_str(&text.join("\n"));
            out.push_str("\n\n");
        }
        out.trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        }
    }

    fn client(reply: Result<&'static str, &'static str>) -> OneShotClient {
        OneShotClient::new(
            "cli:test",
            Arc::new(move |prompt: String| {
                Box::pin(async move {
                    assert!(prompt.contains("Do not use tools"), "{prompt}");
                    reply.map(str::to_string).map_err(str::to_string)
                }) as OneShotFuture
            }),
        )
    }

    #[tokio::test]
    async fn a_reply_becomes_the_assistant_text_and_tools_are_refused() {
        let messages = [user("q")];
        let request = |tools: &'static [super::super::ToolSpec]| ModelRequest {
            model: "m",
            system: "sys",
            messages: &messages,
            tools,
            max_tokens: 10,
        };
        let response = client(Ok("{}")).complete(&request(&[])).await.unwrap();
        assert_eq!(
            response.message.content,
            vec![ContentBlock::Text {
                text: "{}".to_string()
            }]
        );
        let err = client(Err("timed out"))
            .complete(&request(&[]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        let tools = Box::leak(Box::new([super::super::ToolSpec {
            name: "t".into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }]));
        assert!(client(Ok("{}")).complete(&request(tools)).await.is_err());
    }

    #[test]
    fn a_retry_prompt_labels_the_turns() {
        let mut reply = user("not json");
        reply.role = Role::Assistant;
        let messages = [user("ask"), reply, user("fix it")];
        let prompt = OneShotClient::prompt(&ModelRequest {
            model: "m",
            system: "sys",
            messages: &messages,
            tools: &[],
            max_tokens: 10,
        });
        assert!(
            prompt
                .contains("sys\n\n[user]\nask\n\n[your earlier reply]\nnot json\n\n[user]\nfix it"),
            "{prompt}"
        );
    }
}
