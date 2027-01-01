//! Provider-neutral model calls for the agent loop.
//!
//! Connor owns the history and sends every request in full (stateless). Each assistant
//! turn keeps the provider's raw items ([`RawTurn`]) and replays them byte-for-byte to the
//! same provider, so thinking/reasoning signatures stay valid. The canonical blocks drive
//! the loop and are used only when the history moves to another provider.

mod accounts;
mod adapter_version;
mod anthropic;
mod catalog;
mod child_keys;
mod default_provider;
mod instances;
mod limits;
mod models;
mod one_shot;
mod openai;
mod opencode;
mod pool;
mod prices;
mod providers_view;
mod quota;
mod replay;
mod retry;
mod scripted;
mod settings;
mod sse;
mod structured;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use retry::{RetryHelpers, RetryPolicy};

pub use accounts::{ApiAccount, InstanceKeyState};
pub use anthropic::AnthropicClient;
pub use catalog::{CATALOG_TTL_MS, CatalogCache, CatalogEntry, CatalogModel, ModelCatalog};
pub use child_keys::ProviderKeys;
pub use default_provider::DefaultProvider;
pub use instances::{
    ApiInstance, CliLaunch, InstanceConfig, InstanceDriver, InstanceHost, InstanceStatus,
    PROVIDERS_FILE_ENV, ProviderInstance, ProviderInstances, SystemHost,
};
pub use limits::RateLimit;
pub use models::{AgentModelOption, AgentModels};
pub use one_shot::{OneShotClient, OneShotFn, OneShotFuture};
pub use openai::{OpenAiClient, OpenAiConfig};
pub use opencode::OpenCodeApprovals;
pub use pool::{ModelChoice, ModelPool, ProviderKeyState};
pub use prices::{CostEstimate, ModelPrice, PRICES_AS_OF, PRICES_KEY, PriceRow, PriceTable};
pub use providers_view::{KEY_NOTE, ProviderView, ProvidersView};
pub use quota::{CLAUDE_RATE_LIMIT_META, CliQuota, CliQuotas, QuotaWindow};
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
    /// An image the user attached. The thread log keeps only the reference; the bytes
    /// live in the attachment file and are loaded before a request.
    Image(ImageRef),
}

/// An attached image: `attachments/<thread>/<sha256>.<ext>` in the main
/// repo tree. `data` (base64) is filled from the file before a model call; it is never
/// saved. An adapter sends a short text note instead when `data` is missing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    /// Repo-relative path of the attachment file.
    pub path: String,
    /// Hex SHA-256 of the file bytes.
    pub sha256: String,
    /// The file name the user gave (paste: `image.png`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// File size in bytes.
    #[serde(default)]
    pub bytes: u64,
    /// Base64 of the file, loaded before a request. Not saved.
    #[serde(skip)]
    pub data: Option<std::sync::Arc<str>>,
}

impl ImageRef {
    /// `[image: name, 640x480]`, for transcripts and compaction (no bytes).
    pub fn label(&self) -> String {
        let name = self.name.as_deref().unwrap_or(&self.sha256);
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!("[image: {name}, {w}x{h}]"),
            _ => format!("[image: {name}]"),
        }
    }

    /// The note an adapter sends when the bytes could not be loaded.
    fn missing_note(&self) -> String {
        format!("{} (the attachment file is missing)", self.label())
    }
}

/// A provider's assistant output exactly as received: Anthropic `content` blocks or
/// OpenAI `output` items, including thinking/reasoning.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawTurn {
    pub provider: Provider,
    pub items: Vec<Value>,
}

impl RawTurn {
    /// The readable reasoning of the turn: Anthropic `thinking` text, or OpenAI
    /// `reasoning` summaries and reasoning text. Encrypted reasoning cannot be read, so a
    /// turn with only that has none.
    pub fn reasoning_text(&self) -> Option<String> {
        let texts = |list: Option<&Value>| -> Vec<String> {
            list.and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        };
        let parts: Vec<String> = self
            .items
            .iter()
            .flat_map(|item| match item.get("type").and_then(Value::as_str) {
                Some("thinking") => item
                    .get("thinking")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .into_iter()
                    .collect(),
                Some("reasoning") => {
                    let mut out = texts(item.get("summary"));
                    out.extend(texts(item.get("content")));
                    out
                }
                _ => Vec::new(),
            })
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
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
    /// Output tokens of this call. `0` = only the model's own maximum.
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

    /// Input tokens including cache reads and writes, each counted once. `provider` is the
    /// one that reported them (see [`Self::fresh_input`]).
    pub fn all_input(self, provider: Option<Provider>) -> u64 {
        self.fresh_input(provider) + self.cache_read_tokens + self.cache_write_tokens
    }

    /// Input tokens that were not read from the cache. Anthropic counts cache reads and
    /// writes apart from `input_tokens`; the Responses API (OpenAI, OpenRouter) counts
    /// cached tokens inside it. An unknown provider is read as Anthropic.
    pub(crate) fn fresh_input(self, provider: Option<Provider>) -> u64 {
        match provider {
            Some(Provider::OpenAi | Provider::OpenRouter) => {
                self.input_tokens.saturating_sub(self.cache_read_tokens)
            }
            Some(Provider::Anthropic) | None => self.input_tokens,
        }
    }
}

/// How fast the model answers: the output tokens of the timed calls and the time those
/// calls took, from the request to the full answer (the wait for the first token and
/// retries included).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpeed {
    pub output_tokens: u64,
    pub millis: u64,
}

impl ModelSpeed {
    /// Adds one call.
    pub fn add(&mut self, output_tokens: u64, millis: u64) {
        self.output_tokens += output_tokens;
        self.millis += millis;
    }

    /// The average output tokens per second; `None` before a timed call.
    pub fn per_second(self) -> Option<f64> {
        (self.output_tokens > 0 && self.millis > 0)
            .then_some(self.output_tokens as f64 * 1_000.0 / self.millis as f64)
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

/// A piece of a reply while it streams. For display only: the reply the loop uses and
/// saves is the [`ModelResponse`] at the end of the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelDelta {
    Text(String),
    /// Thinking or reasoning text, when the provider shows it.
    Reasoning(String),
    /// The stream broke and the call starts again: the pieces sent so far are void.
    Reset,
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
    /// The provider refused the call because a rate limit or quota was hit.
    #[error("{url}: {limit}")]
    RateLimited { url: String, limit: RateLimit },
    #[error("cannot decode provider response: {reason}")]
    Decode { reason: String },
    /// A replayed request does not match its recording, or the recording ran out.
    #[error("replay mismatch: {reason}")]
    Replay { reason: String },
    /// The provider refused a request that carries images (e.g. the model has no vision).
    #[error(
        "model `{model}` did not accept the attached image(s): {body}. Use a model with image input, or send the message without images."
    )]
    ImageRejected { model: String, body: String },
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
    /// One-shot structured asks through a text function (a CLI instance); no tools.
    OneShot(OneShotClient),
}

impl ModelClient {
    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        match self {
            Self::OpenAi(client) => client.complete(request).await,
            Self::Anthropic(client) => client.complete(request).await,
            Self::Scripted(client) => client.complete(request),
            Self::Replay(client) => client.complete(request),
            Self::Recording(client) => client.complete(request).await,
            Self::OneShot(client) => client.complete(request).await,
        }
    }

    /// [`Self::complete`] with the reply streamed: `on_delta` gets the text and reasoning
    /// pieces as they arrive. The response is the same as without a stream. A scripted
    /// client sends the pieces it was given; a replay sends none.
    pub async fn stream(
        &self,
        request: &ModelRequest<'_>,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<ModelResponse, LlmError> {
        match self {
            Self::OpenAi(client) => client.stream(request, on_delta).await,
            Self::Anthropic(client) => client.stream(request, on_delta).await,
            Self::Scripted(client) => client.stream(request, on_delta),
            Self::Replay(client) => client.complete(request),
            Self::Recording(client) => client.stream(request, on_delta).await,
            Self::OneShot(client) => client.complete(request).await,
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
    /// Request timeout. Long agent turns on large models can take minutes. A stream may go
    /// on for [`Self::STREAM_TIMEOUT`]; this is then the longest silence.
    const TIMEOUT: std::time::Duration = std::time::Duration::from_mins(10);
    pub(crate) const STREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_hours(1);
    /// A host that does not accept a connection in this time is treated as down.
    const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

    pub(crate) fn client(url: &str) -> Result<reqwest::Client, LlmError> {
        reqwest::Client::builder()
            .timeout(Self::TIMEOUT)
            .read_timeout(Self::TIMEOUT)
            .connect_timeout(Self::CONNECT_TIMEOUT)
            .build()
            .map_err(|err| LlmError::Transport {
                url: url.to_string(),
                reason: err.to_string(),
            })
    }

    pub(crate) fn str_field(value: &Value, key: &str) -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// Turns a 4xx reply about images into [`LlmError::ImageRejected`] when the request
    /// carries an image; other errors are returned unchanged.
    pub(crate) fn image_error(request: &ModelRequest<'_>, err: LlmError) -> LlmError {
        let has_image = request.messages.iter().any(|m| {
            m.content
                .iter()
                .any(|b| matches!(b, ContentBlock::Image(_)))
        });
        match err {
            LlmError::Http { status, body, .. }
                if has_image
                    && (400..500).contains(&status)
                    && status != 401
                    && status != 429
                    && body.to_ascii_lowercase().contains("image") =>
            {
                LlmError::ImageRejected {
                    model: request.model.to_string(),
                    body,
                }
            }
            other => other,
        }
    }

    /// Sends a JSON POST with bounded retries and returns the JSON body. A non-2xx reply
    /// that is not retried, or is the last try, becomes [`LlmError::Http`].
    pub(crate) async fn post_json(
        request: reqwest::RequestBuilder,
        url: &str,
        body: &Value,
    ) -> Result<Value, LlmError> {
        Self::post_json_with(request, url, body, &RetryPolicy::STANDARD).await
    }

    async fn post_json_with(
        request: reqwest::RequestBuilder,
        url: &str,
        body: &Value,
        policy: &RetryPolicy,
    ) -> Result<Value, LlmError> {
        let text = RetryHelpers::send(request.json(body), url, policy).await?;
        Self::decode(url, &text)
    }

    /// The JSON body of a 2xx reply; a rate limit named in it is an error.
    pub(crate) fn decode(url: &str, text: &str) -> Result<Value, LlmError> {
        let value: Value = serde_json::from_str(text).map_err(|err| LlmError::Decode {
            reason: format!("{err}: {text}"),
        })?;
        match RateLimit::from_json(&value, std::time::SystemTime::now()) {
            Some(limit) => Err(LlmError::RateLimited {
                url: url.to_string(),
                limit,
            }),
            None => Ok(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_text_reads_thinking_and_summaries_not_encrypted() {
        use serde_json::json;
        let anthropic = RawTurn {
            provider: Provider::Anthropic,
            items: vec![
                json!({ "type": "thinking", "thinking": "Look at a.rs first.", "signature": "sig" }),
                json!({ "type": "text", "text": "Done." }),
            ],
        };
        assert_eq!(
            anthropic.reasoning_text().as_deref(),
            Some("Look at a.rs first.")
        );
        let openai = RawTurn {
            provider: Provider::OpenAi,
            items: vec![json!({ "type": "reasoning", "encrypted_content": "e",
                "summary": [{ "type": "summary_text", "text": "Plan." }, { "type": "summary_text", "text": "Read." }] })],
        };
        assert_eq!(openai.reasoning_text().as_deref(), Some("Plan.\n\nRead."));
        let hidden = RawTurn {
            provider: Provider::OpenAi,
            items: vec![json!({ "type": "reasoning", "encrypted_content": "e", "summary": [] })],
        };
        assert_eq!(hidden.reasoning_text(), None);
    }

    fn request_with(content: Vec<ContentBlock>) -> Vec<Message> {
        vec![Message {
            role: Role::User,
            content,
            raw: None,
        }]
    }

    #[test]
    fn image_rejections_are_named() {
        let image = ContentBlock::Image(ImageRef {
            media_type: "image/png".to_string(),
            path: "attachments/t/a.png".to_string(),
            sha256: "a".to_string(),
            name: Some("shot.png".to_string()),
            width: None,
            height: None,
            bytes: 1,
            data: None,
        });
        let http = |status: u16, body: &str| LlmError::Http {
            url: "u".to_string(),
            status,
            body: body.to_string(),
        };
        let with_image = request_with(vec![image]);
        let request = ModelRequest {
            model: "text-only",
            system: "",
            messages: &with_image,
            tools: &[],
            max_tokens: 1,
        };
        let err = HttpHelpers::image_error(&request, http(400, "Image input is not supported"));
        assert!(matches!(err, LlmError::ImageRejected { .. }), "{err}");
        assert!(
            err.to_string()
                .starts_with("model `text-only` did not accept the attached image(s)")
        );
        let other = HttpHelpers::image_error(&request, http(429, "image rate limit"));
        assert!(matches!(other, LlmError::Http { .. }));
        let text_only = request_with(vec![ContentBlock::Text {
            text: "hi".to_string(),
        }]);
        let plain = ModelRequest {
            messages: &text_only,
            ..request
        };
        let err = HttpHelpers::image_error(&plain, http(400, "image"));
        assert!(matches!(err, LlmError::Http { .. }));
    }
}
