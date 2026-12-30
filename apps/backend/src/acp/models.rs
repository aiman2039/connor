//! What a session runs on, as the ACP config option `model`: the API model this process
//! started with, and each CLI instance that is ready (`cli:<id>`, with its models when a
//! list is saved). A change moves the thread like `/model` of the TUI does: the next agent
//! gets a size-limited handoff of the history.

use agent_client_protocol::Error;
use agent_client_protocol::schema::v1::{
    SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOption,
};
use serde_json::json;

use super::server::Shared;
use super::session::SessionState;
use crate::agent::{
    AgentEvent, CLI_PROVIDER_PREFIX, CliStates, HandoffHelpers, ThreadHeader, ThreadStore,
};
use crate::config::LayeredSettings;
use crate::llm::{CatalogCache, ProviderInstances, SystemHost};

/// The id of the config option.
pub(super) const MODEL_OPTION: &str = "model";
/// The name adapters give the model their CLI picks itself.
const TOOL_DEFAULT: &str = "default";

pub(super) struct SessionModels;

impl SessionModels {
    /// The first CLI instance that can start: new sessions use it when there is no API key.
    pub(super) fn first_instance() -> Option<(String, String)> {
        let instances = ProviderInstances::load().ok()?;
        instances
            .list()
            .iter()
            .filter(|i| i.config.driver.api_provider().is_none())
            .find(|i| i.launch(&SystemHost).is_ok())
            .map(|i| Self::on_instance(&i.id, i.config.driver.as_str()))
    }

    /// The provider and model of a thread on the CLI instance `id`, whose tool picks the model.
    pub(super) fn instance(id: &str) -> Result<(String, String), Error> {
        let invalid = |reason: String| Error::invalid_params().data(json!(reason));
        let instances = ProviderInstances::load().map_err(|err| invalid(err.to_string()))?;
        let found = instances
            .get(id)
            .filter(|i| i.config.driver.api_provider().is_none())
            .ok_or_else(|| invalid(format!("no CLI instance `{id}`; see `connor providers`")))?;
        found
            .launch(&SystemHost)
            .map_err(|reason| invalid(format!("instance `{id}` is unavailable: {reason}")))?;
        Ok(Self::on_instance(id, found.config.driver.as_str()))
    }

    fn on_instance(id: &str, driver: &str) -> (String, String) {
        (format!("{CLI_PROVIDER_PREFIX}{id}"), driver.to_string())
    }

    /// The model selector of a session.
    pub(super) fn options(shared: &Shared, state: &SessionState) -> Vec<SessionConfigOption> {
        let mut choices = Self::choices(shared, state);
        let current = Self::value(&state.header);
        if !choices.iter().any(|c| *c.value.0 == *current) {
            choices.insert(
                0,
                SessionConfigSelectOption::new(current.clone(), current.clone()),
            );
        }
        vec![
            SessionConfigOption::select(MODEL_OPTION, "Model", current, choices)
                .category(SessionConfigOptionCategory::Model),
        ]
    }

    fn choices(shared: &Shared, state: &SessionState) -> Vec<SessionConfigSelectOption> {
        let mut choices = Vec::new();
        if shared.has_client() {
            let api = Self::api_value(shared);
            choices.push(SessionConfigSelectOption::new(api.clone(), api));
        }
        let saved = CatalogCache::new(&state.root).read();
        let instances = ProviderInstances::load().unwrap_or_default();
        for instance in instances.list() {
            if instance.config.driver.api_provider().is_some()
                || instance.launch(&SystemHost).is_err()
            {
                continue;
            }
            let provider = format!("{CLI_PROVIDER_PREFIX}{}", instance.id);
            let name = instance.display_name();
            choices.push(SessionConfigSelectOption::new(
                provider.clone(),
                name.clone(),
            ));
            let models = saved.get(&provider).map_or_default(|e| e.models.clone());
            for model in models.iter().filter(|m| m.id != TOOL_DEFAULT) {
                let label = model.name.as_deref().unwrap_or(&model.id);
                choices.push(SessionConfigSelectOption::new(
                    format!("{provider}/{}", model.id),
                    format!("{name} · {label}"),
                ));
            }
        }
        choices
    }

    fn api_value(shared: &Shared) -> String {
        let settings = &shared.settings;
        format!("{}/{}", settings.provider.as_str(), settings.model)
    }

    /// The option value a thread runs on.
    fn value(header: &ThreadHeader) -> String {
        let driver = CliStates::instance_of(&header.provider).and_then(|id| {
            let instances = ProviderInstances::load().ok()?;
            Some(instances.get(id)?.config.driver.as_str())
        });
        if driver == Some(header.model.as_str())
            || (CliStates::instance_of(&header.provider).is_some() && header.model == TOOL_DEFAULT)
        {
            return header.provider.clone();
        }
        format!("{}/{}", header.provider, header.model)
    }

    /// Moves the thread to `value`. Returns the notice of the handoff, when there is one.
    pub(super) fn select(
        shared: &Shared,
        state: &mut SessionState,
        value: &str,
    ) -> Result<Option<String>, Error> {
        if value == Self::value(&state.header) {
            return Ok(None);
        }
        let invalid = |reason: String| Error::invalid_params().data(json!(reason));
        if state.thread.pending.is_some() {
            return Err(invalid("a permission waits for an answer".to_string()));
        }
        let (provider, model) = Self::target(shared, state, value)?;
        if let Some(reason) = LayeredSettings::model_conflict(Some(&provider), Some(&model), None) {
            return Err(invalid(reason));
        }
        let to = ThreadHeader {
            provider,
            model,
            effort: None,
            ..state.header.clone()
        };
        let failed = |err: String| Error::internal_error().data(json!(err));
        let notice = HandoffHelpers::switch(&state.root, &state.header, &to, &mut state.thread)
            .map_err(|err| failed(err.to_string()))?;
        ThreadStore::new(&state.root)
            .set_header(&to)
            .map_err(|err| failed(err.to_string()))?;
        state.header = to;
        state
            .saver
            .save(&mut state.thread)
            .map_err(|err| failed(err.to_string()))?;
        Ok(notice)
    }

    fn target(
        shared: &Shared,
        state: &SessionState,
        value: &str,
    ) -> Result<(String, String), Error> {
        if shared.has_client() && value == Self::api_value(shared) {
            return Ok((
                shared.settings.provider.as_str().to_string(),
                shared.settings.model.clone(),
            ));
        }
        let Some(rest) = value.strip_prefix(CLI_PROVIDER_PREFIX) else {
            return Err(
                Error::invalid_params().data(json!(format!("`{value}` is not an offered model")))
            );
        };
        let (id, picked) = rest
            .split_once('/')
            .map_or((rest, None), |(id, model)| (id, Some(model)));
        let (provider, driver) = Self::instance(id)?;
        let model = match picked {
            Some(model) => model.to_string(),
            // A session that goes on needs the tool's own name for "pick it yourself".
            None if provider == state.header.provider && Self::names_default(state) => {
                TOOL_DEFAULT.to_string()
            }
            None => driver,
        };
        Ok((provider, model))
    }

    fn names_default(state: &SessionState) -> bool {
        CatalogCache::new(&state.root)
            .read()
            .get(&state.header.provider)
            .is_some_and(|entry| entry.models.iter().any(|m| m.id == TOOL_DEFAULT))
    }

    /// The line a move without a handoff shows.
    pub(super) fn notice(state: &SessionState, handoff: Option<String>) -> AgentEvent {
        AgentEvent::Notice {
            text: handoff
                .unwrap_or_else(|| format!("This thread runs on {}.", Self::value(&state.header))),
        }
    }
}
