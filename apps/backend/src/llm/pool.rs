//! Model clients built on demand, one per provider, for per-thread model choice.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::{LlmError, ModelClient, ModelSettings, Provider};

/// A provider and a model id of that provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub provider: Provider,
    pub model: String,
}

impl ModelChoice {
    /// Reads `provider/model` or a bare `model` of `current`. The first `/` splits only
    /// when the part before it is a provider name, so `openrouter/openai/gpt-5` is an
    /// OpenRouter model and `meta-llama/llama-4` stays a model id of `current`.
    pub fn parse(raw: &str, current: Provider) -> Result<Self, LlmError> {
        let raw = raw.trim();
        if raw.is_empty() || raw.contains(char::is_whitespace) {
            return Err(LlmError::Config {
                reason: format!("`{raw}` is not a model; use provider/model or a model id"),
            });
        }
        let split = raw
            .split_once('/')
            .and_then(|(head, rest)| Some((Provider::parse(head)?, rest)))
            .filter(|(_, rest)| !rest.is_empty());
        Ok(match split {
            Some((provider, model)) => Self {
                provider,
                model: model.to_string(),
            },
            None => Self {
                provider: current,
                model: raw.to_string(),
            },
        })
    }

    /// `provider/model`, the form [`Self::parse`] reads.
    pub fn label(&self) -> String {
        format!("{}/{}", self.provider.as_str(), self.model)
    }
}

/// Clients by provider and effort. A client serves every model of its provider (the model
/// goes with each request), so one is built per provider (and per Anthropic effort) on
/// first use and then kept.
pub struct ModelPool {
    /// Default Anthropic effort for clients built here.
    effort: String,
    /// `true`: providers with an API key in the environment are available (or all of them
    /// under `CONNOR_REPLAY`). `false` (tests): only inserted clients are.
    use_env: bool,
    clients: Mutex<BTreeMap<(Provider, String), Arc<ModelClient>>>,
    /// Inserted clients; each serves its provider at every effort.
    fixed: Mutex<BTreeMap<Provider, Arc<ModelClient>>>,
}

impl ModelPool {
    /// Builds clients from the environment on demand.
    pub fn from_env(effort: &str) -> Self {
        Self {
            effort: effort.to_string(),
            use_env: true,
            clients: Mutex::new(BTreeMap::new()),
            fixed: Mutex::new(BTreeMap::new()),
        }
    }

    /// Only inserted clients; never reads the environment (tests, offline).
    pub fn offline() -> Self {
        Self {
            effort: ModelSettings::DEFAULT_EFFORT.to_string(),
            use_env: false,
            clients: Mutex::new(BTreeMap::new()),
            fixed: Mutex::new(BTreeMap::new()),
        }
    }

    /// Uses `client` for every `provider` request from now on.
    pub fn insert(&self, provider: Provider, client: Arc<ModelClient>) {
        Self::guard(&self.fixed).insert(provider, client);
    }

    /// The effort of clients built without one.
    pub fn default_effort(&self) -> &str {
        &self.effort
    }

    /// `true` when a client for `provider` exists or can be built.
    pub fn has_key(&self, provider: Provider) -> bool {
        Self::guard(&self.fixed).contains_key(&provider)
            || (self.use_env && Self::env_has_key(provider))
    }

    /// Fails with the variable to set when `provider` has no key.
    pub fn require_key(&self, provider: Provider) -> Result<(), LlmError> {
        if self.has_key(provider) {
            Ok(())
        } else {
            Err(LlmError::MissingKey {
                var: provider.key_var(),
            })
        }
    }

    /// Providers that can serve a request, in display order.
    pub fn available(&self) -> Vec<Provider> {
        Provider::ALL
            .into_iter()
            .filter(|p| self.has_key(*p))
            .collect()
    }

    /// The client for `provider` at the default effort, built and cached on first use.
    pub fn client(&self, provider: Provider) -> Result<Arc<ModelClient>, LlmError> {
        self.client_with_effort(provider, None)
    }

    /// The client for `provider` at `effort` (`None` = the default), built and cached on
    /// first use. Providers without an effort setting share one client.
    pub fn client_with_effort(
        &self,
        provider: Provider,
        effort: Option<&str>,
    ) -> Result<Arc<ModelClient>, LlmError> {
        if let Some(client) = Self::guard(&self.fixed).get(&provider) {
            return Ok(Arc::clone(client));
        }
        if !self.use_env {
            return Err(LlmError::MissingKey {
                var: provider.key_var(),
            });
        }
        let effort = if provider.supports_effort() {
            effort.unwrap_or(&self.effort).to_string()
        } else {
            String::new()
        };
        let key = (provider, effort);
        if let Some(client) = Self::guard(&self.clients).get(&key) {
            return Ok(Arc::clone(client));
        }
        let client = Arc::new(ModelSettings::provider_client(provider, &key.1)?);
        Ok(Arc::clone(
            Self::guard(&self.clients).entry(key).or_insert(client),
        ))
    }

    fn env_has_key(provider: Provider) -> bool {
        let set = |name: &str| std::env::var(name).is_ok_and(|v| !v.trim().is_empty());
        set("CONNOR_REPLAY") || set(provider.key_var())
    }

    fn guard<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ScriptedClient;

    #[test]
    fn offline_pool_serves_only_inserted_clients() {
        let pool = ModelPool::offline();
        assert!(pool.available().is_empty());
        assert!(matches!(
            pool.client(Provider::OpenRouter),
            Err(LlmError::MissingKey {
                var: "OPENROUTER_API_KEY"
            })
        ));
        pool.insert(
            Provider::OpenRouter,
            Arc::new(ModelClient::Scripted(ScriptedClient::default())),
        );
        assert_eq!(pool.available(), [Provider::OpenRouter]);
        assert!(pool.client(Provider::OpenRouter).is_ok());
        assert!(
            pool.client_with_effort(Provider::OpenRouter, Some("low"))
                .is_ok()
        );
        assert!(pool.require_key(Provider::OpenRouter).is_ok());
        assert!(matches!(
            pool.require_key(Provider::Anthropic),
            Err(LlmError::MissingKey {
                var: "ANTHROPIC_API_KEY"
            })
        ));
    }

    #[test]
    fn model_choice_reads_provider_and_model() {
        let parse = |raw| ModelChoice::parse(raw, Provider::Anthropic).unwrap();
        assert_eq!(
            parse("openai/gpt-5"),
            ModelChoice {
                provider: Provider::OpenAi,
                model: "gpt-5".to_string()
            }
        );
        assert_eq!(
            parse("openrouter/anthropic/claude-sonnet-5-5"),
            ModelChoice {
                provider: Provider::OpenRouter,
                model: "anthropic/claude-sonnet-5-5".to_string()
            }
        );
        // No provider prefix: a model id of the current provider.
        assert_eq!(parse("claude-haiku-5-5").provider, Provider::Anthropic);
        assert_eq!(parse("meta-llama/llama-4").model, "meta-llama/llama-4");
        assert_eq!(parse("openai/gpt-5").label(), "openai/gpt-5");
        assert!(ModelChoice::parse("", Provider::Anthropic).is_err());
        assert!(ModelChoice::parse("gpt 5", Provider::Anthropic).is_err());
        // `openai/` has no model: the whole text is a model id of the current provider.
        assert_eq!(parse("openai/").provider, Provider::Anthropic);
    }
}
