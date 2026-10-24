//! Caller output-limit parsing for the OpenAI and Anthropic facades.
//!
//! Limits are validated here, archived with the attempt for
//! reproducibility, and forwarded as `max_output_tokens` for the provider
//! to enforce with its own token accounting (verified live 2026-10-03:
//! the provider stops with `incomplete/max_output_tokens`, reasoning
//! tokens included).

use serde_json::Value;

use crate::CompatError;

/// One validated caller output limit.
pub struct OutputLimit {
    /// The requested cap, in output tokens.
    pub value: u32,
    /// The request field it came from (for logs and archives).
    pub field: &'static str,
}

/// Chat Completions `max_completion_tokens` / legacy `max_tokens`.
///
/// `max_completion_tokens` wins when both are present: it supersedes the
/// deprecated `max_tokens` alias.
pub fn chat_output_limit(body: &Value) -> Result<Option<OutputLimit>, CompatError> {
    if let Some(limit) = positive_limit(body, "max_completion_tokens")? {
        return Ok(Some(limit));
    }
    positive_limit(body, "max_tokens")
}

/// Legacy Completions `max_tokens` (`max_completion_tokens` accepted too,
/// since the translator copies both into the chat shape).
pub fn completions_output_limit(body: &Value) -> Result<Option<OutputLimit>, CompatError> {
    chat_output_limit(body)
}

/// Responses `max_output_tokens`.
pub fn responses_output_limit(body: &Value) -> Result<Option<OutputLimit>, CompatError> {
    positive_limit(body, "max_output_tokens")
}

/// Anthropic Messages `max_tokens`, which Claude Code always sends. Required
/// by the Anthropic spec, so a missing value is a bad request.
pub fn anthropic_output_limit(body: &Value) -> Result<OutputLimit, CompatError> {
    positive_limit(body, "max_tokens")?
        .ok_or_else(|| CompatError::InvalidRequest("max_tokens required".to_string()))
}

fn positive_limit(body: &Value, field: &'static str) -> Result<Option<OutputLimit>, CompatError> {
    let Some(raw) = body.get(field) else {
        return Ok(None);
    };
    let value = raw
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0);
    match value {
        Some(value) => Ok(Some(OutputLimit { value, field })),
        None => Err(CompatError::InvalidRequest(format!(
            "{field} must be a positive integer"
        ))),
    }
}
