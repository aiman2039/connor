//! What the layered setting `model.provider` (`CONNOR_PROVIDER`) names (#669): an API
//! provider (`anthropic`), a named API instance (`openrouter:work`) or a CLI instance
//! (`cli:claude-work`) from `~/.connor/providers.jsonc`.
//!
//! A named instance is checked against the providers file where a thread starts on it; an
//! unknown one is an error that names it, never a silent fall back to another account.
//! A managed `model.provider` lock is the resolved value itself (managed is the highest
//! layer), so the default always agrees with it; other choices are checked with
//! `LayeredSettings::model_conflict` against the same label.

use super::{ApiAccount, LlmError, Provider, ProviderInstances};

/// The `provider` prefix of a CLI instance thread (`cli:<id>`).
const CLI_PREFIX: &str = "cli:";

/// The server's and the terminal's default provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultProvider {
    /// A provider's own key or a named API instance.
    Api(ApiAccount),
    /// A CLI instance id.
    Cli(String),
}

impl DefaultProvider {
    /// `anthropic`, `openrouter:work` or `cli:claude-work`; `None` for anything else.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if let Some(id) = raw.strip_prefix(CLI_PREFIX) {
            let ok = !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            return ok.then(|| Self::Cli(id.to_string()));
        }
        ApiAccount::parse(raw).map(Self::Api)
    }

    /// `CONNOR_PROVIDER` read through `var` (the layered `model.provider`), default
    /// Anthropic. Fails for a value that is none of the forms.
    pub fn from_vars(var: &dyn Fn(&str) -> Option<String>) -> Result<Self, LlmError> {
        match var("CONNOR_PROVIDER").filter(|v| !v.trim().is_empty()) {
            None => Ok(Self::Api(ApiAccount::of(Provider::Anthropic))),
            Some(raw) => Self::parse(&raw).ok_or_else(|| LlmError::Config {
                reason: format!(
                    "model.provider `{}` is not `anthropic`, `openai`, `openrouter`, an API instance `<provider>:<id>` or a CLI instance `cli:<id>`",
                    raw.trim()
                ),
            }),
        }
    }

    /// The form [`Self::parse`] reads, also a thread's `provider`.
    pub fn label(&self) -> String {
        match self {
            Self::Api(account) => account.label(),
            Self::Cli(id) => format!("{CLI_PREFIX}{id}"),
        }
    }

    /// A named instance (API or CLI), not a provider's own key.
    pub fn is_instance(&self) -> bool {
        !matches!(self, Self::Api(ApiAccount { instance: None, .. }))
    }

    /// Fails with a reason that names the setting when a named instance is not in the
    /// providers file or has another kind. A provider's own key always passes.
    pub fn check(&self, instances: &ProviderInstances) -> Result<(), LlmError> {
        let named = |reason: String| LlmError::Config {
            reason: format!("model.provider `{}`: {reason}", self.label()),
        };
        match self {
            Self::Api(ApiAccount { instance: None, .. }) => Ok(()),
            Self::Api(ApiAccount {
                provider,
                instance: Some(id),
            }) => instances
                .api_instance(*provider, id)
                .map(|_| ())
                .map_err(|err| match err {
                    LlmError::Config { reason } => named(reason),
                    other => named(other.to_string()),
                }),
            Self::Cli(id) => match instances.get(id) {
                Some(found) if found.config.driver.api_provider().is_none() => Ok(()),
                Some(found) => Err(named(format!(
                    "instance `{id}` is an API instance: use `{}`",
                    found.api().map(|a| a.label()).unwrap_or_default()
                ))),
                None => Err(named(format!(
                    "no CLI instance `{id}` in the providers file; `connor providers` lists them"
                ))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instances() -> ProviderInstances {
        ProviderInstances::parse(
            r#"{ "instances": {
                "claude-work": { "driver": "claude-cli" },
                "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" }
            } }"#,
        )
        .unwrap()
    }

    fn var(value: &'static str) -> impl Fn(&str) -> Option<String> {
        move |name| (name == "CONNOR_PROVIDER").then(|| value.to_string())
    }

    #[test]
    fn model_provider_names_a_provider_an_api_instance_or_a_cli_instance() {
        let read = |v: &'static str| DefaultProvider::from_vars(&var(v));
        assert_eq!(
            read("").unwrap(),
            DefaultProvider::Api(ApiAccount::of(Provider::Anthropic))
        );
        assert_eq!(read(" openai ").unwrap().label(), "openai");
        let work = read("openrouter:work").unwrap();
        assert_eq!(work.label(), "openrouter:work");
        assert!(work.is_instance());
        let cli = read("cli:claude-work").unwrap();
        assert_eq!(cli, DefaultProvider::Cli("claude-work".into()));
        assert!(cli.is_instance());
        assert!(!read("anthropic").unwrap().is_instance());
        for bad in ["gemini", "cli:", "cli:../x", "openrouter:"] {
            let err = read(bad).unwrap_err().to_string();
            assert!(err.contains("cli:<id>"), "{bad}: {err}");
        }
    }

    #[test]
    fn an_unknown_or_wrong_kind_instance_is_an_error_that_names_the_setting() {
        let file = instances();
        let check = |raw: &str| DefaultProvider::parse(raw).unwrap().check(&file);
        check("anthropic").unwrap();
        check("openrouter:work").unwrap();
        check("cli:claude-work").unwrap();
        let unknown = check("cli:nope").unwrap_err().to_string();
        assert!(
            unknown.contains("model.provider `cli:nope`: no CLI instance `nope`"),
            "{unknown}"
        );
        let api_as_cli = check("cli:work").unwrap_err().to_string();
        assert!(api_as_cli.contains("use `openrouter:work`"), "{api_as_cli}");
        let missing = check("openai:home").unwrap_err().to_string();
        assert!(
            missing.contains("model.provider `openai:home`: no API instance `home`"),
            "{missing}"
        );
        let cli_as_api = check("anthropic:claude-work").unwrap_err().to_string();
        assert!(cli_as_api.contains("use `cli:claude-work`"), "{cli_as_api}");
    }
}
