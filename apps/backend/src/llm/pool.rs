//! Model clients built on demand, one per provider, for per-thread model choice.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::accounts::{InstanceKeys, PoolView};
use super::{
    ApiAccount, InstanceKeyState, LlmError, ModelClient, ModelSettings, Provider, ProviderInstances,
};

/// A provider (or a named API instance of it) and a model id of that provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ModelChoice {
    pub provider: Provider,
    pub model: String,
    /// A named API instance of the provider (`work` in `openrouter:work`); `None` = the
    /// provider's own key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub instance: Option<String>,
}

impl ModelChoice {
    /// Reads `provider/model`, `provider:instance/model` or a bare `model` of `current`.
    /// The first `/` splits only when the part before it is a provider or an instance, so
    /// `openrouter/openai/gpt-5` is an OpenRouter model and `meta-llama/llama-4` stays a
    /// model id of `current`.
    pub fn parse(raw: &str, current: &ApiAccount) -> Result<Self, LlmError> {
        let raw = raw.trim();
        if raw.is_empty() || raw.contains(char::is_whitespace) {
            return Err(LlmError::Config {
                reason: format!("`{raw}` is not a model; use provider/model or a model id"),
            });
        }
        let split = raw
            .split_once('/')
            .and_then(|(head, rest)| Some((ApiAccount::parse(head)?, rest)))
            .filter(|(_, rest)| !rest.is_empty());
        let (account, model) = split.unwrap_or_else(|| (current.clone(), raw));
        Ok(Self::on(account, model.to_string()))
    }

    /// `model` on `account`.
    pub fn on(account: ApiAccount, model: String) -> Self {
        Self {
            provider: account.provider,
            model,
            instance: account.instance,
        }
    }

    /// The provider's own account or the named instance.
    pub fn account(&self) -> ApiAccount {
        ApiAccount {
            provider: self.provider,
            instance: self.instance.clone(),
        }
    }

    /// `provider/model` or `provider:instance/model`, the form [`Self::parse`] reads.
    pub fn label(&self) -> String {
        format!("{}/{}", self.account().label(), self.model)
    }
}

/// An API key set with `/login` for this process. It lives only in this map: it is never
/// serialized, written to disk or logged, and `Debug` prints `***`.
pub(super) struct SessionKey(pub(super) String);

impl std::fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKey(***)")
    }
}

/// Where a provider's key comes from (`/providers`, `GET /api/agent/providers`). Never holds
/// the key itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderKeyState {
    pub provider: Provider,
    /// The environment variable read for the key.
    pub key_var: &'static str,
    /// The variable is set (only a pool that reads the environment checks it).
    pub env_key: bool,
    /// A key set with `/login` for this process; it replaces the variable's key.
    pub session_key: bool,
    /// A client for this provider can be built now.
    pub available: bool,
}

/// Longest key `/login` accepts, in bytes.
const MAX_KEY_LEN: usize = 1024;

/// Clients by provider and effort. A client serves every model of its provider (the model
/// goes with each request), so one is built per provider (and per Anthropic effort) on
/// first use and then kept.
pub struct ModelPool {
    /// Default Anthropic effort for clients built here.
    effort: String,
    /// `true`: providers with an API key in the environment are available (or all of them
    /// under `CONNOR_REPLAY`). `false` (tests): only inserted clients and session keys are.
    use_env: bool,
    clients: Mutex<BTreeMap<(Provider, String), Arc<ModelClient>>>,
    /// Inserted clients; each serves its provider at every effort.
    fixed: Mutex<BTreeMap<Provider, Arc<ModelClient>>>,
    /// `/login` keys, in memory only. A session key wins over an inserted client and the
    /// environment.
    session: Mutex<BTreeMap<Provider, SessionKey>>,
    /// Named API instances (`openrouter:work`): their `/login` keys and clients.
    instances: InstanceKeys,
    /// Tests: builds the client for a session key in place of a real one (no network).
    #[cfg(test)]
    fake_build: Option<fn(Provider) -> ModelClient>,
}

impl ModelPool {
    /// Builds clients from the environment on demand.
    pub fn from_env(effort: &str) -> Self {
        Self {
            effort: effort.to_string(),
            use_env: true,
            clients: Mutex::new(BTreeMap::new()),
            fixed: Mutex::new(BTreeMap::new()),
            session: Mutex::new(BTreeMap::new()),
            instances: InstanceKeys::default(),
            #[cfg(test)]
            fake_build: None,
        }
    }

    /// Only inserted clients and session keys; never reads the environment (tests, offline).
    pub fn offline() -> Self {
        Self {
            effort: ModelSettings::DEFAULT_EFFORT.to_string(),
            use_env: false,
            clients: Mutex::new(BTreeMap::new()),
            fixed: Mutex::new(BTreeMap::new()),
            session: Mutex::new(BTreeMap::new()),
            instances: InstanceKeys::default(),
            #[cfg(test)]
            fake_build: None,
        }
    }

    /// Uses `instances` in place of the providers file (tests, offline).
    #[must_use]
    pub fn with_instances(self, instances: ProviderInstances) -> Self {
        Self {
            instances: InstanceKeys::with_instances(instances),
            ..self
        }
    }

    /// Tests: a pool whose session-key clients come from `build` (it never sees the key).
    #[cfg(test)]
    pub(crate) fn offline_with_fake_build(build: fn(Provider) -> ModelClient) -> Self {
        Self {
            fake_build: Some(build),
            ..Self::offline()
        }
    }

    /// Uses `client` for every `provider` request from now on.
    pub fn insert(&self, provider: Provider, client: Arc<ModelClient>) {
        Self::guard(&self.fixed).insert(provider, client);
    }

    /// Keeps `key` in memory for `provider` until [`Self::clear_session_key`] or the end of
    /// the process. New requests of the provider use it at once. The error never contains
    /// the key.
    pub fn set_session_key(&self, provider: Provider, key: &str) -> Result<(), LlmError> {
        let key = Self::session_key(provider.as_str(), key)?;
        Self::guard(&self.session).insert(provider, key);
        self.drop_clients(provider);
        Ok(())
    }

    /// The checked `/login` key. The error never contains the key.
    fn session_key(label: &str, key: &str) -> Result<SessionKey, LlmError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(LlmError::Config {
                reason: format!("the {label} key is empty"),
            });
        }
        if key.len() > MAX_KEY_LEN || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(LlmError::Config {
                reason: format!(
                    "the {label} key is not valid: it must be one word of at most {MAX_KEY_LEN} characters"
                ),
            });
        }
        Ok(SessionKey(key.to_string()))
    }

    /// [`Self::set_session_key`] for an account: a named instance (it must be in the
    /// providers file) keeps its own key, apart from the provider's.
    pub fn set_account_key(&self, account: &ApiAccount, key: &str) -> Result<(), LlmError> {
        if account.instance.is_none() {
            return self.set_session_key(account.provider, key);
        }
        let key = Self::session_key(&account.label(), key)?;
        self.instances.set_session_key(&self.view(), account, key)
    }

    /// [`Self::clear_session_key`] for an account.
    pub fn clear_account_key(&self, account: &ApiAccount) -> bool {
        if account.instance.is_none() {
            return self.clear_session_key(account.provider);
        }
        self.instances.clear_session_key(account)
    }

    /// `true` when a client for `account` exists or can be built. A named instance counts
    /// only its own key.
    pub fn account_has_key(&self, account: &ApiAccount) -> bool {
        if account.instance.is_none() {
            return self.has_key(account.provider);
        }
        self.instances.has_key(&self.view(), account)
    }

    /// Fails with what to set when `account` has no key (or the instance is not in the
    /// providers file).
    pub fn require_account_key(&self, account: &ApiAccount) -> Result<(), LlmError> {
        if account.instance.is_none() {
            return self.require_key(account.provider);
        }
        self.instances.require_key(&self.view(), account)
    }

    /// The client for `account` at `effort` (`None` = the default). A named instance is
    /// built with its own key only, never the provider's or another instance's.
    pub fn account_client(
        &self,
        account: &ApiAccount,
        effort: Option<&str>,
    ) -> Result<Arc<ModelClient>, LlmError> {
        if account.instance.is_none() {
            return self.client_with_effort(account.provider, effort);
        }
        self.instances.client(&self.view(), account, effort)
    }

    /// Where each named API instance's key comes from, in id order.
    pub fn instance_keys(&self) -> Result<Vec<InstanceKeyState>, LlmError> {
        self.instances.states(&self.view())
    }

    /// The named API instances that can serve a request now.
    pub fn available_instances(&self) -> Vec<ApiAccount> {
        self.instance_keys()
            .unwrap_or_default()
            .into_iter()
            .filter(|state| state.available)
            .filter_map(|state| ApiAccount::parse(&state.label))
            .collect()
    }

    fn view(&self) -> PoolView<'_> {
        PoolView {
            use_env: self.use_env,
            effort: &self.effort,
            #[cfg(test)]
            fake_build: self.fake_build,
        }
    }

    /// Forgets the `/login` key of `provider`. `false` when there was none.
    pub fn clear_session_key(&self, provider: Provider) -> bool {
        let had = Self::guard(&self.session).remove(&provider).is_some();
        self.drop_clients(provider);
        had
    }

    /// Where each provider's key comes from, in display order.
    pub fn key_states(&self) -> Vec<ProviderKeyState> {
        Provider::ALL
            .into_iter()
            .map(|provider| {
                // One lock at a time: `has_key` takes the session lock again.
                let session_key = Self::guard(&self.session).contains_key(&provider);
                let available = self.has_key(provider);
                ProviderKeyState {
                    provider,
                    key_var: provider.key_var(),
                    env_key: self.use_env && Self::env_key_set(provider),
                    session_key,
                    available,
                }
            })
            .collect()
    }

    /// The effort of clients built without one.
    pub fn default_effort(&self) -> &str {
        &self.effort
    }

    /// `true` when a client for `provider` exists or can be built.
    pub fn has_key(&self, provider: Provider) -> bool {
        Self::guard(&self.session).contains_key(&provider)
            || Self::guard(&self.fixed).contains_key(&provider)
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
        let session = Self::guard(&self.session).contains_key(&provider);
        if !session && let Some(client) = Self::guard(&self.fixed).get(&provider) {
            return Ok(Arc::clone(client));
        }
        if !session && !self.use_env {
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
        let client = Arc::new(self.build(provider, &key.1)?);
        Ok(Arc::clone(
            Self::guard(&self.clients).entry(key).or_insert(client),
        ))
    }

    /// A new client with the session key when there is one, else from the environment.
    fn build(&self, provider: Provider, effort: &str) -> Result<ModelClient, LlmError> {
        #[cfg(test)]
        if let Some(build) = self.fake_build {
            return Ok(build(provider));
        }
        let session = Self::guard(&self.session);
        let key = session.get(&provider).map(|k| k.0.as_str());
        ModelSettings::provider_client_with_key(provider, effort, key)
    }

    /// Built clients hold the old key; the next request builds a new one.
    fn drop_clients(&self, provider: Provider) {
        Self::guard(&self.clients).retain(|(p, _), _| *p != provider);
    }

    fn env_has_key(provider: Provider) -> bool {
        let set = |name: &str| std::env::var(name).is_ok_and(|v| !v.trim().is_empty());
        set("CONNOR_REPLAY") || Self::env_key_set(provider)
    }

    fn env_key_set(provider: Provider) -> bool {
        std::env::var(provider.key_var()).is_ok_and(|v| !v.trim().is_empty())
    }

    fn guard<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{OpenAiConfig, ScriptedClient};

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
    fn session_keys_are_set_cleared_and_never_shown() {
        let pool = ModelPool::offline();
        let secret = "sk-test-123";
        assert!(!pool.has_key(Provider::OpenAi));
        pool.set_session_key(Provider::OpenAi, &format!("  {secret} "))
            .unwrap();
        assert!(pool.has_key(Provider::OpenAi));
        assert_eq!(pool.available(), [Provider::OpenAi]);
        // The client builds from the session key alone (no environment in an offline pool).
        assert!(pool.client(Provider::OpenAi).is_ok());
        let states = pool.key_states();
        let openai = states
            .iter()
            .find(|s| s.provider == Provider::OpenAi)
            .unwrap();
        assert!(openai.session_key && openai.available && !openai.env_key);
        assert_eq!(openai.key_var, "OPENAI_API_KEY");
        // Neither the state nor the key wrapper shows the key.
        let shown = format!(
            "{} {states:?} {:?}",
            serde_json::to_string(&states).unwrap(),
            pool.session.lock().unwrap().values().collect::<Vec<_>>()
        );
        assert!(!shown.contains(secret), "{shown}");

        assert!(pool.clear_session_key(Provider::OpenAi));
        assert!(!pool.clear_session_key(Provider::OpenAi));
        assert!(!pool.has_key(Provider::OpenAi));
        assert!(pool.client(Provider::OpenAi).is_err());
    }

    #[test]
    fn bad_session_keys_are_refused_without_echoing_them() {
        let pool = ModelPool::offline();
        for bad in ["", "   ", "sk-test 123", "sk-\u{7}test"] {
            let err = pool
                .set_session_key(Provider::Anthropic, bad)
                .unwrap_err()
                .to_string();
            assert!(err.contains("anthropic"), "{err}");
            if !bad.trim().is_empty() {
                assert!(!err.contains(bad.trim()), "{err}");
            }
        }
        assert!(!pool.has_key(Provider::Anthropic));
    }

    #[test]
    fn a_session_key_wins_over_an_inserted_client() {
        let pool = ModelPool::offline();
        let scripted = Arc::new(ModelClient::Scripted(ScriptedClient::default()));
        pool.insert(Provider::Anthropic, Arc::clone(&scripted));
        assert!(Arc::ptr_eq(
            &pool.client(Provider::Anthropic).unwrap(),
            &scripted
        ));
        pool.set_session_key(Provider::Anthropic, "sk-test-123")
            .unwrap();
        assert!(!Arc::ptr_eq(
            &pool.client(Provider::Anthropic).unwrap(),
            &scripted
        ));
        pool.clear_session_key(Provider::Anthropic);
        assert!(Arc::ptr_eq(
            &pool.client(Provider::Anthropic).unwrap(),
            &scripted
        ));
    }

    #[test]
    fn openai_config_debug_hides_the_key() {
        let config = OpenAiConfig::resolve(Provider::OpenAi, &|name| {
            (name == "OPENAI_API_KEY").then(|| "sk-test-123".to_string())
        })
        .unwrap();
        let shown = format!("{config:?}");
        assert!(
            !shown.contains("sk-test-123") && shown.contains("***"),
            "{shown}"
        );
    }

    #[test]
    fn model_choice_reads_provider_and_model() {
        let anthropic = ApiAccount::of(Provider::Anthropic);
        let parse = |raw| ModelChoice::parse(raw, &anthropic).unwrap();
        assert_eq!(
            parse("openai/gpt-5"),
            ModelChoice::on(ApiAccount::of(Provider::OpenAi), "gpt-5".to_string())
        );
        assert_eq!(
            parse("openrouter/anthropic/claude-sonnet-5-5"),
            ModelChoice::on(
                ApiAccount::of(Provider::OpenRouter),
                "anthropic/claude-sonnet-5-5".to_string()
            )
        );
        // No provider prefix: a model id of the current provider.
        assert_eq!(parse("claude-haiku-5-5").provider, Provider::Anthropic);
        assert_eq!(parse("meta-llama/llama-4").model, "meta-llama/llama-4");
        assert_eq!(parse("openai/gpt-5").label(), "openai/gpt-5");
        assert!(ModelChoice::parse("", &anthropic).is_err());
        assert!(ModelChoice::parse("gpt 5", &anthropic).is_err());
        // `openai/` has no model: the whole text is a model id of the current provider.
        assert_eq!(parse("openai/").provider, Provider::Anthropic);
        // A named instance, and a bare model id stays on the current instance.
        let work = parse("openrouter:work/anthropic/claude-haiku-5-5");
        assert_eq!(work.instance.as_deref(), Some("work"));
        assert_eq!(work.model, "anthropic/claude-haiku-5-5");
        assert_eq!(work.label(), "openrouter:work/anthropic/claude-haiku-5-5");
        let again = ModelChoice::parse("openai/gpt-5-nano", &work.account()).unwrap();
        assert_eq!(again.instance, None);
        let stay = ModelChoice::parse("google/gemini-2.5-pro", &work.account()).unwrap();
        assert_eq!(stay.account(), work.account());
        assert_eq!(
            serde_json::to_value(parse("openai/gpt-5")).unwrap(),
            serde_json::json!({ "provider": "openai", "model": "gpt-5" })
        );
    }

    const INSTANCES: &str = r#"{ "instances": {
        "work": { "driver": "openrouter-api", "keyEnv": "CONNOR_TEST_UNSET_WORK_KEY" },
        "home": { "driver": "openrouter-api" },
        "claude": { "driver": "claude-cli" } } }"#;

    fn instance_pool() -> ModelPool {
        ModelPool::offline_with_fake_build(|_| ModelClient::Scripted(ScriptedClient::default()))
            .with_instances(ProviderInstances::parse(INSTANCES).unwrap())
    }

    #[test]
    fn an_instance_uses_only_its_own_key_and_never_falls_back() {
        let pool = instance_pool();
        let work = ApiAccount::parse("openrouter:work").unwrap();
        let home = ApiAccount::parse("openrouter:home").unwrap();
        // The provider's own account has a client; the instances still have no key.
        pool.insert(
            Provider::OpenRouter,
            Arc::new(ModelClient::Scripted(ScriptedClient::default())),
        );
        assert!(pool.account_has_key(&ApiAccount::of(Provider::OpenRouter)));
        assert!(!pool.account_has_key(&work));
        let err = pool.account_client(&work, None).err().unwrap().to_string();
        assert!(
            err.contains("no key for openrouter:work")
                && err.contains("CONNOR_TEST_UNSET_WORK_KEY")
                && err.contains("/login openrouter:work"),
            "{err}"
        );
        assert!(pool.require_account_key(&home).is_err());
        assert!(pool.available_instances().is_empty());

        // A `/login` key of one instance serves that instance only.
        let secret = "sk-test-work-1";
        pool.set_account_key(&work, secret).unwrap();
        assert!(pool.account_has_key(&work) && !pool.account_has_key(&home));
        assert!(pool.account_client(&work, Some("low")).is_ok());
        assert!(pool.account_client(&home, None).is_err());
        assert_eq!(pool.available_instances(), std::slice::from_ref(&work));
        let states = pool.instance_keys().unwrap();
        assert_eq!(
            states.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            ["openrouter:home", "openrouter:work"]
        );
        let shown = format!("{states:?} {}", serde_json::to_string(&states).unwrap());
        assert!(!shown.contains(secret), "{shown}");
        assert!(pool.clear_account_key(&work));
        assert!(!pool.account_has_key(&work));

        // Unknown instances, CLI instances and another driver's prefix are refused.
        for (raw, needle) in [
            ("openrouter:nope", "no API instance `nope`"),
            ("anthropic:claude", "use `cli:claude`"),
            ("anthropic:work", "use `openrouter:work`"),
        ] {
            let account = ApiAccount::parse(raw).unwrap();
            let err = pool
                .set_account_key(&account, secret)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(needle) && !err.contains(secret),
                "{raw}: {err}"
            );
        }
    }
}
