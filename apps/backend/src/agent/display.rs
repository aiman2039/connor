//! What a saved thread shows as: the lines a live run showed, rebuilt from the logged
//! records. Shared by the terminal UI and ACP `session/load`.
//!
//! - A `[command] $ argv` note is the `!cmd` it came from: the command and its result.
//! - `[context] [file …]` notes of `@path` mentions are one "attached: …" line.
//! - `[hook]`, `[check]` and cut-off reply notes are not shown: their logged events are.
//! - Logged notices (see [`super::ThreadNotice`]) show where they happened.

use super::mentions::{MentionReport, MentionSkip};
use super::thread::{AgentEvent, AgentThread};
use crate::llm::{ContentBlock, Role};

/// The note a `!cmd` result becomes (see [`AgentThread::add_command_note`]).
const COMMAND_NOTE: &str = "[command] $ ";
/// The note an `@path` mention becomes.
const FILE_NOTE: &str = "[context] [file ";
const CONTEXT_NOTE: &str = "[context] ";
/// Notes whose events are logged and shown instead.
const HIDDEN_NOTES: [&str; 4] = [
    "[hook]",
    "[check]",
    super::runner::CUT_NOTE,
    super::runner::FULL_NOTE,
];

/// One line (or group) of a saved thread.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayItem<'a> {
    /// A block shown as it is: user or assistant text, a tool call or result, an image.
    Block {
        /// Index in `thread.messages`.
        message: usize,
        /// Index in the message's content.
        at: usize,
        role: Role,
        block: &'a ContentBlock,
    },
    /// A `!cmd` the user ran.
    Command(CommandRun<'a>),
    /// The files `@path` mentions attached: `attached: 1 file (a.rs)`.
    Attached(String),
    /// Another `[context]` note (chart selection, review findings, …), without the marker.
    Context(&'a str),
    /// A logged run event.
    Event(&'a AgentEvent),
}

/// A `!cmd` as the live run showed it: the command line and the `run_command` result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRun<'a> {
    /// A stable id for the tool line: `cmd_<message>_<block>`.
    pub id: String,
    /// The argv joined by spaces.
    pub command: &'a str,
    /// The result: `exit N` and the output.
    pub output: &'a str,
    /// `false` when the command exited 0.
    pub is_error: bool,
}

impl CommandRun<'_> {
    /// The argv as the input of a `run_command` call (split on whitespace).
    pub fn input(&self) -> serde_json::Value {
        serde_json::json!({ "argv": self.command.split_whitespace().collect::<Vec<_>>() })
    }
}

pub struct DisplayHelpers;

impl DisplayHelpers {
    /// The thread's lines in order: each message's blocks, with the logged notices
    /// between the messages they followed.
    pub fn items(thread: &AgentThread) -> Vec<DisplayItem<'_>> {
        let mut items = Vec::new();
        let mut notices = Self::notices(thread).peekable();
        for (index, message) in thread.messages.iter().enumerate() {
            while let Some((_, event)) = notices.next_if(|(at, _)| *at <= index) {
                items.push(DisplayItem::Event(event));
            }
            Self::message_items(index, message.role, &message.content, &mut items);
        }
        items.extend(notices.map(|(_, event)| DisplayItem::Event(event)));
        items
    }

    /// Logged notices with their position in `thread.messages`, in order.
    fn notices(thread: &AgentThread) -> impl Iterator<Item = (usize, &AgentEvent)> {
        let mut notices: Vec<(usize, &AgentEvent)> = thread
            .notices
            .iter()
            .filter(|n| n.at >= thread.compacted_messages)
            .map(|n| (n.at - thread.compacted_messages, &n.event))
            .collect();
        notices.sort_by_key(|(at, _)| *at);
        notices.into_iter()
    }

    fn message_items<'a>(
        index: usize,
        role: Role,
        content: &'a [ContentBlock],
        items: &mut Vec<DisplayItem<'a>>,
    ) {
        let mut files: Option<(usize, MentionReport)> = None;
        for (at, block) in content.iter().enumerate() {
            let text = match block {
                ContentBlock::Text { text } if role == Role::User => text.as_str(),
                _ => {
                    items.push(DisplayItem::Block {
                        message: index,
                        at,
                        role,
                        block,
                    });
                    continue;
                }
            };
            if let Some(rest) = text.strip_prefix(FILE_NOTE) {
                let (_, report) =
                    files.get_or_insert_with(|| (items.len(), MentionReport::default()));
                Self::add_file(report, rest);
            } else if let Some(rest) = text.strip_prefix(COMMAND_NOTE) {
                items.push(DisplayItem::Command(Self::command(index, at, rest)));
            } else if let Some(rest) = text.strip_prefix(CONTEXT_NOTE) {
                items.push(DisplayItem::Context(rest));
            } else if !HIDDEN_NOTES.iter().any(|p| text.starts_with(p)) {
                items.push(DisplayItem::Block {
                    message: index,
                    at,
                    role,
                    block,
                });
            }
        }
        if let Some((at, report)) = files
            && let Some(summary) = report.summary()
        {
            items.insert(at, DisplayItem::Attached(summary));
        }
    }

    /// `path]\n<content>` (attached) or `path] not attached: <reason> (<n> bytes)…`.
    fn add_file(report: &mut MentionReport, rest: &str) {
        let first = rest.lines().next().unwrap_or_default();
        if let Some((path, tail)) = first.split_once("] not attached: ") {
            let reason = tail.split(" (").next().unwrap_or(tail);
            report.skipped.push(MentionSkip {
                path: path.to_string(),
                reason: reason.to_string(),
            });
        } else if let Some(path) = first.strip_suffix(']') {
            report.attached.push(path.to_string());
        }
    }

    /// `argv…\n<result>`: the result starts with `exit N` (after an optional sandbox
    /// line); anything else (a hook block, a timeout) is an error.
    fn command(message: usize, block: usize, rest: &str) -> CommandRun<'_> {
        let (command, output) = rest.split_once('\n').unwrap_or((rest, ""));
        CommandRun {
            id: format!("cmd_{message}_{block}"),
            command,
            output,
            is_error: !output.lines().take(2).any(|line| line == "exit 0"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::thread::ThreadNotice;
    use crate::llm::Message;

    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text {
            text: t.to_string(),
        }
    }

    fn message(role: Role, content: Vec<ContentBlock>) -> Message {
        Message {
            role,
            content,
            raw: None,
        }
    }

    fn notice(at: usize, text: &str) -> ThreadNotice {
        ThreadNotice {
            at,
            event: AgentEvent::Notice {
                text: text.to_string(),
            },
        }
    }

    #[test]
    fn notes_become_the_lines_a_live_run_showed() {
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        thread.add_command_note(&["touch".into(), "a.txt".into()], "exit 0\n");
        thread.add_command_note(&["false".into()], "exit 1\n");
        thread.add_context("[file a.rs]\nfn main() {}");
        thread.add_context("[file big.bin] not attached: binary (12 bytes)");
        thread.add_context("node `a` on the chart");
        thread.messages[0].content.push(text("[hook] be brief"));
        thread.messages[0].content.push(text("look at @a.rs"));
        thread
            .messages
            .push(message(Role::Assistant, vec![text("done")]));
        thread
            .messages
            .push(message(Role::User, vec![text("[check] x failed")]));
        let items = DisplayHelpers::items(&thread);
        let DisplayItem::Command(touch) = &items[0] else {
            unreachable!("{items:?}");
        };
        assert_eq!(
            (touch.command, touch.output, touch.is_error),
            ("touch a.txt", "exit 0", false)
        );
        assert_eq!(
            touch.input(),
            serde_json::json!({ "argv": ["touch", "a.txt"] })
        );
        assert!(matches!(&items[1], DisplayItem::Command(c) if c.is_error && c.id == "cmd_0_1"));
        assert_eq!(
            items[2],
            DisplayItem::Attached(
                "attached: 1 file (a.rs) · not attached: big.bin (binary)".into()
            )
        );
        assert_eq!(items[3], DisplayItem::Context("node `a` on the chart"));
        assert!(
            matches!(&items[4], DisplayItem::Block { block: ContentBlock::Text { text }, .. } if text == "look at @a.rs")
        );
        assert!(matches!(
            &items[5],
            DisplayItem::Block {
                role: Role::Assistant,
                ..
            }
        ));
        assert_eq!(items.len(), 6, "hook and check notes are hidden: {items:?}");
    }

    #[test]
    fn notices_show_after_the_messages_before_them() {
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        thread.messages.push(message(Role::User, vec![text("one")]));
        thread
            .messages
            .push(message(Role::Assistant, vec![text("two")]));
        thread.compacted_messages = 2;
        thread.notices = vec![
            notice(1, "compacted away"),
            notice(5, "at the end"),
            notice(3, "after one"),
        ];
        let texts: Vec<String> = DisplayItem::texts(&DisplayHelpers::items(&thread));
        assert_eq!(texts, ["one", "after one", "two", "at the end"]);
    }

    impl DisplayItem<'_> {
        fn texts(items: &[DisplayItem<'_>]) -> Vec<String> {
            items
                .iter()
                .map(|item| match item {
                    DisplayItem::Block {
                        block: ContentBlock::Text { text },
                        ..
                    } => text.clone(),
                    DisplayItem::Event(AgentEvent::Notice { text }) => text.clone(),
                    other => format!("{other:?}"),
                })
                .collect()
        }
    }
}
