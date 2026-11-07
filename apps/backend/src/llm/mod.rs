//! Provider-neutral model calls for the agent loop.
//!
//! Connor owns the history and sends every request in full (stateless). Each assistant
//! turn keeps the provider's raw items ([`RawTurn`]) and replays them byte-for-byte to the
//! same provider, so thinking/reasoning signatures stay valid. The canonical blocks drive
//! the loop and are used only when the history moves to another provider.

mod anthropic;
mod openai;
mod pool;
mod replay;
mod scripted;
mod settings;
mod structured;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use anthropic::AnthropicClient;
pub use openai::{OpenAiClient, OpenAiConfig};
pub use pool::{ModelChoice, ModelPool};
pub use replay::{RecordedCall, RecordedPrompt, RecordingClient, ReplayClient, ReplayMatcher};
pub use scripted::{RecordedRequest, ScriptedClient};
pub use settings::ModelSettings;
pub use structured::{JsonAskInput, StructuredHelpers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    OpenAi,
    Anthropic,
    /// OpenRouter through its OpenAI-compatible Responses API. Raw turns are tagged
    /// `openrouter`, so they are replayed only to OpenRouter.
    OpenRouter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        /// Parsed arguments. A provider that sent invalid JSON yields `Value::String(raw)`.
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}

/// A provider's assistant output exactly as received: Anthropic `content` blocks or
/// OpenAI `output` items, including thinking/reasoning.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawTurn {
    pub provider: Provider,
    pub items: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
    /// Set on assistant turns. Replayed instead of `content` to the same provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<RawTurn>,
}

impl Message {
    /// The raw items to replay when the request goes to `provider`.
    fn raw_for(&self, provider: Provider) -> Option<&[Value]> {
        self.raw
            .as_ref()
            .filter(|raw| raw.provider == provider)
            .map(|raw| raw.items.as_slice())
    }
}

/// A tool the model may call. `input_schema` is a JSON Schema object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

pub struct ModelRequest<'a> {
    pub model: &'a str,
    /// Rebuilt by the caller on every call. Keep it byte-stable while the rules are
    /// unchanged so provider prompt caches stay warm.
    pub system: &'a str,
    pub messages: &'a [Message],
    /// Fixed for the whole thread.
    pub tools: &'a [ToolSpec],
    pub max_tokens: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    /// The provider declined. The text explains why when the provider gives one.
    Refusal(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Usage {
    /// Adds the tokens of `other` (one more model call).
    pub fn add(&mut self, other: Self) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
    }

    /// Input tokens including cache reads and writes.
    pub fn all_input(self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_write_tokens
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelResponse {
    /// The assistant turn, ready to append to the history (carries its [`RawTurn`]).
    pub message: Message,
    pub stop: StopReason,
    pub usage: Usage,
    /// Things the provider changed or reported about the request, e.g. dropped thinking
    /// or a fallback model that served the turn.
    pub notices: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("invalid model settings: {reason}")]
    Config { reason: String },
    #[error("environment variable `{var}` is not set")]
    MissingKey { var: &'static str },
    #[error("request to {url} failed: {reason}")]
    Transport { url: String, reason: String },
    #[error("{url} returned HTTP {status}: {body}")]
    Http {
        url: String,
        status: u16,
        body: String,
    },
    #[error("cannot decode provider response: {reason}")]
    Decode { reason: String },
    /// A replayed request does not match its recording, or the recording ran out.
    #[error("replay mismatch: {reason}")]
    Replay { reason: String },
}

/// The model clients Connor can drive. An enum, not a trait object, so calls stay
/// plain `async fn` and the provider is chosen at runtime.
pub enum ModelClient {
    OpenAi(OpenAiClient),
    Anthropic(AnthropicClient),
    Scripted(ScriptedClient),
    /// Plays back a folder written by [`RecordingClient`] (`CONNOR_REPLAY`).
    Replay(ReplayClient),
    /// Wraps another client and writes each call to a folder (`CONNOR_RECORD`).
    Recording(RecordingClient),
}

impl ModelClient {
    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        match self {
            Self::OpenAi(client) => client.complete(request).await,
            Self::Anthropic(client) => client.complete(request).await,
            Self::Scripted(client) => client.complete(request),
            Self::Replay(client) => client.complete(request),
            Self::Recording(client) => client.complete(request).await,
        }
    }

    /// Wraps `self` in a [`RecordingClient`] when `CONNOR_RECORD=<dir>` is set.
    pub fn record_from_env(self) -> Result<Self, LlmError> {
        match std::env::var("CONNOR_RECORD")
            .ok()
            .filter(|v| !v.trim().is_empty())
        {
            Some(dir) => {
                RecordingClient::new(self, std::path::Path::new(&dir)).map(Self::Recording)
            }
            None => Ok(self),
        }
    }
}

/// Shared HTTP plumbing for the adapters.
pub(crate) struct HttpHelpers;

impl HttpHelpers {
    /// Request timeout. Long agent turns on large models can take minutes.
    const TIMEOUT: std::time::Duration = std::time::Duration::from_mins(10);

    pub(crate) fn client(url: &str) -> Result<reqwest::Client, LlmError> {
        reqwest::Client::builder()
            .timeout(Self::TIMEOUT)
            .build()
            .map_err(|err| LlmError::Transport {
                url: url.to_string(),
                reason: err.to_string(),
            })
    }

    pub(crate) fn env_key(var: &'static str) -> Result<String, LlmError> {
        std::env::var(var)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or(LlmError::MissingKey { var })
    }

    pub(crate) fn base_url(var: &str, default: &str) -> String {
        std::env::var(var)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| default.to_string())
            .trim_end_matches('/')
            .to_string()
    }

    pub(crate) fn str_field(value: &Value, key: &str) -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// Sends a JSON POST and returns the JSON body, mapping non-2xx to [`LlmError::Http`].
    pub(crate) async fn post_json(
        request: reqwest::RequestBuilder,
        url: &str,
        body: &Value,
    ) -> Result<Value, LlmError> {
        let response = request
            .json(body)
            .send()
            .await
            .map_err(|err| LlmError::Transport {
                url: url.to_string(),
                reason: err.to_string(),
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|err| LlmError::Transport {
            url: url.to_string(),
            reason: err.to_string(),
        })?;
        if !status.is_success() {
            return Err(LlmError::Http {
                url: url.to_string(),
                status: status.as_u16(),
                body: text,
            });
        }
        serde_json::from_str(&text).map_err(|err| LlmError::Decode {
            reason: format!("{err}: {text}"),
        })
    }
}
