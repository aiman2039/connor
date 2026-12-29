//! The conversation as the model reads it before the next message, block by block, and the
//! user's changes to it (`/context`).
//!
//! The thread log is append-only: a changed message is kept in
//! [`AgentThread::rewritten_messages`] and replaces the logged one on load.

use crate::agent::runner::AgentRunner;
use crate::agent::thread::AgentThread;
use crate::llm::{ContentBlock, Role};

/// Stands for a text the user emptied: a message must have content, and a tool call must
/// keep its result.
const REMOVED: &str = "[removed by the user]";

/// Where a block is, from the start of the thread log (compacted messages count), so it
/// stays right after a compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryPlace {
    pub message: usize,
    /// Index in the message's content.
    pub at: usize,
}

/// One block of the conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryPart<'a> {
    pub place: HistoryPlace,
    pub role: Role,
    pub block: &'a ContentBlock,
    /// Estimated; 0 for an image.
    pub tokens: u64,
}

impl HistoryPart<'_> {
    /// The text the user can change. `None` for a tool call (its result answers exactly that
    /// call) and an image.
    pub fn text(&self) -> Option<&str> {
        match self.block {
            ContentBlock::Text { text } => Some(text),
            ContentBlock::ToolResult { content, .. } => Some(content),
            ContentBlock::ToolUse { .. } | ContentBlock::Image(_) => None,
        }
    }
}

impl AgentThread {
    /// The conversation in order, without the messages that compaction put into the summary
    /// and without the notes that wait for the next message ([`Self::pending_context`]).
    pub fn history(&self) -> Vec<HistoryPart<'_>> {
        let last = self.messages.len().saturating_sub(1);
        let mut parts = Vec::new();
        for (index, message) in self.messages.iter().enumerate() {
            for (at, block) in message.content.iter().enumerate() {
                let waits = index == last
                    && message.role == Role::User
                    && matches!(block, ContentBlock::Text { text } if text.starts_with("[context] "));
                if waits {
                    continue;
                }
                parts.push(HistoryPart {
                    place: HistoryPlace {
                        message: self.compacted_messages + index,
                        at,
                    },
                    role: message.role,
                    block,
                    tokens: match block {
                        ContentBlock::Text { text } => AgentRunner::estimate_tokens(text),
                        ContentBlock::ToolResult { content, .. } => {
                            AgentRunner::estimate_tokens(content)
                        }
                        ContentBlock::ToolUse { input, .. } => {
                            AgentRunner::estimate_tokens(&input.to_string())
                        }
                        ContentBlock::Image(_) => 0,
                    },
                });
            }
        }
        parts
    }

    /// Replaces the text of one block; the model reads the new one from the next message on.
    /// An empty text leaves a short note in its place.
    pub fn edit_history(&mut self, place: HistoryPlace, text: &str) -> Result<(), String> {
        let gone = "this message is not in the conversation any more";
        let index = place
            .message
            .checked_sub(self.compacted_messages)
            .ok_or(gone)?;
        let waits = index + 1 == self.messages.len();
        let message = self.messages.get_mut(index).ok_or(gone)?;
        let old = match message.content.get_mut(place.at).ok_or(gone)? {
            ContentBlock::Text { text } => text,
            ContentBlock::ToolResult { content, .. } => content,
            ContentBlock::ToolUse { .. } | ContentBlock::Image(_) => {
                return Err("a tool call and an image cannot be changed".to_string());
            }
        };
        let text = match text.trim_end() {
            text if text.trim().is_empty() => REMOVED,
            text => text,
        };
        if old == text {
            return Ok(());
        }
        let before = AgentRunner::estimate_tokens(old);
        *old = text.to_string();
        // The provider's own copy of the turn has the old text, and is sent instead.
        message.raw = None;
        self.context_tokens =
            (self.context_tokens + AgentRunner::estimate_tokens(text)).saturating_sub(before);
        if waits && message.role == Role::User {
            // Not in the log yet, and it can still grow: it is saved as it is.
            self.rewritten_messages.remove(&place.message);
        } else {
            self.rewritten_messages
                .insert(place.message, message.content.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::llm::{Message, Provider, RawTurn};

    fn text(text: &str) -> ContentBlock {
        ContentBlock::Text { text: text.into() }
    }

    fn thread() -> AgentThread {
        let mut thread = AgentThread::new("t".into(), ".".into(), "g".into());
        let call = ContentBlock::ToolUse {
            id: "c1".into(),
            name: "read_file".into(),
            input: json!({ "path": "a.rs" }),
        };
        let result = ContentBlock::ToolResult {
            tool_use_id: "c1".into(),
            content: "a long file".into(),
            is_error: false,
        };
        let raw = |items| {
            Some(RawTurn {
                provider: Provider::Anthropic,
                items,
            })
        };
        for (role, content, raw) in [
            (Role::User, vec![text("read it")], None),
            (Role::Assistant, vec![text("I will"), call], raw(vec![])),
            (Role::User, vec![result], None),
            (Role::Assistant, vec![text("the old name")], raw(vec![])),
        ] {
            thread.messages.push(Message { role, content, raw });
        }
        thread.compacted_messages = 10;
        thread.context_tokens = 100;
        thread
    }

    #[test]
    fn history_lists_every_block_but_not_the_notes_that_wait() {
        let mut thread = thread();
        thread.add_context("later");
        thread.add_command_note(&["ls".into()], "a.rs");
        let parts = thread.history();
        let places: Vec<_> = parts
            .iter()
            .map(|p| (p.place.message, p.place.at))
            .collect();
        assert_eq!(
            places,
            [(10, 0), (11, 0), (11, 1), (12, 0), (13, 0), (14, 1)]
        );
        assert_eq!(parts[2].text(), None, "a call");
        assert_eq!(parts[3].text(), Some("a long file"));
        assert_eq!(parts[3].tokens, 3);
    }

    #[test]
    fn an_edit_drops_the_raw_turn_and_is_kept_for_the_store() {
        let mut thread = thread();
        let place = |message, at| HistoryPlace { message, at };
        thread
            .edit_history(place(13, 0), "the new name, longer\n")
            .unwrap();
        assert_eq!(thread.messages[3].content, [text("the new name, longer")]);
        assert_eq!(thread.messages[3].raw, None);
        assert_eq!(
            thread.rewritten_messages.get(&13),
            Some(&vec![text("the new name, longer")])
        );
        assert_eq!(thread.context_tokens, 102);
        // An emptied result still answers its call.
        thread.edit_history(place(12, 0), "  \n").unwrap();
        assert_eq!(thread.history()[3].text(), Some(REMOVED));
        // The same text changes nothing.
        thread.edit_history(place(11, 0), "I will").unwrap();
        assert!(thread.messages[1].raw.is_some());
        for (message, at) in [(11, 1), (9, 0), (20, 0), (13, 4)] {
            assert!(thread.edit_history(place(message, at), "x").is_err());
        }
    }

    #[test]
    fn a_message_that_waits_can_grow_after_an_edit() {
        let mut thread = thread();
        thread.add_command_note(&["ls".into()], "a.rs");
        let place = HistoryPlace { message: 14, at: 0 };
        thread.edit_history(place, "[command] $ ls\nb.rs").unwrap();
        assert!(thread.rewritten_messages.is_empty());
    }
}
