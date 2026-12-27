//! The provider view shared by `connor tui` (`/providers`, `/login`):
//! which keys exist for this process and which models they serve. Never holds a key.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::{ApiAccount, CliQuota, CliQuotas, ModelChoice, ModelPool, Provider, ProviderInstances};

/// What the providers view says about key handling.
pub const KEY_NOTE: &str = "A /login key is kept in memory for this Connor process only: it is never written to disk, logged or shown again, and it is gone when Connor stops. Environment keys cannot be cleared from here.";

/// One provider, or one named API instance, in `/providers`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    /// `openrouter`, or a named API instance `openrouter:work`.
    pub provider: String,
    /// The environment variable read for the key; empty for an instance without `keyEnv`.
    pub key_var: String,
    /// The variable is set.
    pub env_key: bool,
    /// A `/login` key for this process; it replaces the variable's key.
    pub session_key: bool,
    /// A client can be built now.
    pub available: bool,
    /// Curated model ids (any other id of the provider works too).
    pub models: Vec<String>,
    /// The server's default model is on this provider.
    pub is_default: bool,
    /// A named instance's `baseUrl` from the providers file (absent: the provider's own).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// A named instance's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

impl ProviderView {
    fn curated(provider: Provider) -> Vec<String> {
        let models = provider.curated_models().iter();
        models.map(|m| (*m).to_string()).collect()
    }
}

/// The answer of the provider list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProvidersView {
    pub providers: Vec<ProviderView>,
    /// The default model (`CONNOR_PROVIDER` / `CONNOR_MODEL`), when its provider has a key.
    pub default: Option<ModelChoice>,
    pub note: &'static str,
    /// Each configured CLI instance's last reported quota windows (#669): `fiveHour` and
    /// `weekly` are absent (n/a) until its adapter reports them.
    #[serde(rename = "cliQuota", skip_serializing_if = "BTreeMap::is_empty")]
    pub cli_quota: BTreeMap<String, CliQuota>,
}

impl ProvidersView {
    pub fn new(pool: &ModelPool, default: Option<ModelChoice>) -> Self {
        let own = pool.key_states().into_iter().map(|key| ProviderView {
            provider: key.provider.as_str().to_string(),
            key_var: key.key_var.to_string(),
            env_key: key.env_key,
            session_key: key.session_key,
            available: key.available,
            models: ProviderView::curated(key.provider),
            is_default: default
                .as_ref()
                .is_some_and(|d| d.account() == ApiAccount::of(key.provider)),
            display_name: None,
            base_url: None,
        });
        // A broken providers file shows no instances here; `connor providers` says why.
        let instances = pool.instance_keys().unwrap_or_default();
        let named = instances.into_iter().map(|key| ProviderView {
            is_default: default
                .as_ref()
                .is_some_and(|d| d.account().label() == key.label),
            provider: key.label,
            key_var: key.key_var.unwrap_or_default(),
            env_key: key.env_key,
            session_key: key.session_key,
            available: key.available,
            models: ProviderView::curated(key.provider),
            display_name: Some(key.display_name),
            base_url: key.base_url,
        });
        let providers = own.chain(named).collect();
        Self {
            providers,
            default,
            note: KEY_NOTE,
            cli_quota: BTreeMap::new(),
        }
    }

    /// Adds the saved quota of each CLI instance in `instances` (reads `root` only).
    #[must_use]
    pub fn with_cli_quota(mut self, instances: &ProviderInstances, root: &Path) -> Self {
        let quotas = CliQuotas::new(root);
        self.cli_quota = instances
            .list()
            .iter()
            .filter(|i| i.config.driver.api_provider().is_none())
            .map(|i| (i.id.clone(), quotas.load(&i.id)))
            .collect();
        self
    }

    /// Lines for a text view (`/providers` in the terminal UI).
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for p in &self.providers {
            let set = if p.key_var.is_empty() {
                String::new()
            } else {
                format!("set {} or ", p.key_var)
            };
            let source = match (p.session_key, p.env_key, p.available) {
                (true, true, _) => format!("/login key (replaces {})", p.key_var),
                (true, false, _) => "/login key".to_string(),
                (false, true, _) => format!("{} (environment)", p.key_var),
                (false, false, true) => "configured client".to_string(),
                (false, false, false) => format!("no key ({set}/login {})", p.provider),
            };
            let default = if p.is_default {
                " · server default"
            } else {
                ""
            };
            lines.push(format!("{:<11} {source}{default}", p.provider));
            if let Some(name) = p.display_name.as_ref().filter(|n| **n != p.provider) {
                lines.push(format!("            {name}"));
            }
            if p.available {
                lines.push(format!("            models: {}", p.models.join(", ")));
            }
        }
        lines.push(String::new());
        match &self.default {
            Some(choice) => lines.push(format!("Default model: {}", choice.label())),
            None => lines.push("Default model: none (its provider has no key)".to_string()),
        }
        lines.push(String::new());
        lines.push(self.note.to_string());
        lines
    }
}
