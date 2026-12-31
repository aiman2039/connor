//! The user turn a thread is in: where it starts, and what it did. The message shapes do
//! not say this: a prompt can join a message of tool results (after a cancel or the step
//! limit), `[hook]` and `[gate]` notes are user messages inside a turn, and compaction
//! removes steps of a long turn. So [`Turn`] is saved with the thread.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::prune::{MID_TURN_NOTE, PRUNE_MARK, PruneHelpers};
use crate::agent::checks::NOTE_PREFIXES;
use crate::agent::thread::AgentThread;
use crate::llm::{ContentBlock, Message, Role};

/// Tools whose `path` input names a file the turn changed.
const WRITE_TOOLS: [&str; 2] = ["write_file", "edit_file"];
/// Stands for tool results whose calls went into the summary.
const RESULTS_NOTE: &str = "[Connor] The summary has the earlier tool results.";

/// The current (or last) turn of a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::agent) struct Turn {
    /// The thread-log index of the message with the user's prompt (compacted messages
    /// count); after a cut inside the turn, of the note that repeats it.
    pub start: usize,
    /// Calls per tool in the steps of this turn that compaction removed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub calls: BTreeMap<String, usize>,
    /// Files written in those steps, and in an unchecked turn that this one continues.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub files: BTreeSet<String>,
    /// What the user added while the turn ran. The turn stays one turn: its limits, its
    /// checks and its gate do not start again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Added>,
    /// The step limit stopped the turn before its gate and its checks: the next turn
    /// checks this one's files too, against the same baseline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchecked: bool,
}

/// A message that the user sent inside a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::agent) struct Added {
    /// The thread-log index of the message that has it.
    pub at: usize,
    pub text: String,
}

impl AgentThread {
    /// Adds the user's message `text` to the current turn, as `blocks` (with hook context).
    pub(in crate::agent) fn steer(&mut self, text: &str, blocks: Vec<ContentBlock>) {
        let start = self.compacted_messages + self.turn_start();
        self.push_user_blocks(blocks);
        let at = self.compacted_messages + self.messages.len() - 1;
        let turn = self.turn.get_or_insert_with(|| Turn {
            start,
            ..Turn::default()
        });
        turn.added.push(Added {
            at,
            text: text.to_string(),
        });
    }

    /// The user's request of the current turn up to the message at `at`, verbatim: the
    /// prompt, then what the user added.
    pub(in crate::agent) fn turn_request(&self, at: usize) -> String {
        let start = self.turn_start();
        let mut request = PruneHelpers::turn_prompt(&self.messages, start);
        let log = |index: usize| self.compacted_messages + index;
        for added in self.turn.iter().flat_map(|turn| &turn.added) {
            if added.at > log(start) && added.at <= log(at) {
                request.push_str("\n\nThe user added later:\n");
                request.push_str(&added.text);
            }
        }
        request
    }

    /// Where turns start in the first `end` messages. Nothing after the start of the
    /// current turn starts one.
    pub(in crate::agent) fn turn_starts(&self, end: usize) -> Vec<usize> {
        let mut starts = TurnHelpers::starts(&self.messages[..end]);
        if self.turn.is_some() {
            let start = self.turn_start();
            starts.retain(|&i| i < start);
            if start < end {
                starts.push(start);
            }
        }
        starts
    }

    /// The index in `messages` where the current turn starts. For a log from before
    /// [`Turn`] was saved, the newest message that looks like a prompt.
    pub(in crate::agent) fn turn_start(&self) -> usize {
        match &self.turn {
            Some(turn) => turn
                .start
                .saturating_sub(self.compacted_messages)
                .min(self.messages.len()),
            None => TurnHelpers::starts(&self.messages).pop().unwrap_or(0),
        }
    }

    /// Calls of the tools `names` in the current turn before the call `call_id`.
    pub(in crate::agent) fn turn_calls(&self, names: &[&str], call_id: &str) -> usize {
        let removed: usize = self.turn.as_ref().map_or(0, |turn| {
            names.iter().filter_map(|name| turn.calls.get(*name)).sum()
        });
        let kept = TurnHelpers::calls(&self.messages[self.turn_start()..])
            .filter(|(_, tool)| names.contains(tool))
            .take_while(|(id, _)| *id != call_id)
            .count();
        removed + kept
    }

    /// Files the write tools wrote in the current turn (repo-relative).
    pub(in crate::agent) fn turn_files(&self) -> BTreeSet<String> {
        let mut files = TurnHelpers::files(&self.messages[self.turn_start()..]);
        if let Some(turn) = &self.turn {
            files.extend(turn.files.iter().cloned());
        }
        files
    }

    /// Keeps what the turn did up to the tool results at `at`, before a cut inside the
    /// turn removes those steps. The turn then starts at `at`.
    pub(in crate::agent) fn keep_turn_steps(&mut self, at: usize) {
        let files = self.turn_files_until(at);
        let removed = &self.messages[self.turn_start()..=at];
        let mut turn = self.turn.clone().unwrap_or_default();
        for (_, tool) in TurnHelpers::calls(removed) {
            *turn.calls.entry(tool.to_string()).or_default() += 1;
        }
        turn.files.extend(files);
        turn.start = self.compacted_messages + at;
        turn.added.retain(|added| added.at > turn.start);
        self.turn = Some(turn);
    }

    fn turn_files_until(&self, at: usize) -> BTreeSet<String> {
        TurnHelpers::files(&self.messages[self.turn_start()..=at])
    }

    /// What [`Self::drop_leading`] at `at` removes: the messages before it, and the tool
    /// results in it, whose calls go too.
    pub(in crate::agent) fn leading(&self, at: usize) -> Vec<Message> {
        let mut removed = self.messages[..at].to_vec();
        if at > 0
            && let Some(message) = self.messages.get(at)
        {
            let content: Vec<ContentBlock> = message
                .content
                .iter()
                .filter(|b| matches!(b, ContentBlock::ToolResult { .. }))
                .cloned()
                .collect();
            if !content.is_empty() {
                removed.push(Message {
                    role: message.role,
                    content,
                    raw: None,
                });
            }
        }
        removed
    }

    /// Drops the first `at` messages from the history sent to the model (compaction, a
    /// handoff); the thread log keeps them. Results of dropped calls leave the first
    /// message that stays: a provider refuses a result without its call.
    pub(crate) fn drop_leading(&mut self, at: usize) {
        self.messages.drain(..at);
        self.compacted_messages += at;
        let first = self.compacted_messages;
        self.rewritten_messages.retain(|&index, _| index >= first);
        if at == 0 {
            return;
        }
        let trailing = self.messages.len() == 1;
        let Some(message) = self.messages.first_mut() else {
            return;
        };
        let before = message.content.len();
        message
            .content
            .retain(|b| !matches!(b, ContentBlock::ToolResult { .. }));
        if message.content.len() == before {
            return;
        }
        if message.content.is_empty() {
            message.content.push(ContentBlock::Text {
                text: RESULTS_NOTE.to_string(),
            });
        }
        // A trailing user message is not in the log yet: it is saved as it is then.
        if !trailing {
            self.rewritten_messages
                .insert(first, message.content.clone());
        }
    }

    /// Forgets the components whose local rules (`AgentRunner::note_local_rules`) a prune
    /// or a cut removed from the tool results, also in part: the next access adds them again.
    pub(in crate::agent) fn forget_cut_rules(&mut self) {
        let mut loaded = std::mem::take(&mut self.loaded_components);
        loaded.retain(|component| {
            let head = format!("[context] LOCAL RULES for component `{component}`");
            self.messages
                .iter()
                .flat_map(|message| &message.content)
                .chain(&self.step_results)
                .any(|block| {
                    matches!(block, ContentBlock::ToolResult { content, .. }
                        if content.rfind(&head).is_some_and(|at| !content[at..].contains(PRUNE_MARK)))
                })
        });
        self.loaded_components = loaded;
    }
}

/// Reads turns from plain messages.
pub(in crate::agent) struct TurnHelpers;

impl TurnHelpers {
    /// Where turns start, as well as the messages can tell: user messages with a text that
    /// is not a note of Connor. For the older turns, which have no [`Turn`].
    pub fn starts(messages: &[Message]) -> Vec<usize> {
        messages
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.role == Role::User
                    && m.content.iter().any(|b| match b {
                        ContentBlock::Text { text } => !Self::is_note(text),
                        _ => false,
                    })
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// A note that Connor added to a user message, not the user's own text.
    pub fn is_note(text: &str) -> bool {
        NOTE_PREFIXES.iter().any(|p| text.starts_with(p))
            || text.starts_with("[command] ")
            || (text.starts_with("[Connor]") && !text.starts_with(MID_TURN_NOTE))
    }

    /// Every tool call `(id, tool)`, in order.
    fn calls(messages: &[Message]) -> impl Iterator<Item = (&str, &str)> {
        messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, name, .. } => Some((id.as_str(), name.as_str())),
                _ => None,
            })
    }

    /// Files that write calls wrote; a call with an error result wrote none.
    fn files(messages: &[Message]) -> BTreeSet<String> {
        let blocks = || messages.iter().flat_map(|m| &m.content);
        let failed: BTreeSet<&str> = blocks()
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    is_error: true,
                    ..
                } => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        blocks()
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, name, input }
                    if WRITE_TOOLS.contains(&name.as_str()) && !failed.contains(id.as_str()) =>
                {
                    input
                        .get("path")
                        .and_then(|p| p.as_str())
                        .map(str::to_string)
                }
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text { text: t.into() }
    }

    fn call(id: &str, tool: &str, path: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: id.into(),
                name: tool.into(),
                input: json!({ "path": path }),
            }],
            raw: None,
        }
    }

    fn result(id: &str) -> ContentBlock {
        ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content: "r".into(),
            is_error: false,
        }
    }

    fn thread() -> AgentThread {
        AgentThread::new("t".into(), ".".into(), String::new())
    }

    fn files(thread: &AgentThread) -> Vec<String> {
        thread.turn_files().into_iter().collect()
    }

    /// A prompt after a cancel or the step limit joins the message with the last results.
    #[test]
    fn a_prompt_that_joins_tool_results_starts_a_turn() {
        let mut t = thread();
        t.begin_turn();
        t.push_user_blocks(vec![text("first")]);
        t.messages.push(call("1", "write_file", "old.rs"));
        t.push_user_blocks(vec![result("1")]);
        t.begin_turn();
        t.push_user_blocks(vec![text("[hook] note"), text("second")]);
        assert_eq!(t.turn_start(), 2);
        t.messages.push(call("2", "write_file", "new.rs"));
        t.push_user_blocks(vec![result("2")]);
        assert_eq!(files(&t), ["new.rs"]);
        assert_eq!(t.turn_calls(&["write_file"], "none"), 1);
        // A log without the record finds the same start.
        t.turn = None;
        assert_eq!(t.turn_start(), 2);
    }

    #[test]
    fn a_note_inside_a_turn_does_not_start_one() {
        let mut t = thread();
        t.begin_turn();
        t.push_user_blocks(vec![text("[Connor] is a fine name; fix it")]);
        for (id, note) in [
            ("1", "[gate] fix"),
            ("2", "[hook] go on"),
            ("3", "[Connor] Rules changed (AGENTS.md)"),
        ] {
            t.messages.push(call(id, "write_file", id));
            t.push_user_blocks(vec![result(id), text(note)]);
        }
        assert_eq!(files(&t), ["1", "2", "3"]);
        assert_eq!(t.turn_calls(&["write_file"], "3"), 2);
    }

    #[test]
    fn a_cut_inside_the_turn_keeps_its_calls_and_files() {
        let mut t = thread();
        t.begin_turn();
        t.push_user_blocks(vec![text("go")]);
        for id in ["1", "2", "3"] {
            t.messages.push(call(id, "write_file", id));
            t.push_user_blocks(vec![result(id)]);
        }
        t.keep_turn_steps(4);
        t.messages[4].content = vec![text(MID_TURN_NOTE)];
        t.drop_leading(4);
        assert_eq!((t.compacted_messages, t.turn_start()), (4, 0));
        assert_eq!(files(&t), ["1", "2", "3"]);
        assert_eq!(t.turn_calls(&["write_file"], "none"), 3);
        assert_eq!(t.turn_calls(&["write_file"], "3"), 2);
    }

    /// A cut at a prompt that joined tool results: their calls are gone, so they go too.
    #[test]
    fn a_cut_leaves_no_result_without_its_call() {
        let mut t = thread();
        t.push_user_blocks(vec![text("first")]);
        t.messages.push(call("1", "read_file", "a"));
        t.begin_turn();
        t.push_user_blocks(vec![result("1"), text("second")]);
        t.messages.push(call("2", "read_file", "b"));
        assert_eq!(
            t.leading(2).last().map(|m| m.content.clone()),
            Some(vec![result("1")])
        );
        t.drop_leading(2);
        assert_eq!(t.messages[0].content, [text("second")]);
        assert_eq!(
            t.rewritten_messages.get(&2),
            Some(&vec![text("second")]),
            "a load gives the same history"
        );
    }

    #[test]
    fn only_an_unchecked_turn_leaves_its_files_to_the_next() {
        for unchecked in [false, true] {
            let mut t = thread();
            t.begin_turn();
            t.push_user_blocks(vec![text("go")]);
            t.messages.push(call("1", "write_file", "a.rs"));
            t.push_user_blocks(vec![result("1")]);
            if let Some(turn) = &mut t.turn {
                turn.unchecked = unchecked;
            }
            t.turn_gate = Some(crate::agent::TurnGateState {
                baseline: None,
                sent_back: 2,
            });
            t.begin_turn();
            t.push_user_blocks(vec![text("continue")]);
            assert_eq!(files(&t).len(), usize::from(unchecked));
            assert_eq!(t.turn_gate.map(|g| g.sent_back), unchecked.then_some(0));
        }
    }
}
