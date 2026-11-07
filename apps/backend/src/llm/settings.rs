use super::{AnthropicClient, LlmError, ModelClient, OpenAiClient, Provider};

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

    /// Builds the client. Fails when the provider's API key is not set.
    pub fn client(&self) -> Result<ModelClient, LlmError> {
        match self.provider {
            Provider::OpenAi => OpenAiClient::from_env().map(ModelClient::OpenAi),
            Provider::Anthropic => {
                AnthropicClient::from_env(&self.effort).map(ModelClient::Anthropic)
            }
        }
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
