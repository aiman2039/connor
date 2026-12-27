use super::{
    AnthropicClient, DefaultProvider, LlmError, ModelClient, OpenAiClient, OpenAiConfig, Provider,
    ReplayClient,
};

/// Which provider and model to use. Shared by `connor chat` and `connor tui`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSettings {
    pub provider: Provider,
    pub model: String,
    /// Anthropic `output_config.effort`; ignored by OpenAI and OpenRouter.
    pub effort: String,
}

impl ModelSettings {
    pub const DEFAULT_ANTHROPIC_MODEL: &'static str = "claude-opus-5-5";
    pub const DEFAULT_EFFORT: &'static str = "high";
    /// Effort levels Anthropic accepts, lowest first.
    pub const EFFORTS: [&'static str; 5] = ["low", "medium", "high", "xhigh", "max"];

    /// A valid effort level for `provider`, lowercased. Fails for an unknown level or a
    /// provider that has no effort setting.
    pub fn check_effort(provider: Provider, raw: &str) -> Result<String, LlmError> {
        let effort = raw.trim().to_ascii_lowercase();
        if !Self::EFFORTS.contains(&effort.as_str()) {
            return Err(LlmError::Config {
                reason: format!(
                    "effort `{}` is not one of {}",
                    raw.trim(),
                    Self::EFFORTS.join(", ")
                ),
            });
        }
        if !provider.supports_effort() {
            return Err(LlmError::Config {
                reason: format!(
                    "the {} provider has no reasoning effort setting",
                    provider.as_str()
                ),
            });
        }
        Ok(effort)
    }

    /// `model` is required for OpenAI and OpenRouter; Anthropic defaults to
    /// [`Self::DEFAULT_ANTHROPIC_MODEL`].
    pub fn new(provider: Provider, model: Option<String>, effort: &str) -> Result<Self, LlmError> {
        let model = match (provider, model.filter(|m| !m.trim().is_empty())) {
            (_, Some(model)) => model.trim().to_string(),
            (Provider::Anthropic, None) => Self::DEFAULT_ANTHROPIC_MODEL.to_string(),
            (Provider::OpenAi | Provider::OpenRouter, None) => {
                return Err(LlmError::Config {
                    reason: format!("a model is required for the {} provider", provider.as_str()),
                });
            }
        };
        Ok(Self {
            provider,
            model,
            effort: effort.to_string(),
        })
    }

    /// Reads `CONNOR_PROVIDER` (anthropic|openai|openrouter, default anthropic),
    /// `CONNOR_MODEL`, and `CONNOR_EFFORT` (default high), each through the layered
    /// settings (`model.provider`, `model.name`, `model.effort`).
    pub fn from_env() -> Result<Self, LlmError> {
        Self::from_vars(&crate::config::LayeredSettings::var)
    }

    /// [`Self::from_env`] with `var` reading one variable; empty counts as unset.
    pub fn from_vars(var: &dyn Fn(&str) -> Option<String>) -> Result<Self, LlmError> {
        Self::new(
            Self::env_provider(var)?,
            Self::env_model(var),
            &Self::env_effort(var),
        )
    }

    /// `CONNOR_PROVIDER`, default Anthropic. Fails for an unknown provider and for a named
    /// instance (`openrouter:work`, `cli:<id>`): that one has no client of the provider's
    /// own key; read it with [`DefaultProvider::from_vars`].
    pub fn env_provider(var: &dyn Fn(&str) -> Option<String>) -> Result<Provider, LlmError> {
        match DefaultProvider::from_vars(var)? {
            DefaultProvider::Api(account) if account.instance.is_none() => Ok(account.provider),
            named => Err(LlmError::Config {
                reason: format!(
                    "model.provider `{}` is a provider instance; threads start on it, but it has no client of a provider's own key",
                    named.label()
                ),
            }),
        }
    }

    /// `CONNOR_MODEL`, when set.
    pub fn env_model(var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        Self::read(var, "CONNOR_MODEL")
    }

    /// `CONNOR_EFFORT`, else [`Self::DEFAULT_EFFORT`].
    pub fn env_effort(var: &dyn Fn(&str) -> Option<String>) -> String {
        Self::read(var, "CONNOR_EFFORT").unwrap_or_else(|| Self::DEFAULT_EFFORT.to_string())
    }

    /// One variable; empty counts as unset.
    fn read(var: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
        var(name).filter(|v| !v.trim().is_empty())
    }

    /// Builds the client. Fails when the provider's API key is not set.
    ///
    /// `CONNOR_REPLAY=<dir>` replaces the provider with a [`ReplayClient`] for that
    /// recording (no key, no network). `CONNOR_RECORD=<dir>` writes every call to `dir`.
    pub fn client(&self) -> Result<ModelClient, LlmError> {
        Self::provider_client(self.provider, &self.effort)
    }

    /// The client for `provider` from the environment (see [`Self::client`]). A client
    /// serves every model of its provider: the model goes with each request.
    pub fn provider_client(provider: Provider, effort: &str) -> Result<ModelClient, LlmError> {
        Self::provider_client_with_key(provider, effort, None)
    }

    /// [`Self::provider_client`] with `key` (a `/login` key held in memory) in place of
    /// the provider's key variable. The other variables still come from the environment.
    pub fn provider_client_with_key(
        provider: Provider,
        effort: &str,
        key: Option<&str>,
    ) -> Result<ModelClient, LlmError> {
        Self::provider_client_with(provider, effort, key, None)
    }

    /// [`Self::provider_client_with_key`] with `base` (a named API instance's `baseUrl`)
    /// in place of the provider's `*_BASE_URL` variable.
    pub fn provider_client_with(
        provider: Provider,
        effort: &str,
        key: Option<&str>,
        base: Option<&str>,
    ) -> Result<ModelClient, LlmError> {
        let env = |name: &str| std::env::var(name).ok();
        let var = |name: &str| Self::overridden_var(provider, key, base, name, &env);
        let replay = std::env::var("CONNOR_REPLAY")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let client = match (replay, provider) {
            (Some(dir), _) => {
                ReplayClient::load(std::path::Path::new(&dir)).map(ModelClient::Replay)
            }
            (None, Provider::OpenAi | Provider::OpenRouter) => {
                OpenAiConfig::resolve(provider, &var)
                    .and_then(OpenAiClient::new)
                    .map(ModelClient::OpenAi)
            }
            (None, Provider::Anthropic) => {
                AnthropicClient::from_vars(effort, &var).map(ModelClient::Anthropic)
            }
        }?;
        client.record_from_env()
    }

    /// `name` with the provider's key variable replaced by `key` and its base URL variable
    /// by `base`, when given; any other name (or none given) reads `env`.
    pub fn overridden_var(
        provider: Provider,
        key: Option<&str>,
        base: Option<&str>,
        name: &str,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Option<String> {
        match (key, base) {
            (Some(key), _) if name == provider.key_var() => Some(key.to_string()),
            (_, Some(base)) if name == provider.base_var() => Some(base.to_string()),
            _ => env(name),
        }
    }

    /// `anthropic claude-opus-5-5`.
    pub fn label(&self) -> String {
        format!("{} {}", self.provider.as_str(), self.model)
    }
}

impl Provider {
    /// Every provider, in display order.
    pub const ALL: [Self; 3] = [Self::Anthropic, Self::OpenAi, Self::OpenRouter];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            "openrouter" => Some(Self::OpenRouter),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
        }
    }

    /// The environment variable that holds this provider's API key.
    pub fn key_var(self) -> &'static str {
        match self {
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::OpenAi => "OPENAI_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
        }
    }

    /// The environment variable that overrides this provider's base URL.
    pub fn base_var(self) -> &'static str {
        match self {
            Self::Anthropic => "ANTHROPIC_BASE_URL",
            Self::OpenAi => "OPENAI_BASE_URL",
            Self::OpenRouter => "OPENROUTER_BASE_URL",
        }
    }

    /// `true` when the provider uses the effort setting (Anthropic `output_config.effort`).
    pub fn supports_effort(self) -> bool {
        matches!(self, Self::Anthropic)
    }

    /// A short curated list of model ids for pickers. Any other id of the provider works too.
    pub fn curated_models(self) -> &'static [&'static str] {
        match self {
            Self::Anthropic => &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
            Self::OpenAi => &["gpt-5", "gpt-5-mini", "gpt-5-nano"],
            Self::OpenRouter => &[
                "anthropic/claude-sonnet-5-5",
                "anthropic/claude-haiku-5-5",
                "openai/gpt-5-nano",
                "google/gemini-2.5-pro",
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let pairs = pairs.to_vec();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_string())
        }
    }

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
        assert_eq!(Provider::parse("OpenRouter"), Some(Provider::OpenRouter));
        assert_eq!(Provider::parse("gemini"), None);
    }

    #[test]
    fn openrouter_resolves_from_env_vars() {
        let s = ModelSettings::from_vars(&vars(&[
            ("CONNOR_PROVIDER", "openrouter"),
            ("CONNOR_MODEL", "anthropic/claude-sonnet-5-5"),
        ]))
        .unwrap();
        assert_eq!(s.provider, Provider::OpenRouter);
        assert_eq!(s.label(), "openrouter anthropic/claude-sonnet-5-5");
        assert_eq!(Provider::OpenRouter.key_var(), "OPENROUTER_API_KEY");

        let err =
            ModelSettings::from_vars(&vars(&[("CONNOR_PROVIDER", "openrouter")])).unwrap_err();
        assert!(err.to_string().contains("openrouter"));

        let default = ModelSettings::from_vars(&vars(&[])).unwrap();
        assert_eq!(default.label(), "anthropic claude-opus-5-5");

        let bad = ModelSettings::from_vars(&vars(&[("CONNOR_PROVIDER", "gemini")])).unwrap_err();
        assert!(bad.to_string().contains("openrouter"));
        let named =
            ModelSettings::from_vars(&vars(&[("CONNOR_PROVIDER", "cli:claude")])).unwrap_err();
        assert!(
            named
                .to_string()
                .contains("`cli:claude` is a provider instance"),
            "{named}"
        );
    }

    #[test]
    fn effort_is_checked_per_provider() {
        assert_eq!(
            ModelSettings::check_effort(Provider::Anthropic, " Low ").unwrap(),
            "low"
        );
        let bad = ModelSettings::check_effort(Provider::Anthropic, "turbo").unwrap_err();
        assert!(bad.to_string().contains("low, medium, high"));
        let none = ModelSettings::check_effort(Provider::OpenAi, "low").unwrap_err();
        assert!(
            none.to_string()
                .contains("openai provider has no reasoning effort")
        );
    }

    #[test]
    fn every_provider_has_curated_models() {
        for provider in Provider::ALL {
            assert!(!provider.curated_models().is_empty());
            assert_eq!(Provider::parse(provider.as_str()), Some(provider));
        }
    }
}
