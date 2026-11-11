//! The models a CLI instance offers: `initialize` and `session/new` in a scratch folder,
//! then the session's model selector is read and the adapter stopped. No prompt is sent.

use std::path::Path;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    Implementation, InitializeRequest, NewSessionRequest, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelectOptions, SessionNotification,
};
use agent_client_protocol::{Agent, Client, ConnectionTo};

use super::transport::AdapterProcess;
use super::{CliError, CliTurn, START_TIMEOUT};
use crate::llm::{CatalogModel, CliLaunch};

pub struct CliModelProbe;

impl CliModelProbe {
    /// The models of `launch`'s model selector, the current one first. Empty when the
    /// adapter has no model selector.
    pub async fn run(launch: &CliLaunch, cwd: &Path) -> Result<Vec<CatalogModel>, CliError> {
        let (process, lines) = AdapterProcess::spawn(launch, cwd)?;
        let cwd = cwd.to_path_buf();
        let result = Client
            .builder()
            .name("connor")
            .on_receive_notification(
                async move |_: SessionNotification, _: ConnectionTo<Agent>| Ok(()),
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_with(lines, async |cx: ConnectionTo<Agent>| {
                let ask = async {
                    cx.send_request(
                        InitializeRequest::new(ProtocolVersion::V1)
                            .client_info(Implementation::new("connor", env!("CARGO_PKG_VERSION"))),
                    )
                    .block_task()
                    .await
                    .map_err(CliTurn::protocol)?;
                    let created = cx
                        .send_request(NewSessionRequest::new(cwd))
                        .block_task()
                        .await
                        .map_err(CliTurn::protocol)?;
                    Ok::<_, CliError>(Self::models(
                        created.config_options.as_deref().unwrap_or_default(),
                    ))
                };
                Ok(tokio::time::timeout(START_TIMEOUT, ask)
                    .await
                    .map_err(|_| CliError::Start {
                        reason: format!(
                            "no session after {} s (is the CLI signed in?)",
                            START_TIMEOUT.as_secs()
                        ),
                    }))
            })
            .await;
        let models = match result {
            Ok(Ok(models)) => models,
            Ok(Err(err)) => Err(err),
            Err(err) => Err(CliError::Protocol {
                reason: err.to_string(),
            }),
        };
        models.map_err(|err| CliTurn::with_stderr(err, &process))
    }

    /// The options of the model selector (category `model`, or id `model`).
    fn models(options: &[SessionConfigOption]) -> Vec<CatalogModel> {
        let Some(option) = options.iter().find(|o| match &o.category {
            Some(category) => *category == SessionConfigOptionCategory::Model,
            None => &*o.id.0 == "model",
        }) else {
            return Vec::new();
        };
        let SessionConfigKind::Select(select) = &option.kind else {
            return Vec::new();
        };
        let current = select.current_value.0.to_string();
        let options: Vec<_> = match &select.options {
            SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
            SessionConfigSelectOptions::Grouped(groups) => {
                groups.iter().flat_map(|g| &g.options).collect()
            }
            _ => Vec::new(),
        };
        let mut models: Vec<CatalogModel> = options
            .into_iter()
            .map(|o| {
                let id = o.value.0.to_string();
                let name = Some(o.name.clone()).filter(|n| *n != id);
                CatalogModel {
                    id,
                    name,
                    context: None,
                }
            })
            .collect();
        if let Some(at) = models.iter().position(|m| m.id == current) {
            let first = models.remove(at);
            models.insert(0, first);
        }
        models
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_model_selector_current_first() {
        let options: Vec<SessionConfigOption> = serde_json::from_value(json!([
            { "id": "mode", "name": "Mode", "category": "mode", "type": "select",
              "currentValue": "default", "options": [{ "value": "default", "name": "Default" }] },
            { "id": "model", "name": "Model", "category": "model", "type": "select",
              "currentValue": "sonnet",
              "options": [{ "value": "opus", "name": "Opus" }, { "value": "sonnet", "name": "sonnet" }] }
        ]))
        .unwrap();
        let models = CliModelProbe::models(&options);
        assert_eq!(
            models[0],
            CatalogModel {
                id: "sonnet".into(),
                name: None,
                context: None
            }
        );
        assert_eq!(models[1].name.as_deref(), Some("Opus"));
        assert!(CliModelProbe::models(&[]).is_empty());
    }
}
