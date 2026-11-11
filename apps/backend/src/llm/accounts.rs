//! API accounts: a provider's own account (`openrouter`: its environment or `/login` key)
//! or a named API instance of it (`openrouter:work`, from the providers file). A thread
//! keeps the account's label as its `provider`, so its usage and cost count per account.
//!
//! A named instance uses only its own key: the variable its `keyEnv` names, or its own
//! `/login` key. It never falls back to the provider's key or to another instance.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;

use super::pool::SessionKey;
use super::{ApiInstance, LlmError, ModelClient, ModelSettings, Provider, ProviderInstances};

/// A provider's own account, or one named API instance of it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiAccount {
    pub provider: Provider,
    /// The instance id; `None` = the provider's own account.
    pub instance: Option<String>,
}

impl ApiAccount {
    /// The provider's own account.
    pub fn of(provider: Provider) -> Self {
        Self {
            provider,
            instance: None,
        }
    }

    /// Reads `openrouter` or `openrouter:work`. `None` for anything else (`cli:<id>`).
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let Some((head, id)) = raw.split_once(':') else {
            return Provider::parse(raw).map(Self::of);
        };
        let id_ok = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !id_ok {
            return None;
        }
        Some(Self {
            provider: Provider::parse(head)?,
            instance: Some(id.to_string()),
        })
    }

    /// `openrouter` or `openrouter:work`, the form [`Self::parse`] reads.
    pub fn label(&self) -> String {
        match &self.instance {
            Some(id) => format!("{}:{id}", self.provider.as_str()),
            None => self.provider.as_str().to_string(),
        }
    }
}

/// Where a named API instance's key comes from (`/providers`, `connor providers`). Never
/// holds the key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceKeyState {
    /// `openrouter:work`.
    pub label: String,
    pub provider: Provider,
    pub display_name: String,
    /// The variable its `keyEnv` names.
    pub key_var: Option<String>,
    /// The instance's `baseUrl`; `None` uses the provider's `*_BASE_URL` (or its default).
    pub base_url: Option<String>,
    /// That variable is set (only a pool that reads the environment checks it).
    pub env_key: bool,
    /// A `/login` key for this instance, for this process; it replaces the variable's key.
    pub session_key: bool,
    /// A client for the instance can be built now.
    pub available: bool,
}

/// The named API instances' `/login` keys and built clients, inside the model pool.
#[derive(Default)]
pub(super) struct InstanceKeys {
    /// By label. In memory only, like the providers' `/login` keys.
    session: Mutex<BTreeMap<String, SessionKey>>,
    /// By label and effort.
    clients: Mutex<BTreeMap<(String, String), Arc<ModelClient>>>,
    /// In place of the providers file (tests, offline).
    fixed: Option<ProviderInstances>,
}

/// What [`InstanceKeys`] needs from the pool.
pub(super) struct PoolView<'a> {
    pub(super) use_env: bool,
    pub(super) effort: &'a str,
    #[cfg(test)]
    pub(super) fake_build: Option<fn(Provider) -> ModelClient>,
}

impl InstanceKeys {
    pub(super) fn with_instances(instances: ProviderInstances) -> Self {
        Self {
            fixed: Some(instances),
            ..Self::default()
        }
    }

    /// The configured instances: the fixed ones, else the providers file when the pool
    /// reads the environment, else none.
    pub(super) fn instances(&self, use_env: bool) -> Result<ProviderInstances, LlmError> {
        match &self.fixed {
            Some(fixed) => Ok(fixed.clone()),
            None if use_env => ProviderInstances::load(),
            None => Ok(ProviderInstances::default()),
        }
    }

    fn instance(&self, pool: &PoolView<'_>, account: &ApiAccount) -> Result<ApiInstance, LlmError> {
        let id = account.instance.as_deref().unwrap_or_default();
        self.instances(pool.use_env)?
            .api_instance(account.provider, id)
    }

    /// The instance's key: its `/login` key, else its `keyEnv` variable.
    fn key(&self, pool: &PoolView<'_>, instance: &ApiInstance) -> Option<String> {
        if let Some(key) = Self::guard(&self.session).get(&instance.label()) {
            return Some(key.0.clone());
        }
        let name = instance.key_env.as_deref().filter(|_| pool.use_env)?;
        std::env::var(name).ok().filter(|v| !v.trim().is_empty())
    }

    fn replay(pool: &PoolView<'_>) -> bool {
        pool.use_env && std::env::var("CONNOR_REPLAY").is_ok_and(|v| !v.trim().is_empty())
    }

    pub(super) fn has_key(&self, pool: &PoolView<'_>, account: &ApiAccount) -> bool {
        self.instance(pool, account)
            .is_ok_and(|i| Self::replay(pool) || self.key(pool, &i).is_some())
    }

    /// Fails with what to set when the instance is unknown or has no key.
    pub(super) fn require_key(
        &self,
        pool: &PoolView<'_>,
        account: &ApiAccount,
    ) -> Result<(), LlmError> {
        let instance = self.instance(pool, account)?;
        if Self::replay(pool) || self.key(pool, &instance).is_some() {
            return Ok(());
        }
        Err(Self::no_key(&instance))
    }

    fn no_key(instance: &ApiInstance) -> LlmError {
        let label = instance.label();
        let set = instance
            .key_env
            .as_ref()
            .map_or_else(String::new, |var| format!("set {var} or "));
        LlmError::Config {
            reason: format!(
                "no key for {label}; {set}use /login {label} (an instance never uses another account's key)"
            ),
        }
    }

    pub(super) fn client(
        &self,
        pool: &PoolView<'_>,
        account: &ApiAccount,
        effort: Option<&str>,
    ) -> Result<Arc<ModelClient>, LlmError> {
        let instance = self.instance(pool, account)?;
        let effort = if instance.provider.supports_effort() {
            effort.unwrap_or(pool.effort).to_string()
        } else {
            String::new()
        };
        let slot = (instance.label(), effort);
        if let Some(client) = Self::guard(&self.clients).get(&slot) {
            return Ok(Arc::clone(client));
        }
        let key = self.key(pool, &instance);
        if key.is_none() && !Self::replay(pool) {
            return Err(Self::no_key(&instance));
        }
        let client = Arc::new(Self::build(pool, &instance, &slot.1, key.as_deref())?);
        Ok(Arc::clone(
            Self::guard(&self.clients).entry(slot).or_insert(client),
        ))
    }

    /// Always passes the instance's own key, so the provider's key variable is never read.
    fn build(
        pool: &PoolView<'_>,
        instance: &ApiInstance,
        effort: &str,
        key: Option<&str>,
    ) -> Result<ModelClient, LlmError> {
        #[cfg(test)]
        if let Some(build) = pool.fake_build {
            return Ok(build(instance.provider));
        }
        #[cfg(not(test))]
        let _ = pool;
        ModelSettings::provider_client_with(
            instance.provider,
            effort,
            Some(key.unwrap_or_default()),
            instance.base_url.as_deref(),
        )
    }

    pub(super) fn set_session_key(
        &self,
        pool: &PoolView<'_>,
        account: &ApiAccount,
        key: SessionKey,
    ) -> Result<(), LlmError> {
        let label = self.instance(pool, account)?.label();
        Self::guard(&self.session).insert(label.clone(), key);
        self.drop_clients(&label);
        Ok(())
    }

    pub(super) fn clear_session_key(&self, account: &ApiAccount) -> bool {
        let label = account.label();
        let had = Self::guard(&self.session).remove(&label).is_some();
        self.drop_clients(&label);
        had
    }

    /// One state per named API instance, in id order.
    pub(super) fn states(&self, pool: &PoolView<'_>) -> Result<Vec<InstanceKeyState>, LlmError> {
        let instances = self.instances(pool.use_env)?;
        Ok(instances
            .api_instances()
            .into_iter()
            .map(|instance| {
                let label = instance.label();
                let session_key = Self::guard(&self.session).contains_key(&label);
                let env_key = pool.use_env
                    && instance
                        .key_env
                        .as_deref()
                        .is_some_and(|v| std::env::var(v).is_ok_and(|v| !v.trim().is_empty()));
                InstanceKeyState {
                    available: session_key || env_key || Self::replay(pool),
                    label,
                    provider: instance.provider,
                    display_name: instance.display_name,
                    key_var: instance.key_env,
                    base_url: instance.base_url,
                    env_key,
                    session_key,
                }
            })
            .collect())
    }

    fn drop_clients(&self, label: &str) {
        Self::guard(&self.clients).retain(|(l, _), _| l != label);
    }

    fn guard<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_read_provider_and_instance() {
        let work = ApiAccount::parse(" openrouter:work ").unwrap();
        assert_eq!(work.provider, Provider::OpenRouter);
        assert_eq!(work.instance.as_deref(), Some("work"));
        assert_eq!(work.label(), "openrouter:work");
        assert_eq!(
            ApiAccount::parse("anthropic"),
            Some(ApiAccount::of(Provider::Anthropic))
        );
        for bad in [
            "cli:claude",
            "openrouter:",
            "openrouter:Work",
            "gemini:x",
            "",
        ] {
            assert_eq!(ApiAccount::parse(bad), None, "{bad}");
        }
    }
}
