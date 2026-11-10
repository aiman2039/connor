//! The server's default model (#669): `model.provider` names an API provider, a named API
//! instance (`openrouter:work`) or a CLI instance (`cli:<id>`), see [`DefaultProvider`].
//! A new thread with no provider starts on it; one-shot asks need an API model.

use std::sync::Arc;

use super::{RouteHelpers, SharedState};
use crate::config::LayeredSettings;
use crate::error::BackendError;
use crate::llm::{
    ApiAccount, DefaultProvider, ModelChoice, ModelClient, ModelSettings, ProviderInstances,
};

impl RouteHelpers {
    /// What `model.provider` names, a named instance checked against the providers file.
    /// The error names the setting and the instance.
    pub(super) fn configured_default() -> Result<DefaultProvider, String> {
        let configured =
            DefaultProvider::from_vars(&LayeredSettings::var).map_err(|err| err.to_string())?;
        if configured.is_instance() {
            let instances = ProviderInstances::load()
                .map_err(|err| format!("model.provider `{}`: {err}", configured.label()))?;
            configured
                .check(&instances)
                .map_err(|err| err.to_string())?;
        }
        Ok(configured)
    }

    /// The CLI thread `(provider, model)` when `model.provider` is a CLI instance, after
    /// its lock and availability check; a 503 when the setting cannot be used.
    pub(super) fn default_cli() -> Result<Option<(String, String)>, BackendError> {
        match Self::configured_default() {
            Ok(DefaultProvider::Cli(id)) => {
                Self::cli_choice(Some(&format!("cli:{id}"))).transpose()
            }
            Ok(DefaultProvider::Api(_)) => Ok(None),
            Err(reason) => Err(BackendError::ModelUnavailable { reason }),
        }
    }

    /// The server's API model: the one built at startup, else the configured one
    /// (`model.provider` / `model.name`) once its provider or named API instance has a key
    /// (a `/login` key). `None` for a CLI instance default.
    pub(super) fn default_choice(state: &SharedState) -> Option<ModelChoice> {
        if let Ok(handle) = &state.model {
            let account = ApiAccount::of(handle.settings.provider);
            return Some(ModelChoice::on(account, handle.settings.model.clone()));
        }
        match Self::configured_default().ok()? {
            DefaultProvider::Api(account) if account.instance.is_some() => {
                if !state.models.account_has_key(&account) {
                    return None;
                }
                let model = ModelSettings::env_model(&LayeredSettings::var).or_else(|| {
                    let curated = account.provider.curated_models();
                    curated.first().map(|m| (*m).to_string())
                })?;
                Some(ModelChoice::on(account, model))
            }
            DefaultProvider::Api(_) => ModelSettings::from_env()
                .ok()
                .filter(|settings| state.models.has_key(settings.provider))
                .map(|settings| ModelChoice::on(ApiAccount::of(settings.provider), settings.model)),
            DefaultProvider::Cli(_) => None,
        }
    }

    /// Why there is no default API model (never a key).
    pub(super) fn no_default_reason(state: &SharedState) -> String {
        match Self::configured_default() {
            Err(reason) => reason,
            Ok(DefaultProvider::Cli(id)) => format!(
                "model.provider is the CLI instance `cli:{id}`; this needs an API model (pick one)"
            ),
            Ok(DefaultProvider::Api(account)) if account.instance.is_some() => format!(
                "no key for model.provider `{}`; set its keyEnv variable or /login {}",
                account.label(),
                account.label()
            ),
            Ok(DefaultProvider::Api(_)) => state
                .model
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| "no model configured".to_string()),
        }
    }

    /// The default model and its client from the pool, as threads get theirs: a `/login`
    /// key of its provider wins over the startup client and the environment key; a named
    /// instance uses its own key only. The error says why there is no model (never a key).
    pub(super) fn default_model(
        state: &SharedState,
    ) -> Result<(Arc<ModelClient>, ModelChoice), String> {
        let Some(choice) = Self::default_choice(state) else {
            return Err(Self::no_default_reason(state));
        };
        let client = state
            .models
            .account_client(&choice.account(), None)
            .map_err(|err| err.to_string())?;
        Ok((client, choice))
    }

    /// `anthropic claude-opus-5-5` (`openrouter:work …` for an instance): the default
    /// model's label, or `unavailable`.
    pub(super) fn default_label(state: &SharedState) -> String {
        Self::default_choice(state).map_or_else(
            || "unavailable".to_string(),
            |c| format!("{} {}", c.account().label(), c.model),
        )
    }

    /// The startup log line for the default model.
    pub(super) fn log_default(model: &Result<super::ModelHandle, String>) {
        match (model, &Self::configured_default()) {
            (Ok(handle), _) => tracing::info!("model: {}", handle.settings.label()),
            (Err(_), Ok(configured)) if configured.is_instance() => {
                tracing::info!("default provider: {}", configured.label());
            }
            (Err(reason), Ok(_)) | (Err(_), Err(reason)) => {
                tracing::warn!("model unavailable: {reason}");
            }
        }
    }
}
