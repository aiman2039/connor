use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::run_phase::RunMachine;
use super::todo::TodoItem;
use super::tools::Approval;
use crate::llm::{ContentBlock, Message, Role, StopReason, Usage};
use crate::scope::HookEvent;

/// One scoped conversation. Serializable so it can be saved and resumed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentThread {
    pub id: String,
    /// Repo-relative scope folder. Only "allow always" on a write widens it.
    pub scope: String,
    pub goal: String,
    /// Append-only history sent in full on every call.
    pub messages: Vec<Message>,
    /// Tool calls waiting for the user. Set while the run is paused.
    pub pending: Option<PendingTools>,
    /// Exact commands the user allowed for the rest of the thread.
    pub allowed_commands: BTreeSet<Vec<String>>,
    /// Exact commands the user allowed to run without the sandbox for the thread.
    #[serde(default)]
    pub unsandboxed_commands: BTreeSet<Vec<String>>,
    /// MCP tools `(server, tool)` the user allowed for the rest of the thread.
    #[serde(default)]
    pub allowed_mcp_tools: BTreeSet<(String, String)>,
    /// The scope before the first "allow always" on a write widened it; `None` = never
    /// widened. Revoking every path grant restores it.
    #[serde(default)]
    pub base_scope: Option<String>,
    /// Folders "allow always" on a write added to the scope. The scope is the common
    /// ancestor of `base_scope` and these.
    #[serde(default)]
    pub scope_grants: BTreeSet<String>,
    /// Digest of the AGENTS.md chain last sent, to note rule changes in the history.
    pub rules_digest: Option<String>,
    /// Summary of turns removed by compaction; sent in the system prompt. User-editable.
    #[serde(default)]
    pub summary: Option<String>,
    /// Tokens the last model call used (input incl. cache + output), to trigger compaction.
    #[serde(default)]
    pub context_tokens: u64,
    /// Leading messages of the thread log that compaction replaced with the summary; the
    /// store skips them on load.
    #[serde(default)]
    pub compacted_messages: usize,
    /// Thread-log index → content that replaces that stored message on load: tool results
    /// pruned to save context, and the note that starts the history after an intra-turn
    /// cut. The log is append-only, so these edits live in the state record.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rewritten_messages: BTreeMap<usize, Vec<ContentBlock>>,
    /// Tokens of every model call of this thread, summed (compaction included).
    #[serde(default)]
    pub usage: Usage,
    /// Plan mode (`/plan`): the agent may read and propose; writes and commands that are
    /// not read-only are refused without asking.
    #[serde(default)]
    pub plan: bool,
    /// The model's checklist (`todo` tool); each call replaces it.
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    /// Run events the frontends show as notice lines (compaction, checks, hooks, …), with
    /// where they happened. The store writes them as `notice` records, so a reopened
    /// thread shows them where a live run did.
    #[serde(skip)]
    pub notices: Vec<ThreadNotice>,
    /// How many of `notices` the thread log holds; [`super::ThreadStore::save`] writes
    /// the rest.
    #[serde(skip)]
    pub notices_saved: usize,
    /// Set by a frontend (ACP `session/cancel`) to stop the run: tool calls not yet run are
    /// answered "cancelled" and no further model call is made. Not saved.
    #[serde(skip)]
    pub cancel: Option<Arc<AtomicBool>>,
    /// Where the current run is (see [`RunMachine`]). Not saved as a phase: a saved
    /// thread is `Paused` when `pending` is set, else `Idle`. The transitions go into
    /// the thread log for replay.
    #[serde(skip)]
    pub run: RunMachine,
}

impl AgentThread {
    pub fn new(id: String, scope: String, goal: String) -> Self {
        Self {
            id,
            scope,
            goal,
            messages: Vec::new(),
            pending: None,
            allowed_commands: BTreeSet::new(),
            unsandboxed_commands: BTreeSet::new(),
            allowed_mcp_tools: BTreeSet::new(),
            base_scope: None,
            scope_grants: BTreeSet::new(),
            rules_digest: None,
            summary: None,
            context_tokens: 0,
            compacted_messages: 0,
            rewritten_messages: BTreeMap::new(),
            usage: Usage::default(),
            plan: false,
            todos: Vec::new(),
            notices: Vec::new(),
            notices_saved: 0,
            cancel: None,
            run: RunMachine::default(),
        }
    }

    /// Keeps `event` for the thread log when it is a notice line (see
    /// [`AgentEvent::is_notice`]), placed after the messages the thread has now.
    pub fn note(&mut self, event: &AgentEvent) {
        if event.is_notice() {
            self.notices.push(ThreadNotice {
                at: self.compacted_messages + self.messages.len(),
                event: event.clone(),
            });
        }
    }

    /// True when the frontend asked to stop the current run.
    pub fn cancel_requested(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// Context for the next model call (e.g. what the user marked on the chart), sent as
    /// a `[context]` note at the start of the next user turn.
    pub fn add_context(&mut self, text: &str) {
        self.push_user_blocks(vec![ContentBlock::Text {
            text: format!("[context] {}", text.trim()),
        }]);
    }

    /// The result of a `!cmd` the user ran, sent as a `[command]` note at the start of the
    /// next user turn (not sent to the model at once).
    pub fn add_command_note(&mut self, argv: &[String], output: &str) {
        self.push_user_blocks(vec![ContentBlock::Text {
            text: format!("[command] $ {}\n{}", argv.join(" "), output.trim_end()),
        }]);
    }

    /// The `[context]` notes waiting in the unsent user turn, joined; `None` when there
    /// are none. The text is shown and edited without the `[context] ` marker.
    pub fn pending_context(&self) -> Option<String> {
        let notes: Vec<&str> = self
            .unsent_tail()
            .map(|tail| tail.content.iter().filter_map(Self::context_text).collect())
            .unwrap_or_default();
        (!notes.is_empty()).then(|| notes.join("\n\n"))
    }

    /// Replaces the `[context]` notes of the unsent user turn with one note of `text`;
    /// empty `text` removes them. Sent turns and other blocks are never changed.
    pub fn replace_context(&mut self, text: &str) {
        let text = text.trim();
        let note = (!text.is_empty()).then(|| ContentBlock::Text {
            text: format!("[context] {text}"),
        });
        let Some(tail) = self.messages.last_mut().filter(|m| m.role == Role::User) else {
            if let Some(note) = note {
                self.push_user_blocks(vec![note]);
            }
            return;
        };
        let at = tail
            .content
            .iter()
            .position(|b| Self::context_text(b).is_some())
            .unwrap_or(tail.content.len());
        tail.content.retain(|b| Self::context_text(b).is_none());
        if let Some(note) = note {
            tail.content.insert(at.min(tail.content.len()), note);
        }
        if tail.content.is_empty() {
            self.messages.pop();
        }
    }

    /// The trailing user message, which has not been sent yet.
    fn unsent_tail(&self) -> Option<&Message> {
        self.messages.last().filter(|m| m.role == Role::User)
    }

    fn context_text(block: &ContentBlock) -> Option<&str> {
        match block {
            ContentBlock::Text { text } => text.strip_prefix("[context] "),
            _ => None,
        }
    }

    /// Adds blocks to the user turn about to be sent: the last message when it is an
    /// unsent user message, else a new one. Never edits a sent turn.
    pub(super) fn push_user_blocks(&mut self, blocks: Vec<ContentBlock>) {
        match self.messages.last_mut() {
            Some(last) if last.role == Role::User => last.content.extend(blocks),
            _ => self.messages.push(Message {
                role: Role::User,
                content: blocks,
                raw: None,
            }),
        }
    }
}

/// A run event kept in the thread log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadNotice {
    /// Message records of the log before it (compacted ones included): it shows after
    /// them.
    pub at: usize,
    pub event: AgentEvent,
}

/// A tool call from the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// The rest of a tool step, stopped at `calls[0]` until the user decides.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingTools {
    pub calls: Vec<ToolCall>,
    /// Results of the calls in this step that already ran.
    pub results: Vec<ContentBlock>,
    pub approval: Approval,
    /// Set when `calls[0]` is a `delegate` call whose child thread asks for `approval`:
    /// the decision resumes that thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_thread: Option<String>,
    /// The call is a `!cmd` the user ran: after the decision its result becomes a
    /// `[command]` note and no model call follows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user_command: bool,
}

/// The user's answer to a permission request (ACP: allow once / allow always / reject).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    AllowOnce,
    /// Write: widen the scope to cover the path. Command: allow this exact argv for the thread.
    /// MCP: allow this server's tool for the thread.
    AllowAlways,
    Deny,
}

/// Where a delegated child thread is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationStatus {
    Started,
    /// The child waits for a permission decision (asked as the parent's request).
    Paused,
    Done,
    /// Step limit, stop, blocked, or model error; the parent gets an error result.
    Failed,
}

impl DelegationStatus {
    /// Short text for one-line renderings (CLI, TUI, ACP).
    pub fn label(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Paused => "waiting for approval",
            Self::Done => "done ✓",
            Self::Failed => "failed ✗",
        }
    }
}

/// How a run stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEnd {
    Done(StopReason),
    Paused(Approval),
    StepLimit,
    /// The run stopped without a model reply: a `user_prompt_submit` hook blocked the
    /// message (nothing was sent), or the frontend cancelled the run.
    Blocked(String),
}

/// One part of the system prompt and its estimated size (context receipt).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItem {
    /// `instructions`, a rule file label (e.g. `apps/cli/AGENTS.md`), `goal`, or `summary`.
    pub source: String,
    /// Estimated tokens (characters / 4, rounded up).
    pub tokens: u64,
    /// True for rule files, which count against the rules budget.
    pub rule: bool,
}

/// Progress of a run, shaped like ACP `session/update` so an ACP frontend can map it 1:1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Message {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        content: String,
        is_error: bool,
    },
    PermissionRequest {
        tool_call_id: String,
        approval: Approval,
        /// The delegated thread that asks (the call is the parent's `delegate` call).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child_thread: Option<String>,
    },
    /// A `delegate` call started, paused, or finished a child thread. The child's own
    /// events are in its transcript, not in this stream.
    Delegated {
        tool_call_id: String,
        child_thread: String,
        component: String,
        status: DelegationStatus,
    },
    ScopeChanged {
        scope: String,
    },
    /// What the system prompt for this run contains (sent once per run).
    Context {
        items: Vec<ContextItem>,
        total_tokens: u64,
    },
    /// Older turns were replaced by a summary.
    Compacted {
        summary: String,
        removed_messages: usize,
        /// Estimated tokens of the summary and the history before and after.
        tokens_before: u64,
        tokens_after: u64,
    },
    /// Old tool results of the current turn were shortened (head and tail kept) to save
    /// context, without a model call.
    Pruned {
        results: usize,
        chars_before: usize,
        chars_after: usize,
    },
    /// A hook blocked, failed, or added context. Silent continues are not reported.
    Hook {
        event: HookEvent,
        command: String,
        outcome: String,
        text: Option<String>,
    },
    Notice {
        text: String,
    },
    /// A `.connor.jsonc` `checks` command ran after a turn that wrote into its component.
    Check {
        run: super::checks::CheckRun,
    },
    /// The model replaced its todo list (`todo` tool).
    Todo {
        items: Vec<TodoItem>,
    },
    Usage {
        usage: Usage,
    },
    Done {
        stop: StopReason,
    },
    StepLimit {
        steps: usize,
    },
}

impl AgentEvent {
    /// `true` for the events the frontends show as a notice line: these go into the
    /// thread log. Messages and tool calls are in the messages; usage and the todo list
    /// in the state record; context receipts and permission requests are not kept.
    pub fn is_notice(&self) -> bool {
        match self {
            Self::Delegated { .. }
            | Self::ScopeChanged { .. }
            | Self::Compacted { .. }
            | Self::Pruned { .. }
            | Self::Hook { .. }
            | Self::Notice { .. }
            | Self::Check { .. }
            | Self::StepLimit { .. } => true,
            Self::Done { stop } => matches!(stop, StopReason::MaxTokens | StopReason::Refusal(_)),
            Self::Message { .. }
            | Self::ToolCall { .. }
            | Self::ToolResult { .. }
            | Self::PermissionRequest { .. }
            | Self::Context { .. }
            | Self::Todo { .. }
            | Self::Usage { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text {
            text: t.to_string(),
        }
    }

    #[test]
    fn replace_context_edits_only_the_unsent_tail() {
        let mut thread = AgentThread::new("t".to_string(), ".".to_string(), String::new());
        thread.messages.push(Message {
            role: Role::User,
            content: vec![text("[context] sent before")],
            raw: None,
        });
        thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![text("ok")],
            raw: None,
        });
        assert_eq!(thread.pending_context(), None);

        thread.add_context("node a");
        thread.add_context("node b");
        assert_eq!(
            thread.pending_context().as_deref(),
            Some("node a\n\nnode b")
        );

        thread.replace_context("  edited  ");
        assert_eq!(thread.pending_context().as_deref(), Some("edited"));
        assert_eq!(thread.messages.len(), 3);

        thread.replace_context("");
        assert_eq!(thread.pending_context(), None);
        assert_eq!(thread.messages.len(), 2);
        assert_eq!(
            thread.messages[0].content,
            vec![text("[context] sent before")]
        );

        thread.replace_context("fresh");
        assert_eq!(thread.pending_context().as_deref(), Some("fresh"));
    }
}
