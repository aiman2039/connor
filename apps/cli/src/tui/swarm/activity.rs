//! What a run does now, read from the events its host sees.

use std::time::Instant;

use connor_backend::agent::{AgentEvent, RunHeartbeat, RunPhase, TodoItem, TodoStatus};

use crate::tui::view::steps::{Activity, Steps};

/// What a worker does now, for its row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doing {
    pub text: String,
    /// Done and all items of its to-do list.
    pub todo: Option<(usize, usize)>,
}

/// The heartbeat of a run in this process, with what the run does.
pub struct WorkerBeat {
    beat: RunHeartbeat,
    /// `None`: an agent CLI, which sends no phases.
    phase: Option<RunPhase>,
    /// The reply streams.
    writes: bool,
    /// The tool calls without a result yet: id and sentence.
    calls: Vec<(String, String)>,
    todo: Option<(usize, usize)>,
    began: Instant,
    /// Since when [`Self::doing`] says the same.
    since: Instant,
}

impl WorkerBeat {
    pub fn new(now: Instant) -> Self {
        Self {
            beat: RunHeartbeat::new(now),
            phase: None,
            writes: false,
            calls: Vec::new(),
            todo: None,
            began: now,
            since: now,
        }
    }

    /// The next message of the same run starts: open calls of the last turn are gone.
    pub fn next_turn(&mut self, now: Instant) {
        self.beat = RunHeartbeat::new(now);
        self.phase = None;
        self.writes = false;
        self.calls.clear();
        self.began = now;
        self.since = now;
    }

    pub fn touch(&mut self, now: Instant) {
        self.beat.touch(now);
    }

    pub fn stalled_secs(&self, now: Instant) -> Option<u64> {
        self.beat.stalled_secs(now)
    }

    pub fn note(&mut self, event: &AgentEvent, now: Instant) {
        let before = self.text();
        let newest = self.calls.last().map(|(id, _)| id.clone());
        self.take(event, now);
        // The same command again is a new action.
        if self.text() != before || self.calls.last().map(|(id, _)| id) != newest.as_ref() {
            self.since = now;
        }
    }

    pub fn activity(&self, now: Instant) -> Activity {
        Activity {
            text: self.text(),
            action: now.saturating_duration_since(self.since),
            run: now.saturating_duration_since(self.began),
        }
    }

    fn take(&mut self, event: &AgentEvent, now: Instant) {
        self.beat.note(event, now);
        match event {
            AgentEvent::MessageDelta { .. } => self.writes = true,
            AgentEvent::ToolCall { id, name, input } => {
                self.writes = false;
                if let Some(text) = Steps::now(name, input) {
                    self.calls.push((id.clone(), text));
                }
            }
            AgentEvent::ToolResult { id, .. } => self.calls.retain(|(call, _)| call != id),
            AgentEvent::Phase(view) => {
                self.phase = Some(view.phase);
                self.writes = false;
                if view.phase != RunPhase::RunningTools {
                    self.calls.clear();
                }
            }
            AgentEvent::Message { .. } | AgentEvent::StreamReset => self.writes = false,
            AgentEvent::Todo { items } => self.list(items),
            _ => {}
        }
    }

    /// The run's to-do list now.
    pub fn list(&mut self, items: &[TodoItem]) {
        let done = items
            .iter()
            .filter(|item| item.status == TodoStatus::Done)
            .count();
        self.todo = (!items.is_empty()).then_some((done, items.len()));
    }

    pub fn doing(&self) -> Doing {
        Doing {
            text: self.text(),
            todo: self.todo,
        }
    }

    fn text(&self) -> String {
        match (self.calls.last(), self.phase) {
            (Some((_, call)), _) => call.clone(),
            (None, _) if self.writes => "Writing a reply".to_string(),
            (None, Some(RunPhase::RunningTools)) => "Using its tools".to_string(),
            (None, Some(RunPhase::Finishing)) => "Running the last checks".to_string(),
            (None, _) => "Thinking".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use connor_backend::agent::{RunMachine, RunPhaseView};
    use serde_json::json;

    use super::*;

    fn call(id: &str, path: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: "edit_file".into(),
            input: json!({ "path": path }),
        }
    }

    fn result(id: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.into(),
            content: "ok".into(),
            is_error: false,
        }
    }

    #[test]
    fn the_time_of_an_action_starts_over_and_the_time_of_the_run_goes_on() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut beat = WorkerBeat::new(start);
        let seen = |beat: &WorkerBeat, secs| {
            let now = beat.activity(at(secs));
            (now.text, now.action.as_secs(), now.run.as_secs())
        };
        assert_eq!(seen(&beat, 4), ("Thinking".to_string(), 4, 4));
        beat.note(&call("c1", "a.rs"), at(5));
        assert_eq!(seen(&beat, 8), ("Editing a.rs".to_string(), 3, 8));
        // An event that changes nothing keeps the time; the same call again does not.
        beat.note(&AgentEvent::Todo { items: Vec::new() }, at(9));
        assert_eq!(seen(&beat, 10).1, 5);
        beat.note(&call("c2", "a.rs"), at(12));
        assert_eq!(seen(&beat, 13), ("Editing a.rs".to_string(), 1, 13));
    }

    #[test]
    fn a_run_says_its_newest_open_call_then_its_phase_and_its_list() {
        let now = Instant::now();
        let mut beat = WorkerBeat::new(now);
        let doing = |beat: &WorkerBeat| beat.doing().text;
        assert_eq!(doing(&beat), "Thinking");
        beat.note(&call("c1", "a.rs"), now);
        beat.note(&call("c2", "b.rs"), now);
        assert_eq!(doing(&beat), "Editing b.rs");
        beat.note(&result("c2"), now);
        assert_eq!(doing(&beat), "Editing a.rs");
        // A new turn does not show a call that got no result.
        beat.next_turn(now);
        assert_eq!(doing(&beat), "Thinking");
        beat.note(&AgentEvent::MessageDelta { text: "x".into() }, now);
        assert_eq!(doing(&beat), "Writing a reply");
        beat.note(
            &AgentEvent::Phase(RunPhaseView {
                phase: RunPhase::Finishing,
                ..RunMachine::default().view()
            }),
            now,
        );
        assert_eq!(doing(&beat), "Running the last checks");
        let item = |status| TodoItem {
            text: "t".into(),
            status,
        };
        let items = vec![item(TodoStatus::Done), item(TodoStatus::Pending)];
        beat.note(&AgentEvent::Todo { items }, now);
        assert_eq!(beat.doing().todo, Some((1, 2)));
        beat.list(&[]);
        assert_eq!(beat.doing().todo, None);
    }
}
