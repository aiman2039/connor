//! The model list shared by `connor tui` (`/model`): which providers,
//! named API instances, models and CLI instances a thread can run on.

use serde::Serialize;

use super::{ApiAccount, InstanceStatus, ModelChoice, Provider};
use crate::config::{LayeredSettings, SettingLock};

/// One entry of the model list.
#[derive(Debug, PartialEq, Serialize)]
pub struct AgentModelOption {
    /// `openrouter`, or a named API instance `openrouter:work`.
    pub provider: String,
    pub model: String,
    pub label: String,
}

/// What a thread can run on.
#[derive(Debug, Serialize)]
pub struct AgentModels {
    /// The default model (`CONNOR_PROVIDER` / `CONNOR_MODEL`); `None` when it has no key.
    pub default: Option<ModelChoice>,
    /// Curated models of each provider and named API instance with a key, plus the
    /// default. Any other model id of those providers is accepted too.
    pub available: Vec<AgentModelOption>,
    /// Providers with a key, in display order.
    pub providers: Vec<Provider>,
    /// CLI provider instances (`~/.connor/providers.jsonc`) with their status. A thread
    /// moves to one with provider `cli:<id>`; its new session gets the history handoff.
    pub instances: Vec<InstanceStatus>,
    /// `model.*` keys that the managed settings lock: a choice with another value is
    /// refused.
    pub locks: Vec<SettingLock>,
    /// What `model.provider` names (`anthropic`, `openrouter:work`, `cli:claude-work`):
    /// a new thread starts on it. Absent when the setting is not valid.
    #[serde(rename = "defaultProvider", skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    /// Why `model.provider` cannot be used (an unknown instance).
    #[serde(rename = "defaultError", skip_serializing_if = "Option::is_none")]
    pub default_error: Option<String>,
}

impl AgentModels {
    /// Curated models of each provider in `providers` (those with a key), plus `default`
    /// first in its provider's group.
    pub fn new(default: Option<ModelChoice>, providers: Vec<Provider>) -> Self {
        let accounts: Vec<ApiAccount> = providers.iter().copied().map(ApiAccount::of).collect();
        let mut models = Self {
            default,
            available: Vec::new(),
            providers,
            instances: Vec::new(),
            default_provider: None,
            default_error: None,
            locks: LayeredSettings::locks()
                .into_iter()
                .filter(|l| l.key.starts_with("model."))
                .collect(),
        };
        models.add_accounts(&accounts);
        models
    }

    /// Adds the curated models of each named API instance with a key (`openrouter:work`).
    #[must_use]
    pub fn with_api_instances(mut self, accounts: &[ApiAccount]) -> Self {
        self.add_accounts(accounts);
        self
    }

    fn add_accounts(&mut self, accounts: &[ApiAccount]) {
        for account in accounts {
            let label = account.label();
            let default_model = self
                .default
                .as_ref()
                .filter(|d| d.account() == *account)
                .map(|d| d.model.clone());
            let curated = account
                .provider
                .curated_models()
                .iter()
                .map(|m| (*m).to_string());
            for model in default_model.clone().into_iter().chain(curated) {
                if self
                    .available
                    .iter()
                    .any(|o| o.provider == label && o.model == model)
                {
                    continue;
                }
                self.available.push(AgentModelOption {
                    provider: label.clone(),
                    label: if Some(&model) == default_model.as_ref() {
                        format!("{model} (default)")
                    } else {
                        model.clone()
                    },
                    model,
                });
            }
        }
    }
}
