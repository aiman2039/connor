//! The session mode an adapter reports: the legacy `modes` field (`claude-agent-acp`,
//! `codex-acp`) or a mode selector among `configOptions` (OpenCode, #632).

use agent_client_protocol::schema::v1::{
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOptions, SessionModeState,
};

use crate::agent::CliModel;

/// The mode selector of a session, as the adapter reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ModeState {
    /// Set it with `session/set_config_option` under this id; `None`: `session/set_mode`.
    pub config_id: Option<SessionConfigId>,
    pub current: String,
    pub offered: Vec<String>,
}

impl ModeState {
    /// The mode selector from a `session/new` or `session/load` reply. A mode selector in
    /// `configOptions` wins: ACP replaces `modes` with it.
    pub fn from_reply(
        modes: Option<SessionModeState>,
        options: Option<&[SessionConfigOption]>,
    ) -> Option<Self> {
        if let Some(state) = options.and_then(Self::from_options) {
            return Some(state);
        }
        modes.map(|modes| Self {
            config_id: None,
            current: modes.current_mode_id.0.to_string(),
            offered: modes
                .available_modes
                .iter()
                .map(|m| m.id.0.to_string())
                .collect(),
        })
    }

    /// The single-select option of category `mode` (or id `mode` when no category is
    /// given).
    pub fn from_options(options: &[SessionConfigOption]) -> Option<Self> {
        Self::selector(options, &SessionConfigOptionCategory::Mode, "mode")
    }

    /// The model selector (category `model`, or id `model`), in the same shape.
    pub fn model_from_options(options: &[SessionConfigOption]) -> Option<Self> {
        Self::selector(options, &SessionConfigOptionCategory::Model, "model")
    }

    /// The session's model and effort; `None` when it has neither selector.
    pub fn runs_on(options: &[SessionConfigOption]) -> Option<CliModel> {
        let effort = Self::effort_from_options(options);
        let model = Self::model_from_options(options);
        (model.is_some() || effort.is_some()).then(|| CliModel {
            model: model.map(|m| m.current),
            effort: effort.as_ref().map(|e| e.current.clone()),
            efforts: effort.map(|e| e.offered).unwrap_or_default(),
        })
    }

    /// The effort selector (category `thought_level`, or id `effort`).
    pub fn effort_from_options(options: &[SessionConfigOption]) -> Option<Self> {
        Self::selector(
            options,
            &SessionConfigOptionCategory::ThoughtLevel,
            "effort",
        )
    }

    fn selector(
        options: &[SessionConfigOption],
        wanted: &SessionConfigOptionCategory,
        id: &str,
    ) -> Option<Self> {
        let option = options.iter().find(|o| match &o.category {
            Some(category) => category == wanted,
            None => &*o.id.0 == id,
        })?;
        let SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        let offered = match &select.options {
            SessionConfigSelectOptions::Ungrouped(options) => {
                options.iter().map(|o| o.value.0.to_string()).collect()
            }
            SessionConfigSelectOptions::Grouped(groups) => groups
                .iter()
                .flat_map(|g| &g.options)
                .map(|o| o.value.0.to_string())
                .collect(),
            // A newer shape: nothing offered, so pinning refuses.
            _ => Vec::new(),
        };
        Some(Self {
            config_id: Some(option.id.clone()),
            current: select.current_value.0.to_string(),
            offered,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn options(value: serde_json::Value) -> Vec<SessionConfigOption> {
        serde_json::from_value(value).unwrap()
    }

    /// OpenCode 2.2.6's `session/new` reply (model list shortened).
    fn opencode() -> Vec<SessionConfigOption> {
        options(json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select",
              "currentValue": "opencode/a", "options": [{ "value": "opencode/a", "name": "A" }] },
            { "id": "mode", "name": "Session Mode", "category": "mode", "type": "select",
              "currentValue": "build",
              "options": [{ "value": "build", "name": "Build" }, { "value": "plan", "name": "Plan" }] }
        ]))
    }

    #[test]
    fn the_mode_selector_comes_from_config_options_before_legacy_modes() {
        let model = ModeState::model_from_options(&opencode()).unwrap();
        assert_eq!(
            (model.current.as_str(), model.offered),
            ("opencode/a", vec!["opencode/a".to_string()])
        );
        let state = ModeState::from_reply(None, Some(&opencode())).unwrap();
        assert_eq!(state.config_id.as_ref().map(|i| &*i.0), Some("mode"));
        assert_eq!(state.current, "build");
        assert_eq!(state.offered, ["build", "plan"]);
        let legacy: SessionModeState = serde_json::from_value(json!({
            "currentModeId": "default",
            "availableModes": [{ "id": "default", "name": "Default" }]
        }))
        .unwrap();
        let both = ModeState::from_reply(Some(legacy.clone()), Some(&opencode())).unwrap();
        assert_eq!(both.current, "build");
        let only_legacy = ModeState::from_reply(Some(legacy), Some(&[])).unwrap();
        assert_eq!(
            (only_legacy.config_id, only_legacy.current.as_str()),
            (None, "default")
        );
        assert_eq!(ModeState::from_reply(None, None), None);
    }

    #[test]
    fn the_model_and_the_effort_come_from_their_selectors() {
        let both = options(json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select",
              "currentValue": "opus", "options": [{ "value": "opus", "name": "Opus" }] },
            { "id": "reasoning_effort", "name": "Effort", "category": "thought_level",
              "type": "select", "currentValue": "high",
              "options": [{ "value": "high", "name": "High" }] }
        ]));
        let found = ModeState::runs_on(&both).unwrap();
        assert_eq!(
            (found.model.as_deref(), found.effort.as_deref()),
            (Some("opus"), Some("high"))
        );
        let found = ModeState::runs_on(&opencode()).unwrap();
        assert_eq!(
            (found.model.as_deref(), found.effort),
            (Some("opencode/a"), None)
        );
        assert_eq!(ModeState::runs_on(&[]), None);
    }

    #[test]
    fn grouped_and_uncategorized_selectors_are_read_and_others_ignored() {
        let grouped = options(json!([{ "id": "mode", "name": "M", "type": "select",
            "currentValue": "b", "options": [{ "group": "g", "name": "G",
            "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "B" }] }] }]));
        let state = ModeState::from_options(&grouped).unwrap();
        assert_eq!(
            (state.current.as_str(), state.offered),
            ("b", vec!["a".to_string(), "b".to_string()])
        );
        let model_only = options(json!([{ "id": "model", "name": "M", "category": "model",
            "type": "select", "currentValue": "x", "options": [] }]));
        assert_eq!(ModeState::from_options(&model_only), None);
    }
}
