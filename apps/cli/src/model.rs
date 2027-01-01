//! Model flags shared by `connor chat` and `connor tui`: the same flags, the same
//! environment defaults, and the same API key check before anything is created.

use clap::ValueEnum;
use connor_backend::config::LayeredSettings;
use connor_backend::llm::{
    ApiAccount, DefaultProvider, ModelPool, ModelSettings, Provider, ProviderInstances,
};

#[derive(clap::Args)]
pub(crate) struct ModelArgs {
    /// Provider. Default: `CONNOR_PROVIDER`, else anthropic. With `chat --resume`
    /// or `chat --fork`, `--provider` / `--model` move the thread to that model from now on.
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
    /// A `model.provider` that names an instance is refused here (its key is not the
    /// provider's own); `connor chat` and `connor tui` read it with
    /// [`Self::settings_and_default`].
    pub(crate) fn settings(args: &ModelArgs, var: EnvVar<'_>) -> Result<ModelSettings, String> {
        if args.provider.is_none()
            && let Ok(named) = DefaultProvider::from_vars(var)
            && named.is_instance()
        {
            return Err(format!(
                "model.provider `{}` is a provider instance; use --instance <id> or --provider",
                named.label()
            ));
        }
        Self::settings_and_default(args, var, &|| Ok(ProviderInstances::default()))
            .map(|(settings, _)| settings)
    }

    /// [`Self::settings`], plus the named instance (`openrouter:work`, `cli:<id>`) that
    /// `model.provider` makes the default when no `--provider` flag is given (#669). The
    /// instance is checked against the providers file (`instances`): an unknown one is an
    /// error that names it. With a CLI instance the settings are the built-in API default
    /// (for `/model` and the like); with an API instance they are its provider and model.
    pub(crate) fn settings_and_default(
        args: &ModelArgs,
        var: EnvVar<'_>,
        instances: &dyn Fn() -> Result<ProviderInstances, String>,
    ) -> Result<(ModelSettings, Option<DefaultProvider>), String> {
        Self::check_locks(args)?;
        let configured = DefaultProvider::from_vars(var).map_err(|err| err.to_string())?;
        let named = (args.provider.is_none() && configured.is_instance()).then_some(configured);
        if let Some(named) = &named {
            named.check(&instances()?).map_err(|err| err.to_string())?;
        }
        let env_provider = match &named {
            Some(DefaultProvider::Cli(_)) => None,
            _ => ModelSettings::env_provider(var).ok().or(match &named {
                Some(DefaultProvider::Api(account)) => Some(account.provider),
                _ => None,
            }),
        };
        let provider = args
            .provider
            .map(ProviderArg::provider)
            .or(env_provider)
            .unwrap_or(Provider::Anthropic);
        let model = args.model.clone().or_else(|| {
            (Some(provider) == env_provider)
                .then(|| ModelSettings::env_model(var))
                .flatten()
        });
        let settings = ModelSettings::new(provider, model, &Self::effort(args, var))
            .map_err(|err| format!("{err} (use --model)"))?;
        Ok((settings, named))
    }

    /// The providers file, for [`Self::settings_and_default`].
    pub(crate) fn instances() -> Result<ProviderInstances, String> {
        ProviderInstances::load().map_err(|err| err.to_string())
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
        assert!(err.contains("model.provider `gemini`"), "{err}");
    }

    fn file() -> Result<ProviderInstances, String> {
        ProviderInstances::parse(
            r#"{ "instances": {
                "claude-work": { "driver": "claude-cli" },
                "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" }
            } }"#,
        )
        .map_err(|err| err.to_string())
    }

    #[test]
    fn model_provider_may_name_an_api_or_cli_instance_and_an_unknown_one_fails() {
        let none = args(None, None, None);
        let with = |provider: &'static str, model: Option<&'static str>| {
            let mut pairs = vec![("CONNOR_PROVIDER", provider)];
            pairs.extend(model.map(|m| ("CONNOR_MODEL", m)));
            ModelHelpers::settings_and_default(&none, &vars(&pairs), &file)
        };
        let (settings, named) = with("cli:claude-work", None).unwrap();
        assert_eq!(named.unwrap().label(), "cli:claude-work");
        assert_eq!(settings.label(), "anthropic claude-opus-5-5");
        let (settings, named) = with("openrouter:work", Some("openai/gpt-5-nano")).unwrap();
        assert_eq!(named.unwrap().label(), "openrouter:work");
        assert_eq!(settings.label(), "openrouter openai/gpt-5-nano");
        let err = with("cli:nope", None).unwrap_err();
        assert!(
            err.contains("model.provider `cli:nope`: no CLI instance `nope`"),
            "{err}"
        );
        let err = with("openrouter:home", Some("m")).unwrap_err();
        assert!(err.contains("no API instance `home`"), "{err}");
        // `--provider` wins over the default instance; plain `settings` refuses one.
        let flag = args(Some(ProviderArg::Anthropic), None, None);
        let env = vars(&[("CONNOR_PROVIDER", "cli:nope")]);
        let (settings, named) = ModelHelpers::settings_and_default(&flag, &env, &file).unwrap();
        assert_eq!((settings.provider, named), (Provider::Anthropic, None));
        let err =
            ModelHelpers::settings(&none, &vars(&[("CONNOR_PROVIDER", "cli:x")])).unwrap_err();
        assert!(err.contains("use --instance"), "{err}");
    }
}
