use super::{AnthropicClient, LlmError, ModelClient, OpenAiClient, Provider, ReplayClient};

/// Which provider and model to use. Shared by `connor chat` and the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSettings {
    pub provider: Provider,
    pub model: String,
    /// Anthropic `output_config.effort`; ignored by OpenAI.
    pub effort: String,
}

impl ModelSettings {
    pub const DEFAULT_ANTHROPIC_MODEL: &'static str = "claude-opus-5-5";
    pub const DEFAULT_EFFORT: &'static str = "high";

    /// `model` is required for OpenAI; Anthropic defaults to [`Self::DEFAULT_ANTHROPIC_MODEL`].
    pub fn new(provider: Provider, model: Option<String>, effort: &str) -> Result<Self, LlmError> {
        let model = match (provider, model.filter(|m| !m.trim().is_empty())) {
            (_, Some(model)) => model,
            (Provider::Anthropic, None) => Self::DEFAULT_ANTHROPIC_MODEL.to_string(),
            (Provider::OpenAi, None) => {
                return Err(LlmError::Config {
                    reason: "a model is required for the openai provider".to_string(),
                });
            }
        };
        Ok(Self {
            provider,
            model,
            effort: effort.to_string(),
        })
    }

    /// Reads `CONNOR_PROVIDER` (anthropic|openai, default anthropic), `CONNOR_MODEL`, and
    /// `CONNOR_EFFORT` (default high).
    pub fn from_env() -> Result<Self, LlmError> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let provider = match var("CONNOR_PROVIDER") {
            None => Provider::Anthropic,
            Some(raw) => Provider::parse(&raw).ok_or_else(|| LlmError::Config {
                reason: format!("CONNOR_PROVIDER `{raw}` is not `anthropic` or `openai`"),
            })?,
        };
        let effort = var("CONNOR_EFFORT").unwrap_or_else(|| Self::DEFAULT_EFFORT.to_string());
        Self::new(provider, var("CONNOR_MODEL"), &effort)
    }

    /// Builds the client. Fails when the provider's API key is not set.
    ///
    /// `CONNOR_REPLAY=<dir>` replaces the provider with a [`ReplayClient`] for that
    /// recording (no key, no network). `CONNOR_RECORD=<dir>` writes every call to `dir`.
    pub fn client(&self) -> Result<ModelClient, LlmError> {
        let replay = std::env::var("CONNOR_REPLAY")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let client = match (replay, self.provider) {
            (Some(dir), _) => {
                ReplayClient::load(std::path::Path::new(&dir)).map(ModelClient::Replay)
            }
            (None, Provider::OpenAi) => OpenAiClient::from_env().map(ModelClient::OpenAi),
            (None, Provider::Anthropic) => {
                AnthropicClient::from_env(&self.effort).map(ModelClient::Anthropic)
            }
        }?;
        client.record_from_env()
    }

    /// `anthropic claude-opus-5-5`.
    pub fn label(&self) -> String {
        format!("{} {}", self.provider.as_str(), self.model)
    }
}

impl Provider {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_validation() {
        let s = ModelSettings::new(Provider::Anthropic, None, "high").unwrap();
        assert_eq!(s.model, "claude-opus-5-5");
        assert_eq!(s.label(), "anthropic claude-opus-5-5");
        let s = ModelSettings::new(Provider::OpenAi, Some("gpt-x".to_string()), "low").unwrap();
        assert_eq!(s.label(), "openai gpt-x");
        assert!(matches!(
            ModelSettings::new(Provider::OpenAi, Some(" ".to_string()), "low"),
            Err(LlmError::Config { .. })
        ));
        assert_eq!(Provider::parse(" OpenAI "), Some(Provider::OpenAi));
        assert_eq!(Provider::parse("gemini"), None);
    }
}
