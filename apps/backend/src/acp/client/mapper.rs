//! `session/update` from the CLI agent to Connor's [`AgentEvent`]s.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_client_protocol::schema::v1::{
    ContentBlock, SessionConfigOption, SessionUpdate, ToolCall, ToolCallContent, ToolCallStatus,
    ToolCallUpdateFields, ToolKind,
};
use serde_json::{Value, json};

use super::gate::{CliScope, TextDiff, ToolInfo};
use super::mode::ModeState;
use crate::agent::{AgentEvent, CliModel, CliUse};
use crate::llm::QuotaWindow;

/// Tool result text sent on, at most this many characters.
const RESULT_CHARS: usize = 4_000;

/// Turns updates into events and remembers each tool call for the permission check.
#[derive(Default)]
pub(super) struct UpdateMapper {
    tools: HashMap<String, ToolInfo>,
    finished: HashSet<String>,
    /// Calls whose input the agent still writes: the frontend does not know them yet.
    held: HashSet<String>,
    /// The repo: paths inside it are shown from here.
    root: PathBuf,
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
    /// The session's size and cost, as the last `usage_update` told them.
    pub usage: Option<CliUse>,
    pub clock: ModelClock,
}

/// The time the agent's model works in a turn: no tool call runs or waits for an answer.
#[derive(Debug, Default)]
pub(super) struct ModelClock {
    /// Since when the model works.
    since: Option<Instant>,
    /// The tool calls that did not end yet.
    open: HashSet<String>,
    spent: Duration,
}

impl ModelClock {
    /// The prompt goes to the agent.
    pub fn start(&mut self, now: Instant) {
        self.spent = Duration::ZERO;
        self.since = Some(now);
    }

    fn tool_starts(&mut self, id: &str, now: Instant) {
        self.open.insert(id.to_string());
        self.pause(now);
    }

    fn tool_ends(&mut self, id: &str, now: Instant) {
        if self.open.remove(id) && self.open.is_empty() {
            self.since = Some(now);
        }
    }

    /// The work of a call goes on in the background: it holds up nothing any more.
    pub fn detach(&mut self, id: &str, now: Instant) {
        self.tool_ends(id, now);
    }

    fn pause(&mut self, now: Instant) {
        if let Some(since) = self.since.take() {
            self.spent += now.saturating_duration_since(since);
        }
    }

    /// A tool call runs or waits for an answer.
    pub fn in_tool(&self) -> bool {
        !self.open.is_empty()
    }

    /// The turn ended: the time in milliseconds.
    pub fn stop(&mut self, now: Instant) -> u64 {
        self.pause(now);
        u64::try_from(self.spent.as_millis()).unwrap_or(u64::MAX)
    }
}

impl UpdateMapper {
    pub fn new(pinned: &str, root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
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
        if let SessionUpdate::UsageUpdate(usage) = &update {
            let window = usage
                .meta
                .as_ref()
                .and_then(|meta| QuotaWindow::from_meta(meta, Self::now_ms()));
            self.quota.extend(window);
            self.usage = Some(CliUse {
                context: usage.used,
                window: usage.size,
                micro_usd: usage
                    .cost
                    .as_ref()
                    .filter(|cost| cost.currency == "USD")
                    .map(|cost| (cost.amount * 1_000_000.0).round() as u64),
            });
        }
        // These come in the middle of a reply: they do not end it.
        if matches!(
            update,
            SessionUpdate::UsageUpdate(_)
                | SessionUpdate::AvailableCommandsUpdate(_)
                | SessionUpdate::SessionInfoUpdate(_)
        ) {
            return Vec::new();
        }
        if let SessionUpdate::AgentMessageChunk(chunk) = &update {
            if let ContentBlock::Text(text) = &chunk.content {
                self.text.push_str(&text.text);
                return vec![AgentEvent::MessageDelta {
                    text: text.text.clone(),
                }];
            }
            return Vec::new();
        }
        let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
        match update {
            SessionUpdate::AgentThoughtChunk(chunk) => {
                if let ContentBlock::Text(text) = chunk.content {
                    events.push(AgentEvent::ReasoningDelta { text: text.text });
                }
            }
            SessionUpdate::ToolCall(call) => events.extend(self.tool_call(call)),
            SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.0.to_string();
                self.merge(&id, &update.fields);
                if self.known(&id, update.fields.status) {
                    events.extend(self.announce(&id));
                }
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

    /// The title of a call; empty when it is not known.
    pub fn title(&self, id: &str) -> String {
        self.tools.get(id).map_or_default(|info| info.title.clone())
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
        // `claude-agent-acp` announces a call when the model starts to write it, with an
        // empty input and a stand-in title (`Terminal`); updates bring the rest. A client with
        // background tasks (`asyncTasks`) gets no input at all at first, and OpenCode sends
        // only the folder of a command.
        let input = self.tools[&id].raw_input.as_ref();
        let empty = input.is_none_or(|input| {
            input.is_null() || input.as_object().is_some_and(serde_json::Map::is_empty)
        });
        self.held.insert(id.clone());
        let started = if call.status == ToolCallStatus::Pending && (empty || !self.known(&id, None))
        {
            None
        } else {
            self.announce(&id)
        };
        started
            .into_iter()
            .chain(self.finish(&id, &fields))
            .collect()
    }

    /// An update says enough to show the call: a command needs its command line, unless it
    /// runs or ended already.
    fn known(&self, id: &str, status: Option<ToolCallStatus>) -> bool {
        status.is_some_and(|s| s != ToolCallStatus::Pending)
            || self.tools.get(id).is_some_and(|info| {
                info.kind != Some(ToolKind::Execute) || CliScope::command_of(info).is_some()
            })
    }

    /// The start of a call the frontend does not know yet; `None` when it does.
    pub fn announce(&mut self, id: &str) -> Option<AgentEvent> {
        if !self.held.remove(id) {
            return None;
        }
        self.clock.tool_starts(id, Instant::now());
        let info = self.tools.get(id)?;
        let (name, input) = self.sentence(info);
        Some(AgentEvent::ToolCall {
            id: id.to_string(),
            name,
            input,
        })
    }

    /// The call under the name of a tool that the frontends have words for, with its
    /// command or its path in the repo; any other call under its title.
    fn sentence(&self, info: &ToolInfo) -> (String, Value) {
        let input = info.raw_input.clone().unwrap_or_else(|| json!({}));
        let text = |key: &str| input.get(key).and_then(Value::as_str);
        let path = || {
            let path = text("file_path")
                .map(Path::new)
                .or_else(|| info.paths.first().map(PathBuf::as_path))?;
            let path = path.strip_prefix(&self.root).unwrap_or(path);
            Some(path.display().to_string())
        };
        let known = match info.kind {
            Some(ToolKind::Execute) => {
                CliScope::command_of(info).map(|command| ("Bash", "command", command))
            }
            Some(ToolKind::Read) => path().map(|path| ("Read", "path", path)),
            Some(ToolKind::Edit) => path().map(|path| ("Edit", "path", path)),
            Some(ToolKind::Search) => {
                text("pattern").map(|pattern| ("Grep", "pattern", pattern.to_string()))
            }
            _ => None,
        };
        let Some((name, key, about)) = known else {
            return (info.title.clone(), input);
        };
        let mut fields = input.as_object().cloned().unwrap_or_default();
        fields.insert(key.to_string(), about.into());
        (name.to_string(), Value::Object(fields))
    }

    /// The text inside a Markdown code block that is the whole text; else the text.
    fn unfenced(text: &str) -> &str {
        let whole = text.trim();
        let ticks = whole.len() - whole.trim_start_matches('`').len();
        let (fence, rest) = whole.split_at(ticks);
        if ticks < 3 {
            return text;
        }
        rest.split_once('\n')
            .and_then(|(_, body)| body.strip_suffix(fence))
            .map_or(text, str::trim_end)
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
                diffs.push(TextDiff {
                    path: diff.path.clone(),
                    old: diff.old_text.clone(),
                    new: diff.new_text.clone(),
                });
            }
        }
        // An update replaces what an earlier one said about the same files.
        info.diffs
            .retain(|old| !diffs.iter().any(|new| new.path == old.path));
        info.diffs.extend(diffs);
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
        self.clock.tool_ends(id, Instant::now());
        let mut parts: Vec<String> = fields
            .content
            .iter()
            .flatten()
            .filter_map(|content| match content {
                ToolCallContent::Content(c) => match &c.content {
                    ContentBlock::Text(text) => Some(Self::unfenced(&text.text).to_string()),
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

#[cfg(test)]
mod tests {
    use agent_client_protocol::schema::v1::{TextContent, ToolCallUpdate};

    use super::*;

    fn mapper() -> UpdateMapper {
        UpdateMapper::new("default", Path::new("/repo"))
    }

    fn call(id: &str, title: &str, kind: ToolKind, input: Value) -> SessionUpdate {
        SessionUpdate::ToolCall(
            ToolCall::new(id.to_string(), title)
                .kind(kind)
                .raw_input(input),
        )
    }

    fn update(id: &str, fields: ToolCallUpdateFields) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id.to_string(), fields))
    }

    fn started(events: &[AgentEvent]) -> Option<(&str, &Value)> {
        events.iter().find_map(|e| match e {
            AgentEvent::ToolCall { name, input, .. } => Some((name.as_str(), input)),
            _ => None,
        })
    }

    /// What `claude-agent-acp` sends to a client that takes background tasks, and OpenCode.
    #[test]
    fn a_command_without_input_waits_for_its_command_line() {
        let mut mapper = mapper();
        let folder = json!({ "cwd": "/repo" });
        let first = mapper.update(call("o", "shell", ToolKind::Execute, folder));
        assert!(first.is_empty(), "{first:?}");
        let first = SessionUpdate::ToolCall(
            ToolCall::new("t".to_string(), "Terminal").kind(ToolKind::Execute),
        );
        assert!(mapper.update(first).is_empty());
        let titled = ToolCallUpdateFields::new().title("git status");
        assert!(mapper.update(update("t", titled)).is_empty());
        let command = json!({ "command": "git status" });
        let fields = ToolCallUpdateFields::new().raw_input(command.clone());
        let events = mapper.update(update("t", fields));
        assert_eq!(started(&events), Some(("Bash", &command)));
    }

    /// What `claude-agent-acp` sends for a command that fails.
    #[test]
    fn a_command_is_announced_with_its_command_line_and_fails_with_its_real_error() {
        let mut mapper = mapper();
        let first = mapper.update(call("t", "Terminal", ToolKind::Execute, json!({})));
        assert!(first.is_empty(), "{first:?}");
        let described = ToolCallUpdateFields::new().raw_input(json!({ "description": "Tests" }));
        assert!(mapper.update(update("t", described)).is_empty());
        let command = json!({ "command": "cargo test", "description": "Tests" });
        let fields = ToolCallUpdateFields::new()
            .title("cargo test")
            .raw_input(command.clone());
        let events = mapper.update(update("t", fields.clone()));
        assert_eq!(started(&events), Some(("Bash", &command)));
        assert!(mapper.update(update("t", fields)).is_empty(), "only once");
        let failed = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Failed)
            .content(vec![ToolCallContent::from(ContentBlock::Text(
                TextContent::new("```\nExit code 1\nboom\n```"),
            ))]);
        let events = mapper.update(update("t", failed));
        assert!(
            matches!(&events[..], [AgentEvent::ToolResult { content, is_error: true, .. }] if content == "Exit code 1\nboom"),
            "{events:?}"
        );
    }

    #[test]
    fn the_model_clock_leaves_out_tools_and_questions() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = ModelClock::default();
        clock.start(at(0));
        clock.tool_starts("a", at(100));
        clock.tool_starts("b", at(150));
        clock.tool_ends("a", at(400));
        clock.tool_ends("b", at(900));
        clock.tool_ends("b", at(950));
        assert_eq!(clock.stop(at(1_000)), 200);
    }

    #[test]
    fn a_usage_update_does_not_cut_a_reply_in_two() {
        use agent_client_protocol::schema::v1::{ContentChunk, UsageUpdate};
        let mut mapper = UpdateMapper::new("default", Path::new("/repo"));
        let says = |text: &str| {
            let text = ContentBlock::Text(TextContent::new(text));
            SessionUpdate::AgentMessageChunk(ContentChunk::new(text))
        };
        let piece = |text: &str| [AgentEvent::MessageDelta { text: text.into() }];
        assert_eq!(mapper.update(says("CHERRY ZE")), piece("CHERRY ZE"));
        let usage = SessionUpdate::UsageUpdate(UsageUpdate::new(1, 2));
        assert_eq!(mapper.update(usage), []);
        assert_eq!(mapper.update(says("BRA")), piece("BRA"));
        let text = "CHERRY ZEBRA".to_string();
        assert_eq!(mapper.flush(), Some(AgentEvent::Message { text }));
    }

    #[test]
    fn a_usage_update_gives_the_size_and_the_cost_of_the_session() {
        use agent_client_protocol::schema::v1::{Cost, UsageUpdate};
        let mut mapper = mapper();
        mapper.update(SessionUpdate::UsageUpdate(UsageUpdate::new(
            21_818, 1_000_000,
        )));
        let usage = mapper.usage.unwrap();
        assert_eq!((usage.context, usage.window), (21_818, 1_000_000));
        assert_eq!(usage.micro_usd, None);
        let priced = UsageUpdate::new(1, 2).cost(Cost::new(0.114_137, "USD"));
        mapper.update(SessionUpdate::UsageUpdate(priced));
        assert_eq!(mapper.usage.unwrap().micro_usd, Some(114_137));
    }

    #[test]
    fn a_held_call_shows_when_it_ends_or_asks() {
        let mut mapper = mapper();
        mapper.update(call("a", "Terminal", ToolKind::Execute, json!({})));
        let failed = ToolCallUpdateFields::new().status(ToolCallStatus::Failed);
        let events = mapper.update(update("a", failed));
        assert_eq!(started(&events), Some(("Terminal", &json!({}))));
        assert_eq!(events.len(), 2, "its start, then its result");
        mapper.update(call("b", "Terminal", ToolKind::Execute, json!({})));
        assert!(mapper.announce("b").is_some());
        assert!(mapper.announce("b").is_none());
    }

    #[test]
    fn files_show_from_the_repo_and_other_tools_by_their_title() {
        let mut mapper = mapper();
        for (kind, input, name, key, want) in [
            (
                ToolKind::Read,
                json!({ "file_path": "/repo/a/x.rs" }),
                "Read",
                "path",
                "a/x.rs",
            ),
            (
                ToolKind::Edit,
                json!({ "file_path": "/else/y.rs" }),
                "Edit",
                "path",
                "/else/y.rs",
            ),
            (
                ToolKind::Search,
                json!({ "pattern": "fn x" }),
                "Grep",
                "pattern",
                "fn x",
            ),
            (
                ToolKind::Other,
                json!({ "q": "docs" }),
                "Look up",
                "q",
                "docs",
            ),
        ] {
            let events = mapper.update(call(want, "Look up", kind, input));
            let (found, input) = started(&events).unwrap();
            assert_eq!((found, input[key].as_str()), (name, Some(want)));
        }
    }

    #[test]
    fn only_a_whole_code_block_loses_its_fence() {
        for (text, want) in [
            ("```\na\nb\n```", "a\nb"),
            ("````sh\na ``` b\n````\n", "a ``` b"),
            ("```\ncut off", "```\ncut off"),
            ("plain", "plain"),
            ("see:\n```\na\n```", "see:\n```\na\n```"),
        ] {
            assert_eq!(UpdateMapper::unfenced(text), want, "{text}");
        }
    }
}
