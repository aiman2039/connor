//! The model list shared by `connor tui` (`/model`): which providers,
//! named API instances, models and CLI instances a thread can run on.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use super::{ApiAccount, CatalogEntry, InstanceStatus, ModelChoice, Provider};
use crate::config::{LayeredSettings, SettingLock};

/// One entry of the model list.
#[derive(Debug, PartialEq, Serialize)]
pub struct AgentModelOption {
    /// `openrouter`, or a named API instance `openrouter:work`.
    pub provider: String,
    pub model: String,
    pub label: String,
    /// The provider's display name, when its own list gives one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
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

    /// Adds the other models of each listed provider's own list (`lists`, by label), after
    /// the curated ones.
    #[must_use]
    pub fn with_lists(mut self, lists: &BTreeMap<String, CatalogEntry>) -> Self {
        for (label, entry) in lists {
            let names: BTreeMap<&str, &String> = entry
                .models
                .iter()
                .filter_map(|m| Some((m.id.as_str(), m.name.as_ref()?)))
                .collect();
            let mut listed = HashSet::new();
            for option in self.available.iter_mut().filter(|o| o.provider == *label) {
                option.name = names.get(option.model.as_str()).map(|n| (*n).clone());
                listed.insert(option.model.clone());
            }
            // Not a provider that can be used now.
            if listed.is_empty() {
                continue;
            }
            let others = entry.models.iter().filter(|m| !listed.contains(&m.id));
            self.available.extend(others.map(|m| AgentModelOption {
                provider: label.clone(),
                model: m.id.clone(),
                label: m.id.clone(),
                name: m.name.clone(),
            }));
        }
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
                    name: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::CatalogModel;

    #[test]
    fn a_providers_own_list_follows_its_curated_models_once() {
        let model = |id: &str| CatalogModel {
            id: id.into(),
            name: Some(format!("Name of {id}")),
            context: None,
        };
        let entry = |models| CatalogEntry {
            fetched_ms: 1,
            models,
            efforts: Vec::new(),
        };
        let lists = BTreeMap::from([
            (
                "openai".to_string(),
                entry(vec![model("gpt-5"), model("new-1")]),
            ),
            // No key: its saved list is not shown.
            ("openrouter".to_string(), entry(vec![model("a/b")])),
        ]);
        let models = AgentModels::new(None, vec![Provider::OpenAi]).with_lists(&lists);
        let ids: Vec<&str> = models.available.iter().map(|o| o.model.as_str()).collect();
        assert_eq!(ids, ["gpt-5", "gpt-5-mini", "gpt-5-nano", "new-1"]);
        assert_eq!(models.available[0].name.as_deref(), Some("Name of gpt-5"));
        assert_eq!(models.available[1].name, None);
    }
}
