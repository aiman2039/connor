//! Work an agent leaves running when its turn ends: a command in the background, a monitor.
//!
//! The turn stays open while such work goes on ([`super::CliTurn::background`]): the agent's
//! process lives, so the work does too, the user's messages go to the agent at once, and what
//! the agent asks and says on its own still comes through Connor. The turn ends when nothing
//! is left and the agent is quiet.
//!
//! How each agent tells of it:
//! - `claude-agent-acp` and `codex-acp` send `async_task_*` updates to a client that offers
//!   the `asyncTasks` extension. Claude also starts a turn of its own when a task ends, which
//!   is a task of the type `turn`. Codex does not, so Connor tells it with a prompt.
//! - `opencode acp` has no such update: the result of the call says that it still runs, and
//!   the first thing the agent says after its turn means that one of them ended.

use std::collections::BTreeMap;
use std::time::Duration;

use agent_client_protocol::schema::v1::{ClientCapabilities, SessionId, SessionUpdate};
use agent_client_protocol::{Agent, ConnectionTo, UntypedMessage};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::agent::{AgentEvent, BackgroundKind, BackgroundTask};

/// Without news for this long after the last task ended, the agent has nothing to add.
const QUIET: Duration = Duration::from_secs(3);
/// The same for an agent that does not say when a turn of its own ends.
const QUIET_UNTOLD: Duration = Duration::from_secs(12);
/// Time for an agent to say what it left running after its turn (Codex lists it then).
pub(super) const LIST_WAIT: Duration = Duration::from_secs(3);
/// Time for the agent to stop its work.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const STOP_METHOD: &str = "_session/async_task/stop";
/// Output of an ended command sent to the agent, from the end.
const OUTPUT_CHARS: usize = 2_000;
/// States in which a task goes on.
const LIVE: &[&str] = &["pending", "running", "in_progress", "paused", "stopping"];

/// The background work of one agent session.
pub(super) struct BackgroundWork {
    tasks: BTreeMap<String, BackgroundTask>,
    /// The turn the agent runs on its own.
    turn: Option<String>,
    /// How tasks ended that the agent did not react to.
    ended: Vec<String>,
    /// The last output of the calls that tasks came from, by call.
    outputs: BTreeMap<String, String>,
    /// The agent's own turn is over: from now on it speaks on its own.
    between: bool,
    /// The agent says nothing about the end of its tasks and turns.
    untold: bool,
    /// The last news.
    last: Instant,
}

impl Default for BackgroundWork {
    fn default() -> Self {
        Self {
            tasks: BTreeMap::new(),
            turn: None,
            ended: Vec::new(),
            outputs: BTreeMap::new(),
            between: false,
            untold: false,
            last: Instant::now(),
        }
    }
}

impl BackgroundWork {
    /// What Connor tells the agent it understands.
    pub fn capabilities() -> ClientCapabilities {
        let meta =
            json!({ "jetbrains": { "air": { "version": 1, "capabilities": ["asyncTasks"] } } });
        ClientCapabilities::new().meta(meta.as_object().cloned())
    }

    /// Nothing runs and the agent does nothing on its own.
    pub fn is_idle(&self) -> bool {
        self.tasks.is_empty() && self.turn.is_none()
    }

    /// The agent runs a turn of its own.
    pub fn in_turn(&self) -> bool {
        self.turn.is_some()
    }

    /// The last news of the agent or its work.
    pub fn last_news(&self) -> Instant {
        self.last
    }

    /// When the agent counts as done, if nothing comes until then.
    pub fn quiet_at(&self) -> Instant {
        self.last + if self.untold { QUIET_UNTOLD } else { QUIET }
    }

    /// The agent's turn starts or ends. The event for the frontend when something goes on.
    pub fn turn_ends(&mut self, ends: bool) -> Option<AgentEvent> {
        self.between = ends;
        (!self.is_idle()).then(|| self.event())
    }

    fn event(&self) -> AgentEvent {
        AgentEvent::Background {
            tasks: self.tasks.values().cloned().collect(),
            waits: self.between && self.turn.is_none(),
        }
    }

    /// An `async_task_*` update: the event for the frontend, and the call that a new task
    /// came from.
    pub fn note(&mut self, update: &Value) -> Option<(AgentEvent, Option<String>)> {
        let text = |name: &str| update[name].as_str().map(str::to_string);
        let id = text("asyncTaskId")?;
        self.last = Instant::now();
        match update["sessionUpdate"].as_str()? {
            "async_task_spawned" if update["taskType"] == "turn" => {
                self.turn = Some(id);
                self.ended.clear();
                Some((self.event(), None))
            }
            "async_task_spawned" => {
                let kind = match update["taskType"].as_str() {
                    Some("shell" | "bash" | "local_bash" | "command") => BackgroundKind::Command,
                    _ => BackgroundKind::Task,
                };
                let call = text("toolCallId");
                let task = BackgroundTask {
                    id: id.clone(),
                    name: text("name")
                        .or_else(|| text("description"))
                        .unwrap_or_default(),
                    kind,
                    call: call.clone(),
                };
                self.tasks.insert(id, task);
                Some((self.event(), call))
            }
            "async_task_state_update" => {
                let state = text("state")?;
                if LIVE.contains(&state.as_str()) {
                    return None;
                }
                if self.turn.as_ref() == Some(&id) {
                    self.turn = None;
                    return Some((self.event(), None));
                }
                let task = self.tasks.remove(&id)?;
                // In its turn the agent sees the end itself.
                if self.between {
                    let how = self.how(&task, &state);
                    self.ended.push(how);
                }
                Some((self.event(), None))
            }
            _ => None,
        }
    }

    fn how(&mut self, task: &BackgroundTask, state: &str) -> String {
        let output = task
            .call
            .as_ref()
            .and_then(|call| self.outputs.remove(call));
        let output = output.map_or_default(|text| {
            let skip = text.chars().count().saturating_sub(OUTPUT_CHARS);
            format!(
                "\nIts last output:\n{}",
                text.chars().skip(skip).collect::<String>()
            )
        });
        format!("`{}`: {state}{output}", task.name)
    }

    /// Any other update: the agent speaks or works on its own, so it knows what ended.
    /// `name` is the title of its call.
    pub fn hear(&mut self, update: &SessionUpdate, name: &str) -> Option<AgentEvent> {
        if let SessionUpdate::ToolCallUpdate(call) = update
            && let Some(output) = &call.fields.raw_output
            && let Some(task) = Self::still_runs((&call.tool_call_id.0, name), output)
        {
            self.untold = true;
            self.last = Instant::now();
            self.tasks.insert(task.id.clone(), task);
            return Some(self.event());
        }
        let acts = matches!(
            update,
            SessionUpdate::AgentMessageChunk(_)
                | SessionUpdate::AgentThoughtChunk(_)
                | SessionUpdate::ToolCall(_)
        );
        let news = acts || matches!(update, SessionUpdate::ToolCallUpdate(_));
        if news {
            self.last = Instant::now();
        }
        if !acts || !self.between {
            return None;
        }
        self.ended.clear();
        // It woke up: the oldest one ended. Once for each time it wakes.
        if self.untold && self.turn.is_none() && !self.tasks.is_empty() {
            self.turn = Some(String::new());
            self.tasks.pop_first();
            return Some(self.event());
        }
        None
    }

    /// The task of a finished call whose result says that the work goes on (`opencode`).
    fn still_runs((call, name): (&str, &str), output: &Value) -> Option<BackgroundTask> {
        let meta = output.get("metadata")?;
        if meta["status"] != "running" {
            return None;
        }
        let id = |name: &str| meta[name].as_str().map(str::to_string);
        let shell = id("shellID");
        let kind = if shell.is_some() {
            BackgroundKind::Command
        } else {
            BackgroundKind::Task
        };
        let id = shell.or_else(|| id("jobID")).or_else(|| id("sessionID"))?;
        Some(BackgroundTask {
            id,
            name: name.to_string(),
            kind,
            call: Some(call.to_string()),
        })
    }

    /// Keeps the output of a call that a task came from.
    pub fn keep_output(&mut self, event: &AgentEvent) {
        if let AgentEvent::ToolResult { id, content, .. } = event
            && self.tasks.values().any(|t| t.call.as_ref() == Some(id))
        {
            self.outputs.insert(id.clone(), content.clone());
        }
    }

    /// It is quiet: a turn whose end the agent does not tell is over.
    pub fn settle(&mut self) -> Option<AgentEvent> {
        let over = self.untold && self.turn.take().is_some();
        over.then(|| self.event())
    }

    /// Whether the end of the quiet time means something: nothing runs, or only a turn whose
    /// end the agent does not tell.
    pub fn can_settle(&self) -> bool {
        self.is_idle() || (self.untold && self.in_turn())
    }

    /// The note for the agent about the tasks that ended without it.
    pub fn take_note(&mut self) -> Option<String> {
        let ended = std::mem::take(&mut self.ended);
        (!ended.is_empty()).then(|| {
            format!(
                "[background] Connor says that this ended after your turn:\n{}\nGo on with what waited for it, and tell the user in a few words how it ended.",
                ended.join("\n")
            )
        })
    }

    /// The tasks to stop, which are gone after this.
    pub fn drain(&mut self) -> Vec<BackgroundTask> {
        self.ended.clear();
        self.turn = None;
        std::mem::take(&mut self.tasks).into_values().collect()
    }

    /// Asks the agent to stop `tasks`. The end of its process stops what is left.
    pub async fn stop(cx: &ConnectionTo<Agent>, session: &SessionId, tasks: &[BackgroundTask]) {
        let stops = tasks.iter().filter_map(|task| {
            let params = json!({ "sessionId": session.0, "asyncTaskId": task.id });
            let request = UntypedMessage::new(STOP_METHOD, params).ok()?;
            Some(cx.send_request(request).block_task())
        });
        let all = futures_util::future::join_all(stops);
        let _ = tokio::time::timeout(STOP_TIMEOUT, all).await;
    }
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::schema::v1::{
        ContentBlock, ContentChunk, TextContent, ToolCallUpdate, ToolCallUpdateFields,
    };

    use super::*;

    fn spawned(id: &str, kind: &str, call: &str) -> Value {
        json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": id, "name": "npm test",
            "taskType": kind, "toolCallId": call })
    }

    fn state(id: &str, state: &str) -> Value {
        json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": id, "state": state })
    }

    fn says() -> SessionUpdate {
        let text = ContentBlock::Text(TextContent::new("done"));
        SessionUpdate::AgentMessageChunk(ContentChunk::new(text))
    }

    fn count(event: &AgentEvent) -> usize {
        match event {
            AgentEvent::Background { tasks, .. } => tasks.len(),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_task_that_ends_between_turns_gives_one_note_with_its_output() {
        let mut work = BackgroundWork::default();
        let (event, call) = work.note(&spawned("t1", "shell", "c1")).unwrap();
        assert_eq!((count(&event), call.as_deref()), (1, Some("c1")));
        work.turn_ends(true);
        work.keep_output(&AgentEvent::ToolResult {
            id: "c1".into(),
            content: "3 passed".into(),
            is_error: false,
        });
        assert!(work.note(&state("t1", "running")).is_none());
        let (event, _) = work.note(&state("t1", "completed")).unwrap();
        assert_eq!(count(&event), 0);
        let note = work.take_note().unwrap();
        assert!(
            note.contains("`npm test`: completed") && note.contains("3 passed"),
            "{note}"
        );
        assert!(work.take_note().is_none() && work.is_idle());
    }

    #[tokio::test]
    async fn an_agent_that_reacts_or_was_in_its_turn_gets_no_note() {
        let mut work = BackgroundWork::default();
        work.note(&spawned("t1", "shell", "c1"));
        work.note(&state("t1", "failed"));
        assert!(work.take_note().is_none(), "it ended inside the turn");
        work.turn_ends(true);
        work.note(&spawned("t2", "shell", "c2"));
        work.note(&state("t2", "completed"));
        // Claude starts a turn of its own.
        let waits = |noted: Option<(AgentEvent, Option<String>)>| match noted.unwrap().0 {
            AgentEvent::Background { waits, .. } => waits,
            other => panic!("{other:?}"),
        };
        assert!(!waits(work.note(&spawned("w", "turn", ""))));
        assert!(work.in_turn() && !work.is_idle());
        assert!(waits(work.note(&state("w", "completed"))));
        assert!(work.is_idle() && work.take_note().is_none());
    }

    #[tokio::test]
    async fn a_result_that_says_it_still_runs_is_a_task_until_the_agent_wakes() {
        let mut work = BackgroundWork::default();
        let fields = ToolCallUpdateFields::new()
            .raw_output(json!({ "metadata": { "status": "running", "shellID": "sh1" } }));
        let update = SessionUpdate::ToolCallUpdate(ToolCallUpdate::new("c1", fields));
        assert_eq!(count(&work.hear(&update, "npm test").unwrap()), 1);
        assert!(work.hear(&says(), "").is_none(), "still its turn");
        work.turn_ends(true);
        assert_eq!(count(&work.hear(&says(), "").unwrap()), 0);
        assert!(work.in_turn());
        assert!(work.hear(&says(), "").is_none());
        assert!(work.can_settle() && !work.is_idle());
        work.settle();
        assert!(work.is_idle() && work.take_note().is_none());
    }
}
