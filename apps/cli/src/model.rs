//! Model flags shared by `connor chat` and `connor tui`: the same flags, the same
//! environment defaults, and the same API key check before anything is created.

use clap::ValueEnum;
use connor_backend::config::LayeredSettings;
use connor_backend::llm::{ApiAccount, ModelPool, ModelSettings, Provider};

#[derive(clap::Args)]
pub(crate) struct ModelArgs {
    /// Provider. Default: `CONNOR_PROVIDER`, else anthropic. With `chat --resume`,
    /// `--provider` / `--model` move the thread to that model from now on.
    #[arg(long, value_enum)]
    pub(crate) provider: Option<ProviderArg>,
    /// Model id (OpenRouter ids look like `anthropic/claude-sonnet-5-5`). Default:
    /// `CONNOR_MODEL` when the provider is `CONNOR_PROVIDER`; for Anthropic
    /// `claude-opus-5-5`. Required for OpenAI and OpenRouter.
    #[arg(long)]
    pub(crate) model: Option<String>,
    /// Anthropic effort: low, medium, high, xhigh, max. Default: `CONNOR_EFFORT`, else high.
    #[arg(long)]
    pub(crate) effort: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ProviderArg {
    Anthropic,
    Openai,
    Openrouter,
}

impl ProviderArg {
    pub(crate) fn provider(self) -> Provider {
        match self {
            Self::Anthropic => Provider::Anthropic,
            Self::Openai => Provider::OpenAi,
            Self::Openrouter => Provider::OpenRouter,
        }
    }
}

/// Reads one environment variable; `None` when unset.
pub(crate) type EnvVar<'a> = &'a dyn Fn(&str) -> Option<String>;

pub(crate) struct ModelHelpers;

impl ModelHelpers {
    /// The process environment through the layered settings, as an [`EnvVar`].
    pub(crate) fn env(name: &str) -> Option<String> {
        LayeredSettings::var(name)
    }

    /// The model for a new thread: flags, else `CONNOR_PROVIDER` / `CONNOR_MODEL` /
    /// `CONNOR_EFFORT` (the env model only when its provider is the chosen one), else the
    /// built-in defaults.
    /// A flag that a managed setting locks to another value is refused, with the reason.
    pub(crate) fn settings(args: &ModelArgs, var: EnvVar<'_>) -> Result<ModelSettings, String> {
        Self::check_locks(args)?;
        let env_provider = ModelSettings::env_provider(var).map_err(|err| err.to_string())?;
        let provider = args.provider.map_or(env_provider, ProviderArg::provider);
        let model = args.model.clone().or_else(|| {
            (provider == env_provider)
                .then(|| ModelSettings::env_model(var))
                .flatten()
        });
        ModelSettings::new(provider, model, &Self::effort(args, var))
            .map_err(|err| format!("{err} (use --model)"))
    }

    /// Fails when a flag asks for a value that the managed settings lock.
    pub(crate) fn check_locks(args: &ModelArgs) -> Result<(), String> {
        let provider = args.provider.map(|p| p.provider().as_str());
        match LayeredSettings::model_conflict(
            provider,
            args.model.as_deref(),
            args.effort.as_deref(),
        ) {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }

    /// `--effort`, else `CONNOR_EFFORT`, else [`ModelSettings::DEFAULT_EFFORT`].
    pub(crate) fn effort(args: &ModelArgs, var: EnvVar<'_>) -> String {
        args.effort
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| ModelSettings::env_effort(var))
    }

    /// Fails with the variable to set when `provider` has no API key (and no
    /// `CONNOR_REPLAY`). Call it before a thread or a worktree is created.
    pub(crate) fn require_key(provider: Provider) -> Result<(), String> {
        Self::require_account_key(&ApiAccount::of(provider))
    }

    /// [`Self::require_key`] for a provider or a named API instance (its own key only).
    pub(crate) fn require_account_key(account: &ApiAccount) -> Result<(), String> {
        ModelPool::from_env(ModelSettings::DEFAULT_EFFORT)
            .require_account_key(account)
            .map_err(|err| format!("{err}; set it or pick another provider with --provider"))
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

    fn args(provider: Option<ProviderArg>, model: Option<&str>, effort: Option<&str>) -> ModelArgs {
        ModelArgs {
            provider,
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        }
    }

    #[test]
    fn built_in_defaults_without_flags_or_env() {
        let s = ModelHelpers::settings(&args(None, None, None), &vars(&[])).unwrap();
        assert_eq!(s.label(), "anthropic claude-opus-5-5");
        assert_eq!(s.effort, "high");
    }

    #[test]
    fn env_overrides_defaults() {
        let env = vars(&[
            ("CONNOR_PROVIDER", "openrouter"),
            ("CONNOR_MODEL", "anthropic/claude-sonnet-5-5"),
            ("CONNOR_EFFORT", "low"),
        ]);
        let s = ModelHelpers::settings(&args(None, None, None), &env).unwrap();
        assert_eq!(s.label(), "openrouter anthropic/claude-sonnet-5-5");
        assert_eq!(s.effort, "low");
    }

    #[test]
    fn flags_override_env() {
        let env = vars(&[
            ("CONNOR_PROVIDER", "openrouter"),
            ("CONNOR_MODEL", "anthropic/claude-sonnet-5-5"),
            ("CONNOR_EFFORT", "low"),
        ]);
        let s = ModelHelpers::settings(
            &args(Some(ProviderArg::Openai), Some("gpt-5-nano"), Some("max")),
            &env,
        )
        .unwrap();
        assert_eq!(s.label(), "openai gpt-5-nano");
        assert_eq!(s.effort, "max");
        // The env model belongs to the env provider only.
        let s =
            ModelHelpers::settings(&args(Some(ProviderArg::Anthropic), None, None), &env).unwrap();
        assert_eq!(s.label(), "anthropic claude-opus-5-5");
        let err =
            ModelHelpers::settings(&args(Some(ProviderArg::Openai), None, None), &env).unwrap_err();
        assert!(err.contains("(use --model)"), "{err}");
    }

    #[test]
    fn bad_env_provider_fails() {
        let err = ModelHelpers::settings(
            &args(None, None, None),
            &vars(&[("CONNOR_PROVIDER", "gemini")]),
        )
        .unwrap_err();
        assert!(err.contains("CONNOR_PROVIDER `gemini`"), "{err}");
    }
}
