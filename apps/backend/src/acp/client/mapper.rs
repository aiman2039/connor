//! `session/update` from the CLI agent to Connor's [`AgentEvent`]s.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use agent_client_protocol::schema::v1::{
    ContentBlock, SessionConfigOption, SessionUpdate, ToolCall, ToolCallContent, ToolCallStatus,
    ToolCallUpdateFields,
};
use serde_json::{Value, json};

use super::gate::ToolInfo;
use super::mode::ModeState;
use crate::agent::{AgentEvent, CliModel};
use crate::llm::QuotaWindow;

/// Tool result text sent on, at most this many characters.
const RESULT_CHARS: usize = 4_000;

/// Turns updates into events and remembers each tool call for the permission check.
#[derive(Default)]
pub(super) struct UpdateMapper {
    tools: HashMap<String, ToolInfo>,
    finished: HashSet<String>,
    /// Agent text not sent yet: chunks are joined into one message.
    text: String,
    /// `session/load` replays history: those updates are not new events.
    pub replaying: bool,
    /// The pinned mode, and the mode the agent switched to instead.
    pub pinned: String,
    pub left_mode: Option<String>,
    /// What the session runs on now; `None` until the agent says it.
    pub model: Option<CliModel>,
    /// Quota windows the adapter reported in `usage_update` `_meta` this turn (#669).
    pub quota: Vec<QuotaWindow>,
}

impl UpdateMapper {
    pub fn new(pinned: &str) -> Self {
        Self {
            pinned: pinned.to_string(),
            ..Self::default()
        }
    }

    /// Keeps the model and effort of the session's options.
    pub fn note_options(&mut self, options: &[SessionConfigOption]) {
        if let Some(model) = ModeState::runs_on(options) {
            self.model = Some(model);
        }
    }

    pub fn update(&mut self, update: SessionUpdate) -> Vec<AgentEvent> {
        let mode = match &update {
            SessionUpdate::CurrentModeUpdate(mode) => {
                Some(Some(mode.current_mode_id.0.to_string()))
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                self.note_options(&update.config_options);
                Some(ModeState::from_options(&update.config_options).map(|state| state.current))
            }
            _ => None,
        };
        if let Some(mode) = mode {
            if let Some(id) = mode.filter(|id| *id != self.pinned) {
                self.left_mode = Some(id);
            }
            return Vec::new();
        }
        if self.replaying {
            return Vec::new();
        }
        if let SessionUpdate::UsageUpdate(usage) = &update
            && let Some(window) = usage
                .meta
                .as_ref()
                .and_then(|meta| QuotaWindow::from_meta(meta, Self::now_ms()))
        {
            self.quota.push(window);
        }
        if let SessionUpdate::AgentMessageChunk(chunk) = &update {
            if let ContentBlock::Text(text) = &chunk.content {
                self.text.push_str(&text.text);
            }
            return Vec::new();
        }
        let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
        match update {
            SessionUpdate::ToolCall(call) => events.extend(self.tool_call(call)),
            SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.0.to_string();
                self.merge(&id, &update.fields);
                events.extend(self.finish(&id, &update.fields));
            }
            _ => {}
        }
        events
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    /// The joined agent text since the last event, as one message.
    pub fn flush(&mut self) -> Option<AgentEvent> {
        let text = std::mem::take(&mut self.text);
        (!text.trim().is_empty()).then_some(AgentEvent::Message { text })
    }

    /// What is known about a tool call, with the permission request's fields merged in.
    pub fn tool(&mut self, id: &str, fields: &ToolCallUpdateFields) -> ToolInfo {
        self.merge(id, fields);
        self.tools.get(id).cloned().unwrap_or_default()
    }

    fn tool_call(&mut self, call: ToolCall) -> Vec<AgentEvent> {
        let id = call.tool_call_id.0.to_string();
        let fields = ToolCallUpdateFields::new()
            .kind(call.kind)
            .status(call.status)
            .title(call.title)
            .content(call.content)
            .locations(call.locations)
            .raw_input(call.raw_input)
            .raw_output(call.raw_output);
        self.merge(&id, &fields);
        let info = &self.tools[&id];
        let started = AgentEvent::ToolCall {
            id: id.clone(),
            name: info.title.clone(),
            input: info.raw_input.clone().unwrap_or_else(|| json!({})),
        };
        std::iter::once(started)
            .chain(self.finish(&id, &fields))
            .collect()
    }

    fn merge(&mut self, id: &str, fields: &ToolCallUpdateFields) {
        let info = self.tools.entry(id.to_string()).or_default();
        if let Some(kind) = fields.kind {
            info.kind = Some(kind);
        }
        if let Some(title) = &fields.title {
            info.title.clone_from(title);
        }
        if let Some(input) = &fields.raw_input {
            info.raw_input = Some(input.clone());
        }
        let mut add = |path: PathBuf| {
            if !info.paths.contains(&path) {
                info.paths.push(path);
            }
        };
        for location in fields.locations.iter().flatten() {
            add(location.path.clone());
        }
        let mut diffs = Vec::new();
        for content in fields.content.iter().flatten() {
            if let ToolCallContent::Diff(diff) = content {
                add(diff.path.clone());
                diffs.push((diff.path.clone(), diff.new_text.clone()));
            }
        }
        for (path, text) in diffs {
            info.diffs.retain(|(p, _)| *p != path);
            info.diffs.push((path, text));
        }
    }

    /// A tool result once the call completed or failed (once per call).
    fn finish(&mut self, id: &str, fields: &ToolCallUpdateFields) -> Option<AgentEvent> {
        let is_error = match fields.status {
            Some(ToolCallStatus::Completed) => false,
            Some(ToolCallStatus::Failed) => true,
            _ => return None,
        };
        if !self.finished.insert(id.to_string()) {
            return None;
        }
        let mut parts: Vec<String> = fields
            .content
            .iter()
            .flatten()
            .filter_map(|content| match content {
                ToolCallContent::Content(c) => match &c.content {
                    ContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                },
                ToolCallContent::Diff(diff) => Some(format!("edited {}", diff.path.display())),
                _ => None,
            })
            .collect();
        if parts.is_empty()
            && let Some(output) = &fields.raw_output
        {
            parts.push(match output {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
        let content: String = parts.join("\n").chars().take(RESULT_CHARS).collect();
        Some(AgentEvent::ToolResult {
            id: id.to_string(),
            content,
            is_error,
        })
    }
}
