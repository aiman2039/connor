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

/// Clients by provider. A client serves every model of its provider (the model goes with
/// each request), so one is built per provider on first use and then kept.
pub struct ModelPool {
    /// Anthropic effort for clients built here.
    effort: String,
    /// `true`: providers with an API key in the environment are available (or all of them
    /// under `CONNOR_REPLAY`). `false` (tests): only inserted clients are.
    use_env: bool,
    clients: Mutex<BTreeMap<Provider, Arc<ModelClient>>>,
}

impl ModelPool {
    /// Builds clients from the environment on demand.
    pub fn from_env(effort: &str) -> Self {
        Self {
            effort: effort.to_string(),
            use_env: true,
            clients: Mutex::new(BTreeMap::new()),
        }
    }

    /// Only inserted clients; never reads the environment (tests, offline).
    pub fn offline() -> Self {
        Self {
            effort: ModelSettings::DEFAULT_EFFORT.to_string(),
            use_env: false,
            clients: Mutex::new(BTreeMap::new()),
        }
    }

    /// Uses `client` for every `provider` request from now on.
    pub fn insert(&self, provider: Provider, client: Arc<ModelClient>) {
        self.lock().insert(provider, client);
    }

    /// `true` when a client for `provider` exists or can be built.
    pub fn has_key(&self, provider: Provider) -> bool {
        self.lock().contains_key(&provider) || (self.use_env && Self::env_has_key(provider))
    }

    /// Providers that can serve a request, in display order.
    pub fn available(&self) -> Vec<Provider> {
        Provider::ALL
            .into_iter()
            .filter(|p| self.has_key(*p))
            .collect()
    }

    /// The client for `provider`, built and cached on first use.
    pub fn client(&self, provider: Provider) -> Result<Arc<ModelClient>, LlmError> {
        if let Some(client) = self.lock().get(&provider) {
            return Ok(Arc::clone(client));
        }
        if !self.use_env {
            return Err(LlmError::MissingKey {
                var: provider.key_var(),
            });
        }
        let client = Arc::new(ModelSettings::provider_client(provider, &self.effort)?);
        Ok(Arc::clone(self.lock().entry(provider).or_insert(client)))
    }

    fn env_has_key(provider: Provider) -> bool {
        let set = |name: &str| std::env::var(name).is_ok_and(|v| !v.trim().is_empty());
        set("CONNOR_REPLAY") || set(provider.key_var())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Provider, Arc<ModelClient>>> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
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
    }
}
