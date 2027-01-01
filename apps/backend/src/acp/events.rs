//! Agent events → ACP `session/update` notifications.

use crate::text::{Clip, Limit, TextHelpers};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use agent_client_protocol::schema::v1::{
    Content, ContentBlock, ContentChunk, Diff, SessionUpdate, ToolCall, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
};
use serde_json::Value;

use crate::agent::AgentEvent;
use crate::llm::StopReason;

/// Characters of a tool result shown in the editor.
const SHOWN_RESULT_CHARS: usize = 8_000;
/// Files above this size get no diff (read twice per edit).
const MAX_DIFF_BYTES: u64 = 512 * 1024;
/// Prefix of MCP tool names (see `agent::mcp`).
const MCP_PREFIX: &str = "mcp__";

/// Maps the events of one session to updates. Remembers the text of a file before a
/// `write_file`/`edit_file` call runs, to send a diff with its result.
pub(super) struct EventMapper {
    /// Where the thread works (its worktree, or the repo root).
    thread_root: PathBuf,
    /// `false` when replaying a saved transcript: files are not read for diffs.
    live: bool,
    /// File edits waiting for their result, by tool call id.
    edits: HashMap<String, FileEdit>,
    /// The text of the model call in progress went out as pieces (`MessageDelta`): its
    /// `Message` events are not sent again.
    streamed: bool,
}

struct FileEdit {
    path: String,
    old_text: Option<String>,
}

impl EventMapper {
    pub(super) fn new(thread_root: PathBuf, live: bool) -> Self {
        Self {
            thread_root,
            live,
            edits: HashMap::new(),
            streamed: false,
        }
    }

    /// The pieces of a message are complete: the next message is a new one.
    pub(super) fn end_message(&mut self) {
        self.streamed = false;
    }

    pub(super) fn map(&mut self, event: AgentEvent) -> Option<SessionUpdate> {
        match event {
            AgentEvent::Message { .. } if self.streamed => None,
            AgentEvent::Message { text } => Some(Self::message(text)),
            AgentEvent::MessageDelta { text } => {
                self.streamed = true;
                Some(Self::message(text))
            }
            AgentEvent::ReasoningDelta { text } => Some(Self::thought(text)),
            // An editor cannot take chunks back: say that the text starts again.
            AgentEvent::StreamReset => Some(Self::thought(
                "The connection to the model broke; the reply starts again.".to_string(),
            )),
            // Every model call ends with a phase change.
            AgentEvent::Phase(_) => {
                self.streamed = false;
                None
            }
            AgentEvent::ToolCall { id, name, input } => Some(self.tool_call(&id, &name, input)),
            AgentEvent::ToolResult {
                id,
                content,
                is_error,
            } => Some(self.tool_result(&id, &content, is_error)),
            AgentEvent::ScopeChanged { scope } => {
                Some(Self::thought(format!("Scope widened to `{scope}`.")))
            }
            AgentEvent::Compacted {
                removed_messages, ..
            } => Some(Self::thought(format!(
                "Compacted {removed_messages} older message(s) into a summary."
            ))),
            AgentEvent::Pruned {
                results,
                chars_before,
                chars_after,
            } => Some(Self::thought(format!(
                "Pruned {results} old tool result(s) ({chars_before} → {chars_after} chars)."
            ))),
            AgentEvent::Hook {
                event,
                command,
                outcome,
                text,
            } => Some(Self::thought(format!(
                "Hook `{command}` ({}) {outcome}{}",
                event.as_str(),
                text.map_or_default(|t| format!(": {t}"))
            ))),
            AgentEvent::Notice { text } => Some(Self::thought(text)),
            AgentEvent::Check { run } => Some(Self::thought(if run.ok {
                format!("Check `{}` ({}) passed.", run.command, run.component)
            } else {
                format!(
                    "Check `{}` ({}) failed; the model sees it next turn:\n{}",
                    run.command,
                    run.component,
                    Self::clip(&run.output)
                )
            })),
            AgentEvent::Done { stop } => match stop {
                StopReason::EndTurn | StopReason::ToolUse => None,
                StopReason::MaxTokens => Some(Self::thought(
                    "Stopped: the model's output limit was reached.".to_string(),
                )),
                StopReason::ContextFull => Some(Self::thought(
                    "Stopped: the model's context window is full.".to_string(),
                )),
                StopReason::Refusal(why) => Some(Self::message(format!("Declined: {why}"))),
            },
            AgentEvent::StepLimit { steps } => Some(Self::thought(format!(
                "Stopped after {steps} model calls; send a message to continue."
            ))),
            AgentEvent::Delegated {
                child_thread,
                component,
                status,
                ..
            } => Some(Self::thought(format!(
                "Delegated to `{component}` (thread {child_thread}): {}.",
                status.label()
            ))),
            AgentEvent::Proposal { proposal } => Some(Self::thought(match proposal {
                Some(proposal) => proposal.lines().join("\n"),
                None => "Plan cleared.".to_string(),
            })),
            AgentEvent::Todo { items } => Some(Self::thought(format!(
                "Todo:\n{}",
                items
                    .iter()
                    .map(|i| format!("{} {}", i.status.mark(), i.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            ))),
            // Shown through `session/request_permission`; context, usage and the run phase
            // are not shown.
            AgentEvent::PermissionRequest { .. }
            // An ACP client sends no message during a prompt.
            | AgentEvent::UserMessage { .. }
            | AgentEvent::DelegateProgress { .. }
            | AgentEvent::ThreadsWaiting { .. }
            // No ACP session has it: only `connor tui` keeps a run open for it.
            | AgentEvent::Background { .. }
            | AgentEvent::Context { .. }
            | AgentEvent::Usage { .. } => None,
        }
    }

    pub(super) fn message(text: String) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(text)))
    }

    pub(super) fn user_message(text: String) -> SessionUpdate {
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::from(text)))
    }

    pub(super) fn thought(text: String) -> SessionUpdate {
        SessionUpdate::AgentThoughtChunk(ContentChunk::new(ContentBlock::from(text)))
    }

    /// The approved call starts running.
    pub(super) fn started(id: &str) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            id.to_string(),
            ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
        ))
    }

    fn tool_call(&mut self, id: &str, name: &str, input: Value) -> SessionUpdate {
        let path = ToolView::path(name, &input);
        if let Some(path) = &path
            && matches!(name, "write_file" | "edit_file" | "Edit")
        {
            let old_text = if self.live { self.read(path) } else { None };
            self.edits.insert(
                id.to_string(),
                FileEdit {
                    path: path.clone(),
                    old_text,
                },
            );
        }
        let locations = path
            .and_then(|p| self.absolute(&p))
            .map_or_default(|p| vec![ToolCallLocation::new(p)]);
        SessionUpdate::ToolCall(
            ToolCall::new(id.to_string(), ToolView::title(name, &input))
                .kind(ToolView::kind(name))
                .status(ToolCallStatus::Pending)
                .locations(locations)
                .raw_input(input),
        )
    }

    fn tool_result(&mut self, id: &str, content: &str, is_error: bool) -> SessionUpdate {
        let mut items = Vec::new();
        if let Some(edit) = self.edits.remove(id)
            && !is_error
            && self.live
            && let Some(diff) = self.diff(edit)
        {
            items.push(diff);
        }
        items.push(ToolCallContent::Content(Content::new(ContentBlock::from(
            Self::clip(content),
        ))));
        let status = if is_error {
            ToolCallStatus::Failed
        } else {
            ToolCallStatus::Completed
        };
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            id.to_string(),
            ToolCallUpdateFields::new().status(status).content(items),
        ))
    }

    fn diff(&self, edit: FileEdit) -> Option<ToolCallContent> {
        let FileEdit { path, old_text } = edit;
        let new_text = self.read(&path)?;
        if old_text.as_ref() == Some(&new_text) {
            return None;
        }
        let absolute = self.absolute(&path)?;
        Some(ToolCallContent::Diff(
            Diff::new(absolute, new_text).old_text(old_text),
        ))
    }

    /// A repo-relative path under the thread root; `None` for anything that could leave it.
    fn absolute(&self, path: &str) -> Option<PathBuf> {
        let rel = Path::new(path);
        let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
        (plain && !path.is_empty()).then(|| self.thread_root.join(rel))
    }

    /// A small regular file's text, else `None`. Only for diffs: the tools did the checks.
    fn read(&self, path: &str) -> Option<String> {
        let absolute = self.absolute(path)?;
        let meta = std::fs::symlink_metadata(&absolute).ok()?;
        if !meta.is_file() || meta.len() > MAX_DIFF_BYTES {
            return None;
        }
        std::fs::read_to_string(absolute).ok()
    }

    fn clip(text: &str) -> String {
        TextHelpers::clip(Clip {
            text,
            limit: Limit::Chars(SHOWN_RESULT_CHARS),
            mark: "\n… (cut)",
        })
    }
}

/// Keeps whole messages apart. Connor sends each message, thought or user block as one
/// chunk, and an editor appends a chunk to the one before it of the same kind, so two
/// messages in a row would run together ("Done.Next."). A chunk that follows a chunk of
/// the same kind starts with a blank line.
///
/// The pieces of a model call that streams ([`Self::piece`]) are one message: only the
/// first piece gets the blank line.
#[derive(Default)]
pub(super) struct ChunkJoiner {
    last: Option<ChunkKind>,
    /// The kind of the streamed message the last piece belongs to.
    streaming: Option<ChunkKind>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChunkKind {
    User,
    Agent,
    Thought,
}

impl ChunkJoiner {
    /// A piece of a streamed message: joined like a new chunk when it starts the message,
    /// sent as it is when it goes on with the message of the piece before it.
    pub(super) fn piece(&mut self, update: SessionUpdate) -> SessionUpdate {
        let kind = match &update {
            SessionUpdate::AgentMessageChunk(_) => Some(ChunkKind::Agent),
            SessionUpdate::AgentThoughtChunk(_) => Some(ChunkKind::Thought),
            _ => None,
        };
        if kind.is_some() && self.streaming == kind && self.last == kind {
            return update;
        }
        let update = self.join(update);
        self.streaming = kind;
        update
    }

    /// The model call ended: the next piece starts a new message.
    pub(super) fn end_stream(&mut self) {
        self.streaming = None;
    }

    pub(super) fn join(&mut self, mut update: SessionUpdate) -> SessionUpdate {
        self.streaming = None;
        let (kind, chunk) = match &mut update {
            SessionUpdate::UserMessageChunk(chunk) => (ChunkKind::User, chunk),
            SessionUpdate::AgentMessageChunk(chunk) => (ChunkKind::Agent, chunk),
            SessionUpdate::AgentThoughtChunk(chunk) => (ChunkKind::Thought, chunk),
            _ => {
                self.last = None;
                return update;
            }
        };
        if self.last == Some(kind)
            && let ContentBlock::Text(text) = &mut chunk.content
        {
            text.text.insert_str(0, "\n\n");
        }
        self.last = Some(kind);
        update
    }
}

/// How a Connor tool call looks in the editor.
pub(super) struct ToolView;

impl ToolView {
    pub(super) fn kind(name: &str) -> ToolKind {
        match name {
            "read_file" | "list_dir" | "load_rules" | "Read" => ToolKind::Read,
            "glob" | "grep" | "Grep" => ToolKind::Search,
            "scip_query" => ToolKind::Search,
            "write_file" | "edit_file" | "Edit" => ToolKind::Edit,
            "run_command" | "Bash" => ToolKind::Execute,
            _ if name.contains("fetch") => ToolKind::Fetch,
            _ => ToolKind::Other,
        }
    }

    pub(super) fn title(name: &str, input: &Value) -> String {
        let path = Self::path(name, input).unwrap_or_default();
        match name {
            "read_file" | "Read" => format!("Read `{path}`"),
            "list_dir" => format!("List `{path}`"),
            "load_rules" => format!("Load rules of `{path}`"),
            "write_file" => format!("Write `{path}`"),
            "edit_file" | "Edit" => format!("Edit `{path}`"),
            "run_command" => format!("Run `{}`", Self::argv(input).join(" ")),
            "Bash" => format!("Run `{}`", Self::text(input, "command")),
            "Grep" => format!("Search `{}`", Self::text(input, "pattern")),
            _ => match name
                .strip_prefix(MCP_PREFIX)
                .and_then(|rest| rest.split_once("__"))
            {
                Some((server, tool)) => format!("MCP `{server}`: {tool}"),
                None => name.to_string(),
            },
        }
    }

    /// The repo-relative `path` argument of a file tool.
    fn path(name: &str, input: &Value) -> Option<String> {
        if !matches!(
            name,
            "read_file" | "list_dir" | "load_rules" | "write_file" | "edit_file" | "Read" | "Edit"
        ) {
            return None;
        }
        input
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    fn text<'v>(input: &'v Value, key: &str) -> &'v str {
        input.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    fn argv(input: &Value) -> Vec<String> {
        input
            .get("argv")
            .and_then(Value::as_array)
            .map_or_default(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root(tag: &str) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new(&format!("acp-events-{tag}"));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        dir
    }

    #[test]
    fn kinds_and_titles() {
        assert_eq!(ToolView::kind("read_file"), ToolKind::Read);
        assert_eq!(ToolView::kind("edit_file"), ToolKind::Edit);
        assert_eq!(ToolView::kind("run_command"), ToolKind::Execute);
        assert_eq!(ToolView::kind("web_fetch"), ToolKind::Fetch);
        assert_eq!(ToolView::kind("mcp__docs__search"), ToolKind::Other);
        assert_eq!(
            ToolView::title("run_command", &json!({ "argv": ["cargo", "test"] })),
            "Run `cargo test`"
        );
        assert_eq!(
            ToolView::title("write_file", &json!({ "path": "a/f.txt" })),
            "Write `a/f.txt`"
        );
        assert_eq!(
            ToolView::title("mcp__docs__search", &json!({})),
            "MCP `docs`: search"
        );
    }

    #[test]
    fn a_successful_edit_carries_a_diff_with_old_and_new_text() {
        let dir = root("diff");
        std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
        let mut mapper = EventMapper::new(dir.to_path_buf(), true);
        let call = mapper
            .map(AgentEvent::ToolCall {
                id: "c1".to_string(),
                name: "edit_file".to_string(),
                input: json!({ "path": "a/f.txt", "old_string": "hello", "new_string": "bye" }),
            })
            .unwrap();
        let SessionUpdate::ToolCall(call) = call else {
            panic!("not a tool call: {call:?}")
        };
        assert_eq!(call.kind, ToolKind::Edit);
        assert_eq!(call.status, ToolCallStatus::Pending);
        assert_eq!(call.locations[0].path, dir.join("a/f.txt"));
        std::fs::write(dir.join("a/f.txt"), "bye\n").unwrap();
        let update = mapper
            .map(AgentEvent::ToolResult {
                id: "c1".to_string(),
                content: "edited".to_string(),
                is_error: false,
            })
            .unwrap();
        let SessionUpdate::ToolCallUpdate(update) = update else {
            panic!("not an update: {update:?}")
        };
        assert_eq!(update.fields.status, Some(ToolCallStatus::Completed));
        let content = update.fields.content.unwrap();
        let ToolCallContent::Diff(diff) = &content[0] else {
            panic!("no diff: {content:?}")
        };
        assert_eq!(diff.old_text.as_deref(), Some("hello\n"));
        assert_eq!(diff.new_text, "bye\n");
    }

    #[test]
    fn chunks_of_the_same_kind_in_a_row_are_kept_apart() {
        let text = |update: SessionUpdate| match update {
            SessionUpdate::AgentMessageChunk(c)
            | SessionUpdate::AgentThoughtChunk(c)
            | SessionUpdate::UserMessageChunk(c) => match c.content {
                ContentBlock::Text(t) => t.text,
                other => panic!("not text: {other:?}"),
            },
            other => panic!("not a chunk: {other:?}"),
        };
        let mut joiner = ChunkJoiner::default();
        let mut next = |update| text(joiner.join(update));
        assert_eq!(next(EventMapper::message("Done.".into())), "Done.");
        assert_eq!(next(EventMapper::message("Next.".into())), "\n\nNext.");
        assert_eq!(next(EventMapper::thought("t".into())), "t");
        assert_eq!(next(EventMapper::thought("u".into())), "\n\nu");
        assert_eq!(next(EventMapper::user_message("q".into())), "q");
        assert_eq!(next(EventMapper::message("a".into())), "a");
        // Any other update ends the run of chunks.
        let mut joiner = ChunkJoiner::default();
        joiner.join(EventMapper::message("x".into()));
        joiner.join(EventMapper::started("c1"));
        assert_eq!(text(joiner.join(EventMapper::message("y".into()))), "y");
    }

    /// A streamed reply goes out piece by piece as one message, and its full `Message`
    /// event is not sent a second time.
    #[test]
    fn stream_pieces_are_one_message_and_the_full_message_is_not_repeated() {
        let dir = root("pieces");
        let mut mapper = EventMapper::new(dir.to_path_buf(), true);
        let mut joiner = ChunkJoiner::default();
        let text = |update: SessionUpdate| match update {
            SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
                ContentBlock::Text(text) => format!("message:{}", text.text),
                _ => unreachable!(),
            },
            SessionUpdate::AgentThoughtChunk(chunk) => match chunk.content {
                ContentBlock::Text(text) => format!("thought:{}", text.text),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };
        let delta = |t: &str| AgentEvent::MessageDelta {
            text: t.to_string(),
        };
        let reasoning = |t: &str| AgentEvent::ReasoningDelta {
            text: t.to_string(),
        };
        let message = |t: &str| AgentEvent::Message {
            text: t.to_string(),
        };
        let phase = || AgentEvent::Phase(crate::agent::RunMachine::default().view());
        joiner.join(EventMapper::message("Before.".into()));
        let mut sent = Vec::new();
        for event in [
            reasoning("think "),
            reasoning("more"),
            delta("Hel"),
            delta("lo"),
        ] {
            sent.push(text(joiner.piece(mapper.map(event).unwrap())));
        }
        assert_eq!(
            sent,
            [
                "thought:think ",
                "thought:more",
                "message:Hel",
                "message:lo"
            ]
        );
        // The full text of the streamed call is already on screen.
        assert!(mapper.map(message("Hello")).is_none());
        assert!(mapper.map(phase()).is_none());
        joiner.end_stream();
        // The next call starts a new message; a call that did not stream sends its text.
        assert_eq!(
            text(joiner.piece(mapper.map(delta("Next")).unwrap())),
            "message:\n\nNext"
        );
        assert!(mapper.map(phase()).is_none());
        assert_eq!(
            text(joiner.join(mapper.map(message("Whole.")).unwrap())),
            "message:\n\nWhole."
        );
        assert!(matches!(
            mapper.map(AgentEvent::StreamReset),
            Some(SessionUpdate::AgentThoughtChunk(_))
        ));
    }

    #[test]
    fn paths_that_leave_the_root_are_never_read() {
        let dir = root("escape");
        let mapper = EventMapper::new(dir.join("a"), true);
        assert!(mapper.absolute("../x").is_none());
        assert!(mapper.absolute("/etc/hosts").is_none());
        assert!(mapper.read("../a/missing").is_none());
    }
}
